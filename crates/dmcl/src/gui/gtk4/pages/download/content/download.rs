//! 内容下载页的下载侧：实例目录监听、内容更改确认与任务提交。

use std::path::{Path, PathBuf};
use std::time::Duration;

use relm4::adw::prelude::*;
use relm4::prelude::*;

use dmcl_cache::FILE_HASH_CACHE;
use dmcl_content::{ChangeContext, ChangeRoot, ContentType};
use dmcl_mirror::Source;
use dmcl_task::CancelHandle;
use dmcl_watch::{Event, EventKind, WatchSpec, WatchTarget, Watcher};

use super::apply::{change_task_name, download_items_for_plan, download_plan_task};
use super::detail::DetailOut;
use super::{ContentCmd, ContentDownloadPage, ContentMsg, download_tab_title};
use crate::gui::gtk4::pages::settings::effective_game_dir;
use crate::gui::gtk4::widgets::content_change::{ChangeDialog, ChangeDialogInit, ChangeDialogOut};

/// 内容目录事件合并成一次失效通知的静默期。
const WATCH_DELAY: Duration = Duration::from_millis(200);

/// 监听任务的取消句柄；丢弃时中止目录监听。
pub(super) struct WatchHandle {
    cancel: CancelHandle,
}

impl Drop for WatchHandle {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

#[derive(Debug)]
pub(crate) enum DownloadMsg {
    SetInstance { name: String },
    DetailOut(DetailOut),
    ChangeOut(ChangeDialogOut),
}

impl ContentDownloadPage {
    pub(super) fn handle_download(&mut self, message: DownloadMsg, sender: ComponentSender<Self>) {
        match message {
            DownloadMsg::SetInstance { name } => self.handle_set_instance(name, &sender),
            DownloadMsg::DetailOut(out) => self.handle_detail_out(out, &sender),
            DownloadMsg::ChangeOut(out) => self.handle_change_out(out, &sender),
        }
    }

    fn handle_set_instance(&mut self, name: String, sender: &ComponentSender<Self>) {
        let (game_dir, _) = {
            let config = self.config.read();
            effective_game_dir(&config, &self.reference.root, &name)
        };
        let install_dir = game_dir.join(self.kind.dir());
        let dir_changed = install_dir != self.install_dir;
        self.reference.name = name;
        self.install_dir = install_dir;
        if dir_changed {
            self.close_change_dialog();
            self.close_detail_dialog();
            self.restart_watch(sender);
        }
        self.tab
            .set_title(&download_tab_title(self.kind, &self.reference.name));
    }

    fn handle_detail_out(&mut self, out: DetailOut, sender: &ComponentSender<Self>) {
        match out {
            DetailOut::Chosen { summary, version } => {
                if self.change_dialog.is_some() {
                    self.shell
                        .page_toast(&self.page_toast, "请先处理内容更改确认");
                    return;
                }
                let task_name = format!("下载 {}", summary.name);
                let context = ChangeContext {
                    providers: (*self.providers).clone(),
                    kind: self.kind,
                    install_dir: self.install_dir.clone(),
                    game_version: self.instance_game_version.clone(),
                    loader: self.instance_loader.clone(),
                };
                let controller = ChangeDialog::builder()
                    .launch(ChangeDialogInit {
                        window: self.window.clone(),
                        title: task_name,
                        reference: self.reference.clone(),
                        context,
                        roots: vec![ChangeRoot {
                            summary: *summary,
                            version: *version,
                        }],
                        source: self.source.clone(),
                        icons: std::sync::Arc::clone(&self.icons),
                    })
                    .forward(sender.input_sender(), |out| {
                        ContentMsg::Download(DownloadMsg::ChangeOut(out))
                    });
                self.change_dialog = Some(controller);
            }
            DetailOut::Closed => self.detail_dialog = None,
        }
    }

    fn handle_change_out(&mut self, out: ChangeDialogOut, sender: &ComponentSender<Self>) {
        match out {
            ChangeDialogOut::Submit { session, plan } => {
                let task_name = change_task_name(&session, &plan, self.kind, "下载");
                self.submit_plan(&session, &plan, task_name, sender);
            }
            ChangeDialogOut::Closed => {
                self.change_dialog = None;
            }
        }
    }

    fn submit_plan(
        &mut self,
        session: &dmcl_content::ChangeSession,
        plan: &dmcl_content::ApplyPlan,
        task_name: String,
        sender: &ComponentSender<Self>,
    ) {
        let (source, game, curseforge_api_key) = self.download_setup();
        let items =
            match download_items_for_plan(session, plan, &source, curseforge_api_key.as_deref()) {
                Ok(items) => items,
                Err(err) => {
                    self.shell
                        .page_toast(&self.page_toast, &format!("无法提交下载：{err:#}"));
                    return;
                }
            };
        let graph = match download_plan_task(
            game,
            items,
            plan.cleanup.clone(),
            self.reference.clone(),
            task_name.clone(),
        ) {
            Ok(graph) => graph,
            Err(err) => {
                self.shell
                    .page_toast(&self.page_toast, &format!("无法提交下载：{err:#}"));
                return;
            }
        };
        let handle = self.shell.run(task_name, graph);
        sender.command(move |out, _| async move {
            if let Ok(outcome) = handle.finished().await
                && let Some(error) = outcome.cleanup_error.as_ref()
            {
                let _ = out.send(ContentCmd::CleanupFailed(error.clone()));
            }
        });
        self.shell
            .page_toast(&self.page_toast, "已提交内容更改任务");
    }

    fn close_change_dialog(&mut self) {
        if let Some(dialog) = self.change_dialog.take() {
            dialog.widget().close();
        }
    }

    fn close_detail_dialog(&mut self) {
        if let Some(dialog) = self.detail_dialog.take() {
            dialog.widget().close();
        }
    }

    pub(super) fn restart_watch(&mut self, sender: &ComponentSender<Self>) {
        let cancel = CancelHandle::default();
        let task_cancel = cancel.clone();
        let install_dir = self.install_dir.clone();
        let kind = self.kind;
        self.watch = Some(WatchHandle { cancel });
        sender.command(move |out, shutdown| async move {
            tokio::select! {
                _ = task_cancel.cancelled() => {}
                _ = shutdown.wait() => {}
                _ = watch_install_dir(install_dir, kind, out) => {}
            }
        });
    }

    /// 下载配置：下载源、文件选项与 CurseForge key。
    fn download_setup(&self) -> (Source, dmcl_game::GameFilesOptions, Option<String>) {
        let config = self.config.read();
        let source = config.download_source();
        let game = config.game_files_options(source.clone());
        let curseforge_api_key =
            dmcl_content::effective_api_key(config.download.curseforge_api_key())
                .map(str::to_owned);
        (source, game, curseforge_api_key)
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

async fn watch_install_dir(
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
