//! 本地内容升级流程：检查调度、确认队列、升级提交与回滚清理。

mod dialog;
mod task;

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use dmcl_content::{
    ContentType, ProjectRef, Providers, UpgradeCandidate, UpgradeCheck, UpgradePlan,
    effective_api_key,
};
use dmcl_game::VersionRef;
use dmcl_mirror::Source;
use relm4::gtk::prelude::*;
use relm4::prelude::*;

use super::Emit;
use super::TaskGuard;
use super::files::remove_paths;
use super::scan::RowInfo;
use crate::gui::gtk4::app::{ConfigRef, PageToast, Shell};
use crate::gui::gtk4::pages::download::content::{content_kind_label, download_task};
use crate::gui::gtk4::widgets::online_icon::icon_cache;

pub(crate) use dialog::UpgradeDialogOut;
use dialog::{UpgradeDialog, UpgradeDialogInit};
pub(crate) use task::AvailableUpdate;
use task::{CheckUpgradesInit, check_upgrades_task, download_items};

pub(super) use task::check_available_update;

/// 升级流程执行所需的页面上下文；页面构造后传入，模块不回读页面状态。
pub(super) struct UpgradeContext {
    pub kind: ContentType,
    pub root_path: PathBuf,
    pub name: String,
    pub game_dir: PathBuf,
    pub source: Source,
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
    /// 某个范围的检查更新完成。
    Checked {
        scope: UpgradeScope,
        result: Result<UpgradeCheck, String>,
    },
    /// 升级确认对话框的结果。
    DialogOut(UpgradeDialogOut),
    /// 升级任务完成。
    Done {
        count: usize,
        cleanup_error: Option<String>,
    },
    /// 升级任务失败或取消；`rollback_error` 是清理未完成新文件时的错误。
    Failed {
        error: String,
        rollback_error: Option<String>,
    },
}

/// 一次检查更新覆盖的范围。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum UpgradeScope {
    All,
    Row(ProjectRef),
}

/// 正在进行的检查任务与其等待任务守卫。
struct UpgradeCheckTask {
    scope: UpgradeScope,
    _guard: TaskGuard,
}

/// 升级流程状态：只持有升级任务、确认框与升级计划。
#[derive(Default)]
pub(super) struct UpgradeFlow {
    /// 正在进行的检查更新任务；行检查可并行，全部检查占用所有行。
    checks: Vec<UpgradeCheckTask>,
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
            .any(|task| task.scope == UpgradeScope::All)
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
        !self.checks.iter().any(
            |task| matches!(&task.scope, UpgradeScope::Row(project) if project == &identified.project),
        )
    }

    /// 处理升级消息；返回值表示是否需要页面重扫本地内容。
    pub(super) fn handle(
        &mut self,
        message: UpgradeMsg,
        rows: &[RowInfo],
        ctx: &UpgradeContext,
        emit: &Emit<UpgradeMsg>,
    ) -> bool {
        match message {
            UpgradeMsg::All => {
                self.upgrade_all(rows, ctx, emit);
                false
            }
            UpgradeMsg::Row {
                path,
                cached_update,
            } => {
                self.upgrade_row(&path, cached_update.map(|update| *update), rows, ctx, emit);
                false
            }
            UpgradeMsg::Checked { scope, result } => {
                if let Some(position) = self.checks.iter().position(|task| task.scope == scope) {
                    self.checks.remove(position);
                    match result {
                        Err(err) => {
                            let text = if is_cancelled_error(&err) {
                                "检查更新已取消".to_string()
                            } else {
                                format!("检查更新失败：{err}")
                            };
                            ctx.shell.page_toast(&ctx.page_toast, &text);
                        }
                        Ok(check) => self.handle_upgrade_check(check, ctx, emit),
                    }
                }
                false
            }
            UpgradeMsg::DialogOut(out) => {
                match out {
                    UpgradeDialogOut::Confirmed => self.submit_upgrade(ctx, emit),
                    UpgradeDialogOut::Closed => {
                        self.dialog = None;
                        self.plan = None;
                        if !self.running
                            && let Some(next) = self.pending_checks.pop_front()
                        {
                            self.show_upgrade_dialog(next, ctx, emit);
                        }
                    }
                }
                false
            }
            UpgradeMsg::Done {
                count,
                cleanup_error,
            } => {
                self.running = false;
                match cleanup_error {
                    Some(err) => ctx.shell.page_toast(
                        &ctx.page_toast,
                        &format!("升级完成，但移除旧文件失败：{err}"),
                    ),
                    None => ctx
                        .shell
                        .page_toast(&ctx.page_toast, &format!("已升级 {count} 项内容")),
                }
                true
            }
            UpgradeMsg::Failed {
                error,
                rollback_error,
            } => {
                self.running = false;
                let text = match (is_cancelled_error(&error), rollback_error) {
                    (true, Some(err)) => format!("升级已取消，但清理未完成文件失败：{err}"),
                    (true, None) => "升级已取消".to_string(),
                    (false, Some(err)) => format!("升级失败：{error}；清理未完成文件失败：{err}"),
                    (false, None) => format!("升级失败：{error}"),
                };
                ctx.shell.page_toast(&ctx.page_toast, &text);
                true
            }
        }
    }

    fn upgrade_row(
        &mut self,
        path: &Path,
        cached_update: Option<AvailableUpdate>,
        rows: &[RowInfo],
        ctx: &UpgradeContext,
        emit: &Emit<UpgradeMsg>,
    ) {
        if !self.check_upgrade_available(ctx) {
            return;
        }
        if ctx.loading {
            ctx.shell
                .page_toast(&ctx.page_toast, "正在读取内容，请稍候");
            return;
        }
        if let Some(text) = ctx.file_blocked_text {
            ctx.shell.page_toast(&ctx.page_toast, text);
            return;
        }
        if self.running {
            ctx.shell.page_toast(&ctx.page_toast, "正在升级，请稍候");
            return;
        }
        if self.has_dialog_or_pending() {
            ctx.shell.page_toast(&ctx.page_toast, "请先处理升级确认");
            return;
        }
        let Some(row) = rows.iter().find(|row| row.path == path) else {
            return;
        };
        let Some(candidate) = candidate_from_row(row) else {
            ctx.shell
                .page_toast(&ctx.page_toast, "无法在线识别该内容，无法升级");
            return;
        };
        let project = candidate.identified.project.clone();
        let task_name = format!("检查 {} 更新", row.title);
        self.start_upgrade_check(
            vec![candidate],
            task_name,
            UpgradeScope::Row(project),
            cached_update,
            ctx,
            emit,
        );
    }

    fn upgrade_all(&mut self, rows: &[RowInfo], ctx: &UpgradeContext, emit: &Emit<UpgradeMsg>) {
        if !self.check_upgrade_available(ctx) {
            return;
        }
        if ctx.loading {
            return;
        }
        if let Some(text) = ctx.file_blocked_text {
            ctx.shell.page_toast(&ctx.page_toast, text);
            return;
        }
        if self.running {
            ctx.shell.page_toast(&ctx.page_toast, "正在升级，请稍候");
            return;
        }
        if self.has_dialog_or_pending() {
            ctx.shell.page_toast(&ctx.page_toast, "请先处理升级确认");
            return;
        }
        if self.has_checks() {
            ctx.shell
                .page_toast(&ctx.page_toast, "正在检查更新，请稍候");
            return;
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
            return;
        }
        let task_name = format!("检查 {} {}更新", ctx.name, content_kind_label(ctx.kind));
        self.start_upgrade_check(candidates, task_name, UpgradeScope::All, None, ctx, emit);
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
        emit: &Emit<UpgradeMsg>,
    ) {
        let conflict = self.checks.iter().any(|task| match (&task.scope, &scope) {
            (UpgradeScope::All, _) | (_, UpgradeScope::All) => true,
            (UpgradeScope::Row(left), UpgradeScope::Row(right)) => left == right,
        });
        if conflict {
            ctx.shell
                .page_toast(&ctx.page_toast, "正在检查更新，请稍候");
            return;
        }
        let install_dir = ctx.game_dir.join(ctx.kind.dir());
        let concurrency = ctx.config.read().download.max_connections.max(1);
        let graph = match check_upgrades_task(CheckUpgradesInit {
            providers: Arc::clone(&ctx.providers),
            kind: ctx.kind,
            install_dir,
            candidates,
            reference: VersionRef::new(ctx.root_path.clone(), ctx.name.clone()),
            task_name: task_name.clone(),
            concurrency,
            cached_update,
        }) {
            Ok(graph) => graph,
            Err(err) => {
                ctx.shell
                    .page_toast(&ctx.page_toast, &format!("无法检查更新：{err:#}"));
                return;
            }
        };
        let handle = ctx.shell.run(task_name, graph);
        let input = Arc::clone(emit);
        let task_scope = scope.clone();
        let task = relm4::spawn(async move {
            let result = match handle.finished().await {
                Ok(check) => Ok((*check).clone()),
                Err(err) => Err(err),
            };
            input(UpgradeMsg::Checked {
                scope: task_scope,
                result,
            });
        });
        self.checks.push(UpgradeCheckTask {
            scope,
            _guard: TaskGuard(task),
        });
    }

    fn handle_upgrade_check(
        &mut self,
        check: UpgradeCheck,
        ctx: &UpgradeContext,
        emit: &Emit<UpgradeMsg>,
    ) {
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
            return;
        }
        if self.running {
            return;
        }
        if self.dialog.is_some() {
            self.pending_checks.push_back(check);
            return;
        }
        self.show_upgrade_dialog(check, ctx, emit);
    }

    fn show_upgrade_dialog(
        &mut self,
        check: UpgradeCheck,
        ctx: &UpgradeContext,
        emit: &Emit<UpgradeMsg>,
    ) {
        let Some(window) = relm4::main_adw_application().active_window() else {
            return;
        };
        let (dialog_sender, dialog_receiver) = relm4::channel::<UpgradeMsg>();
        let controller = UpgradeDialog::builder()
            .launch(UpgradeDialogInit {
                window,
                plan: check.plan.clone(),
                kind: ctx.kind,
                source: ctx.source.clone(),
                icons: icon_cache(),
            })
            .forward(&dialog_sender, UpgradeMsg::DialogOut);
        let input = Arc::clone(emit);
        relm4::spawn_local(async move {
            while let Some(message) = dialog_receiver.recv().await {
                input(message);
            }
        });
        self.plan = Some(check.plan);
        self.dialog = Some(controller);
    }

    fn submit_upgrade(&mut self, ctx: &UpgradeContext, emit: &Emit<UpgradeMsg>) {
        let Some(plan) = self.plan.take() else {
            return;
        };
        let install_dir = ctx.game_dir.join(ctx.kind.dir());
        let targets = match plan.download_targets(&install_dir) {
            Ok(targets) => targets,
            Err(err) => {
                ctx.shell
                    .page_toast(&ctx.page_toast, &format!("无法提交升级：{err:#}"));
                return;
            }
        };
        let rollback: Vec<PathBuf> = targets
            .iter()
            .filter(|path| std::fs::symlink_metadata(path).is_err())
            .cloned()
            .collect();
        let curseforge_api_key = {
            let config = ctx.config.read();
            effective_api_key(config.download.curseforge_api_key()).map(str::to_owned)
        };
        let items = match download_items(&plan, targets, &ctx.source, curseforge_api_key.as_deref())
        {
            Ok(items) => items,
            Err(err) => {
                ctx.shell
                    .page_toast(&ctx.page_toast, &format!("无法提交升级：{err:#}"));
                return;
            }
        };
        let game = ctx.config.read().game_files_options(ctx.source.clone());
        let count = plan.roots.len();
        let task_name = format!("升级 {count} 个{}", content_kind_label(ctx.kind));
        let graph = match download_task(
            game,
            items,
            VersionRef::new(ctx.root_path.clone(), ctx.name.clone()),
            task_name.clone(),
        ) {
            Ok(graph) => graph,
            Err(err) => {
                ctx.shell
                    .page_toast(&ctx.page_toast, &format!("无法提交升级：{err:#}"));
                return;
            }
        };
        let handle = ctx.shell.run(task_name, graph);
        let cleanup = plan.cleanup_paths();
        let input = Arc::clone(emit);
        self.pending_checks.clear();
        self.checks.clear();
        self.running = true;
        ctx.shell.open_tasks();
        ctx.shell.page_toast(&ctx.page_toast, "已提交升级任务");
        relm4::spawn(async move {
            match handle.finished().await {
                Ok(_) => {
                    let cleanup_error = remove_paths(&cleanup).await.err();
                    input(UpgradeMsg::Done {
                        count,
                        cleanup_error,
                    });
                }
                Err(error) => {
                    let rollback_error = remove_paths(&rollback).await.err();
                    input(UpgradeMsg::Failed {
                        error,
                        rollback_error,
                    });
                }
            }
        });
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
