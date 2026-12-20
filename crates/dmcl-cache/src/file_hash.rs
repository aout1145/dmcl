//! 文件摘要缓存：按路径记录大小与修改时间，命中时跳过重新读取文件。

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::SystemTime;

use anyhow::{Result, anyhow};

use crate::store::BoundedCache;

/// 默认最多缓存的路径条目数；覆盖一个版本的库、资源对象与内容目录扫描。
pub const DEFAULT_FILE_HASH_CAPACITY: usize = 8192;

/// 进程级文件摘要缓存；路径下的多个算法 / 指纹分别缓存。
pub struct FileHashCache {
    entries: BoundedCache<PathBuf, FileHashes>,
    enabled: AtomicBool,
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

enum CachedDigest {
    Hit(String),
    StaleStamp,
    NeedCompute,
}

impl FileHashCache {
    fn new() -> Self {
        Self::with_capacity(DEFAULT_FILE_HASH_CAPACITY)
    }

    fn with_capacity(capacity: usize) -> Self {
        Self {
            entries: BoundedCache::new(capacity),
            enabled: AtomicBool::new(true),
        }
    }

    /// 启用或禁用摘要缓存；切换时清空已有条目，禁用后只计算不保存。
    pub fn set_enabled(&self, enabled: bool) {
        self.enabled.store(enabled, Ordering::SeqCst);
        self.clear();
    }

    /// 按摘要种类复用文件摘要；种类由调用方区分算法名或自定义指纹，文件内容未变化时直接返回缓存值。
    ///
    /// 禁用时只校验文件存在并直接计算，不保留结果。
    pub fn cached_digest(
        &self,
        path: &Path,
        kind: &'static str,
        compute: impl FnOnce(&Path) -> Result<String>,
    ) -> Result<String> {
        let Some(stamp) = file_stamp(path) else {
            self.forget(path);
            return Err(anyhow!("无法读取文件信息：{}", path.display()));
        };
        if !self.is_enabled() {
            return compute(path);
        }
        let cached = self.entries.get_with(path, |entry| {
            if entry.stamp != stamp {
                return CachedDigest::StaleStamp;
            }
            entry
                .hashes
                .get(kind)
                .cloned()
                .map_or(CachedDigest::NeedCompute, CachedDigest::Hit)
        });
        match cached {
            Some(CachedDigest::Hit(hash)) => return Ok(hash),
            Some(CachedDigest::StaleStamp) => {
                self.entries.remove(path);
            }
            Some(CachedDigest::NeedCompute) | None => {}
        }
        let hash = match compute(path) {
            Ok(hash) => hash,
            Err(err) => {
                self.forget(path);
                return Err(err);
            }
        };
        if self.is_enabled() && file_stamp(path) == Some(stamp) {
            let digest = hash.clone();
            self.entries.update(
                path.to_path_buf(),
                || FileHashes {
                    stamp,
                    hashes: HashMap::new(),
                },
                |entry| {
                    if entry.stamp != stamp {
                        entry.stamp = stamp;
                        entry.hashes.clear();
                    }
                    entry.hashes.insert(kind, digest);
                },
            );
        }
        Ok(hash)
    }

    /// 直接记录已经算出的摘要（例如下载校验通过后改名完成的文件）。
    pub fn remember_digest(&self, path: &Path, kind: &'static str, digest: &str) {
        if !self.is_enabled() {
            return;
        }
        let Some(stamp) = file_stamp(path) else {
            self.entries.remove(path);
            return;
        };
        let digest = digest.to_string();
        self.entries.update(
            path.to_path_buf(),
            || FileHashes {
                stamp,
                hashes: HashMap::new(),
            },
            |entry| {
                if entry.stamp != stamp {
                    entry.stamp = stamp;
                    entry.hashes.clear();
                }
                entry.hashes.insert(kind, digest);
            },
        );
    }

    /// 文件变化后按路径无条件失效；目录事件同时清理其下已缓存的子路径。
    pub fn invalidate(&self, paths: &[PathBuf]) {
        if paths.is_empty() || !self.is_enabled() {
            return;
        }
        let watched: HashSet<PathBuf> = paths.iter().cloned().collect();
        self.entries.retain(|cached, _| {
            !cached
                .ancestors()
                .any(|ancestor| watched.contains(ancestor))
        });
    }

    /// 文件监听事件后按路径校验失效：只删除路径消失或大小 / 修改时间已变化的条目，
    /// 保留元数据仍匹配的条目（包括刚下载后记录的摘要）。目录事件检查其下缓存的子路径。
    pub fn invalidate_changed(&self, paths: &[PathBuf]) {
        if paths.is_empty() || !self.is_enabled() {
            return;
        }
        let watched: HashSet<PathBuf> = paths.iter().cloned().collect();
        self.entries.retain(|cached, entry| {
            if !cached
                .ancestors()
                .any(|ancestor| watched.contains(ancestor))
            {
                return true;
            }
            file_stamp(cached) == Some(entry.stamp)
        });
    }

    fn is_enabled(&self) -> bool {
        self.enabled.load(Ordering::SeqCst)
    }

    fn clear(&self) {
        self.entries.clear();
    }

    fn forget(&self, path: &Path) {
        self.entries.remove(path);
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.entries.len()
    }
}

fn file_stamp(path: &Path) -> Option<FileStamp> {
    let metadata = std::fs::metadata(path).ok()?;
    Some(FileStamp {
        len: metadata.len(),
        modified: metadata.modified().ok(),
    })
}

/// 全进程共享的文件摘要缓存。
pub static FILE_HASH_CACHE: LazyLock<FileHashCache> = LazyLock::new(FileHashCache::new);

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    fn temp_path(label: &str) -> PathBuf {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        std::env::temp_dir().join(format!(
            "dmcl-cache-{label}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ))
    }

    fn read_text_for_test(path: &Path) -> anyhow::Result<String> {
        Ok(std::fs::read_to_string(path)?)
    }

    #[test]
    fn file_hash_cache_caches_and_invalidates_by_path() {
        let path = temp_path("hash-cache");
        std::fs::write(&path, "abc").unwrap();

        let cache = FileHashCache::new();
        let digest = |path: &Path| {
            cache
                .cached_digest(path, "text", read_text_for_test)
                .unwrap_or_default()
        };
        let first = digest(&path);
        assert_eq!(first, "abc");
        assert_eq!(digest(&path), first);
        assert_eq!(
            cache
                .cached_digest(&path, "other", |_| Ok("other-hash".to_string()))
                .unwrap(),
            "other-hash"
        );

        cache.invalidate(std::slice::from_ref(&path));
        assert_eq!(cache.len(), 0);

        std::fs::write(&path, "xyz").unwrap();
        cache.invalidate(std::slice::from_ref(&path));
        assert_eq!(digest(&path), "xyz");

        // 不主动失效时，文件大小变化也会让旧条目失效并重新计算。
        std::fs::write(&path, "xy").unwrap();
        assert_eq!(digest(&path), "xy");

        // 目录事件会清理其下所有缓存路径。
        if let Some(parent) = path.parent() {
            cache.invalidate(&[parent.to_path_buf()]);
        }
        assert_eq!(cache.len(), 0);

        // 文件消失后不保留旧条目。
        std::fs::write(&path, "abc").unwrap();
        assert!(!digest(&path).is_empty());
        let _ = std::fs::remove_file(&path);
        assert_eq!(digest(&path), "");
        assert_eq!(cache.len(), 0);
    }

    #[test]
    fn changing_modified_time_invalidates_cached_digest_without_explicit_invalidate() {
        use std::time::{Duration, SystemTime};

        let path = temp_path("hash-mtime");
        std::fs::write(&path, "abc").unwrap();
        let earlier = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000);
        let later = earlier + Duration::from_secs(10);
        let file = std::fs::File::options().write(true).open(&path).unwrap();
        file.set_modified(earlier).unwrap();
        drop(file);

        let cache = FileHashCache::new();
        assert_eq!(
            cache
                .cached_digest(&path, "text", read_text_for_test)
                .unwrap(),
            "abc"
        );

        // 大小不变，只改变内容和修改时间，不显式失效也应重新计算。
        std::fs::write(&path, "xyz").unwrap();
        let file = std::fs::File::options().write(true).open(&path).unwrap();
        file.set_modified(later).unwrap();
        drop(file);
        assert_eq!(
            cache
                .cached_digest(&path, "text", read_text_for_test)
                .unwrap(),
            "xyz"
        );

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn invalidate_changed_keeps_matching_stamp_and_removes_changed_or_missing() {
        use std::time::{Duration, SystemTime};

        let dir = temp_path("changed-dir");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("file");
        std::fs::write(&path, "abc").unwrap();
        let earlier = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000);
        let later = earlier + Duration::from_secs(10);
        let file = std::fs::File::options().write(true).open(&path).unwrap();
        file.set_modified(earlier).unwrap();
        drop(file);

        let cache = FileHashCache::new();
        assert_eq!(
            cache
                .cached_digest(&path, "text", read_text_for_test)
                .unwrap(),
            "abc"
        );
        // 刚记录的摘要在精确路径和目录事件下都保留。
        cache.invalidate_changed(std::slice::from_ref(&path));
        assert_eq!(cache.len(), 1);
        cache.invalidate_changed(std::slice::from_ref(&dir));
        assert_eq!(cache.len(), 1);
        assert_eq!(
            cache
                .cached_digest(&path, "text", |_| panic!("元数据未变不应重算"))
                .unwrap(),
            "abc"
        );

        // 同大小但内容和修改时间变化后，目录事件清理旧条目。
        std::fs::write(&path, "xyz").unwrap();
        let file = std::fs::File::options().write(true).open(&path).unwrap();
        file.set_modified(later).unwrap();
        drop(file);
        cache.invalidate_changed(std::slice::from_ref(&dir));
        assert_eq!(cache.len(), 0);
        assert_eq!(
            cache
                .cached_digest(&path, "text", read_text_for_test)
                .unwrap(),
            "xyz"
        );

        // 文件消失后清理条目。
        let _ = std::fs::remove_file(&path);
        cache.invalidate_changed(std::slice::from_ref(&path));
        assert_eq!(cache.len(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn file_hash_cache_evicts_when_over_capacity() {
        let first = temp_path("hash-capacity-a");
        let second = temp_path("hash-capacity-b");
        std::fs::write(&first, "a").unwrap();
        std::fs::write(&second, "b").unwrap();

        let cache = FileHashCache::with_capacity(1);
        assert!(
            cache
                .cached_digest(&first, "text", read_text_for_test)
                .is_ok()
        );
        assert!(
            cache
                .cached_digest(&second, "text", read_text_for_test)
                .is_ok()
        );
        assert_eq!(cache.len(), 1);

        let _ = std::fs::remove_file(&first);
        let _ = std::fs::remove_file(&second);
    }

    #[test]
    fn remembered_digest_skips_recompute_until_file_changes() {
        let path = temp_path("hash-remember");
        std::fs::write(&path, "abc").unwrap();
        let cache = FileHashCache::new();
        cache.remember_digest(&path, "text", "abc");

        let hit = cache
            .cached_digest(&path, "text", |_| panic!("已记住的摘要不应重新计算"))
            .unwrap();
        assert_eq!(hit, "abc");

        cache.invalidate(std::slice::from_ref(&path));
        let recomputed = cache
            .cached_digest(&path, "text", |_| Ok("fresh".to_string()))
            .unwrap();
        assert_eq!(recomputed, "fresh");

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn disabled_file_hash_cache_computes_without_storing() {
        let path = temp_path("hash-disabled");
        std::fs::write(&path, "abc").unwrap();
        let cache = FileHashCache::new();
        assert_eq!(
            cache
                .cached_digest(&path, "text", read_text_for_test)
                .unwrap(),
            "abc"
        );
        assert_eq!(cache.len(), 1);

        cache.set_enabled(false);
        assert_eq!(cache.len(), 0);
        cache.remember_digest(&path, "remembered", "remembered");
        let mut calls = 0;
        for _ in 0..2 {
            calls += 1;
            let value = cache
                .cached_digest(&path, "text", |_| Ok(format!("run-{calls}")))
                .unwrap();
            assert_eq!(value, format!("run-{calls}"));
        }
        assert_eq!(calls, 2);
        assert_eq!(cache.len(), 0);

        cache.set_enabled(true);
        assert_eq!(
            cache
                .cached_digest(&path, "text", read_text_for_test)
                .unwrap(),
            "abc"
        );
        assert_eq!(cache.len(), 1);
        let _ = std::fs::remove_file(&path);
    }
}
