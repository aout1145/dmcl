//! 内容文件操作：禁用 / 启用重命名、删除确认与删除执行。

use std::path::{Path, PathBuf};

use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk;
use relm4::prelude::*;

use super::{ContentMsg, ContentPage, ContentPageCmd};
use crate::gui::gtk4::widgets::content_list::ContentListMsg;

/// 文件操作完成后交给页面的结果。
#[derive(Debug)]
pub(crate) enum FilesOutcome {
    Toggled {
        action: &'static str,
        title: String,
        result: Result<(), String>,
    },
    Deleted {
        path: PathBuf,
        title: String,
        result: Result<(), String>,
    },
}

/// 文件操作模块收到的消息。
#[derive(Debug)]
pub(crate) enum FilesMsg {
    /// 删除确认框的结果。
    DeleteResponse { path: PathBuf, confirmed: bool },
}

/// 文件操作状态机返回的下一步动作。
#[derive(Debug)]
pub(super) enum FilesEffect {
    None,
    StartDelete { path: PathBuf, title: String },
}

/// 一次禁用 / 启用重命名任务。
pub(super) struct ToggleJob {
    pub(super) action: &'static str,
    pub(super) title: String,
    pub(super) path: PathBuf,
    pub(super) target: PathBuf,
}

/// 当前占用文件操作的状态；禁用 / 启用、删除与升级流程互斥。
#[derive(Debug, Clone, PartialEq, Eq)]
enum PendingOperation {
    /// 禁用 / 启用重命名进行中。
    TogglingDisabled,
    /// 删除确认框已打开，等待用户选择。
    ConfirmingDelete { path: PathBuf, title: String },
    /// 正在删除内容文件。
    Deleting { path: PathBuf, title: String },
}

/// 内容文件操作状态机：只负责改文件，不持有行数据或列表控件。
#[derive(Default)]
pub(super) struct FileActions {
    pending: Option<PendingOperation>,
}

impl FileActions {
    pub(super) fn is_busy(&self) -> bool {
        self.pending.is_some()
    }

    pub(super) fn busy_text(&self) -> Option<&'static str> {
        match self.pending {
            Some(PendingOperation::ConfirmingDelete { .. }) => Some("正在处理删除确认，请稍候"),
            Some(PendingOperation::Deleting { .. }) => Some("正在删除，请稍候"),
            Some(PendingOperation::TogglingDisabled) => Some("正在处理内容，请稍候"),
            None => None,
        }
    }

    /// 启动禁用 / 启用重命名；路径不可用时立即返回错误。
    pub(super) fn begin_toggle(
        &mut self,
        path: PathBuf,
        title: String,
        disabled: bool,
    ) -> Result<ToggleJob, String> {
        if let Some(text) = self.busy_text() {
            return Err(text.to_string());
        }
        let target = toggled_path(&path)?;
        let action = if disabled { "启用" } else { "禁用" };
        self.pending = Some(PendingOperation::TogglingDisabled);
        Ok(ToggleJob {
            action,
            title,
            path,
            target,
        })
    }

    pub(super) fn finish_toggle(
        &mut self,
        action: &'static str,
        title: String,
        result: Result<(), String>,
    ) -> FilesOutcome {
        self.pending = None;
        FilesOutcome::Toggled {
            action,
            title,
            result,
        }
    }

    /// 登记删除确认框；已有操作占用时返回 false。
    pub(super) fn begin_delete(&mut self, path: PathBuf, title: String) -> bool {
        if self.pending.is_some() {
            return false;
        }
        self.pending = Some(PendingOperation::ConfirmingDelete { path, title });
        true
    }

    pub(super) fn handle_message(&mut self, message: FilesMsg) -> FilesEffect {
        match message {
            FilesMsg::DeleteResponse { path, confirmed } => {
                let title = match self.pending.as_ref() {
                    Some(PendingOperation::ConfirmingDelete {
                        path: pending,
                        title,
                    }) if *pending == path => title.clone(),
                    _ => return FilesEffect::None,
                };
                if !confirmed {
                    self.pending = None;
                    return FilesEffect::None;
                }
                self.pending = Some(PendingOperation::Deleting {
                    path: path.clone(),
                    title: title.clone(),
                });
                FilesEffect::StartDelete { path, title }
            }
        }
    }

    pub(super) fn finish_delete(
        &mut self,
        path: PathBuf,
        title: String,
        result: Result<(), String>,
    ) -> FilesOutcome {
        self.pending = None;
        FilesOutcome::Deleted {
            path,
            title,
            result,
        }
    }
}

/// 在文件名 / 目录名末尾切换 `.disabled`；目标已存在时拒绝覆盖。
fn toggled_path(path: &Path) -> Result<PathBuf, String> {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| "文件名不是有效 UTF-8".to_string())?;
    let target = path.with_file_name(toggled_name(name));
    if std::fs::symlink_metadata(&target).is_ok() {
        return Err(format!("目标已存在：{}", target.display()));
    }
    Ok(target)
}

fn toggled_name(name: &str) -> String {
    match name.strip_suffix(".disabled") {
        Some(stem) => stem.to_string(),
        None => format!("{name}.disabled"),
    }
}

pub(super) async fn remove_paths(paths: &[PathBuf]) -> Result<(), String> {
    for path in paths {
        let metadata = match tokio::fs::symlink_metadata(path).await {
            Ok(metadata) => metadata,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
            Err(err) => return Err(format!("{}：{err}", path.display())),
        };
        let result = if metadata.is_dir() {
            tokio::fs::remove_dir_all(path).await
        } else {
            tokio::fs::remove_file(path).await
        };
        if let Err(err) = result {
            return Err(format!("{}：{err}", path.display()));
        }
    }
    Ok(())
}

impl ContentPage {
    pub(super) fn handle_files_message(
        &mut self,
        message: FilesMsg,
        sender: &ComponentSender<Self>,
    ) {
        match self.files.handle_message(message) {
            FilesEffect::None => {}
            FilesEffect::StartDelete { path, title } => {
                sender.command(move |out, _| async move {
                    let result = remove_paths(std::slice::from_ref(&path)).await;
                    let _ = out.send(ContentPageCmd::Files(FilesOutcome::Deleted {
                        path,
                        title,
                        result,
                    }));
                });
            }
        }
    }

    pub(super) fn handle_files_outcome(&mut self, outcome: FilesOutcome) {
        match outcome {
            FilesOutcome::Toggled {
                action,
                title,
                result,
            } => {
                match result {
                    Ok(()) => self
                        .shell
                        .page_toast(&self.page_toast, &format!("已{action} {title}")),
                    Err(err) => self
                        .shell
                        .page_toast(&self.page_toast, &format!("{action}失败：{err}")),
                }
                self.library.mark_stale();
            }
            FilesOutcome::Deleted {
                path,
                title,
                result,
            } => {
                match result {
                    Ok(()) => {
                        self.detail.close_path(&path);
                        self.shell
                            .page_toast(&self.page_toast, &format!("已删除 {title}"));
                    }
                    Err(err) => self
                        .shell
                        .page_toast(&self.page_toast, &format!("删除失败：{err}")),
                }
                self.library.mark_stale();
            }
        }
    }

    pub(super) fn request_delete(&mut self, path: PathBuf, sender: &ComponentSender<Self>) {
        if self.library.loading() || self.upgrade_flow_active() {
            let text = self.operation_blocked_text();
            self.shell.page_toast(&self.page_toast, text);
            return;
        }
        let Some(row) = self.library.row_by_path(&path).cloned() else {
            self.shell
                .page_toast(&self.page_toast, "内容已变化，请重新打开");
            return;
        };
        let Some(window) = relm4::main_adw_application().active_window() else {
            return;
        };
        if !self.files.begin_delete(row.path.clone(), row.title.clone()) {
            let text = self.operation_blocked_text();
            self.shell.page_toast(&self.page_toast, text);
            return;
        }
        show_delete_confirm(&window, row.path, row.title, sender.input_sender().clone());
    }

    pub(super) fn toggle_disabled(&mut self, index: usize, sender: &ComponentSender<Self>) {
        let Some(row) = self.library.row(index).cloned() else {
            return;
        };
        if self.library.loading() || self.upgrade_flow_active() {
            self.revert_toggle(index, row.disabled);
            let text = self.operation_blocked_text();
            self.shell.page_toast(&self.page_toast, text);
            return;
        }
        match self
            .files
            .begin_toggle(row.path.clone(), row.title.clone(), row.disabled)
        {
            Ok(job) => {
                sender.command(move |out, _| async move {
                    let result = async {
                        match tokio::fs::try_exists(&job.target).await {
                            Ok(true) => {
                                return Err(format!("目标已存在：{}", job.target.display()));
                            }
                            Ok(false) => {}
                            Err(err) => {
                                return Err(format!("{}：{err}", job.target.display()));
                            }
                        }
                        tokio::fs::rename(&job.path, &job.target)
                            .await
                            .map_err(|err| format!("{}：{err}", job.path.display()))
                    }
                    .await;
                    let _ = out.send(ContentPageCmd::Files(FilesOutcome::Toggled {
                        action: job.action,
                        title: job.title,
                        result,
                    }));
                });
            }
            Err(err) => {
                self.revert_toggle(index, row.disabled);
                self.shell.page_toast(&self.page_toast, &err);
            }
        }
    }

    fn revert_toggle(&self, index: usize, disabled: bool) {
        let _ = self
            .list
            .sender()
            .send(ContentListMsg::SetDisabled { index, disabled });
    }

    fn operation_blocked_text(&self) -> &'static str {
        if self.library.loading() {
            "正在读取内容，请稍候"
        } else if self.upgrade.is_running() {
            "正在升级，请稍候"
        } else if let Some(text) = self.files.busy_text() {
            text
        } else if self.upgrade.has_checks() {
            "正在检查更新，请稍候"
        } else {
            "正在处理升级确认，请稍候"
        }
    }
}

/// 删除内容的确认框；确认结果通过克隆的消息发送者送回页面。
fn show_delete_confirm(
    window: &gtk::Window,
    path: PathBuf,
    title: String,
    input: relm4::Sender<ContentMsg>,
) {
    let filename = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let dialog = adw::AlertDialog::builder()
        .heading(format!("删除「{title}」？"))
        .heading_use_markup(false)
        .body_use_markup(false)
        .body(format!("将永久删除「{filename}」且无法恢复。"))
        .build();
    dialog.add_response("cancel", "取消");
    dialog.add_response("delete", "删除");
    dialog.set_response_appearance("delete", adw::ResponseAppearance::Destructive);
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");
    dialog.connect_response(None, move |dialog, response| {
        let _ = input.send(ContentMsg::Files(FilesMsg::DeleteResponse {
            path: path.clone(),
            confirmed: response == "delete",
        }));
        dialog.close();
    });
    dialog.present(Some(window));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disabled_suffix_toggles_between_file_name_and_suffix() {
        assert_eq!(toggled_name("example.jar"), "example.jar.disabled");
        assert_eq!(toggled_name("example.jar.disabled"), "example.jar");
        assert_eq!(toggled_name("Pack.disabled"), "Pack");
    }

    #[test]
    fn delete_confirmation_only_starts_delete_for_matching_path() {
        let mut actions = FileActions::default();
        let path = std::env::temp_dir().join("dmcl-content-delete-state.jar");
        assert!(actions.begin_delete(path.clone(), "示例".to_string()));
        assert!(actions.is_busy());

        assert!(matches!(
            actions.handle_message(FilesMsg::DeleteResponse {
                path: path.with_extension("other"),
                confirmed: true,
            }),
            FilesEffect::None
        ));
        assert!(actions.is_busy());

        assert!(matches!(
            actions.handle_message(FilesMsg::DeleteResponse {
                path: path.clone(),
                confirmed: false,
            }),
            FilesEffect::None
        ));
        assert!(!actions.is_busy());

        assert!(actions.begin_delete(path.clone(), "示例".to_string()));
        assert!(matches!(
            actions.handle_message(FilesMsg::DeleteResponse {
                path,
                confirmed: true,
            }),
            FilesEffect::StartDelete { .. }
        ));
        assert_eq!(actions.busy_text(), Some("正在删除，请稍候"));
    }
}
