//! 内容文件操作：禁用 / 启用重命名、删除确认与删除执行。

use std::path::{Path, PathBuf};

use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk;

use super::Emit;

/// 文件操作完成后交给页面的结果。
#[derive(Debug)]
pub(super) enum FilesOutcome {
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
    /// 禁用 / 启用重命名完成。
    Toggled {
        action: &'static str,
        title: String,
        result: Result<(), String>,
    },
    /// 删除内容文件完成。
    Deleted {
        path: PathBuf,
        title: String,
        result: Result<(), String>,
    },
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
    pub(super) fn toggle(
        &mut self,
        path: PathBuf,
        title: String,
        disabled: bool,
        emit: Emit<FilesMsg>,
    ) -> Result<(), String> {
        let target = toggled_path(&path)?;
        let action = if disabled { "启用" } else { "禁用" };
        self.pending = Some(PendingOperation::TogglingDisabled);
        relm4::spawn(async move {
            let result = async {
                match tokio::fs::try_exists(&target).await {
                    Ok(true) => return Err(format!("目标已存在：{}", target.display())),
                    Ok(false) => {}
                    Err(err) => return Err(format!("{}：{err}", target.display())),
                }
                tokio::fs::rename(&path, &target)
                    .await
                    .map_err(|err| format!("{}：{err}", path.display()))
            }
            .await;
            emit(FilesMsg::Toggled {
                action,
                title,
                result,
            });
        });
        Ok(())
    }

    /// 弹出删除确认框；已有操作占用时返回 false。
    pub(super) fn request_delete(
        &mut self,
        path: PathBuf,
        title: String,
        window: &gtk::Window,
        emit: Emit<FilesMsg>,
    ) -> bool {
        if self.pending.is_some() {
            return false;
        }
        let filename = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let dialog = adw::AlertDialog::builder()
            .heading(format!("删除「{title}」？"))
            .body(format!("将永久删除「{filename}」且无法恢复。"))
            .build();
        dialog.add_response("cancel", "取消");
        dialog.add_response("delete", "删除");
        dialog.set_response_appearance("delete", adw::ResponseAppearance::Destructive);
        dialog.set_default_response(Some("cancel"));
        dialog.set_close_response("cancel");
        let response_path = path.clone();
        dialog.connect_response(None, move |_, response| {
            emit(FilesMsg::DeleteResponse {
                path: response_path.clone(),
                confirmed: response == "delete",
            });
        });
        self.pending = Some(PendingOperation::ConfirmingDelete { path, title });
        dialog.present(Some(window));
        true
    }

    pub(super) fn handle(
        &mut self,
        message: FilesMsg,
        emit: Emit<FilesMsg>,
    ) -> Option<FilesOutcome> {
        match message {
            FilesMsg::DeleteResponse { path, confirmed } => {
                let title = match self.pending.as_ref() {
                    Some(PendingOperation::ConfirmingDelete {
                        path: pending,
                        title,
                    }) if *pending == path => title.clone(),
                    _ => return None,
                };
                if !confirmed {
                    self.pending = None;
                    return None;
                }
                self.pending = Some(PendingOperation::Deleting {
                    path: path.clone(),
                    title: title.clone(),
                });
                relm4::spawn(async move {
                    let result = remove_paths(std::slice::from_ref(&path)).await;
                    emit(FilesMsg::Deleted {
                        path,
                        title,
                        result,
                    });
                });
                None
            }
            FilesMsg::Toggled {
                action,
                title,
                result,
            } => {
                self.pending = None;
                Some(FilesOutcome::Toggled {
                    action,
                    title,
                    result,
                })
            }
            FilesMsg::Deleted {
                path,
                title,
                result,
            } => {
                self.pending = None;
                Some(FilesOutcome::Deleted {
                    path,
                    title,
                    result,
                })
            }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disabled_suffix_toggles_between_file_name_and_suffix() {
        assert_eq!(toggled_name("example.jar"), "example.jar.disabled");
        assert_eq!(toggled_name("example.jar.disabled"), "example.jar");
        assert_eq!(toggled_name("Pack.disabled"), "Pack");
    }
}
