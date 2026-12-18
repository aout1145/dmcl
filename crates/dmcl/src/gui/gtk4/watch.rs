//! 目录监听：`notify-debouncer-full` 负责事件合并，调用方描述监听目录与相关事件。
//!
//! 监听集合按「期望目录 → 当前监听目录」对齐：目标目录缺失时由策略返回最近存在的祖先，
//! 目标出现或子目录增删后在下一次事件处理时自动切换。相关事件在静默期后合并成一次通知，
//! 临时文件或无关目录的事件既不触发通知，也不推迟静默期。

use std::collections::BTreeSet;
use std::fmt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use notify::{Event, RecursiveMode};
use notify_debouncer_full::{DebounceEventResult, Debouncer, RecommendedCache, new_debouncer};
use tokio::sync::mpsc;

/// 监听策略：只描述要监听哪些目录、哪些事件算变化，不管理 watcher 生命周期。
pub(crate) trait WatchPolicy {
    /// 需要非递归监听的目录集合；目标缺失时可返回最近存在的祖先。
    fn dirs(&self) -> BTreeSet<PathBuf>;

    /// 事件是否算目标内容变化。
    fn accepts(&self, event: &Event) -> bool;
}

/// 目录监听错误。
#[derive(Debug)]
pub(crate) enum WatchError {
    Notify(notify::Error),
    Debounce(Vec<notify::Error>),
    NoWatchableDir,
    Closed,
}

impl fmt::Display for WatchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Notify(err) => err.fmt(f),
            Self::Debounce(errors) => {
                for (index, err) in errors.iter().enumerate() {
                    if index > 0 {
                        f.write_str("；")?;
                    }
                    err.fmt(f)?;
                }
                Ok(())
            }
            Self::NoWatchableDir => f.write_str("找不到可监听的目录"),
            Self::Closed => f.write_str("文件监听已停止"),
        }
    }
}

/// 路径存在就返回它，否则返回最近存在的祖先。
pub(crate) fn nearest_existing(path: &Path) -> Option<PathBuf> {
    let mut current = path;
    loop {
        if current.exists() {
            return Some(current.to_path_buf());
        }
        current = current.parent()?;
    }
}

/// 按策略监听目录；连续相关事件在静默期后合并成一次 [`DirWatcher::next_change`]。
pub(crate) struct DirWatcher<P: WatchPolicy> {
    debouncer: Debouncer<notify::RecommendedWatcher, RecommendedCache>,
    batches: mpsc::UnboundedReceiver<DebounceEventResult>,
    watched: BTreeSet<PathBuf>,
    quiet: Duration,
    policy: P,
}

impl<P: WatchPolicy> DirWatcher<P> {
    pub(crate) fn new(quiet: Duration, policy: P) -> Result<Self, WatchError> {
        let (tx, batches) = mpsc::unbounded_channel::<DebounceEventResult>();
        // debouncer 的超时只用于合并 rename 和排序；真正的静默期由 `next_change` 控制，
        // 取总时长的四分之一，避免单个事件等满两个完整周期。
        let batch_timeout = (quiet / 4).max(Duration::from_millis(1));
        let debouncer = new_debouncer(batch_timeout, None, tx).map_err(WatchError::Notify)?;
        let mut watcher = Self {
            debouncer,
            batches,
            watched: BTreeSet::new(),
            quiet,
            policy,
        };
        watcher.reconcile()?;
        Ok(watcher)
    }

    /// 等到一批相关事件静默后返回；错误由调用方决定提示还是退出。
    pub(crate) async fn next_change(&mut self) -> Result<(), WatchError> {
        loop {
            let batch = self.batches.recv().await.ok_or(WatchError::Closed)?;
            if self.handle_batch(batch)? {
                break;
            }
        }

        let mut deadline = tokio::time::Instant::now() + self.quiet;
        loop {
            let batch = tokio::select! {
                batch = self.batches.recv() => batch.ok_or(WatchError::Closed)?,
                _ = tokio::time::sleep_until(deadline) => return Ok(()),
            };
            if self.handle_batch(batch)? {
                deadline = tokio::time::Instant::now() + self.quiet;
            }
        }
    }

    /// 对齐监听目录并判断这一批事件是否与目标相关。
    fn handle_batch(&mut self, batch: DebounceEventResult) -> Result<bool, WatchError> {
        let events = batch.map_err(WatchError::Debounce)?;
        let retargeted = self.reconcile()?;
        Ok(retargeted || events.iter().any(|event| self.policy.accepts(event)))
    }

    /// 把实际监听目录同步到策略的期望集合，返回监听集合是否变化。
    fn reconcile(&mut self) -> Result<bool, WatchError> {
        let mut changed = false;
        // 目录可能在策略列举和实际挂监听之间被删掉；重新读取期望集合再对齐。
        for _ in 0..4 {
            let desired = self.policy.dirs();
            if desired.is_empty() {
                return Err(WatchError::NoWatchableDir);
            }

            let stale: Vec<PathBuf> = self.watched.difference(&desired).cloned().collect();
            for dir in stale {
                let _ = self.debouncer.unwatch(&dir);
                self.watched.remove(&dir);
                changed = true;
            }

            let mut vanished = false;
            let added: Vec<PathBuf> = desired.difference(&self.watched).cloned().collect();
            for dir in added {
                match self.debouncer.watch(&dir, RecursiveMode::NonRecursive) {
                    Ok(()) => {
                        self.watched.insert(dir);
                        changed = true;
                    }
                    Err(_) if !dir.exists() => {
                        vanished = true;
                    }
                    Err(err) => return Err(WatchError::Notify(err)),
                }
            }
            if !vanished {
                return Ok(changed);
            }
        }
        Err(WatchError::NoWatchableDir)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TargetPolicy {
        target: PathBuf,
    }

    impl WatchPolicy for TargetPolicy {
        fn dirs(&self) -> BTreeSet<PathBuf> {
            nearest_existing(&self.target).into_iter().collect()
        }

        fn accepts(&self, event: &Event) -> bool {
            event
                .paths
                .iter()
                .any(|path| path == &self.target || path.parent() == Some(self.target.as_path()))
        }
    }

    #[test]
    fn nearest_existing_uses_target_or_the_nearest_existing_ancestor() {
        let root = std::env::temp_dir().join(format!("dmcl-watch-target-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let versions = root.join("versions");

        // versions 还不存在：先监听 root，等 versions 被创建。
        assert_eq!(nearest_existing(&versions), Some(root.clone()));

        std::fs::create_dir_all(&versions).unwrap();
        assert_eq!(nearest_existing(&versions), Some(versions.clone()));

        std::fs::remove_dir_all(&root).unwrap();
    }

    #[tokio::test]
    async fn watcher_retargets_after_missing_directory_is_created() {
        let root = std::env::temp_dir().join(format!("dmcl-watch-live-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let target = root.join("mods");
        let policy = TargetPolicy {
            target: target.clone(),
        };
        let mut watcher = DirWatcher::new(Duration::from_millis(20), policy).unwrap();

        std::fs::create_dir_all(&target).unwrap();
        tokio::time::timeout(Duration::from_secs(5), watcher.next_change())
            .await
            .expect("等待目标目录出现超时")
            .unwrap();

        std::fs::write(target.join("example.jar"), b"mod").unwrap();
        tokio::time::timeout(Duration::from_secs(5), watcher.next_change())
            .await
            .expect("等待内容变化超时")
            .unwrap();

        drop(watcher);
        std::fs::remove_dir_all(&root).unwrap();
    }
}
