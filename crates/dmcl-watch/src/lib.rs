//! 文件监听封装：`notify-debouncer-full` 负责事件合并；文件目标统一转换为父目录监听。
//!
//! 监听集合按「期望目录 → 当前监听目录」对齐：目标目录缺失时退回到最近存在的祖先，
//! 目标出现或子目录增删后在下一次事件处理时自动切换。相关事件在静默期后合并成一次通知，
//! 临时文件或无关目录的事件既不触发通知，也不推迟静默期。

use std::collections::BTreeSet;
use std::fmt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use notify::RecursiveMode;
use notify_debouncer_full::{DebounceEventResult, Debouncer, RecommendedCache, new_debouncer};
use tokio::sync::mpsc;

/// 监听目标：文件会转换成父目录监听，目录按非递归监听。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WatchTarget {
    File(PathBuf),
    Directory(PathBuf),
}

impl WatchTarget {
    pub fn file(path: impl Into<PathBuf>) -> Self {
        Self::File(path.into())
    }

    pub fn directory(path: impl Into<PathBuf>) -> Self {
        Self::Directory(path.into())
    }

    /// 监听该目标时需要关注的目录；文件取父目录，缺失目录由监听器再找最近存在的祖先。
    fn watch_dir(&self) -> &Path {
        match self {
            Self::File(path) => path
                .parent()
                .filter(|parent| !parent.as_os_str().is_empty())
                .unwrap_or_else(|| Path::new(".")),
            Self::Directory(path) => path,
        }
    }

    /// 事件是否命中该目标：文件精确匹配，目录匹配自身及其直接子项。
    pub fn matches(&self, event: &Event) -> bool {
        event.paths.iter().any(|path| match self {
            Self::File(target) => path == target,
            Self::Directory(dir) => path == dir || path.parent() == Some(dir.as_path()),
        })
    }
}

/// 监听 crate 对外暴露的事件摘要。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Event {
    pub paths: Vec<PathBuf>,
    pub kind: EventKind,
}

/// 事件类型；按是否访问、是否仅元数据、是否重命名等区分，供业务过滤使用。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventKind {
    Any,
    Other,
    Access,
    Create,
    Remove,
    Modify,
    ModifyData,
    ModifyMetadata,
    ModifyOther,
    Rename,
}

impl From<notify::Event> for Event {
    fn from(event: notify::Event) -> Self {
        let kind = match event.kind {
            notify::EventKind::Any => EventKind::Any,
            notify::EventKind::Other => EventKind::Other,
            notify::EventKind::Access(_) => EventKind::Access,
            notify::EventKind::Create(_) => EventKind::Create,
            notify::EventKind::Remove(_) => EventKind::Remove,
            notify::EventKind::Modify(notify::event::ModifyKind::Any) => EventKind::Modify,
            notify::EventKind::Modify(notify::event::ModifyKind::Name(_)) => EventKind::Rename,
            notify::EventKind::Modify(notify::event::ModifyKind::Data(_)) => EventKind::ModifyData,
            notify::EventKind::Modify(notify::event::ModifyKind::Metadata(_)) => {
                EventKind::ModifyMetadata
            }
            notify::EventKind::Modify(notify::event::ModifyKind::Other) => EventKind::ModifyOther,
        };
        Self {
            paths: event.paths,
            kind,
        }
    }
}

/// 监听策略：只描述要关注哪些文件或目录、哪些事件算变化，不管理 watcher 生命周期。
pub trait WatchSpec: Send + 'static {
    /// 需要关注的文件或目录；返回集合可以随文件系统状态变化。
    fn targets(&self) -> Vec<WatchTarget>;

    /// 事件是否算目标内容变化；默认按 [`WatchTarget::matches`] 过滤。
    fn accepts(&self, event: &Event) -> bool {
        self.targets().iter().any(|target| target.matches(event))
    }
}

/// 文件监听错误。
#[derive(Debug)]
pub enum WatchError {
    Notify(String),
    Debounce(String),
    NoWatchableDir,
    Closed,
}

impl fmt::Display for WatchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Notify(err) => f.write_str(err),
            Self::Debounce(errors) => f.write_str(errors),
            Self::NoWatchableDir => f.write_str("找不到可监听的目录"),
            Self::Closed => f.write_str("文件监听已停止"),
        }
    }
}

impl std::error::Error for WatchError {}

/// 路径存在就返回它，否则返回最近存在的祖先。
///
/// 相对路径向上走会经过空路径；空路径按当前目录 `.` 处理，避免缺失的相对子目录直接判成
/// 没有可监听目录。
fn nearest_existing(path: &Path) -> Option<PathBuf> {
    let mut current = path;
    loop {
        if current.exists() {
            return Some(current.to_path_buf());
        }
        let parent = current.parent()?;
        if parent.as_os_str().is_empty() {
            let here = Path::new(".");
            return here.exists().then(|| here.to_path_buf());
        }
        current = parent;
    }
}

/// 按策略监听目标路径；连续相关事件在静默期后合并成一次 [`Watcher::next_change`]。
pub struct Watcher<S: WatchSpec> {
    debouncer: Debouncer<notify::RecommendedWatcher, RecommendedCache>,
    batches: mpsc::UnboundedReceiver<DebounceEventResult>,
    watched: BTreeSet<PathBuf>,
    quiet: Duration,
    spec: S,
}

impl<S: WatchSpec> Watcher<S> {
    pub fn new(quiet: Duration, spec: S) -> Result<Self, WatchError> {
        let (tx, batches) = mpsc::unbounded_channel::<DebounceEventResult>();
        // debouncer 的超时只用于合并 rename 和排序；真正的静默期由 `next_change` 控制，
        // 取总时长的四分之一，避免单个事件等满两个完整周期。
        let batch_timeout = (quiet / 4).max(Duration::from_millis(1));
        let debouncer = new_debouncer(batch_timeout, None, tx)
            .map_err(|err| WatchError::Notify(err.to_string()))?;
        let mut watcher = Self {
            debouncer,
            batches,
            watched: BTreeSet::new(),
            quiet,
            spec,
        };
        watcher.reconcile()?;
        Ok(watcher)
    }

    /// 等到一批相关事件静默后返回发生变化的路径；错误由调用方决定提示还是退出。
    pub async fn next_change(&mut self) -> Result<Vec<PathBuf>, WatchError> {
        let mut changed = Vec::new();
        loop {
            let batch = self.batches.recv().await.ok_or(WatchError::Closed)?;
            let (relevant, paths) = self.handle_batch(batch)?;
            changed.extend(paths);
            if relevant {
                break;
            }
        }

        let mut deadline = tokio::time::Instant::now() + self.quiet;
        loop {
            let batch = tokio::select! {
                batch = self.batches.recv() => batch.ok_or(WatchError::Closed)?,
                _ = tokio::time::sleep_until(deadline) => return Ok(changed),
            };
            let (relevant, paths) = self.handle_batch(batch)?;
            changed.extend(paths);
            if relevant {
                deadline = tokio::time::Instant::now() + self.quiet;
            }
        }
    }

    /// 对齐监听目录并返回这一批是否与目标相关以及相关事件路径。
    fn handle_batch(
        &mut self,
        batch: DebounceEventResult,
    ) -> Result<(bool, Vec<PathBuf>), WatchError> {
        let events: Vec<notify::Event> = batch
            .map_err(|errors| {
                WatchError::Debounce(join_errors(errors.iter().map(ToString::to_string)))
            })?
            .into_iter()
            .map(|event| event.event)
            .collect();
        // 目录被删除、重命名或替换后，底层旧 inode 的监听已失效；即使同路径马上
        // 出现，只比较路径集合无法发现，先移出监听集合再让 reconcile 重新挂上。
        for event in &events {
            if matches!(
                event.kind,
                notify::EventKind::Create(_)
                    | notify::EventKind::Remove(_)
                    | notify::EventKind::Modify(notify::event::ModifyKind::Name(_))
            ) {
                for path in &event.paths {
                    if self.watched.remove(path) {
                        let _ = self.debouncer.unwatch(path);
                    }
                }
            }
        }
        let retargeted = self.reconcile()?;
        let mut paths = Vec::new();
        for event in events {
            let event = Event::from(event);
            if self.spec.accepts(&event) {
                paths.extend(event.paths);
            }
        }
        Ok((retargeted || !paths.is_empty(), paths))
    }

    /// 把实际监听目录同步到目标对应的期望集合，返回监听集合是否变化。
    fn reconcile(&mut self) -> Result<bool, WatchError> {
        let mut changed = false;
        // 目录可能在策略列举和实际挂监听之间被删掉；重新读取期望集合再对齐。
        for _ in 0..4 {
            let desired = self.desired_dirs();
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
                    Err(err) => return Err(WatchError::Notify(err.to_string())),
                }
            }
            if !vanished {
                return Ok(changed);
            }
        }
        Err(WatchError::NoWatchableDir)
    }

    fn desired_dirs(&self) -> BTreeSet<PathBuf> {
        self.spec
            .targets()
            .into_iter()
            .filter_map(|target| nearest_existing(target.watch_dir()))
            .collect()
    }
}

fn join_errors(mut errors: impl Iterator<Item = String>) -> String {
    let mut joined = String::new();
    for error in errors.by_ref() {
        if !joined.is_empty() {
            joined.push('；');
        }
        joined.push_str(&error);
    }
    joined
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TargetSpec {
        targets: Vec<WatchTarget>,
    }

    impl WatchSpec for TargetSpec {
        fn targets(&self) -> Vec<WatchTarget> {
            self.targets.clone()
        }
    }

    #[test]
    fn nearest_existing_uses_target_or_the_nearest_existing_ancestor() {
        let root = std::env::temp_dir().join(format!("dmcl-watch-target-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let versions = root.join("versions");

        assert_eq!(nearest_existing(&versions), Some(root.clone()));

        std::fs::create_dir_all(&versions).unwrap();
        assert_eq!(nearest_existing(&versions), Some(versions.clone()));

        let relative = format!("dmcl-watch-missing-{}-nested/target", std::process::id());
        assert_eq!(
            nearest_existing(Path::new(&relative)),
            Some(PathBuf::from("."))
        );

        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn file_target_watches_parent_directory() {
        let root = std::env::temp_dir().join(format!("dmcl-watch-file-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let target = root.join("mods/example.jar");
        let spec = TargetSpec {
            targets: vec![WatchTarget::file(target)],
        };
        assert_eq!(
            spec.targets()
                .iter()
                .map(|target| nearest_existing(target.watch_dir()).unwrap())
                .collect::<BTreeSet<_>>(),
            BTreeSet::from([root.clone()])
        );

        std::fs::remove_dir_all(&root).unwrap();
    }

    #[tokio::test]
    async fn watcher_retargets_after_missing_directory_is_created() {
        let root = std::env::temp_dir().join(format!("dmcl-watch-live-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let target = root.join("mods");
        let spec = TargetSpec {
            targets: vec![WatchTarget::directory(target.clone())],
        };
        let mut watcher = Watcher::new(Duration::from_millis(20), spec).unwrap();

        std::fs::create_dir_all(&target).unwrap();
        tokio::time::timeout(Duration::from_secs(5), watcher.next_change())
            .await
            .expect("等待目标目录出现超时")
            .unwrap();

        std::fs::write(target.join("example.jar"), b"mod").unwrap();
        let paths = tokio::time::timeout(Duration::from_secs(5), watcher.next_change())
            .await
            .expect("等待内容变化超时")
            .unwrap();
        assert!(paths.iter().any(|path| path.ends_with("example.jar")));

        drop(watcher);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[tokio::test]
    async fn watcher_reports_file_target_changes() {
        let root =
            std::env::temp_dir().join(format!("dmcl-watch-file-live-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let target = root.join("dmcl.json");
        let spec = TargetSpec {
            targets: vec![WatchTarget::file(target.clone())],
        };
        let mut watcher = Watcher::new(Duration::from_millis(20), spec).unwrap();

        std::fs::write(&target, b"{}").unwrap();
        let paths = tokio::time::timeout(Duration::from_secs(5), watcher.next_change())
            .await
            .expect("等待文件变化超时")
            .unwrap();
        assert!(paths.iter().any(|path| path == &target));

        drop(watcher);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[tokio::test]
    async fn watcher_rewatches_recreated_directory() {
        let root = std::env::temp_dir().join(format!("dmcl-watch-recreate-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let target = root.join("mods");
        std::fs::create_dir_all(&target).unwrap();
        let spec = TargetSpec {
            targets: vec![WatchTarget::directory(target.clone())],
        };
        let mut watcher = Watcher::new(Duration::from_millis(20), spec).unwrap();

        std::fs::remove_dir_all(&target).unwrap();
        std::fs::create_dir_all(&target).unwrap();
        tokio::time::timeout(Duration::from_secs(5), watcher.next_change())
            .await
            .expect("等待目录重建事件超时")
            .unwrap();

        std::fs::write(target.join("example.jar"), b"mod").unwrap();
        let paths = tokio::time::timeout(Duration::from_secs(5), watcher.next_change())
            .await
            .expect("等待重建目录里的变化超时")
            .unwrap();
        assert!(paths.iter().any(|path| path.ends_with("example.jar")));

        drop(watcher);
        std::fs::remove_dir_all(&root).unwrap();
    }
}
