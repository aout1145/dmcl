//! 内容下载页的安装侧：内容更改确认与任务提交。

use relm4::adw::prelude::*;
use relm4::prelude::*;

use dmcl_content::{ChangeContext, ChangeRoot, ProjectSummary, VersionSummary};
use dmcl_mirror::Source;

use super::apply::{change_task_name, download_items_for_plan, download_plan_task};
use super::watch::{WatchHandle, watch_install_dir};
use super::{ContentCmd, ContentDownloadPage, ContentMsg, download_tab_title};
use crate::pages::browse::content::ContentBrowserMsg;
use crate::pages::settings::effective_game_dir;
use crate::widgets::content_change::{ChangeDialog, ChangeDialogInit, ChangeDialogOut};
use crate::widgets::online_icon::icon_cache;

/// 页面持有的安装流程状态。
#[derive(Default)]
pub(super) struct InstallFlow {
    change_dialog: Option<Controller<ChangeDialog>>,
    watch: Option<WatchHandle>,
}

#[derive(Debug)]
pub(crate) enum InstallMsg {
    ChangeOut(ChangeDialogOut),
}

impl ContentDownloadPage {
    pub(super) fn handle_install(&mut self, message: InstallMsg, sender: &ComponentSender<Self>) {
        match message {
            InstallMsg::ChangeOut(out) => self.handle_change_out(out, sender),
        }
    }

    pub(super) fn handle_set_instance(&mut self, name: String, sender: &ComponentSender<Self>) {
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
            let _ = self.browser.sender().send(ContentBrowserMsg::CloseDetail);
            let context = ChangeContext {
                providers: (*self.providers).clone(),
                kind: self.kind,
                install_dir: self.install_dir.clone(),
                game_version: self.instance_game_version.clone(),
                loader: self.instance_loader.clone(),
            };
            let _ = self
                .browser
                .sender()
                .send(ContentBrowserMsg::SetInstalledContext(Some(context)));
            self.restart_watch(sender);
        }
        self.tab
            .set_title(&download_tab_title(self.kind, &self.reference.name));
    }

    pub(super) fn open_change_dialog(
        &mut self,
        summary: ProjectSummary,
        version: VersionSummary,
        sender: &ComponentSender<Self>,
    ) {
        if self.install.change_dialog.is_some() {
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
                roots: vec![ChangeRoot { summary, version }],
                source: self.source.clone(),
                icons: icon_cache(),
            })
            .forward(sender.input_sender(), |out| {
                ContentMsg::Install(InstallMsg::ChangeOut(out))
            });
        self.install.change_dialog = Some(controller);
    }

    fn handle_change_out(&mut self, out: ChangeDialogOut, sender: &ComponentSender<Self>) {
        match out {
            ChangeDialogOut::Submit { session, plan } => {
                let task_name = change_task_name(&session, &plan, self.kind, "下载");
                self.submit_plan(&session, &plan, task_name, sender);
            }
            ChangeDialogOut::Closed => {
                self.install.change_dialog = None;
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
        if let Some(dialog) = self.install.change_dialog.take() {
            dialog.widget().close();
        }
    }

    pub(super) fn restart_watch(&mut self, sender: &ComponentSender<Self>) {
        let cancel = dmcl_task::CancelHandle::default();
        let task_cancel = cancel.clone();
        let install_dir = self.install_dir.clone();
        let kind = self.kind;
        self.install.watch = Some(WatchHandle::new(cancel));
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
