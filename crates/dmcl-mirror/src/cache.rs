//! HTTP 响应缓存：按请求键保存响应与 `http-cache-semantics` 策略，支持 Cache-Control、
//! 条件重验证、LRU、字节预算、TTL 上限与同键并发合并。

use std::collections::HashMap;
use std::num::NonZeroUsize;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, Weak};
use std::time::{Duration, Instant, SystemTime};

use anyhow::{Result, anyhow};
use http_cache_semantics::{AfterResponse, BeforeRequest, CacheOptions, CachePolicy};
use lru::LruCache;
use reqwest::StatusCode;
use reqwest::header::{
    CACHE_CONTROL, EXPIRES, HeaderMap, HeaderValue, IF_MODIFIED_SINCE, IF_NONE_MATCH, PRAGMA,
    USER_AGENT, VARY,
};

use crate::fetch::{Fetched, Fetcher, RequestOptions};

/// 服务端没有新鲜度头时的本地缺省缓存时间，也是单条响应新鲜度的本地硬上限。
const LOCAL_FRESHNESS: Duration = Duration::from_secs(5 * 60);
/// 响应缓存最多保存的请求条目数。
const RESPONSE_CAPACITY: usize = 512;
/// 响应缓存最多占用的响应字节数。
const RESPONSE_MAX_BYTES: usize = 16 * 1024 * 1024;
/// 并发请求合并最多保留的门闩条目数。
const MAX_INFLIGHT_GATES: usize = 512;

/// 同一键并发加载共享的结果：成功响应共享引用，失败只保留可复制到等待者的错误文本。
type LoadOutcome = Result<Arc<Fetched>, String>;
/// 同键并发加载的门闩；`Some` 表示领头的加载已经结束，等待者直接复用结果。
type LoadGate = tokio::sync::Mutex<Option<LoadOutcome>>;

static RESPONSE_CACHE: LazyLock<ResponseCache> = LazyLock::new(ResponseCache::new);
static HTTP_CACHE_ENABLED: AtomicBool = AtomicBool::new(true);
/// 启停切换代际：在途请求完成时若代际已变，不再写入新缓存。
static HTTP_CACHE_EPOCH: AtomicU64 = AtomicU64::new(0);

/// 启用或禁用进程级 HTTP 响应缓存；切换时清空已有条目。
pub fn set_http_cache_enabled(enabled: bool) {
    let previous = HTTP_CACHE_ENABLED.swap(enabled, Ordering::SeqCst);
    if previous != enabled {
        HTTP_CACHE_EPOCH.fetch_add(1, Ordering::SeqCst);
        RESPONSE_CACHE.clear();
    }
}

pub(crate) fn enabled() -> bool {
    HTTP_CACHE_ENABLED.load(Ordering::SeqCst)
}

#[cfg(test)]
pub(crate) fn contains_key(key: &[u8]) -> bool {
    RESPONSE_CACHE
        .inner
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .entries
        .peek(key)
        .is_some()
}

fn current_epoch() -> u64 {
    HTTP_CACHE_EPOCH.load(Ordering::SeqCst)
}

/// 单用户客户端缓存策略：`private` 可缓存、忽略 `s-maxage`，不使用启发式新鲜度。
fn cache_options() -> CacheOptions {
    CacheOptions {
        shared: false,
        cache_heuristic: 0.0,
        immutable_min_time_to_live: Duration::ZERO,
        ignore_cargo_cult: false,
    }
}

/// 根据实际请求与响应状态 / 响应头构造缓存策略。
fn build_policy(
    request: &http::request::Parts,
    response: &Fetched,
    now: SystemTime,
) -> CachePolicy {
    let mut http_response = http::Response::new(());
    *http_response.status_mut() = response.status;
    *http_response.headers_mut() = response.headers.clone();
    CachePolicy::new_options(request, &http_response, now, cache_options())
}

fn request_parts(
    url: &str,
    request: &RequestOptions,
    user_agent: &str,
) -> Option<http::request::Parts> {
    let uri = url.parse::<http::Uri>().ok()?;
    let mut http_request = http::Request::builder()
        .method(request.method.clone())
        .uri(uri)
        .body(())
        .ok()?;
    *http_request.headers_mut() = request_headers(request, user_agent);
    Some(http_request.into_parts().0)
}

/// 实际请求会带上的头：调用方头的副本，没有 `User-Agent` 时补上客户端默认 UA。
fn request_headers(request: &RequestOptions, user_agent: &str) -> HeaderMap {
    let mut headers = request.headers.clone();
    if !headers.contains_key(USER_AGENT)
        && let Ok(value) = HeaderValue::from_str(user_agent)
    {
        headers.insert(USER_AGENT, value);
    }
    headers
}

/// 用缓存策略生成的验证请求头替换实际请求头；去掉为参与策略临时补入的默认 UA。
fn conditional_request(request: &RequestOptions, mut headers: HeaderMap) -> RequestOptions {
    if !request.headers.contains_key(USER_AGENT) {
        headers.remove(USER_AGENT);
    }
    let mut conditional = request.clone();
    conditional.headers = headers;
    conditional
}

fn http_response(response: &Fetched) -> http::Response<()> {
    let mut parts = http::Response::new(());
    *parts.status_mut() = response.status;
    *parts.headers_mut() = response.headers.clone();
    parts
}

fn conditional_headers(headers: &HeaderMap) -> Option<HeaderMap> {
    (headers.contains_key(IF_NONE_MATCH) || headers.contains_key(IF_MODIFIED_SINCE))
        .then(|| headers.clone())
}

fn request_uses_cache_directives(headers: &HeaderMap) -> bool {
    headers.contains_key(CACHE_CONTROL)
        || headers.contains_key(PRAGMA)
        || headers.contains_key(IF_NONE_MATCH)
        || headers.contains_key(IF_MODIFIED_SINCE)
}

/// 响应是否没有任何新鲜度信息；这类响应按本地 5 分钟缺省缓存。
fn has_local_fallback(headers: &HeaderMap) -> bool {
    if headers.contains_key(CACHE_CONTROL) || headers.contains_key(EXPIRES) || vary_is_star(headers)
    {
        return false;
    }
    !headers
        .get(PRAGMA)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.to_ascii_lowercase().contains("no-cache"))
}

fn vary_is_star(headers: &HeaderMap) -> bool {
    headers.get_all(VARY).iter().any(|value| {
        value
            .to_str()
            .ok()
            .is_some_and(|value| value.split(',').any(|part| part.trim() == "*"))
    })
}

fn restore_cache_control(headers: &mut HeaderMap, original: &HeaderMap) {
    headers.remove(CACHE_CONTROL);
    for value in original.get_all(CACHE_CONTROL) {
        headers.append(CACHE_CONTROL, value.clone());
    }
}

/// 一条缓存响应及其策略。
struct ResponseEntry {
    policy: CachePolicy,
    response: Arc<Fetched>,
    inserted: Instant,
    fallback_until: Option<Instant>,
    bytes: usize,
}

impl ResponseEntry {
    fn new(policy: CachePolicy, response: Arc<Fetched>, now: Instant) -> Self {
        let fallback_until = (policy.is_storable() && has_local_fallback(&response.headers))
            .then(|| now + LOCAL_FRESHNESS);
        Self {
            policy,
            response,
            inserted: now,
            fallback_until,
            bytes: 0,
        }
    }
}

enum EntryLookup {
    Fresh(Arc<Fetched>),
    Stale {
        policy: Box<CachePolicy>,
        response: Arc<Fetched>,
        conditional: Option<HeaderMap>,
    },
    Mismatch,
}

enum Lookup {
    Fresh(Arc<Fetched>),
    Stale {
        policy: Box<CachePolicy>,
        response: Arc<Fetched>,
        conditional: Option<HeaderMap>,
    },
    Miss,
}

struct ResponseCache {
    inner: Mutex<ResponseCacheInner>,
    inflight: Mutex<HashMap<Vec<u8>, Weak<LoadGate>>>,
}

struct ResponseCacheInner {
    entries: LruCache<Vec<u8>, ResponseEntry>,
    total_bytes: usize,
    max_bytes: usize,
}

impl ResponseCache {
    fn new() -> Self {
        Self::with_limits(RESPONSE_CAPACITY, RESPONSE_MAX_BYTES)
    }

    fn with_limits(capacity: usize, max_bytes: usize) -> Self {
        Self {
            inner: Mutex::new(ResponseCacheInner {
                entries: LruCache::new(
                    NonZeroUsize::new(capacity.max(1)).expect("响应缓存容量至少为 1"),
                ),
                total_bytes: 0,
                max_bytes,
            }),
            inflight: Mutex::new(HashMap::new()),
        }
    }

    fn lookup(&self, key: &[u8], request: &http::request::Parts) -> Lookup {
        if !enabled() {
            return Lookup::Miss;
        }
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let now = Instant::now();
        let result = match inner.entries.get(key) {
            Some(entry) => evaluate_entry(entry, request, now, SystemTime::now()),
            None => return Lookup::Miss,
        };
        match result {
            EntryLookup::Fresh(response) => Lookup::Fresh(response),
            EntryLookup::Stale {
                policy,
                response,
                conditional,
            } => Lookup::Stale {
                policy,
                response,
                conditional,
            },
            EntryLookup::Mismatch => {
                inner.remove(key);
                Lookup::Miss
            }
        }
    }

    fn insert_entry_if(&self, epoch: u64, key: Vec<u8>, mut entry: ResponseEntry, bytes: usize) {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !enabled() || current_epoch() != epoch {
            return;
        }
        entry.bytes = bytes;
        inner.total_bytes = inner.total_bytes.saturating_add(bytes);
        if let Some((_, old)) = inner.entries.push(key, entry) {
            inner.total_bytes = inner.total_bytes.saturating_sub(old.bytes);
        }
        while inner.total_bytes > inner.max_bytes {
            let Some((_, old)) = inner.entries.pop_lru() else {
                break;
            };
            inner.total_bytes = inner.total_bytes.saturating_sub(old.bytes);
        }
    }

    fn remove_if(&self, epoch: u64, key: &[u8]) {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !enabled() || current_epoch() != epoch {
            return;
        }
        inner.remove(key);
    }

    fn clear(&self) {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        inner.entries.clear();
        inner.total_bytes = 0;
        drop(inner);
        self.inflight
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clear();
    }

    fn release_gate(&self, key: &[u8], gate: &Arc<LoadGate>) {
        let mut gates = self
            .inflight
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let weak = Arc::downgrade(gate);
        if gates.get(key).is_some_and(|current| current.ptr_eq(&weak)) {
            gates.remove(key);
        }
    }

    fn load_gate(&self, key: &[u8]) -> Arc<LoadGate> {
        let mut gates = self
            .inflight
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if gates.len() >= MAX_INFLIGHT_GATES {
            gates.retain(|_, gate| gate.strong_count() > 0);
        }
        if let Some(gate) = gates.get(key).and_then(Weak::upgrade) {
            return gate;
        }
        let gate = Arc::new(tokio::sync::Mutex::new(None));
        gates.insert(key.to_vec(), Arc::downgrade(&gate));
        gate
    }
}

impl ResponseCacheInner {
    fn remove(&mut self, key: &[u8]) {
        if let Some(entry) = self.entries.pop(key) {
            self.total_bytes = self.total_bytes.saturating_sub(entry.bytes);
        }
    }
}

fn evaluate_entry(
    entry: &ResponseEntry,
    request: &http::request::Parts,
    now_instant: Instant,
    now_system: SystemTime,
) -> EntryLookup {
    let fallback_allowed = entry
        .fallback_until
        .is_some_and(|until| until > now_instant)
        && !request_uses_cache_directives(&request.headers);
    match entry.policy.before_request(request, now_system) {
        BeforeRequest::Fresh(_) => {
            if entry.inserted.elapsed() < LOCAL_FRESHNESS {
                // 新鲜度已由策略判定；直接共享缓存响应，避免每次命中复制正文。
                return EntryLookup::Fresh(Arc::clone(&entry.response));
            }
            force_stale(entry, request, now_system)
        }
        BeforeRequest::Stale {
            request: stale,
            matches,
        } => {
            if !matches {
                return EntryLookup::Mismatch;
            }
            if fallback_allowed {
                return EntryLookup::Fresh(Arc::clone(&entry.response));
            }
            EntryLookup::Stale {
                policy: Box::new(entry.policy.clone()),
                response: Arc::clone(&entry.response),
                conditional: conditional_headers(&stale.headers),
            }
        }
    }
}

/// 服务端新鲜度还没过期，但已超过本地 5 分钟上限：强制生成带验证头的陈旧请求。
fn force_stale(
    entry: &ResponseEntry,
    incoming: &http::request::Parts,
    now_system: SystemTime,
) -> EntryLookup {
    let mut forced = incoming.clone();
    forced
        .headers
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    match entry.policy.before_request(&forced, now_system) {
        BeforeRequest::Stale {
            mut request,
            matches: true,
        } => {
            restore_cache_control(&mut request.headers, &incoming.headers);
            let conditional = conditional_headers(&request.headers);
            EntryLookup::Stale {
                policy: Box::new(entry.policy.clone()),
                response: Arc::clone(&entry.response),
                conditional,
            }
        }
        _ => EntryLookup::Mismatch,
    }
}

/// 计算缓存响应占用的内存：键、响应文本与响应头。
fn response_bytes(key: &[u8], response: &Fetched) -> usize {
    key.len()
        + response.text.len()
        + response
            .headers
            .iter()
            .map(|(name, value)| name.as_str().len() + value.as_bytes().len())
            .sum::<usize>()
}

/// 缓存取数入口：命中直接返回，过期时带验证头重验证并合并 304，同一键的并发请求只加载一次。
pub(crate) async fn fetch_with_cache(
    fetcher: &Fetcher,
    key: Vec<u8>,
    url: &str,
    candidates: &[String],
    request: &RequestOptions,
) -> Result<Arc<Fetched>> {
    let user_agent = &fetcher.options().user_agent;
    if !enabled() {
        return fetcher.fetch_with(candidates, request).await.map(Arc::new);
    }
    let Some(request_parts) = request_parts(url, request, user_agent) else {
        return fetcher.fetch_with(candidates, request).await.map(Arc::new);
    };
    if let Lookup::Fresh(cached) = RESPONSE_CACHE.lookup(&key, &request_parts) {
        return Ok(cached);
    }
    let epoch = current_epoch();
    let gate = RESPONSE_CACHE.load_gate(&key);
    let mut outcome = gate.lock().await;
    if let Lookup::Fresh(cached) = RESPONSE_CACHE.lookup(&key, &request_parts) {
        return Ok(cached);
    }
    if let Some(done) = outcome.as_ref() {
        return match done {
            Ok(response) => Ok(Arc::clone(response)),
            Err(message) => Err(anyhow!("{message}")),
        };
    }
    let loaded =
        load_through_cache(fetcher, &key, &request_parts, candidates, request, epoch).await;
    let stored = match &loaded {
        Ok(response) => Ok(Arc::clone(response)),
        Err(err) => Err(format!("{err:#}")),
    };
    *outcome = Some(stored);
    RESPONSE_CACHE.release_gate(&key, &gate);
    drop(outcome);
    loaded
}

async fn load_through_cache(
    fetcher: &Fetcher,
    key: &[u8],
    request_parts: &http::request::Parts,
    candidates: &[String],
    request: &RequestOptions,
    epoch: u64,
) -> Result<Arc<Fetched>> {
    match RESPONSE_CACHE.lookup(key, request_parts) {
        Lookup::Fresh(cached) => Ok(cached),
        Lookup::Miss => {
            let fetched = Arc::new(fetcher.fetch_with(candidates, request).await?);
            store_network_response(key, request_parts, Arc::clone(&fetched), epoch);
            Ok(fetched)
        }
        Lookup::Stale {
            policy,
            response,
            conditional,
        } => {
            let revalidating = conditional.is_some();
            let actual = match conditional {
                Some(headers) => conditional_request(request, headers),
                None => request.clone(),
            };
            let fetched = fetcher.fetch_with(candidates, &actual).await?;
            if revalidating && fetched.status == StatusCode::NOT_MODIFIED {
                let now_system = SystemTime::now();
                match policy.after_response(request_parts, &http_response(&fetched), now_system) {
                    AfterResponse::NotModified(new_policy, parts) => {
                        let updated = Arc::new(Fetched {
                            status: parts.status,
                            headers: parts.headers,
                            text: response.text.clone(),
                        });
                        store_entry_with_policy(
                            key,
                            new_policy,
                            Arc::clone(&updated),
                            Instant::now(),
                            epoch,
                        );
                        Ok(updated)
                    }
                    AfterResponse::Modified(_, _) => {
                        RESPONSE_CACHE.remove_if(epoch, key);
                        let fresh = Arc::new(fetcher.fetch_with(candidates, request).await?);
                        store_network_response(key, request_parts, Arc::clone(&fresh), epoch);
                        Ok(fresh)
                    }
                }
            } else {
                let fetched = Arc::new(fetched);
                store_network_response(key, request_parts, Arc::clone(&fetched), epoch);
                Ok(fetched)
            }
        }
    }
}

fn store_network_response(
    key: &[u8],
    request_parts: &http::request::Parts,
    response: Arc<Fetched>,
    epoch: u64,
) {
    let policy = build_policy(request_parts, &response, SystemTime::now());
    if !policy.is_storable() {
        RESPONSE_CACHE.remove_if(epoch, key);
        return;
    }
    let bytes = response_bytes(key, &response);
    let entry = ResponseEntry::new(policy, response, Instant::now());
    RESPONSE_CACHE.insert_entry_if(epoch, key.to_vec(), entry, bytes);
}

fn store_entry_with_policy(
    key: &[u8],
    policy: CachePolicy,
    response: Arc<Fetched>,
    now: Instant,
    epoch: u64,
) {
    if !policy.is_storable() {
        RESPONSE_CACHE.remove_if(epoch, key);
        return;
    }
    let bytes = response_bytes(key, &response);
    let entry = ResponseEntry::new(policy, response, now);
    RESPONSE_CACHE.insert_entry_if(epoch, key.to_vec(), entry, bytes);
}

/// `remember_json` 写入的本地合成响应：没有服务端缓存头，按本地 5 分钟缺省缓存。
pub(crate) fn remember_response(
    key: Vec<u8>,
    url: &str,
    request: &RequestOptions,
    user_agent: &str,
    response: Fetched,
) {
    let Some(request_parts) = request_parts(url, request, user_agent) else {
        return;
    };
    let epoch = current_epoch();
    let response = Arc::new(response);
    let policy = build_policy(&request_parts, &response, SystemTime::now());
    if !policy.is_storable() {
        return;
    }
    let bytes = response_bytes(&key, &response);
    let entry = ResponseEntry::new(policy, response, Instant::now());
    RESPONSE_CACHE.insert_entry_if(epoch, key, entry, bytes);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request_parts_for(url: &str, request: &RequestOptions) -> http::request::Parts {
        request_parts(url, request, "test-agent").expect("测试 URL 应能解析")
    }

    fn entry_for(
        url: &str,
        request: &RequestOptions,
        response: Fetched,
        inserted: Instant,
    ) -> (ResponseEntry, usize) {
        let parts = request_parts_for(url, request);
        let response = Arc::new(response);
        let policy = build_policy(&parts, &response, SystemTime::now());
        let bytes = response_bytes(b"k", &response);
        let mut entry = ResponseEntry::new(policy, response, inserted);
        entry.bytes = bytes;
        (entry, bytes)
    }

    fn insert_local(
        cache: &ResponseCache,
        key: &str,
        entry: ResponseEntry,
        bytes: usize,
        epoch: u64,
    ) {
        cache.insert_entry_if(epoch, key.as_bytes().to_vec(), entry, bytes);
    }

    fn text_response(headers: &[(&'static str, &'static str)], body: &str) -> Fetched {
        let mut map = HeaderMap::new();
        for (name, value) in headers {
            map.insert(*name, HeaderValue::from_static(value));
        }
        Fetched {
            status: StatusCode::OK,
            headers: map,
            text: body.to_string(),
        }
    }

    fn lookup_fresh(cache: &ResponseCache, key: &str, request: &http::request::Parts) -> bool {
        matches!(cache.lookup(key.as_bytes(), request), Lookup::Fresh(_))
    }

    #[test]
    fn cache_evicts_lru_and_respects_byte_budget() {
        let epoch = current_epoch();
        let cache = ResponseCache::with_limits(2, usize::MAX);
        let request = RequestOptions::default();
        let parts = request_parts_for("http://example.test/a", &request);
        for key in ["a", "b"] {
            let (entry, bytes) = entry_for(
                "http://example.test/a",
                &request,
                text_response(&[], key),
                Instant::now(),
            );
            insert_local(&cache, key, entry, bytes, epoch);
        }
        assert!(lookup_fresh(&cache, "a", &parts));
        let (entry, bytes) = entry_for(
            "http://example.test/a",
            &request,
            text_response(&[], "c"),
            Instant::now(),
        );
        insert_local(&cache, "c", entry, bytes, epoch);
        assert!(lookup_fresh(&cache, "a", &parts));
        assert!(!lookup_fresh(&cache, "b", &parts));
        assert!(lookup_fresh(&cache, "c", &parts));

        // 键长 1 + 文本长 10 = 11 字节，超过 10 字节预算时新条目自己也会被淘汰。
        let bounded = ResponseCache::with_limits(8, 10);
        let (entry, bytes) = entry_for(
            "http://example.test/a",
            &request,
            text_response(&[], "0123456789"),
            Instant::now(),
        );
        insert_local(&bounded, "a", entry, bytes, epoch);
        assert!(!lookup_fresh(&bounded, "a", &parts));
        assert_eq!(bounded.inner.lock().unwrap().total_bytes, 0);
    }

    #[test]
    fn server_max_age_is_capped_by_local_freshness_limit() {
        let epoch = current_epoch();
        let cache = ResponseCache::with_limits(8, usize::MAX);
        let url = "http://example.test/capped";
        let request = RequestOptions::default();
        let parts = request_parts_for(url, &request);
        let response = text_response(
            &[("cache-control", "max-age=3600"), ("etag", "\"v1\"")],
            "old",
        );
        let inserted = Instant::now() - LOCAL_FRESHNESS - Duration::from_secs(1);
        let (entry, bytes) = entry_for(url, &request, response, inserted);
        insert_local(&cache, "k", entry, bytes, epoch);

        match cache.lookup(b"k", &parts) {
            Lookup::Stale {
                conditional: Some(headers),
                ..
            } => {
                assert_eq!(headers.get(IF_NONE_MATCH).unwrap(), "\"v1\"");
            }
            _ => panic!("超过本地新鲜度上限后应进入带验证头的重验证"),
        }
    }

    #[test]
    fn local_fallback_expires_and_honours_request_directives() {
        let epoch = current_epoch();
        let cache = ResponseCache::with_limits(8, usize::MAX);
        let url = "http://example.test/fallback";
        let request = RequestOptions::default();
        let parts = request_parts_for(url, &request);
        let (entry, bytes) = entry_for(url, &request, text_response(&[], "body"), Instant::now());
        insert_local(&cache, "fresh", entry, bytes, epoch);
        assert!(lookup_fresh(&cache, "fresh", &parts));

        let mut no_cache = request.clone();
        no_cache
            .headers
            .insert(CACHE_CONTROL, HeaderValue::from_static("no-cache"));
        let no_cache_parts = request_parts_for(url, &no_cache);
        assert!(!lookup_fresh(&cache, "fresh", &no_cache_parts));

        let (entry, bytes) = entry_for(
            url,
            &request,
            text_response(&[], "body"),
            Instant::now() - LOCAL_FRESHNESS - Duration::from_secs(1),
        );
        insert_local(&cache, "expired", entry, bytes, epoch);
        assert!(!lookup_fresh(&cache, "expired", &parts));
    }

    #[test]
    fn mismatch_removes_stale_entry() {
        let epoch = current_epoch();
        let cache = ResponseCache::with_limits(8, usize::MAX);
        let url = "http://example.test/vary";
        let request = RequestOptions::default();
        let response = text_response(&[("vary", "*")], "body");
        let (entry, bytes) = entry_for(url, &request, response, Instant::now());
        insert_local(&cache, "k", entry, bytes, epoch);
        let parts = request_parts_for(url, &request);
        assert!(matches!(cache.lookup(b"k", &parts), Lookup::Miss));
        assert!(cache.inner.lock().unwrap().entries.is_empty());
    }
}
