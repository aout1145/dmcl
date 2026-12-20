//! 镜像集、策略与取数的组合。
//!
//! [`Source`] 把调用方构造好的 [`MirrorSet`] 与 [`FetchOptions`] 绑在一起，保证每次取数
//! 都用同一套根表、镜像顺序与策略。它自己仍然不认识任何具体平台。

use std::sync::Arc;

use anyhow::Result;
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::cache;
use crate::fetch::{FetchOptions, Fetched, Fetcher, RequestOptions};
use crate::mirror::{MirrorPolicy, MirrorSet};

/// 向缓存键追加一个带长度前缀的字段，确保字段边界与原始字节不会拼接出相同的键。
fn push_field(key: &mut Vec<u8>, field: &[u8]) {
    key.extend_from_slice(&field.len().to_be_bytes());
    key.extend_from_slice(field);
}

/// 按实际请求的方法、URL、请求头与请求体生成缓存键。
fn request_key(url: &str, request: &RequestOptions) -> Vec<u8> {
    let mut key = Vec::new();
    push_field(&mut key, request.method.as_str().as_bytes());
    push_field(&mut key, url.as_bytes());
    let mut headers: Vec<_> = request
        .headers
        .iter()
        .map(|(name, value)| (name.as_str(), value.as_bytes()))
        .collect();
    headers.sort_unstable();
    key.extend_from_slice(&headers.len().to_be_bytes());
    for (name, value) in headers {
        push_field(&mut key, name.as_bytes());
        push_field(&mut key, value);
    }
    match &request.body {
        Some(body) => {
            key.push(1);
            push_field(&mut key, body);
        }
        None => key.push(0),
    }
    key
}

/// 一组镜像 + 取数客户端。
#[derive(Debug, Clone)]
pub struct Source {
    fetcher: Fetcher,
    mirror_set: MirrorSet,
    policy: MirrorPolicy,
}

impl Source {
    pub fn new(fetch: FetchOptions, mirror_set: MirrorSet, policy: MirrorPolicy) -> Self {
        Self {
            fetcher: Fetcher::new(fetch),
            mirror_set,
            policy,
        }
    }

    /// 单次请求失败后最多重试几次（不含第一次尝试）。
    pub fn with_max_retries(self, retries: u32) -> Self {
        self.update_options(|options| options.max_retries = retries)
    }

    /// 设置指数退避：第 1 次重试等 `base`，之后翻倍，最长不超过 `max`。
    ///
    /// 服务器返回 `Retry-After` 时以响应头为准，不使用这里的退避。
    pub fn with_retry_delay(self, base: std::time::Duration, max: std::time::Duration) -> Self {
        self.update_options(|options| {
            options.retry_base_delay = base;
            options.retry_max_delay = max;
        })
    }

    pub fn client(&self) -> &reqwest::Client {
        self.fetcher.client()
    }

    /// 按镜像策略展开成候选链接（保序去重）。
    pub fn candidates(&self, url: impl AsRef<str>) -> Vec<String> {
        self.mirror_set.candidates(self.policy, url.as_ref())
    }

    /// 按候选顺序发一次请求，带回状态、响应头与正文；成功的 GET / HEAD 响应进入进程内缓存。
    pub async fn fetch(&self, url: &str, request: &RequestOptions) -> Result<Fetched> {
        Ok((*self.fetch_shared(url, request).await?).clone())
    }

    /// 同 [`Self::fetch`]，但直接返回缓存中的共享响应，避免克隆正文。
    ///
    /// 请求绕过缓存、不是 GET / HEAD 或进程级 HTTP 缓存已关闭时，直接按候选顺序请求网络，不读写缓存。
    pub async fn fetch_shared(&self, url: &str, request: &RequestOptions) -> Result<Arc<Fetched>> {
        let candidates = self.candidates(url);
        if !request.cacheable() || !cache::enabled() {
            return self
                .fetcher
                .fetch_with(&candidates, request)
                .await
                .map(Arc::new);
        }
        let key = self.cache_key(url, request);
        cache::fetch_with_cache(&self.fetcher, key, url, &candidates, request).await
    }

    /// 按候选顺序取一份 JSON（默认 GET，允许缓存）。
    pub async fn fetch_json<T: DeserializeOwned>(&self, url: &str) -> Result<T> {
        self.fetch_json_with(url, &RequestOptions::default()).await
    }

    /// 按候选顺序取一份 JSON；请求方法、请求头等请求参数也参与缓存键。
    pub async fn fetch_json_with<T: DeserializeOwned>(
        &self,
        url: &str,
        request: &RequestOptions,
    ) -> Result<T> {
        self.fetch_shared(url, request).await?.json()
    }

    /// 把已经拿到的 JSON 数据写回响应缓存，供紧随其后的 GET 请求复用。
    ///
    /// 非 GET 请求、绕过缓存的请求或缓存已关闭时不写回，保持本次请求不接触缓存。
    pub fn remember_json<T: Serialize>(
        &self,
        url: &str,
        request: &RequestOptions,
        value: &T,
    ) -> Result<()> {
        if !request.rememberable() || !cache::enabled() {
            return Ok(());
        }
        let text = serde_json::to_string(value)?;
        let fetched = Fetched {
            status: reqwest::StatusCode::OK,
            headers: Default::default(),
            text,
        };
        cache::remember_response(
            self.cache_key(url, request),
            url,
            request,
            &self.fetcher.options().user_agent,
            fetched,
        );
        Ok(())
    }

    /// 响应缓存键：除请求内容外还包含当前源的 User-Agent 与候选地址，切换镜像、
    /// UA 或源配置后不复用旧响应。
    fn cache_key(&self, url: &str, request: &RequestOptions) -> Vec<u8> {
        let mut key = request_key(url, request);
        push_field(&mut key, self.fetcher.options().user_agent.as_bytes());
        let candidates = self.candidates(url);
        key.extend_from_slice(&candidates.len().to_be_bytes());
        for candidate in candidates {
            push_field(&mut key, candidate.as_bytes());
        }
        key
    }

    fn update_options(self, update: impl FnOnce(&mut FetchOptions)) -> Self {
        let mut options = self.fetcher.options().clone();
        update(&mut options);
        Self {
            fetcher: Fetcher::new(options),
            mirror_set: self.mirror_set,
            policy: self.policy,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mirror::UrlGroup;

    fn request_with_body(body: Vec<u8>) -> RequestOptions {
        RequestOptions {
            method: reqwest::Method::POST,
            body: Some(body),
            ..RequestOptions::default()
        }
    }

    fn request_with_raw_header(name: &'static str, value: &[u8]) -> RequestOptions {
        let mut request = RequestOptions::default();
        request.headers.insert(
            reqwest::header::HeaderName::from_static(name),
            reqwest::header::HeaderValue::from_bytes(value).unwrap(),
        );
        request
    }

    #[test]
    fn request_key_covers_method_headers_and_body() {
        let plain = RequestOptions::default();
        assert_ne!(
            request_key("https://example.test/api", &plain),
            request_key("https://example.test/other", &plain)
        );

        let first = RequestOptions::default()
            .with_header("x-api-key", "one")
            .unwrap();
        let second = RequestOptions::default()
            .with_header("x-api-key", "two")
            .unwrap();
        assert_ne!(request_key("u", &first), request_key("u", &plain));
        assert_ne!(request_key("u", &first), request_key("u", &second));

        let ordered_a = RequestOptions::default()
            .with_header("x-a", "1")
            .unwrap()
            .with_header("x-b", "2")
            .unwrap();
        let ordered_b = RequestOptions::default()
            .with_header("x-b", "2")
            .unwrap()
            .with_header("x-a", "1")
            .unwrap();
        assert_eq!(request_key("u", &ordered_a), request_key("u", &ordered_b));

        let body_a = RequestOptions::post_json(&serde_json::json!({ "ids": ["a"] })).unwrap();
        let body_b = RequestOptions::post_json(&serde_json::json!({ "ids": ["b"] })).unwrap();
        assert_ne!(request_key("u", &body_a), request_key("u", &body_b));
        assert_ne!(request_key("u", &body_a), request_key("u", &plain));
        assert_ne!(
            request_key("u", &RequestOptions::head()),
            request_key("u", &plain)
        );

        // 重复请求头按多重集合区分，值不同不能共用一个键。
        let mut duplicate = RequestOptions::default();
        duplicate.headers.append(
            reqwest::header::HeaderName::from_static("x-a"),
            reqwest::header::HeaderValue::from_static("1"),
        );
        duplicate.headers.append(
            reqwest::header::HeaderName::from_static("x-a"),
            reqwest::header::HeaderValue::from_static("2"),
        );
        let once = RequestOptions::default().with_header("x-a", "1").unwrap();
        assert_ne!(request_key("u", &duplicate), request_key("u", &once));
    }

    #[test]
    fn request_key_keeps_raw_bytes_distinct() {
        assert_ne!(
            request_key("u", &request_with_raw_header("x-bin", b"\xff")),
            request_key("u", &request_with_raw_header("x-bin", b"\xfe"))
        );
        assert_ne!(
            request_key("u", &request_with_raw_header("x-bin", b"\xff")),
            request_key(
                "u",
                &request_with_raw_header("x-bin", "\u{fffd}".as_bytes())
            )
        );
        assert_ne!(
            request_key("u", &request_with_body(vec![0xff])),
            request_key("u", &request_with_body(vec![0xfe]))
        );
        assert_ne!(
            request_key("u", &request_with_body(vec![0xff])),
            request_key("u", &request_with_body("\u{fffd}".as_bytes().to_vec()))
        );
    }

    #[tokio::test]
    async fn without_cache_bypasses_cache_read_and_write() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let mut served = 0;
            while let Ok((mut socket, _)) = listener.accept().await {
                let mut buffer = [0u8; 1024];
                let _ = socket.read(&mut buffer).await;
                served += 1;
                let body = format!(r#"{{"n":{served}}}"#);
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(response.as_bytes()).await;
                if served == 2 {
                    break;
                }
            }
        });

        let source = Source::new(
            FetchOptions::default(),
            MirrorSet::new(Vec::new()),
            MirrorPolicy::OfficialFirst,
        );
        let url = format!("http://{addr}/cached");
        let first: serde_json::Value = source.fetch_json(&url).await.unwrap();
        assert_eq!(first["n"], 1);
        let cached: serde_json::Value = source.fetch_json(&url).await.unwrap();
        assert_eq!(cached["n"], 1);

        let fresh: serde_json::Value = source
            .fetch_json_with(&url, &RequestOptions::default().without_cache())
            .await
            .unwrap();
        assert_eq!(fresh["n"], 2);

        // 绕过缓存的响应不写回；下一次普通请求仍命中原来的缓存，不再访问服务器。
        let cached_again: serde_json::Value = source.fetch_json(&url).await.unwrap();
        assert_eq!(cached_again["n"], 1);
        server.await.unwrap();
    }

    #[tokio::test]
    async fn remember_json_feeds_following_get() {
        let source = Source::new(
            FetchOptions::default(),
            MirrorSet::new(Vec::new()),
            MirrorPolicy::OfficialFirst,
        );
        let url = "http://127.0.0.1:9/remembered";
        source
            .remember_json(
                url,
                &RequestOptions::default(),
                &serde_json::json!({ "n": 9 }),
            )
            .unwrap();
        let cached: serde_json::Value = source.fetch_json(url).await.unwrap();
        assert_eq!(cached["n"], 9);
    }

    #[test]
    fn remember_json_only_writes_plain_get() {
        let source = Source::new(
            FetchOptions::default(),
            MirrorSet::new(Vec::new()),
            MirrorPolicy::OfficialFirst,
        );
        let url = "http://127.0.0.1:9/remember-rules";
        let payload = serde_json::json!({ "n": 7 });

        let head = RequestOptions::head();
        source.remember_json(url, &head, &payload).unwrap();
        assert!(!crate::cache::contains_key(&source.cache_key(url, &head)));

        let post = RequestOptions::post_json(&serde_json::json!({ "q": 1 })).unwrap();
        source.remember_json(url, &post, &payload).unwrap();
        assert!(!crate::cache::contains_key(&source.cache_key(url, &post)));

        let bypass = RequestOptions::default().without_cache();
        source.remember_json(url, &bypass, &payload).unwrap();
        assert!(!crate::cache::contains_key(&source.cache_key(url, &bypass)));

        let get = RequestOptions::default();
        source.remember_json(url, &get, &payload).unwrap();
        assert!(crate::cache::contains_key(&source.cache_key(url, &get)));
    }

    #[tokio::test]
    async fn bypassed_remember_json_does_not_replace_existing_entry() {
        let source = Source::new(
            FetchOptions::default(),
            MirrorSet::new(Vec::new()),
            MirrorPolicy::OfficialFirst,
        );
        let url = "http://127.0.0.1:9/remember-existing";
        let get = RequestOptions::default();
        source
            .remember_json(url, &get, &serde_json::json!({ "n": 1 }))
            .unwrap();
        source
            .remember_json(
                url,
                &get.clone().without_cache(),
                &serde_json::json!({ "n": 2 }),
            )
            .unwrap();
        let cached: serde_json::Value = source.fetch_json(url).await.unwrap();
        assert_eq!(cached["n"], 1);
    }

    #[tokio::test]
    async fn post_requests_never_use_cache() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let mut served = 0;
            while let Ok((mut socket, _)) = listener.accept().await {
                let mut buffer = [0u8; 1024];
                let _ = socket.read(&mut buffer).await;
                served += 1;
                let body = format!(r#"{{"n":{served}}}"#);
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(response.as_bytes()).await;
                if served == 2 {
                    break;
                }
            }
        });

        let source = Source::new(
            FetchOptions::default(),
            MirrorSet::new(Vec::new()),
            MirrorPolicy::OfficialFirst,
        );
        let url = format!("http://{addr}/post");
        let request = RequestOptions::post_json(&serde_json::json!({ "q": 1 })).unwrap();
        let first: serde_json::Value = source.fetch_json_with(&url, &request).await.unwrap();
        assert_eq!(first["n"], 1);
        let second: serde_json::Value = source.fetch_json_with(&url, &request).await.unwrap();
        assert_eq!(second["n"], 2);
        server.await.unwrap();
    }

    #[test]
    fn cache_key_covers_source_candidates() {
        let url = "https://api.example.test/v2/project";
        let request = RequestOptions::default();
        let official = Source::new(
            FetchOptions::default(),
            MirrorSet::new(Vec::new()),
            MirrorPolicy::OfficialFirst,
        );
        let mirrored_set = || {
            MirrorSet::new(vec![UrlGroup::new(
                ["https://api.example.test"].map(String::from),
                ["https://mirror.example.test"].map(String::from),
            )])
        };
        let mirrored = Source::new(
            FetchOptions::default(),
            mirrored_set(),
            MirrorPolicy::OfficialFirst,
        );
        assert_ne!(
            official.cache_key(url, &request),
            mirrored.cache_key(url, &request)
        );
        let mirror_first = Source::new(
            FetchOptions::default(),
            mirrored_set(),
            MirrorPolicy::MirrorFirst,
        );
        assert_ne!(
            mirrored.cache_key(url, &request),
            mirror_first.cache_key(url, &request)
        );
    }

    #[test]
    fn cache_key_covers_user_agent() {
        let url = "https://api.example.test/v2/project";
        let request = RequestOptions::default();
        let official = Source::new(
            FetchOptions::default(),
            MirrorSet::new(Vec::new()),
            MirrorPolicy::OfficialFirst,
        );
        let other_agent = Source::new(
            FetchOptions {
                user_agent: "other-agent/1.0".to_string(),
                ..FetchOptions::default()
            },
            MirrorSet::new(Vec::new()),
            MirrorPolicy::OfficialFirst,
        );
        assert_ne!(
            official.cache_key(url, &request),
            other_agent.cache_key(url, &request)
        );
    }

    #[test]
    fn cache_key_does_not_confuse_body_with_candidate_lines() {
        let url = "https://official.example/api";
        let official_url = "https://official.example/api";
        let mirror_url = "https://mirror.example/api";
        let two_candidates = Source::new(
            FetchOptions::default(),
            MirrorSet::new(vec![UrlGroup::new(
                ["https://official.example"].map(String::from),
                ["https://mirror.example"].map(String::from),
            )]),
            MirrorPolicy::OfficialFirst,
        );
        let one_mirror_candidate = Source::new(
            FetchOptions::default(),
            MirrorSet::new(vec![UrlGroup::new(
                ["https://mirror.example", "https://official.example"].map(String::from),
                Vec::new(),
            )]),
            MirrorPolicy::OfficialFirst,
        );
        assert_eq!(
            two_candidates.candidates(url),
            vec![official_url.to_string(), mirror_url.to_string()]
        );
        assert_eq!(
            one_mirror_candidate.candidates(url),
            vec![mirror_url.to_string()]
        );

        let two_candidates_body = request_with_body(b"p".to_vec());
        let spoofed_body = request_with_body(format!("p\nsource {official_url}").into_bytes());
        assert_ne!(
            two_candidates.cache_key(url, &two_candidates_body),
            one_mirror_candidate.cache_key(url, &spoofed_body)
        );
    }
}
