//! Java 探测结果的进程内缓存。
//!
//! Java 管理页、游戏设置和下载设置共享同一份 [`JavaProbeCache`]：切换分类时不会为同一个
//! Java 反复执行 `java -version`。缓存只在主线程访问，不写回配置。
//!
//! 键统一成可执行文件所在的目录：配置里存的是目录，而扫描 / 手动选择给的是可执行文件。

use std::cell::RefCell;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

use dmcl_cache::BoundedCache;
use dmcl_java::JavaDetails;
use dmcl_mcmeta::layout::absolute;

/// 按 Java 目录缓存的探测结果。
pub(crate) struct JavaProbeCache {
    entries: RefCell<BoundedCache<PathBuf, JavaDetails>>,
}

impl JavaProbeCache {
    pub(crate) fn new() -> Self {
        Self {
            entries: RefCell::new(BoundedCache::new(256)),
        }
    }

    /// 已缓存的探测结果；路径按绝对路径比较。
    pub(crate) fn get(&self, path: &Path) -> Option<JavaDetails> {
        self.entries
            .borrow()
            .get(&absolute(dmcl_java::java_dir(path)))
    }

    /// 记下一次探测结果。
    pub(crate) fn insert(&self, path: PathBuf, details: JavaDetails) {
        self.entries
            .borrow_mut()
            .insert(absolute(dmcl_java::java_dir(&path)), details);
    }

    /// 丢掉配置里已经不存在的 Java，避免缓存无限增长。
    pub(crate) fn retain(&self, paths: &[PathBuf]) {
        let keep: HashSet<PathBuf> = paths
            .iter()
            .map(|path| absolute(dmcl_java::java_dir(path)))
            .collect();
        self.entries.borrow().retain(|path, _| keep.contains(path));
    }
}
