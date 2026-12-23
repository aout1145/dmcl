//! 本地内容升级流程：检查调度、确认队列与升级状态。

mod dialog;
mod task;

use std::collections::VecDeque;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use dmcl_content::{
    ContentType, ProjectRef, Providers, UpgradeCandidate, UpgradeCheck, UpgradePlan,
};
use dmcl_game::VersionRef;
use relm4::gtk::prelude::*;
use relm4::prelude::*;

use super::scan::RowInfo;
use super::{ContentMsg, ContentPageCmd};
use crate::gui::gtk4::app::shell::TaskHandle;
use crate::gui::gtk4::app::{ConfigRef, PageToast, Shell};
use crate::gui::gtk4::pages::download::content::{content_kind_label, download_task};
use crate::gui::gtk4::widgets::online_icon::icon_cache;
use dmcl_content::effective_api_key;

pub(crate) use dialog::UpgradeDialogOut;
pub(super) use dialog::{UpgradeDialog, UpgradeDialogInit};
pub(super) use task::{
    AvailableUpdate, CheckUpgradesInit, check_available_update, check_upgrades_task, download_items,
};

/// 升级流程执行所需的页面上下文；页面构造后传入，模块不回读页面状态。
pub(super) struct UpgradeContext {
    pub kind: ContentType,
    pub root_path: PathBuf,
    pub name: String,
    pub game_dir: PathBuf,
    pub providers: Arc<Providers>,
    pub config: ConfigRef,
    pub shell: Rc<Shell>,
    pub page_toast: PageToast,
    pub can_upgrade: bool,
    pub upgrade_blocked_text: &'static str,
    pub loading: bool,
    pub file_blocked_text: Option<&'static str>,
}

/// 升级流程收到的消息。
#[derive(Debug)]
pub(crate) enum UpgradeMsg {
    /// 检查并升级所有可升级内容。
    All,
    /// 检查详情窗口对应的内容更新。
    Row {
        path: PathBuf,
        cached_update: Option<Box<AvailableUpdate>>,
    },
    /// 升级确认对话框的结果。
    DialogOut(UpgradeDialogOut),
}

/// 一次检查更新覆盖的范围。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum UpgradeScope {
    All,
    Row(ProjectRef),
}

/// 已经启动的检查任务。
pub(super) struct CheckStarted {
    pub(super) id: u64,
    pub(super) handle: TaskHandle<UpgradeCheck>,
}

/// 正在进行的检查请求。
struct ActiveCheck {
    id: u64,
    scope: UpgradeScope,
}

/// 升级流程状态：只持有检查范围、确认框与升级计划。
#[derive(Default)]
pub(super) struct UpgradeFlow {
    /// 正在进行的检查；行检查可并行，全部检查占用所有行。id 用于丢弃作废结果。
    checks: Vec<ActiveCheck>,
    next_check_id: u64,
    /// 已提交升级任务，下载完成前不再接受新的升级 / 禁用操作。
    running: bool,
    dialog: Option<Controller<UpgradeDialog>>,
    plan: Option<UpgradePlan>,
    /// 已有确认框时暂存的检查结果，关闭后再依次展示。
    pending_checks: VecDeque<UpgradeCheck>,
}

impl UpgradeFlow {
    pub(super) fn is_running(&self) -> bool {
        self.running
    }

    pub(super) fn has_checks(&self) -> bool {
        !self.checks.is_empty()
    }

    pub(super) fn has_all_check(&self) -> bool {
        self.checks
            .iter()
            .any(|check| check.scope == UpgradeScope::All)
    }

    pub(super) fn has_dialog_or_pending(&self) -> bool {
        self.dialog.is_some() || !self.pending_checks.is_empty()
    }

    pub(super) fn flow_active(&self) -> bool {
        self.has_checks()
            || self.running
            || self.dialog.is_some()
            || !self.pending_checks.is_empty()
    }

    pub(super) fn row_enabled(
        &self,
        row: &RowInfo,
        can_upgrade: bool,
        global_blocked: bool,
    ) -> bool {
        if !can_upgrade || global_blocked || self.has_all_check() {
            return false;
        }
        let Some(identified) = row.identified.first() else {
            return true;
        };
        !self.checks.iter().any(|check| {
            matches!(&check.scope, UpgradeScope::Row(project) if project == &identified.project)
        })
    }

    pub(super) fn request_all(
        &mut self,
        rows: &[RowInfo],
        ctx: &UpgradeContext,
    ) -> Option<CheckStarted> {
        if !self.check_upgrade_available(ctx) {
            return None;
        }
        if ctx.loading {
            return None;
        }
        if let Some(text) = ctx.file_blocked_text {
            ctx.shell.page_toast(&ctx.page_toast, text);
            return None;
        }
        if self.running {
            ctx.shell.page_toast(&ctx.page_toast, "正在升级，请稍候");
            return None;
        }
        if self.has_dialog_or_pending() {
            ctx.shell.page_toast(&ctx.page_toast, "请先处理升级确认");
            return None;
        }
        if self.has_checks() {
            ctx.shell
                .page_toast(&ctx.page_toast, "正在检查更新，请稍候");
            return None;
        }
        let candidates: Vec<UpgradeCandidate> =
            rows.iter().filter_map(candidate_from_row).collect();
        if candidates.is_empty() {
            let text = if rows.is_empty() {
                "没有可升级的内容"
            } else {
                "没有可在线识别的内容，无法升级"
            };
            ctx.shell.page_toast(&ctx.page_toast, text);
            return None;
        }
        let task_name = format!("检查 {} {}更新", ctx.name, content_kind_label(ctx.kind));
        self.start_upgrade_check(candidates, task_name, UpgradeScope::All, None, ctx)
    }

    pub(super) fn request_row(
        &mut self,
        path: &std::path::Path,
        cached_update: Option<AvailableUpdate>,
        rows: &[RowInfo],
        ctx: &UpgradeContext,
    ) -> Option<CheckStarted> {
        if !self.check_upgrade_available(ctx) {
            return None;
        }
        if ctx.loading {
            ctx.shell
                .page_toast(&ctx.page_toast, "正在读取内容，请稍候");
            return None;
        }
        if let Some(text) = ctx.file_blocked_text {
            ctx.shell.page_toast(&ctx.page_toast, text);
            return None;
        }
        if self.running {
            ctx.shell.page_toast(&ctx.page_toast, "正在升级，请稍候");
            return None;
        }
        if self.has_dialog_or_pending() {
            ctx.shell.page_toast(&ctx.page_toast, "请先处理升级确认");
            return None;
        }
        let row = rows.iter().find(|row| row.path == path)?;
        let Some(candidate) = candidate_from_row(row) else {
            ctx.shell
                .page_toast(&ctx.page_toast, "无法在线识别该内容，无法升级");
            return None;
        };
        let project = candidate.identified.project.clone();
        let task_name = format!("检查 {} 更新", row.title);
        self.start_upgrade_check(
            vec![candidate],
            task_name,
            UpgradeScope::Row(project),
            cached_update,
            ctx,
        )
    }

    fn check_upgrade_available(&self, ctx: &UpgradeContext) -> bool {
        if ctx.can_upgrade {
            return true;
        }
        ctx.shell
            .page_toast(&ctx.page_toast, ctx.upgrade_blocked_text);
        false
    }

    fn start_upgrade_check(
        &mut self,
        candidates: Vec<UpgradeCandidate>,
        task_name: String,
        scope: UpgradeScope,
        cached_update: Option<AvailableUpdate>,
        ctx: &UpgradeContext,
    ) -> Option<CheckStarted> {
        let conflict = self
            .checks
            .iter()
            .any(|existing| match (&existing.scope, &scope) {
                (UpgradeScope::All, _) | (_, UpgradeScope::All) => true,
                (UpgradeScope::Row(left), UpgradeScope::Row(right)) => left == right,
            });
        if conflict {
            ctx.shell
                .page_toast(&ctx.page_toast, "正在检查更新，请稍候");
            return None;
        }
        let install_dir = ctx.game_dir.join(ctx.kind.dir());
        let concurrency = ctx.config.read().download.max_connections.max(1);
        let graph = match check_upgrades_task(CheckUpgradesInit {
            providers: Arc::clone(&ctx.providers),
            kind: ctx.kind,
            install_dir,
            candidates,
            reference: dmcl_game::VersionRef::new(ctx.root_path.clone(), ctx.name.clone()),
            task_name: task_name.clone(),
            concurrency,
            cached_update,
        }) {
            Ok(graph) => graph,
            Err(err) => {
                ctx.shell
                    .page_toast(&ctx.page_toast, &format!("无法检查更新：{err:#}"));
                return None;
            }
        };
        let handle = ctx.shell.run(task_name, graph);
        let id = self.next_check_id;
        self.next_check_id = self.next_check_id.wrapping_add(1);
        self.checks.push(ActiveCheck { id, scope });
        Some(CheckStarted { id, handle })
    }

    /// 处理一次检查更新结果；需要弹出确认框时返回对应计划。
    pub(super) fn on_checked(
        &mut self,
        id: u64,
        result: Result<UpgradeCheck, String>,
        ctx: &UpgradeContext,
    ) -> Option<UpgradeCheck> {
        let position = self.checks.iter().position(|check| check.id == id)?;
        self.checks.remove(position);
        match result {
            Err(err) => {
                let text = if is_cancelled_error(&err) {
                    "检查更新已取消".to_string()
                } else {
                    format!("检查更新失败：{err}")
                };
                ctx.shell.page_toast(&ctx.page_toast, &text);
                None
            }
            Ok(check) => self.handle_upgrade_check(check, ctx),
        }
    }

    fn handle_upgrade_check(
        &mut self,
        check: UpgradeCheck,
        ctx: &UpgradeContext,
    ) -> Option<UpgradeCheck> {
        if !check.errors.is_empty() {
            ctx.shell
                .page_toast(&ctx.page_toast, &summarize_check_errors(&check.errors));
        }
        if check.plan.roots.is_empty() {
            if check.errors.is_empty() {
                let text = if check.checks == 0 {
                    "没有可升级的内容"
                } else {
                    "所有内容都是最新版本"
                };
                ctx.shell.page_toast(&ctx.page_toast, text);
            }
            return None;
        }
        if self.running {
            return None;
        }
        if self.dialog.is_some() {
            self.pending_checks.push_back(check);
            return None;
        }
        Some(check)
    }

    pub(super) fn set_dialog(&mut self, controller: Controller<UpgradeDialog>, plan: UpgradePlan) {
        self.plan = Some(plan);
        self.dialog = Some(controller);
    }

    pub(super) fn plan(&self) -> Option<&UpgradePlan> {
        self.plan.as_ref()
    }

    /// 确认框关闭：清理计划；未在升级且还有排队的检查结果时返回下一个。
    pub(super) fn dialog_closed(&mut self) -> Option<UpgradeCheck> {
        self.dialog = None;
        self.plan = None;
        if !self.running {
            self.pending_checks.pop_front()
        } else {
            None
        }
    }

    pub(super) fn begin_running(&mut self) {
        self.pending_checks.clear();
        self.checks.clear();
        self.plan = None;
        self.running = true;
    }

    pub(super) fn finish_running(&mut self) {
        self.running = false;
    }
}

fn candidate_from_row(row: &RowInfo) -> Option<UpgradeCandidate> {
    Some(UpgradeCandidate {
        path: row.path.clone(),
        disabled: row.disabled,
        identified: row.identified.first().cloned()?,
        summary: row.summary.clone(),
        title: row.title.clone(),
    })
}

fn is_cancelled_error(error: &str) -> bool {
    error.contains("任务已取消")
}

fn summarize_check_errors(errors: &[String]) -> String {
    if errors.len() == 1 {
        format!("检查更新失败：{}", errors[0])
    } else {
        format!("{} 项检查更新失败：{}", errors.len(), errors[0])
    }
}

impl super::ContentPage {
    pub(super) fn handle_upgrade(&mut self, message: UpgradeMsg, sender: &ComponentSender<Self>) {
        match message {
            UpgradeMsg::All => {
                let context = self.upgrade_context();
                if let Some(started) = self.upgrade.request_all(self.library.rows(), &context) {
                    self.start_upgrade_check(started, sender);
                }
            }
            UpgradeMsg::Row {
                path,
                cached_update,
            } => {
                let context = self.upgrade_context();
                if let Some(started) = self.upgrade.request_row(
                    &path,
                    cached_update.map(|update| *update),
                    self.library.rows(),
                    &context,
                ) {
                    self.start_upgrade_check(started, sender);
                }
            }
            UpgradeMsg::DialogOut(out) => match out {
                UpgradeDialogOut::Confirmed => self.submit_upgrade(sender),
                UpgradeDialogOut::Closed => {
                    if let Some(next) = self.upgrade.dialog_closed() {
                        self.show_upgrade_dialog(next, sender);
                    }
                }
            },
        }
    }

    fn start_upgrade_check(&self, started: CheckStarted, sender: &ComponentSender<Self>) {
        let CheckStarted { id, handle } = started;
        sender.oneshot_command(async move {
            let result = match handle.finished().await {
                Ok(check) => Ok((*check).clone()),
                Err(err) => Err(err),
            };
            ContentPageCmd::UpgradeChecked { id, result }
        });
    }

    pub(super) fn show_upgrade_dialog(
        &mut self,
        check: UpgradeCheck,
        sender: &ComponentSender<Self>,
    ) {
        let Some(window) = relm4::main_adw_application().active_window() else {
            return;
        };
        let controller = UpgradeDialog::builder()
            .launch(UpgradeDialogInit {
                window,
                plan: check.plan.clone(),
                kind: self.spec.kind,
                source: self.source.clone(),
                icons: icon_cache(),
            })
            .forward(sender.input_sender(), |out| {
                ContentMsg::Upgrade(UpgradeMsg::DialogOut(out))
            });
        self.upgrade.set_dialog(controller, check.plan);
    }

    fn submit_upgrade(&mut self, sender: &ComponentSender<Self>) {
        let Some(plan) = self.upgrade.plan().cloned() else {
            return;
        };
        let install_dir = self.content_dir();
        let targets = match plan.download_targets(&install_dir) {
            Ok(targets) => targets,
            Err(err) => {
                self.shell
                    .page_toast(&self.page_toast, &format!("无法提交升级：{err:#}"));
                return;
            }
        };
        let rollback: Vec<PathBuf> = targets
            .iter()
            .filter(|path| std::fs::symlink_metadata(path).is_err())
            .cloned()
            .collect();
        let curseforge_api_key = {
            let config = self.config.read();
            effective_api_key(config.download.curseforge_api_key()).map(str::to_owned)
        };
        let items =
            match download_items(&plan, targets, &self.source, curseforge_api_key.as_deref()) {
                Ok(items) => items,
                Err(err) => {
                    self.shell
                        .page_toast(&self.page_toast, &format!("无法提交升级：{err:#}"));
                    return;
                }
            };
        let game = self.config.read().game_files_options(self.source.clone());
        let count = plan.roots.len();
        let task_name = format!("升级 {count} 个{}", content_kind_label(self.spec.kind));
        let graph = match download_task(
            game,
            items,
            VersionRef::new(self.root_path.clone(), self.name.clone()),
            task_name.clone(),
        ) {
            Ok(graph) => graph,
            Err(err) => {
                self.shell
                    .page_toast(&self.page_toast, &format!("无法提交升级：{err:#}"));
                return;
            }
        };
        let handle = self.shell.run(task_name, graph);
        let cleanup = plan.cleanup_paths();
        self.upgrade.begin_running();
        self.shell.open_tasks();
        self.shell.page_toast(&self.page_toast, "已提交升级任务");
        sender.command(move |out, _| async move {
            let message = match handle.finished().await {
                Ok(_) => {
                    let cleanup_error = super::files::remove_paths(&cleanup).await.err();
                    ContentPageCmd::UpgradeDone {
                        count,
                        cleanup_error,
                    }
                }
                Err(error) => {
                    let rollback_error = super::files::remove_paths(&rollback).await.err();
                    ContentPageCmd::UpgradeFailed {
                        error,
                        rollback_error,
                    }
                }
            };
            let _ = out.send(message);
        });
    }

    pub(super) fn upgrade_context(&self) -> UpgradeContext {
        UpgradeContext {
            kind: self.spec.kind,
            root_path: self.root_path.clone(),
            name: self.name.clone(),
            game_dir: self.game_dir.clone(),
            providers: Arc::clone(&self.providers),
            config: self.config.clone(),
            shell: Rc::clone(&self.shell),
            page_toast: self.page_toast.clone(),
            can_upgrade: self.access.can_upgrade(),
            upgrade_blocked_text: self.access.upgrade_blocked_text(),
            loading: self.library.loading(),
            file_blocked_text: self.files.busy_text(),
        }
    }
}

#[cfg(test)]
mod tests {
    use dmcl_content::{IdentifiedVersion, ProjectRef, ProviderId};

    use super::*;

    fn row(project: Option<&str>) -> RowInfo {
        RowInfo {
            path: PathBuf::from("/mods/example.jar"),
            disabled: false,
            identified: project
                .map(|id| IdentifiedVersion {
                    project: ProjectRef::new(ProviderId::Modrinth, id),
                    id: "version".to_string(),
                    version: Some("1.0".to_string()),
                })
                .into_iter()
                .collect(),
            summary: None,
            title: "Example".to_string(),
            version: Some("1.0".to_string()),
            description: String::new(),
            icon: None,
            icon_url: None,
            links: Vec::new(),
        }
    }

    #[test]
    fn all_check_blocks_rows_and_row_check_blocks_only_its_project() {
        let mut flow = UpgradeFlow::default();
        let first = row(Some("first"));
        let second = row(Some("second"));
        let unidentified = row(None);

        assert!(flow.row_enabled(&first, true, false));
        assert!(!flow.row_enabled(&first, false, false));
        assert!(!flow.row_enabled(&first, true, true));

        flow.checks.push(ActiveCheck {
            id: 0,
            scope: UpgradeScope::All,
        });
        assert!(!flow.row_enabled(&first, true, false));
        assert!(!flow.row_enabled(&unidentified, true, false));

        flow.checks.clear();
        flow.checks.push(ActiveCheck {
            id: 1,
            scope: UpgradeScope::Row(ProjectRef::new(ProviderId::Modrinth, "first")),
        });
        assert!(!flow.row_enabled(&first, true, false));
        assert!(flow.row_enabled(&second, true, false));
        assert!(flow.row_enabled(&unidentified, true, false));
    }

    #[test]
    fn check_errors_are_summarized() {
        assert_eq!(
            summarize_check_errors(&["网络错误".to_string()]),
            "检查更新失败：网络错误"
        );
        assert_eq!(
            summarize_check_errors(&["网络错误".to_string(), "另一个错误".to_string()]),
            "2 项检查更新失败：网络错误"
        );
    }
}
