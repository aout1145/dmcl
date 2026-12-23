//! 内容下载页的下载侧：实例目录监听、待解析选择、待下载列表与任务提交。

use std::path::{Path, PathBuf};
use std::time::Duration;

use relm4::adw::prelude::*;
use relm4::prelude::*;

use dmcl_cache::FILE_HASH_CACHE;
use dmcl_content::{
    ContentContext, ContentType, ProjectSummary, ProjectVersion, Relation, ResolvedContent,
    Resolver,
};
use dmcl_game::InstanceLock;
use dmcl_mirror::Source;
use dmcl_task::CancelHandle;
use dmcl_watch::{Event, EventKind, WatchSpec, WatchTarget, Watcher};

use super::detail::DetailOut;
use super::pending::{PendingDialog, PendingInit, PendingMsg, PendingOut, PendingStage};
use super::resolve::{ResolveDownloadInit, download_items, download_task, resolve_download_task};
use super::{ContentCmd, ContentDownloadPage, ContentMsg, download_tab_title};
use crate::config::ContentDownloadMode;
use crate::gui::gtk4::pages::settings::effective_game_dir;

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

/// 进行中的依赖解析：代次用于丢弃过期结果，丢弃时取消任务以释放实例锁。
pub(super) struct ActiveParse {
    id: u64,
    cancel: CancelHandle,
}

impl Drop for ActiveParse {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

/// 当前待下载列表窗口；窗口关闭回调带着代次回来，不能清掉之后新建的窗口。
pub(super) struct PendingDialogHandle {
    id: u64,
    controller: Controller<PendingDialog>,
}

/// 待解析依赖的用户选择：根版本与勾选的可选依赖。
#[derive(Clone)]
pub(super) struct PendingSelection {
    pub(super) summary: ProjectSummary,
    pub(super) version: ProjectVersion,
    pub(super) optional: Vec<Relation>,
}

#[derive(Debug)]
pub(crate) enum DownloadMsg {
    SetInstance { name: String },
    DetailOut(DetailOut),
    FabClicked,
    PendingOut(PendingOut),
}

/// 下载侧后台命令结果。
#[derive(Debug)]
pub(crate) enum DownloadCmd {
    PendingResolved {
        result: Result<Vec<ResolvedContent>, String>,
        parse_id: u64,
    },
    PendingStage {
        parse_id: u64,
        stage: PendingStage,
    },
}

impl ContentDownloadPage {
    pub(super) fn has_pending_activity(&self) -> bool {
        self.mode == ContentDownloadMode::Confirm
            && (!self.pending.is_empty()
                || !self.unresolved.is_empty()
                || self.active_parse.is_some())
    }

    pub(super) fn handle_download(&mut self, message: DownloadMsg, sender: ComponentSender<Self>) {
        match message {
            DownloadMsg::SetInstance { name } => self.handle_set_instance(name, &sender),
            DownloadMsg::DetailOut(out) => self.handle_detail_out(out, &sender),
            DownloadMsg::FabClicked => self.handle_fab_clicked(&sender),
            DownloadMsg::PendingOut(out) => self.handle_pending_out(out),
        }
    }

    fn handle_set_instance(&mut self, name: String, sender: &ComponentSender<Self>) {
        let (game_dir, _) = {
            let config = self.config.read();
            effective_game_dir(&config, &self.reference.root, &name)
        };
        let install_dir = game_dir.join(self.kind.dir());
        let dir_changed = install_dir != self.install_dir;
        let changed = name != self.reference.name || dir_changed;
        self.reference.name = name;
        self.install_dir = install_dir;
        if changed {
            self.cancel_pending_resolution();
            if self.pending_dialog.is_some() && !self.unresolved.is_empty() {
                self.close_pending_dialog();
            }
        }
        if dir_changed {
            self.restart_watch(sender);
        }
        self.tab
            .set_title(&download_tab_title(self.kind, &self.reference.name));
    }

    fn handle_detail_out(&mut self, out: DetailOut, sender: &ComponentSender<Self>) {
        match out {
            DetailOut::Chosen {
                summary,
                version,
                optional,
            } => match self.mode {
                ContentDownloadMode::NoConfirm => {
                    let task_name = format!("下载 {}", summary.name);
                    let (source, game, curseforge_api_key, concurrency) = self.download_setup();
                    let graph = resolve_download_task(ResolveDownloadInit {
                        providers: std::sync::Arc::clone(&self.providers),
                        kind: self.kind,
                        install_dir: self.install_dir.clone(),
                        reference: self.reference.clone(),
                        game_version: self.instance_game_version.clone(),
                        loader: self.instance_loader.clone(),
                        summary: *summary,
                        version: *version,
                        optional,
                        concurrency,
                        source,
                        curseforge_api_key,
                        game,
                        name: task_name.clone(),
                    });
                    match graph {
                        Ok(graph) => {
                            let _ = self.shell.run(task_name, graph);
                        }
                        Err(err) => {
                            self.shell
                                .page_toast(&self.page_toast, &format!("无法提交下载：{err:#}"));
                        }
                    }
                }
                ContentDownloadMode::Confirm => {
                    if self.active_parse.is_some() {
                        self.shell
                            .page_toast(&self.page_toast, "正在解析依赖，请稍候");
                        return;
                    }
                    self.unresolved.push(PendingSelection {
                        summary: *summary,
                        version: *version,
                        optional,
                    });
                    let total = self.pending.len() + self.unresolved.len();
                    if self.pending_dialog.is_some() {
                        self.start_pending_resolution(sender);
                    }
                    self.shell.page_toast(
                        &self.page_toast,
                        &format!("已加入待下载列表，当前共 {total} 项待下载"),
                    );
                }
            },
            DetailOut::Closed => self.detail_dialog = None,
        }
    }

    fn handle_fab_clicked(&mut self, sender: &ComponentSender<Self>) {
        if let Some(dialog) = &self.pending_dialog {
            let _ = dialog.controller.sender().send(PendingMsg::Present);
            return;
        }
        let needs_resolve = !self.unresolved.is_empty();
        let stage = if needs_resolve {
            PendingStage::LockingInstance
        } else {
            PendingStage::Ready
        };
        let dialog_id = self.fresh_token();
        let controller = PendingDialog::builder()
            .launch(PendingInit {
                id: dialog_id,
                window: self.window.clone(),
                providers: std::sync::Arc::clone(&self.providers),
                pending: self.pending.clone(),
                stage,
                source: self.source.clone(),
                icons: std::sync::Arc::clone(&self.icons),
                game_version: self.game_version.clone(),
                loader: if self.kind == ContentType::Mod {
                    self.loader.clone()
                } else {
                    None
                },
                kind: self.kind,
            })
            .forward(sender.input_sender(), |out| {
                ContentMsg::Download(DownloadMsg::PendingOut(out))
            });
        self.pending_dialog = Some(PendingDialogHandle {
            id: dialog_id,
            controller,
        });
        if needs_resolve {
            self.start_pending_resolution(sender);
        }
    }

    fn handle_pending_out(&mut self, out: PendingOut) {
        match out {
            PendingOut::Remove(index) => {
                if self.active_parse.is_none()
                    && self.unresolved.is_empty()
                    && index < self.pending.len()
                {
                    self.pending.remove(index);
                    self.sync_pending_dialog();
                }
            }
            PendingOut::Replace { index, version } => {
                if self.active_parse.is_none()
                    && self.unresolved.is_empty()
                    && let Some(item) = self.pending.get_mut(index)
                {
                    item.version = *version;
                    self.sync_pending_dialog();
                }
            }
            PendingOut::Submit => {
                if self.active_parse.is_none() && self.unresolved.is_empty() {
                    self.submit_downloads();
                }
            }
            PendingOut::Closed(id) => {
                if self
                    .pending_dialog
                    .as_ref()
                    .is_some_and(|dialog| dialog.id == id)
                {
                    self.pending_dialog = None;
                    self.cancel_pending_resolution();
                }
            }
        }
    }

    pub(super) fn handle_download_cmd(
        &mut self,
        message: DownloadCmd,
        _sender: ComponentSender<Self>,
    ) {
        match message {
            DownloadCmd::PendingResolved { result, parse_id } => {
                // 切换实例会作废在途解析。
                if self
                    .active_parse
                    .as_ref()
                    .is_none_or(|parse| parse.id != parse_id)
                {
                    return;
                }
                self.active_parse = None;
                match result {
                    Ok(pending) => {
                        self.pending = pending;
                        self.unresolved.clear();
                        self.sync_pending_dialog();
                        self.shell.page_toast(
                            &self.page_toast,
                            &format!("依赖解析完成，当前共 {} 项待下载", self.pending.len()),
                        );
                    }
                    Err(err) => {
                        self.close_pending_dialog();
                        self.shell
                            .page_toast(&self.page_toast, &format!("解析依赖失败：{err}"));
                    }
                }
            }
            DownloadCmd::PendingStage { parse_id, stage } => {
                if self
                    .active_parse
                    .as_ref()
                    .is_some_and(|parse| parse.id == parse_id)
                {
                    self.set_pending_dialog_stage(stage);
                }
            }
        }
    }

    pub(super) fn restart_watch(&mut self, sender: &ComponentSender<Self>) {
        let cancel = CancelHandle::default();
        let task_cancel = cancel.clone();
        let install_dir = self.install_dir.clone();
        let kind = self.kind;
        self.watch = Some(WatchHandle { cancel });
        sender.command(move |_out, shutdown| async move {
            tokio::select! {
                _ = task_cancel.cancelled() => {}
                _ = shutdown.wait() => {}
                _ = watch_install_dir(install_dir, kind) => {}
            }
        });
    }

    fn fresh_token(&mut self) -> u64 {
        self.next_token += 1;
        self.next_token
    }

    fn sync_pending_dialog(&self) {
        if let Some(dialog) = &self.pending_dialog {
            let _ = dialog
                .controller
                .sender()
                .send(PendingMsg::SetItems(self.pending.clone()));
        }
    }

    fn close_pending_dialog(&mut self) {
        if let Some(dialog) = self.pending_dialog.take() {
            dialog.controller.widget().close();
        }
    }

    fn set_pending_dialog_stage(&self, stage: PendingStage) {
        if let Some(dialog) = &self.pending_dialog {
            let _ = dialog.controller.sender().send(PendingMsg::SetStage(stage));
        }
    }

    /// 取消在途解析并释放其持有的任务与锁；待解析选择保留，下一次打开窗口重新解析。
    fn cancel_pending_resolution(&mut self) {
        self.active_parse = None;
    }

    /// 等待前一个下载任务结束后，统一解析所有未解析的选择。
    fn start_pending_resolution(&mut self, sender: &ComponentSender<Self>) {
        if self.active_parse.is_some() || self.unresolved.is_empty() {
            return;
        }
        let parse_id = self.fresh_token();
        self.set_pending_dialog_stage(PendingStage::LockingInstance);
        let providers = std::sync::Arc::clone(&self.providers);
        let kind = self.kind;
        let install_dir = self.install_dir.clone();
        let reference = self.reference.clone();
        let game_version = self.instance_game_version.clone();
        let loader = self.instance_loader.clone();
        let pending = self.pending.clone();
        let selections = self.unresolved.clone();
        let concurrency = self.config.read().download.max_connections.max(1);
        let cancel = CancelHandle::default();
        let task_cancel = cancel.clone();
        self.active_parse = Some(ActiveParse {
            id: parse_id,
            cancel,
        });
        sender.command(move |out, shutdown| async move {
            let stage_out = out.clone();
            let run = async {
                let _lock = InstanceLock::acquire(&reference).await;
                let _ = stage_out.send(ContentCmd::Download(DownloadCmd::PendingStage {
                    parse_id,
                    stage: PendingStage::Resolving,
                }));
                let result: Result<Vec<ResolvedContent>, String> = async {
                    let context = ContentContext {
                        providers: &providers,
                        kind,
                        install_dir: &install_dir,
                        game_version: game_version.as_deref(),
                        loader: loader.as_deref(),
                    };
                    let mut resolver = Resolver::new(context, concurrency);
                    let mut pending = pending;
                    for selection in selections {
                        resolver
                            .add(
                                &mut pending,
                                selection.summary,
                                selection.version,
                                &selection.optional,
                            )
                            .await
                            .map_err(|err| format!("{err:#}"))?;
                    }
                    Ok(pending)
                }
                .await;
                ContentCmd::Download(DownloadCmd::PendingResolved { result, parse_id })
            };
            tokio::select! {
                _ = task_cancel.cancelled() => {}
                _ = shutdown.wait() => {}
                cmd = run => {
                    let _ = out.send(cmd);
                }
            }
        });
    }

    fn download_setup(&self) -> (Source, dmcl_game::GameFilesOptions, Option<String>, usize) {
        let config = self.config.read();
        let source = config.download_source();
        let game = config.game_files_options(source.clone());
        let curseforge_api_key =
            dmcl_content::effective_api_key(config.download.curseforge_api_key())
                .map(str::to_owned);
        let concurrency = config.download.max_connections.max(1);
        (source, game, curseforge_api_key, concurrency)
    }

    /// 手动提交待下载列表：切到任务对话框并提示结果。
    fn submit_downloads(&mut self) {
        if self.pending.is_empty() || self.active_parse.is_some() || !self.unresolved.is_empty() {
            return;
        }
        let (source, game, curseforge_api_key, _) = self.download_setup();
        let items = match download_items(
            &self.pending,
            &self.install_dir,
            &source,
            curseforge_api_key.as_deref(),
        ) {
            Ok(items) => items,
            Err(err) => {
                self.shell
                    .page_toast(&self.page_toast, &format!("无法提交下载：{err:#}"));
                return;
            }
        };
        let count = self.pending.len();
        let task_name = format!("下载 {count} 个{}", super::content_kind_label(self.kind));
        let graph = match download_task(game, items, self.reference.clone(), task_name.clone()) {
            Ok(graph) => graph,
            Err(err) => {
                self.shell
                    .page_toast(&self.page_toast, &format!("无法提交下载：{err:#}"));
                return;
            }
        };
        let _ = self.shell.run(task_name, graph);
        self.pending.clear();
        self.sync_pending_dialog();
        self.shell.open_tasks();
        self.shell
            .page_toast(&self.page_toast, &format!("已提交 {count} 项下载任务"));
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

async fn watch_install_dir(install_dir: PathBuf, kind: ContentType) {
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
            Ok(paths) => FILE_HASH_CACHE.invalidate_changed(&paths),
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
