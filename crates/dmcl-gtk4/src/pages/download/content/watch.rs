//! 内容目录监听：内容文件变化后使哈希缓存失效并通知页面刷新已安装标记。

use std::path::{Path, PathBuf};
use std::time::Duration;

use dmcl_cache::FILE_HASH_CACHE;
use dmcl_content::ContentType;
use dmcl_task::CancelHandle;
use dmcl_watch::{Event, EventKind, WatchSpec, WatchTarget, Watcher};

use super::ContentCmd;

/// 内容目录事件合并成一次失效通知的静默期。
const WATCH_DELAY: Duration = Duration::from_millis(200);

/// 监听任务的取消句柄；丢弃时中止目录监听。
pub(super) struct WatchHandle {
    cancel: CancelHandle,
}

impl WatchHandle {
    pub(super) fn new(cancel: CancelHandle) -> Self {
        Self { cancel }
    }
}

impl Drop for WatchHandle {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

/// 只关心内容目录本身及其直接子项里的内容文件：增删、重命名或整体重写。
/// 下载过程中的 `.part` 等临时文件不会触发通知。
pub(crate) fn event_changes_content(event: &Event, content_dir: &Path, kind: ContentType) -> bool {
    let touches_content = event.paths.iter().any(|path| {
        path == content_dir
            || (path.parent() == Some(content_dir)
                && path
                    .file_name()
                    .is_some_and(|name| kind.matches_entry_name(&name.to_string_lossy())))
    });
    if !touches_content {
        return false;
    }
    matches!(
        event.kind,
        EventKind::Any
            | EventKind::Other
            | EventKind::Create
            | EventKind::Remove
            | EventKind::Modify
            | EventKind::ModifyData
            | EventKind::ModifyOther
            | EventKind::Rename
    )
}

/// 监听内容目录；变化后使进程级文件哈希缓存失效。
struct DownloadWatch {
    dir: PathBuf,
    kind: ContentType,
}

impl WatchSpec for DownloadWatch {
    fn targets(&self) -> Vec<WatchTarget> {
        vec![WatchTarget::directory(self.dir.clone())]
    }

    fn accepts(&self, event: &Event) -> bool {
        event_changes_content(event, &self.dir, self.kind)
    }
}

pub(super) async fn watch_install_dir(
    install_dir: PathBuf,
    kind: ContentType,
    out: relm4::Sender<ContentCmd>,
) {
    let policy = DownloadWatch {
        dir: install_dir,
        kind,
    };
    let mut watcher = match Watcher::new(WATCH_DELAY, policy) {
        Ok(watcher) => watcher,
        Err(_) => return,
    };
    loop {
        match watcher.next_change().await {
            Ok(paths) => {
                FILE_HASH_CACHE.invalidate_changed(&paths);
                let _ = out.send(ContentCmd::ContentDirChanged);
            }
            Err(_) => return,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn watch_event(kind: EventKind, path: &str) -> Event {
        Event {
            paths: vec![PathBuf::from(path)],
            kind,
        }
    }

    #[test]
    fn watcher_only_cares_about_content_entries() {
        let mods = Path::new("/game/mods");
        let created = watch_event(EventKind::Create, "/game/mods/example.jar");
        let nested = watch_event(EventKind::Create, "/game/mods/extra/example.jar");
        let accessed = watch_event(EventKind::Access, "/game/mods/example.jar");
        let unrelated = watch_event(EventKind::Create, "/game/logs/latest.log");
        let partial = watch_event(EventKind::Create, "/game/mods/example.jar.part");
        let content_dir = watch_event(EventKind::Create, "/game/mods");

        assert!(event_changes_content(&created, mods, ContentType::Mod));
        assert!(event_changes_content(&content_dir, mods, ContentType::Mod));
        assert!(!event_changes_content(&nested, mods, ContentType::Mod));
        assert!(!event_changes_content(&accessed, mods, ContentType::Mod));
        assert!(!event_changes_content(&unrelated, mods, ContentType::Mod));
        assert!(!event_changes_content(&partial, mods, ContentType::Mod));

        let packs = Path::new("/game/resourcepacks");
        let pack = watch_event(EventKind::Create, "/game/resourcepacks/pack.zip");
        let pack_dir = watch_event(EventKind::Create, "/game/resourcepacks/My.Pack");
        let partial_pack = watch_event(EventKind::Create, "/game/resourcepacks/pack.zip.part");
        assert!(event_changes_content(
            &pack,
            packs,
            ContentType::ResourcePack
        ));
        assert!(event_changes_content(
            &pack_dir,
            packs,
            ContentType::ResourcePack
        ));
        assert!(!event_changes_content(
            &partial_pack,
            packs,
            ContentType::ResourcePack
        ));
    }
}
