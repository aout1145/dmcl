//! 主页的状态转换、启动 / 停止流程与对话框生命周期。

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use dmcl_game::VersionRef;
use dmcl_launch::GameSession;
use relm4::prelude::*;

use crate::pages::download::modpack::{
    ModpackImportDialog, ModpackImportInit, ModpackImportOut, choose_modpack_file,
};
use crate::widgets::instance_icon::InstanceIcon;
use dmcl_config::{LaunchConfig, LoadedInstanceConfig};

use super::category_section::{CategorySectionInit, group_instances};
use super::crash_report::{CrashReport, CrashReportDialog, CrashReportInit, CrashReportOut};
use super::create_instance::{CreateInstanceDialog, CreateInstanceOut};
use super::instance_card::{CardMsg, InstanceCardInit};
use super::instance_warning::{InstanceWarningDialog, InstanceWarningInit, InstanceWarningOut};
use super::java;
use super::message::{HomeCmd, HomeMsg, InstanceEntry, LaunchOutcome};
use super::state::{InstanceState, StopAction};
use super::watch::{visible_versions, watch_versions};
use super::{HomePage, PendingWarning};

/// 停止游戏时等待优雅退出的最长时间，超时后强制结束。
const STOP_GRACE: Duration = Duration::from_secs(10);

impl HomePage {
    pub(super) fn start_watch(&self, sender: &ComponentSender<Self>) {
        let root = self.root_path.clone();
        sender.command(move |tx, shutdown| {
            shutdown
                .register(watch_versions(root, tx))
                .drop_on_shutdown()
        });
    }

    pub(super) fn start_reload(&mut self, sender: &ComponentSender<Self>) {
        self.loading = true;
        self.reload_generation = self.reload_generation.wrapping_add(1);
        let generation = self.reload_generation;
        let root = self.root_path.clone();
        sender.oneshot_command(async move {
            let result = super::watch::load_instances(&root)
                .await
                .map_err(|err| format!("{err:#}"));
            HomeCmd::Loaded { generation, result }
        });
    }

    pub(super) fn handle_loaded(
        &mut self,
        generation: u64,
        result: Result<Vec<InstanceEntry>, String>,
    ) {
        if generation != self.reload_generation {
            return;
        }
        self.loading = false;
        match result {
            Ok(instances) => {
                self.installed = instances
                    .iter()
                    .map(|instance| instance.name.clone())
                    .collect();
                let old_icons = std::mem::take(&mut self.icons);
                for instance in &instances {
                    self.icons
                        .insert(instance.name.clone(), instance.icon.clone());
                }
                for instance in instances {
                    self.categories.insert(instance.name, instance.category);
                }
                // 自定义图标覆盖写同一路径时枚举值仍相同，存在自定义图标就重建卡片。
                let icons_changed = old_icons != self.icons
                    || self
                        .icons
                        .values()
                        .any(|icon| matches!(icon, InstanceIcon::File(_)));
                self.sync_sections(icons_changed);
            }
            Err(err) => self
                .shell
                .page_toast(&self.page_toast, &format!("读取已安装版本失败：{err}")),
        }
    }

    pub(super) fn select(&mut self, name: String) {
        self.selected = Some(name);
        self.refresh_cards();
    }

    pub(super) fn deselect(&mut self) {
        self.selected = None;
        self.refresh_cards();
    }

    pub(super) fn launch_instance(&mut self, name: String, sender: &ComponentSender<Self>) {
        match self.runtimes.state_of(&name) {
            InstanceState::Idle => self.request_start(name, sender),
            InstanceState::Starting => self
                .shell
                .page_toast(&self.page_toast, &format!("{name} 正在启动")),
            InstanceState::Running => self
                .shell
                .page_toast(&self.page_toast, &format!("{name} 已在运行")),
            InstanceState::Stopping => self
                .shell
                .page_toast(&self.page_toast, &format!("{name} 正在停止")),
        }
    }

    pub(super) fn toggle_selected(&mut self, sender: &ComponentSender<Self>) {
        let Some(name) = self.selected.clone() else {
            return;
        };
        match self.runtimes.state_of(&name) {
            InstanceState::Idle => self.request_start(name, sender),
            InstanceState::Starting | InstanceState::Running => self.stop_instance(&name),
            InstanceState::Stopping => {}
        }
    }

    /// 异步读取实例配置；有警告先弹确认框，否则直接开始。
    ///
    /// 读取完成前就占住该实例的 `Starting` 状态，避免重复点击并发启动。
    pub(super) fn handle_config_loaded(
        &mut self,
        name: String,
        token: u64,
        loaded: LoadedInstanceConfig,
        sender: &ComponentSender<Self>,
    ) {
        if !self.runtimes.is_loading_config(&name, token) {
            return;
        }
        if let Some(error) = loaded.error {
            self.pending_warnings.push_back(PendingWarning {
                name,
                token,
                launch: loaded.launch,
                error,
            });
            self.open_next_warning(sender);
        } else {
            self.begin_start(name, token, loaded.launch, sender);
        }
    }

    pub(super) fn launch_confirmed(
        &mut self,
        name: String,
        token: u64,
        launch: LaunchConfig,
        sender: &ComponentSender<Self>,
    ) {
        if self.runtimes.is_loading_config(&name, token) {
            self.begin_start(name, token, launch, sender);
        }
    }

    pub(super) fn launch_cancelled(&mut self, name: &str, token: u64) {
        if self.runtimes.remove_loading_config(name, token) {
            self.sync_sections(false);
        }
    }

    fn request_start(&mut self, name: String, sender: &ComponentSender<Self>) {
        let token = self.next_launch_token;
        self.next_launch_token = self.next_launch_token.wrapping_add(1);
        self.runtimes.start_config_load(name.clone(), token);
        self.sync_sections(false);

        let config = self.config.read().clone();
        let root = self.root_path.clone();
        sender.oneshot_command(async move {
            let loaded = config.load_instance(&root, &name).await;
            HomeCmd::ConfigLoaded {
                name,
                token,
                loaded,
            }
        });
    }

    pub(super) fn begin_start(
        &mut self,
        name: String,
        token: u64,
        launch: LaunchConfig,
        sender: &ComponentSender<Self>,
    ) {
        let chain = match self.launch_chain(&name, &launch) {
            Ok(chain) => chain,
            Err(err) => {
                if self.runtimes.remove_loading_config(&name, token) {
                    self.sync_sections(false);
                }
                self.shell
                    .global_toast(&format!("启动 {name} 失败：{err:#}"));
                return;
            }
        };
        let cancel = chain.cancel_handle();
        if !self.runtimes.begin_launch(&name, token, cancel) {
            return;
        }
        self.sync_sections(false);

        // 启动链在单任务状态对话框里展示进度，任务同时进入完整任务列表。
        let handle = self.shell.run_in_dialog(format!("启动 {name}"), chain);
        // 这个任务随组件常驻：关闭标签后启动链继续跑，结果仍会回到主页。只有程序退出时
        // 命令被取消，GameSession 随命令一起丢弃，游戏进程继续独立运行。
        sender.oneshot_command(async move {
            let outcome = match handle.finished_detailed().await {
                Ok(session) => match Arc::try_unwrap(session) {
                    Ok(session) => LaunchOutcome::Launched(session),
                    Err(_) => LaunchOutcome::Failed,
                },
                Err(error) if error.requires_login => LaunchOutcome::LoginRequired(launch),
                Err(_) => LaunchOutcome::Failed,
            };
            HomeCmd::LaunchFinished {
                name,
                token,
                outcome,
            }
        });
    }

    /// 拼出本 root 的启动链。
    fn launch_chain(
        &self,
        name: &str,
        launch: &LaunchConfig,
    ) -> anyhow::Result<dmcl_task::TaskGraph<GameSession>> {
        let version = VersionRef::new(self.root_path.clone(), name);
        let java = Arc::new(java::GuiJavaResolver {
            choice: launch.java.clone(),
            config: self.config.clone(),
        });
        let config = self.config.read();
        let hook = Arc::new(java::GuiJavaInstalledHook);
        let (chain, game, game_dir, mut process) =
            config.launch_options(launch, version, java, Some(hook))?;
        // GUI 捕获本次会话的输出，异常退出时用它显示完整日志并导出。
        process.log_path = Some(dmcl_launch::session_log_path(name));
        let files = Arc::new(config.game_files_options(config.download_source()));
        let jre = config.launch_jre_auto_install(launch);
        Ok(dmcl_launch::launch_chain(
            chain, game, game_dir, process, files, jre,
        ))
    }

    pub(super) fn handle_launch_finished(
        &mut self,
        name: String,
        token: u64,
        outcome: LaunchOutcome,
        sender: &ComponentSender<Self>,
    ) {
        match outcome {
            LaunchOutcome::Launched(session) => self.on_launched(name, token, session, sender),
            LaunchOutcome::Failed => {
                if self.runtimes.on_launch_failed(&name, token) {
                    self.sync_sections(false);
                }
            }
            LaunchOutcome::LoginRequired(launch) => {
                self.handle_launch_login_required(name, token, launch, sender)
            }
        }
    }

    fn on_launched(
        &mut self,
        name: String,
        token: u64,
        session: GameSession,
        sender: &ComponentSender<Self>,
    ) {
        let Some(start) = self.runtimes.on_launched(&name, token) else {
            return;
        };
        self.sync_sections(false);
        if start.stop_immediately {
            start.stop.notify_one();
        }
        let stop = start.stop;
        sender.command(move |tx, shutdown| {
            shutdown
                .register(async move {
                    let GameSession {
                        mut monitor,
                        launch,
                    } = session;
                    let (stopped, status) = tokio::select! {
                        status = monitor.wait() => (false, status),
                        _ = stop.notified() => (true, monitor.stop(STOP_GRACE).await),
                    };
                    let status = status.map_err(|err| format!("{err:#}"));
                    let log_path = monitor.log_path().map(Path::to_path_buf);
                    let _ = tx.send(HomeCmd::MonitorExited {
                        name,
                        stopped,
                        status,
                        launch,
                        log_path,
                    });
                })
                .drop_on_shutdown()
        });
    }

    pub(super) fn stop_instance(&mut self, name: &str) {
        match self.runtimes.stop(name) {
            StopAction::None => {}
            StopAction::RemoveConfig => self.sync_sections(false),
            StopAction::CancelLaunch(cancel) => {
                cancel.cancel();
                self.sync_sections(false);
            }
            StopAction::StopProcess(stop) => {
                stop.notify_one();
                self.sync_sections(false);
            }
        }
    }

    pub(super) fn handle_monitor_exited(
        &mut self,
        name: String,
        stopped: bool,
        status: Result<std::process::ExitStatus, String>,
        launch: Arc<dmcl_launch::PreparedLaunch>,
        log_path: Option<std::path::PathBuf>,
        sender: &ComponentSender<Self>,
    ) {
        if !self.runtimes.on_monitor_exited(&name) {
            return;
        }
        self.sync_sections(false);
        if stopped {
            self.shell.global_toast(&format!("{name} 已停止"));
        } else if matches!(&status, Ok(status) if status.success()) {
            self.shell.global_toast(&format!("{name} 已退出"));
        } else {
            let report = CrashReport {
                instance: name,
                exit: dmcl_crash_analysis::Exit::from_status(&status),
                launch,
                log_path,
            };
            self.queue_crash_report(report, sender);
        }
    }

    /// 同步分组与卡片：只有可见版本集合、分组或图标变化时才重建；状态与选中只发消息刷新。
    pub(super) fn sync_sections(&mut self, rebuild: bool) {
        let active = self.runtimes.active_names();
        let names = visible_versions(&self.installed, active);
        if self
            .selected
            .as_ref()
            .is_some_and(|selected| !names.contains(selected))
        {
            self.selected = None;
        }
        let entries: Vec<(String, Option<String>)> = names
            .into_iter()
            .map(|name| {
                let category = self.categories.get(&name).cloned().flatten();
                (name, category)
            })
            .collect();
        let groups = group_instances(entries);
        if !rebuild && self.sections_match(&groups) {
            self.refresh_cards();
        } else {
            self.rebuild_sections(&groups);
        }
    }

    fn sections_match(&self, groups: &[(String, Vec<String>)]) -> bool {
        if self.sections.len() != groups.len() {
            return false;
        }
        groups.iter().enumerate().all(|(index, (title, names))| {
            self.sections.get(index).is_some_and(|section| {
                section.title == *title
                    && section.cards.len() == names.len()
                    && names.iter().enumerate().all(|(card_index, name)| {
                        section
                            .cards
                            .get(card_index)
                            .is_some_and(|card| card.name.as_str() == name.as_str())
                    })
            })
        })
    }

    fn rebuild_sections(&mut self, groups: &[(String, Vec<String>)]) {
        let selected = self.selected.clone();
        let inits: Vec<CategorySectionInit> = groups
            .iter()
            .map(|(title, names)| {
                let cards = names
                    .iter()
                    .map(|name| InstanceCardInit {
                        name: name.clone(),
                        state: self.runtimes.state_of(name),
                        selected: selected.as_deref() == Some(name.as_str()),
                        icon: self.icons.get(name).cloned(),
                    })
                    .collect();
                CategorySectionInit {
                    title: title.clone(),
                    cards,
                }
            })
            .collect();
        let mut guard = self.sections.guard();
        guard.clear();
        for init in inits {
            guard.push_back(init);
        }
    }

    fn refresh_cards(&mut self) {
        let selected = self.selected.as_deref();
        for section in self.sections.iter() {
            for (card_index, card) in section.cards.iter().enumerate() {
                let state = self.runtimes.state_of(&card.name);
                let is_selected = selected == Some(card.name.as_str());
                section.cards.send(
                    card_index,
                    CardMsg::Sync {
                        state,
                        selected: is_selected,
                    },
                );
            }
        }
    }

    /// 当前已安装实例用到的分类，去重排序后给新建实例页做输入建议。
    pub(super) fn category_names(&self) -> Vec<String> {
        let mut categories: Vec<String> = self
            .installed
            .iter()
            .filter_map(|name| self.categories.get(name).cloned().flatten())
            .collect();
        categories.sort();
        categories.dedup();
        categories
    }

    /// 操作栏上的实例名；没有选中时为空串（操作栏此时隐藏）。
    pub(super) fn selected_name(&self) -> &str {
        self.selected.as_deref().unwrap_or_default()
    }

    fn action_state(&self) -> Option<InstanceState> {
        self.selected
            .as_deref()
            .map(|name| self.runtimes.state_of(name))
    }

    pub(super) fn action_text(&self) -> &'static str {
        match self.action_state() {
            Some(InstanceState::Starting) => "取消",
            Some(InstanceState::Running) => "停止",
            Some(InstanceState::Stopping) => "停止中…",
            _ => "启动",
        }
    }

    pub(super) fn action_icon(&self) -> &'static str {
        match self.action_state() {
            Some(InstanceState::Starting) => "process-stop-symbolic",
            Some(InstanceState::Running) => "media-playback-stop-symbolic",
            Some(InstanceState::Stopping) => "content-loading-symbolic",
            _ => "media-playback-start-symbolic",
        }
    }

    pub(super) fn action_enabled(&self) -> bool {
        !matches!(self.action_state(), Some(InstanceState::Stopping))
    }

    /// 选择「导入」后直接弹文件向导，选好文件再打开导入模态对话框。
    pub(super) fn pick_modpack(&mut self, sender: &ComponentSender<Self>) {
        let input = sender.input_sender().clone();
        choose_modpack_file(move |path| {
            let _ = input.send(HomeMsg::ModpackPicked(path));
        });
    }

    pub(super) fn open_modpack_dialog(&mut self, path: PathBuf, sender: &ComponentSender<Self>) {
        if self.modpack_dialog.is_some() {
            return;
        }
        let dialog = ModpackImportDialog::builder()
            .launch(ModpackImportInit {
                shell: Rc::clone(&self.shell),
                root_path: self.root_path.clone(),
                categories: self.category_names(),
                path,
                cleanup_dir: None,
                icon_url: None,
                origin: None,
            })
            .forward(sender.input_sender(), |out| match out {
                ModpackImportOut::Submitted | ModpackImportOut::Closed => {
                    HomeMsg::ModpackDialogClosed
                }
            });
        self.modpack_dialog = Some(dialog);
    }

    pub(super) fn open_create_dialog(&mut self, sender: &ComponentSender<Self>) {
        if self.create_dialog.is_some() {
            return;
        }
        let dialog =
            CreateInstanceDialog::builder()
                .launch(())
                .forward(sender.input_sender(), |out| match out {
                    CreateInstanceOut::CreateCustom => HomeMsg::CreateCustom,
                    CreateInstanceOut::ImportModpack => HomeMsg::ImportModpack,
                    CreateInstanceOut::BrowseModpacks => HomeMsg::BrowseModpacks,
                    CreateInstanceOut::Closed => HomeMsg::CreateDialogClosed,
                });
        self.create_dialog = Some(dialog);
    }

    fn open_next_warning(&mut self, sender: &ComponentSender<Self>) {
        if self.warning_dialog.is_some() {
            return;
        }
        let Some(pending) = self.pending_warnings.pop_front() else {
            return;
        };
        let init = InstanceWarningInit {
            name: pending.name,
            token: pending.token,
            launch: pending.launch,
            error: pending.error,
        };
        let dialog =
            InstanceWarningDialog::builder()
                .launch(init)
                .forward(sender.input_sender(), |out| match out {
                    InstanceWarningOut::Continue {
                        name,
                        token,
                        launch,
                    } => HomeMsg::LaunchConfirmed {
                        name,
                        token,
                        launch,
                    },
                    InstanceWarningOut::Cancelled { name, token } => {
                        HomeMsg::LaunchCancelled { name, token }
                    }
                    InstanceWarningOut::Closed => HomeMsg::WarningDialogClosed,
                });
        self.warning_dialog = Some(dialog);
    }

    pub(super) fn close_warning_dialog(&mut self, sender: &ComponentSender<Self>) {
        self.warning_dialog = None;
        self.open_next_warning(sender);
    }

    fn queue_crash_report(&mut self, report: CrashReport, sender: &ComponentSender<Self>) {
        self.pending_crashes.push_back(report);
        self.open_next_crash(sender);
    }

    fn open_next_crash(&mut self, sender: &ComponentSender<Self>) {
        if self.crash_dialog.is_some() {
            return;
        }
        let Some(report) = self.pending_crashes.pop_front() else {
            return;
        };
        let init = CrashReportInit { report };
        let dialog = CrashReportDialog::builder().launch(init).forward(
            sender.input_sender(),
            |out| match out {
                CrashReportOut::ExportFinished(result) => HomeMsg::CrashExportFinished(result),
                CrashReportOut::Closed => HomeMsg::CrashDialogClosed,
            },
        );
        self.crash_dialog = Some(dialog);
    }

    pub(super) fn close_crash_dialog(&mut self, sender: &ComponentSender<Self>) {
        self.crash_dialog = None;
        self.open_next_crash(sender);
    }
}
