//! 进程内缓存：在线 API 响应按请求参数缓存，本地文件哈希按路径缓存。
//!
//! API 缓存有容量上限与 TTL，避免上游内容更新后长期使用旧结果；文件哈希缓存以
//! 「路径 + 大小 + 修改时间」校验，并在文件监听收到变化后按路径主动失效。

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant, SystemTime};

use anyhow::{Result, anyhow};
use dmcl_mirror::Fetched;

/// API 结果默认保留时间：在线元数据可能变化，不能永久缓存。
const DEFAULT_API_TTL: Duration = Duration::from_secs(5 * 60);
/// API 缓存默认最多保存的请求结果条目数。
const DEFAULT_API_CAPACITY: usize = 512;
/// 并发请求合并最多保留的门闩条目数。
const MAX_INFLIGHT_GATES: usize = 512;
/// 文件哈希缓存默认最多保存的路径条目数。
const DEFAULT_FILE_CAPACITY: usize = 4096;

/// 同键并发加载共享的结果：成功响应共享引用，失败只保留可复制到等待者的错误文本。
type LoadOutcome = std::result::Result<Arc<Fetched>, String>;
/// 同键并发加载的门闩；`Some` 表示领头的加载已经结束，等待者直接复用结果。
type LoadGate = tokio::sync::Mutex<Option<LoadOutcome>>;

/// 按请求参数缓存在线响应（响应头与响应文本）的进程内缓存。
pub(crate) struct ResponseCache {
    inner: Mutex<ResponseCacheInner>,
    inflight: Mutex<HashMap<String, Weak<LoadGate>>>,
}

struct ResponseCacheInner {
    entries: HashMap<String, ResponseEntry>,
    next_seq: u64,
    ttl: Duration,
    capacity: usize,
}

struct ResponseEntry {
    inserted: Instant,
    seq: u64,
    response: Arc<Fetched>,
}

impl ResponseCache {
    pub(crate) fn new(ttl: Duration, capacity: usize) -> Self {
        Self {
            inner: Mutex::new(ResponseCacheInner {
                entries: HashMap::new(),
                next_seq: 0,
                ttl,
                capacity: capacity.max(1),
            }),
            inflight: Mutex::new(HashMap::new()),
        }
    }

    pub(crate) fn get(&self, key: &str) -> Option<Arc<Fetched>> {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let entry = inner.entries.get(key)?;
        if entry.inserted.elapsed() >= inner.ttl {
            inner.entries.remove(key);
            return None;
        }
        Some(Arc::clone(&entry.response))
    }

    pub(crate) fn insert(&self, key: String, response: Arc<Fetched>) {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !inner.entries.contains_key(&key)
            && inner.entries.len() >= inner.capacity
            && let Some(oldest) = inner
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.seq)
                .map(|(key, _)| key.clone())
        {
            inner.entries.remove(&oldest);
        }
        let seq = inner.next_seq;
        inner.next_seq += 1;
        inner.entries.insert(
            key,
            ResponseEntry {
                inserted: Instant::now(),
                seq,
                response,
            },
        );
    }

    /// 同一键的并发加载只执行一次，其余调用等待并复用这次加载的成功响应或失败。
    pub(crate) async fn get_or_load<Fut>(
        &self,
        key: String,
        load: impl FnOnce() -> Fut,
    ) -> Result<Arc<Fetched>>
    where
        Fut: Future<Output = Result<Arc<Fetched>>>,
    {
        if let Some(cached) = self.get(&key) {
            return Ok(cached);
        }
        let gate = self.load_gate(&key);
        let mut outcome = gate.lock().await;
        if let Some(cached) = self.get(&key) {
            return Ok(cached);
        }
        if let Some(done) = outcome.as_ref() {
            return match done {
                Ok(response) => Ok(Arc::clone(response)),
                Err(message) => Err(anyhow!("{message}")),
            };
        }
        let loaded = load().await;
        if let Ok(response) = &loaded {
            self.insert(key.clone(), Arc::clone(response));
        }
        let stored = match &loaded {
            Ok(response) => Ok(Arc::clone(response)),
            Err(err) => Err(format!("{err:#}")),
        };
        *outcome = Some(stored);
        self.release_gate(&key, &gate);
        drop(outcome);
        loaded
    }

    /// 加载结束后把门闩从表中移除：已经在等的调用仍复用本次结果，之后的新调用
    /// 不会升级到带旧失败或旧成功结果的门闩。
    fn release_gate(&self, key: &str, gate: &Arc<LoadGate>) {
        let mut gates = self
            .inflight
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let weak = Arc::downgrade(gate);
        if gates.get(key).is_some_and(|current| current.ptr_eq(&weak)) {
            gates.remove(key);
        }
    }

    fn load_gate(&self, key: &str) -> Arc<LoadGate> {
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
        gates.insert(key.to_string(), Arc::downgrade(&gate));
        gate
    }
}

/// 文件路径 → 哈希缓存。
pub(crate) struct FileHashCache {
    entries: Arc<Mutex<HashMap<PathBuf, FileHashes>>>,
    capacity: usize,
}

impl Default for FileHashCache {
    fn default() -> Self {
        Self::with_capacity(DEFAULT_FILE_CAPACITY)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FileStamp {
    len: u64,
    modified: Option<SystemTime>,
}

#[derive(Debug, Clone)]
struct FileHashes {
    stamp: FileStamp,
    hashes: HashMap<&'static str, String>,
}

impl FileHashCache {
    fn with_capacity(capacity: usize) -> Self {
        Self {
            entries: Arc::new(Mutex::new(HashMap::new())),
            capacity: capacity.max(1),
        }
    }

    /// 按算法名复用文件哈希；内容未变化时直接返回缓存值。
    pub(crate) fn cached(
        &self,
        path: &Path,
        kind: &'static str,
        compute: impl FnOnce(&Path) -> Result<String>,
    ) -> Result<String> {
        let Some(stamp) = file_stamp(path) else {
            self.forget(path);
            return Err(anyhow!("无法读取文件信息：{}", path.display()));
        };
        if let Some(hash) = self.cached_hash(path, stamp, |entry| entry.hashes.get(kind).cloned()) {
            return Ok(hash);
        }
        let hash = match compute(path) {
            Ok(hash) => hash,
            Err(err) => {
                self.forget(path);
                return Err(err);
            }
        };
        if file_stamp(path) == Some(stamp) {
            self.store(path, stamp, |entry| {
                entry.hashes.insert(kind, hash.clone());
            });
        }
        Ok(hash)
    }

    /// 文件被监听到变化后按路径失效；目录事件同时清理其下已缓存的子路径。
    pub(crate) fn invalidate_paths(&self, paths: &[PathBuf]) {
        if paths.is_empty() {
            return;
        }
        let watched: HashSet<PathBuf> = paths.iter().cloned().collect();
        let mut entries = self
            .entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        entries.retain(|cached, _| {
            !cached
                .ancestors()
                .any(|ancestor| watched.contains(ancestor))
        });
    }

    fn forget(&self, path: &Path) {
        self.entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(path);
    }

    fn cached_hash(
        &self,
        path: &Path,
        stamp: FileStamp,
        get: impl FnOnce(&FileHashes) -> Option<String>,
    ) -> Option<String> {
        let mut entries = self
            .entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let entry = entries.get(path)?;
        if entry.stamp != stamp {
            entries.remove(path);
            return None;
        }
        get(entry)
    }

    fn store(&self, path: &Path, stamp: FileStamp, update: impl FnOnce(&mut FileHashes)) {
        let mut entries = self
            .entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let entry = entries.entry(path.to_path_buf()).or_insert(FileHashes {
            stamp,
            hashes: HashMap::new(),
        });
        if entry.stamp != stamp {
            *entry = FileHashes {
                stamp,
                hashes: HashMap::new(),
            };
        }
        update(entry);
        if entries.len() > self.capacity
            && let Some(evict) = entries.keys().find(|key| key.as_path() != path).cloned()
        {
            entries.remove(&evict);
        }
    }
}

fn file_stamp(path: &Path) -> Option<FileStamp> {
    let metadata = std::fs::metadata(path).ok()?;
    Some(FileStamp {
        len: metadata.len(),
        modified: metadata.modified().ok(),
    })
}

/// 进程内共享缓存：供各页面与内容提供方复用在线响应和本地文件哈希。
pub(crate) struct ContentCache {
    responses: ResponseCache,
    files: FileHashCache,
}

impl ContentCache {
    fn new() -> Self {
        Self {
            responses: ResponseCache::new(DEFAULT_API_TTL, DEFAULT_API_CAPACITY),
            files: FileHashCache::default(),
        }
    }

    pub(crate) fn responses(&self) -> &ResponseCache {
        &self.responses
    }

    pub(crate) fn files(&self) -> &FileHashCache {
        &self.files
    }
}

static CONTENT_CACHE: OnceLock<ContentCache> = OnceLock::new();

pub(crate) fn content_cache() -> &'static ContentCache {
    CONTENT_CACHE.get_or_init(ContentCache::new)
}

/// 文件监听到变化后使对应路径及其下路径的哈希缓存失效。
pub fn invalidate_content_paths(paths: &[PathBuf]) {
    content_cache().files().invalidate_paths(paths);
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use sha1::{Digest, Sha1};

    use super::*;

    fn response(text: &str) -> Arc<Fetched> {
        Arc::new(Fetched {
            headers: Default::default(),
            text: text.to_string(),
        })
    }

    fn sha1_for_test(path: &Path) -> anyhow::Result<String> {
        Ok(hex::encode(Sha1::digest(std::fs::read(path)?)))
    }

    fn temp_path(label: &str) -> PathBuf {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        std::env::temp_dir().join(format!(
            "dmcl-content-{label}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ))
    }

    #[test]
    fn response_cache_reuses_until_expiry_or_eviction() {
        let cache = ResponseCache::new(Duration::from_secs(60), 1);
        cache.insert("a".to_string(), response("first"));
        assert_eq!(cache.get("a").unwrap().text, "first");

        cache.insert("b".to_string(), response("second"));
        assert!(cache.get("a").is_none());
        assert_eq!(cache.get("b").unwrap().text, "second");

        let expired = ResponseCache::new(Duration::ZERO, 4);
        expired.insert("a".to_string(), response("first"));
        assert!(expired.get("a").is_none());
    }

    #[tokio::test]
    async fn response_cache_coalesces_concurrent_loads() {
        let cache = Arc::new(ResponseCache::new(Duration::from_secs(60), 4));
        let calls = Arc::new(AtomicUsize::new(0));
        let load = |calls: Arc<AtomicUsize>| async move {
            calls.fetch_add(1, Ordering::SeqCst);
            tokio::task::yield_now().await;
            Ok(response("shared"))
        };
        let (first, second) = tokio::join!(
            cache.get_or_load("same".to_string(), || load(Arc::clone(&calls))),
            cache.get_or_load("same".to_string(), || load(Arc::clone(&calls))),
        );
        let first = first.unwrap();
        let second = second.unwrap();
        assert!(Arc::ptr_eq(&first, &second));
        assert_eq!(first.text, "shared");
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert!(cache.inflight.lock().unwrap().is_empty());

        let failed_calls = Arc::new(AtomicUsize::new(0));
        let fail = |calls: Arc<AtomicUsize>| async move {
            calls.fetch_add(1, Ordering::SeqCst);
            tokio::task::yield_now().await;
            Err::<Arc<Fetched>, _>(anyhow!("上游失败"))
        };
        let (first, second) = tokio::join!(
            cache.get_or_load("failed".to_string(), || fail(Arc::clone(&failed_calls))),
            cache.get_or_load("failed".to_string(), || fail(Arc::clone(&failed_calls))),
        );
        assert!(first.is_err());
        assert!(second.is_err());
        assert_eq!(failed_calls.load(Ordering::SeqCst), 1);
        // 失败不进入结果缓存，门闩也已移除；重新调用会重新加载。
        assert!(cache.get("failed").is_none());
        assert!(cache.inflight.lock().unwrap().is_empty());
        let retry = cache
            .get_or_load("failed".to_string(), || async {
                failed_calls.fetch_add(1, Ordering::SeqCst);
                Ok(response("retried"))
            })
            .await
            .unwrap();
        assert_eq!(retry.text, "retried");
        assert_eq!(failed_calls.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn file_hash_cache_caches_and_invalidates_by_path() {
        let path = temp_path("hash-cache");
        std::fs::write(&path, b"abc").unwrap();

        let cache = FileHashCache::default();
        let sha1 = |path: &Path| {
            cache
                .cached(path, "sha1", sha1_for_test)
                .unwrap_or_default()
        };
        let first = sha1(&path);
        assert_eq!(first, hex::encode(Sha1::digest(b"abc")));
        assert_eq!(sha1(&path), first);
        assert_eq!(
            cache
                .cached(&path, "other", |_| Ok("other-hash".to_string()))
                .unwrap(),
            "other-hash"
        );

        cache.invalidate_paths(std::slice::from_ref(&path));
        assert!(cache.entries.lock().unwrap().get(&path).is_none());

        std::fs::write(&path, b"xyz").unwrap();
        cache.invalidate_paths(std::slice::from_ref(&path));
        assert_eq!(sha1(&path), hex::encode(Sha1::digest(b"xyz")));

        // 不主动失效时，文件大小变化也会让旧条目失效并重新计算。
        std::fs::write(&path, b"xy").unwrap();
        assert_eq!(sha1(&path), hex::encode(Sha1::digest(b"xy")));

        // 目录事件会清理其下所有缓存路径。
        if let Some(parent) = path.parent() {
            cache.invalidate_paths(&[parent.to_path_buf()]);
        }
        assert!(cache.entries.lock().unwrap().is_empty());

        // 文件消失后不保留旧条目。
        std::fs::write(&path, b"abc").unwrap();
        assert!(!sha1(&path).is_empty());
        let _ = std::fs::remove_file(&path);
        assert_eq!(sha1(&path), "");
        assert!(cache.entries.lock().unwrap().get(&path).is_none());
    }

    #[test]
    fn file_hash_cache_evicts_when_over_capacity() {
        let first = temp_path("hash-capacity-a");
        let second = temp_path("hash-capacity-b");
        std::fs::write(&first, b"a").unwrap();
        std::fs::write(&second, b"b").unwrap();

        let cache = FileHashCache::with_capacity(1);
        assert!(cache.cached(&first, "sha1", sha1_for_test).is_ok());
        assert!(cache.cached(&second, "sha1", sha1_for_test).is_ok());
        assert_eq!(cache.entries.lock().unwrap().len(), 1);

        let _ = std::fs::remove_file(&first);
        let _ = std::fs::remove_file(&second);
    }
}
