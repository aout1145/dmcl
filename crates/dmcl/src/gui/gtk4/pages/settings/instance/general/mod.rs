//! 实例设置页的「实例」分类：图标、名称、分类、调整（加载器与补丁）与删除。
//!
//! 页面直接改实例目录里的文件：图标是 `logo.png`，分类在 `.dmcl/dmcl.json`，加载器与补丁
//! 通过版本历史 `.dmcl/patches.json` 重建；补丁在模态对话框里编辑，关闭后连同加载器选择一起
//! 在本页「应用」。文件操作都走后台命令，Model 只保存展示状态和子组件控制器。

mod page;
mod rename;

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use dmcl_game::{InstanceLock, VersionRef, detect_version};
use dmcl_install::{InstallOutcome, LoaderKind, PatchUpdate, update_patches_task};
use dmcl_mcmeta::layout::version_dir;
use dmcl_task::TaskGraph;
use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk;
use relm4::gtk::gdk;
use relm4::gtk::glib;
use relm4::prelude::*;

use crate::config::{
    clear_instance_category, read_instance_category_sync, write_instance_category,
};
use crate::gui::gtk4::app::{ConfigRef, PageToast, Shell};
use crate::gui::gtk4::pages::download::common::loader_select::{
    LOADER_KINDS, LoaderMcContext, LoaderSelector,
};
use crate::gui::gtk4::pages::download::common::version_select::VersionItem;
use crate::gui::gtk4::widgets::category_picker::{CategoryPicker, CategoryPickerMsg};
use crate::gui::gtk4::widgets::instance_icon::{IconKind, save_png};

use self::rename::{RenameDialog, RenameDialogInit, RenameDialogOut};
use super::files::{delete_instance, rename_instance};
use super::loaders::{
    CurrentLoader, LoaderSupport, PatchSupport, loader_support, read_patch_support,
};
use super::patches::{PatchEditor, PatchesDialog, PatchesDialogInit};

/// 分类输入防抖：用户连续打字时只写最后一次。
const CATEGORY_FLUSH_DELAY: Duration = Duration::from_millis(500);

pub(crate) struct GeneralInit {
    pub shell: Rc<Shell>,
    pub page_toast: PageToast,
    pub root_path: PathBuf,
    pub name: String,
    pub categories: Vec<String>,
}

/// 「实例」分类发给设置页的输出。
#[derive(Debug)]
pub(crate) enum GeneralOut {
    /// 调整有未应用的更改。
    Dirty(bool),
    /// 实例目录已经改名。
    Renamed { old: String, new: String },
    /// 实例目录已经删除。
    Deleted { name: String },
}

/// 页面正在进行的文件操作；同一时间只允许一个。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Busy {
    Icon,
    Rename,
    Delete,
    Apply,
}

/// 图标来源：自动按版本 / 加载器，或用户自定义 `logo.png`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum IconMode {
    Auto,
    Custom,
}

/// 实例能否调整加载器 / 补丁；互斥状态放在一个 enum 里。
#[derive(Debug, Clone)]
enum AdjustSupport {
    Supported { mc_version: String },
    Unsupported { reason: String },
}

impl AdjustSupport {
    fn is_supported(&self) -> bool {
        matches!(self, Self::Supported { .. })
    }

    fn mc_version(&self) -> &str {
        match self {
            Self::Supported { mc_version } => mc_version,
            Self::Unsupported { .. } => "",
        }
    }

    fn reason(&self) -> &str {
        match self {
            Self::Supported { .. } => "",
            Self::Unsupported { reason } => reason,
        }
    }
}

#[derive(Debug)]
pub(crate) enum GeneralMsg {
    /// 页面完成初始化后启动首次版本识别。
    Started,
    RenameRequested,
    RenameDialog(RenameDialogOut),
    PickAutoIcon,
    IconPicked(PathBuf),
    CategorySelected(String),
    CategoryEdited(String),
    FlushCategory,
    DeleteRequested,
    DeleteConfirmed,
    DiscardChanges,
    LoaderChanged {
        kind: LoaderKind,
        item: Option<VersionItem>,
    },
    OpenPatches,
    PatchesDialogClosed(PatchEditor),
    ApplyAdjustments,
}

/// `TaskGraph` 没有 `Debug`；命令结果需要 `Debug`，用一层只打印类型的包装。
pub(crate) struct AdjustGraph(TaskGraph<InstallOutcome>);

impl std::fmt::Debug for AdjustGraph {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("AdjustGraph")
    }
}

#[derive(Debug)]
pub(crate) enum GeneralCmd {
    AutoIcon {
        generation: u64,
        kind: IconKind,
    },
    CategoryWritten,
    CategoryWriteFailed {
        attempted: String,
        detail: String,
    },
    Deleted,
    DeleteFailed(String),
    Renamed {
        old: String,
        new: String,
        category_error: Option<(String, String)>,
    },
    RenameFailed {
        error: String,
        category_error: Option<(String, String)>,
    },
    IconSaved,
    IconSaveFailed(String),
    AutoIconCleared(Result<(), String>),
    AdjustTaskBuilt(Result<AdjustGraph, String>),
    AdjustFinished(Result<(), String>),
}

pub(crate) struct GeneralPage {
    shell: Rc<Shell>,
    config: ConfigRef,
    page_toast: PageToast,
    root_path: PathBuf,
    name: String,
    category: String,
    category_picker: Controller<CategoryPicker>,
    /// 分类输入防抖的挂起定时器。
    category_flush: Option<glib::SourceId>,
    /// 分类写入串行化：用户快速改分类时后一次不能先落盘。
    category_write_lock: Arc<tokio::sync::Mutex<()>>,
    icon_mode: IconMode,
    auto_icon: IconKind,
    texture: Option<gdk::Texture>,
    loaders: LoaderSelector,
    adjust_support: AdjustSupport,
    /// 待应用的补丁状态；打开对话框时把副本交给它，关闭时再替换回来。
    patch_editor: Option<PatchEditor>,
    patches_dialog: Option<Controller<PatchesDialog>>,
    rename_dialog: Option<Controller<RenameDialog>>,
    busy: Option<Busy>,
    auto_icon_generation: u64,
}

impl GeneralPage {
    fn is_busy(&self) -> bool {
        self.busy.is_some()
    }

    fn is_dirty(&self) -> bool {
        self.patch_editor
            .as_ref()
            .is_some_and(PatchEditor::is_dirty)
    }

    fn loader_supported(&self) -> bool {
        self.adjust_support.is_supported()
    }

    fn mc_version(&self) -> &str {
        self.adjust_support.mc_version()
    }

    fn loader_reason(&self) -> &str {
        self.adjust_support.reason()
    }

    fn can_apply_adjustments(&self) -> bool {
        self.loader_supported() && !self.is_busy() && self.is_dirty()
    }

    fn adjust_hint(&self) -> String {
        if self.busy == Some(Busy::Apply) {
            "正在应用调整…".to_string()
        } else if self.is_dirty() {
            "有尚未应用的调整更改。".to_string()
        } else {
            "调整与当前实例一致。".to_string()
        }
    }

    fn finish_update(&self, sender: &ComponentSender<Self>) {
        let _ = sender.output(GeneralOut::Dirty(self.is_dirty()));
    }

    fn sync_editor_loaders(&mut self) {
        let selected = self.loaders.selected();
        if let Some(editor) = &mut self.patch_editor {
            editor.sync_loaders(&selected);
        }
    }

    fn reload_adjust_state(&mut self) {
        let support = read_patch_support(&self.root_path, &self.name);
        match support {
            PatchSupport::Supported(state) => {
                let loader_support = loader_support(&state);
                let supported = matches!(loader_support, LoaderSupport::Supported { .. });
                self.apply_loader_support(loader_support);
                self.patch_editor = supported.then(|| PatchEditor::new(&state));
            }
            PatchSupport::Unsupported(reason) => {
                self.apply_loader_support(LoaderSupport::Unsupported(reason));
                self.patch_editor = None;
            }
        }
        self.sync_editor_loaders();
    }

    fn refresh_auto_icon(&mut self, sender: &ComponentSender<Self>) {
        self.auto_icon_generation += 1;
        let generation = self.auto_icon_generation;
        let reference = VersionRef::new(self.root_path.clone(), self.name.clone());
        sender.oneshot_command(async move {
            let kind = match detect_version(&reference).await {
                Ok(detected) => IconKind::from_detected(&detected),
                Err(_) => IconKind::Broken,
            };
            GeneralCmd::AutoIcon { generation, kind }
        });
    }

    fn cancel_category_flush(&mut self) {
        if let Some(source) = self.category_flush.take() {
            source.remove();
        }
    }

    fn schedule_category_flush(&mut self, sender: &ComponentSender<Self>) {
        self.cancel_category_flush();
        let input = sender.input_sender().clone();
        self.category_flush = Some(gtk::glib::timeout_add_local_once(
            CATEGORY_FLUSH_DELAY,
            move || {
                let _ = input.send(GeneralMsg::FlushCategory);
            },
        ));
    }

    fn persist_category(&mut self, sender: &ComponentSender<Self>) {
        self.cancel_category_flush();
        let category = self.category.clone();
        let root = self.root_path.clone();
        let name = self.name.clone();
        let lock = Arc::clone(&self.category_write_lock);
        sender.oneshot_command(async move {
            let _writing = lock.lock().await;
            let instance_lock =
                InstanceLock::acquire(&VersionRef::new(root.clone(), name.clone())).await;
            match write_category(&root, &name, &category, &instance_lock).await {
                Ok(()) => GeneralCmd::CategoryWritten,
                Err(err) => GeneralCmd::CategoryWriteFailed {
                    attempted: category,
                    detail: format!("{err:#}"),
                },
            }
        });
    }

    fn apply_loader_support(&mut self, support: LoaderSupport) {
        match support {
            LoaderSupport::Supported {
                mc_version,
                release_time,
                loaders,
            } => {
                self.adjust_support = AdjustSupport::Supported {
                    mc_version: mc_version.clone(),
                };
                self.loaders.set_minecraft(Some(LoaderMcContext {
                    mc_version,
                    release_time,
                }));
                for &kind in LOADER_KINDS {
                    let item = loaders
                        .iter()
                        .find(|loader| loader.kind == kind)
                        .map(current_item);
                    self.loaders.set_selection(kind, item);
                }
            }
            LoaderSupport::Unsupported(reason) => {
                self.adjust_support = AdjustSupport::Unsupported { reason };
                self.loaders.set_minecraft(None);
            }
        }
    }

    fn apply_adjustments(&mut self, sender: &ComponentSender<Self>) {
        if !self.can_apply_adjustments() {
            return;
        }
        self.sync_editor_loaders();
        let Some(editor) = &self.patch_editor else {
            return;
        };
        let patches = editor.requests();
        let options = {
            let config = self.config.read();
            config.install_options(config.download_source(), &self.root_path)
        };
        let options = match options {
            Ok(options) => Arc::new(options),
            Err(err) => {
                self.shell
                    .page_toast(&self.page_toast, &format!("无法应用调整：{err:#}"));
                return;
            }
        };
        let update = PatchUpdate {
            version_name: self.name.clone(),
            patches,
        };
        self.busy = Some(Busy::Apply);
        sender.oneshot_command(async move {
            match update_patches_task(options, update).await {
                Ok(graph) => GeneralCmd::AdjustTaskBuilt(Ok(AdjustGraph(graph))),
                Err(err) => GeneralCmd::AdjustTaskBuilt(Err(format!("无法应用调整：{err:#}"))),
            }
        });
    }

    fn open_patches_dialog(&mut self, sender: &ComponentSender<Self>) {
        if self.is_busy() || self.patches_dialog.is_some() || !self.loader_supported() {
            return;
        }
        let Some(window) = relm4::main_adw_application().active_window() else {
            return;
        };
        self.sync_editor_loaders();
        let Some(editor) = self.patch_editor.clone() else {
            return;
        };
        let controller = PatchesDialog::builder()
            .launch(PatchesDialogInit { window, editor })
            .forward(sender.input_sender(), GeneralMsg::PatchesDialogClosed);
        self.patches_dialog = Some(controller);
    }

    fn show_rename_dialog(&mut self, sender: &ComponentSender<Self>) {
        if self.is_busy() || self.rename_dialog.is_some() {
            return;
        }
        let Some(window) = relm4::main_adw_application().active_window() else {
            return;
        };
        let controller = RenameDialog::builder()
            .launch(RenameDialogInit {
                window,
                root_path: self.root_path.clone(),
                current_name: self.name.clone(),
            })
            .forward(sender.input_sender(), GeneralMsg::RenameDialog);
        self.rename_dialog = Some(controller);
    }

    fn show_delete_dialog(&self, sender: &ComponentSender<Self>) {
        if self.is_busy() {
            return;
        }
        let Some(window) = relm4::main_adw_application().active_window() else {
            return;
        };
        let dialog = adw::AlertDialog::builder()
            .heading("删除实例？")
            .heading_use_markup(false)
            .body_use_markup(false)
            .body(format!(
                "将永久删除实例「{}」及其目录，且无法恢复。\n如果实例正在运行，删除可能导致游戏异常。",
                self.name
            ))
            .build();
        dialog.add_response("cancel", "取消");
        dialog.add_response("delete", "删除");
        dialog.set_response_appearance("delete", adw::ResponseAppearance::Destructive);
        dialog.set_default_response(Some("cancel"));
        dialog.set_close_response("cancel");
        let input = sender.input_sender().clone();
        dialog.connect_response(None, move |dialog, response| {
            if response == "delete" {
                let _ = input.send(GeneralMsg::DeleteConfirmed);
            }
            dialog.close();
        });
        dialog.present(Some(&window));
    }

    fn on_category_write_failed(&mut self, attempted: String, detail: String) {
        if self.category != attempted {
            return;
        }
        let actual = read_instance_category_sync(&self.root_path, &self.name).unwrap_or_default();
        self.category = actual.clone();
        let _ = self
            .category_picker
            .sender()
            .send(CategoryPickerMsg::SetCategory(actual));
        self.shell
            .page_toast(&self.page_toast, &format!("保存实例分类失败：{detail}"));
    }

    fn revert_icon_from_disk(&mut self) {
        let logo = version_dir(&self.root_path, &self.name).join("logo.png");
        if logo.is_file() {
            self.icon_mode = IconMode::Custom;
            self.texture = gdk::Texture::from_filename(&logo)
                .ok()
                .or_else(|| self.auto_icon.texture());
        } else {
            self.icon_mode = IconMode::Auto;
            self.texture = self.auto_icon.texture();
        }
    }

    fn handle(&mut self, message: GeneralMsg, sender: &ComponentSender<Self>) {
        match message {
            GeneralMsg::Started => self.refresh_auto_icon(sender),
            GeneralMsg::RenameRequested => self.show_rename_dialog(sender),
            GeneralMsg::RenameDialog(out) => match out {
                RenameDialogOut::Closed => self.rename_dialog = None,
                RenameDialogOut::Confirmed(new_name) => {
                    self.start_rename(new_name, sender);
                }
            },
            GeneralMsg::PickAutoIcon => {
                if self.is_busy() || self.icon_mode != IconMode::Custom {
                    return;
                }
                self.icon_mode = IconMode::Auto;
                self.texture = self.auto_icon.texture();
                let logo = version_dir(&self.root_path, &self.name).join("logo.png");
                self.busy = Some(Busy::Icon);
                sender.oneshot_command(async move {
                    let result = match tokio::fs::remove_file(&logo).await {
                        Ok(()) => Ok(()),
                        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
                        Err(err) => Err(format!("无法删除自定义图标：{err}")),
                    };
                    GeneralCmd::AutoIconCleared(result)
                });
            }
            GeneralMsg::IconPicked(path) => {
                if self.is_busy() {
                    return;
                }
                let Some(texture) = gdk::Texture::from_filename(&path).ok() else {
                    self.shell.page_toast(&self.page_toast, "无法读取图标图片");
                    return;
                };
                self.icon_mode = IconMode::Custom;
                self.texture = Some(texture);
                let destination = version_dir(&self.root_path, &self.name).join("logo.png");
                self.busy = Some(Busy::Icon);
                sender.spawn_oneshot_command(move || match save_png(&path, &destination) {
                    Ok(()) => GeneralCmd::IconSaved,
                    Err(err) => GeneralCmd::IconSaveFailed(err),
                });
            }
            GeneralMsg::CategorySelected(category) => {
                if self.is_busy() {
                    return;
                }
                self.category = category;
                self.persist_category(sender);
            }
            GeneralMsg::CategoryEdited(category) => {
                if self.is_busy() {
                    return;
                }
                self.category = category;
                self.schedule_category_flush(sender);
            }
            GeneralMsg::FlushCategory => {
                if self.is_busy() {
                    // 忙碌时不能直接丢弃防抖结果，等当前操作结束后再尝试写回。
                    self.schedule_category_flush(sender);
                    return;
                }
                self.persist_category(sender);
            }
            GeneralMsg::DeleteRequested => self.show_delete_dialog(sender),
            GeneralMsg::DeleteConfirmed => {
                if self.is_busy() {
                    return;
                }
                self.cancel_category_flush();
                self.busy = Some(Busy::Delete);
                let root = self.root_path.clone();
                let name = self.name.clone();
                sender.oneshot_command(async move {
                    let reference = VersionRef::new(root.clone(), name.clone());
                    let _instance = InstanceLock::acquire(&reference).await;
                    match delete_instance(&root, &name).await {
                        Ok(()) => GeneralCmd::Deleted,
                        Err(err) => GeneralCmd::DeleteFailed(format!("{err:#}")),
                    }
                });
            }
            GeneralMsg::DiscardChanges => self.reload_adjust_state(),
            GeneralMsg::LoaderChanged { kind, item } => {
                self.loaders.update_selection(kind, item);
                self.sync_editor_loaders();
            }
            GeneralMsg::OpenPatches => self.open_patches_dialog(sender),
            GeneralMsg::PatchesDialogClosed(editor) => {
                self.patches_dialog = None;
                self.patch_editor = Some(editor);
            }
            GeneralMsg::ApplyAdjustments => self.apply_adjustments(sender),
        }
    }

    fn start_rename(&mut self, new_name: String, sender: &ComponentSender<Self>) {
        if self.is_busy() || new_name == self.name {
            return;
        }
        if let Err(err) = dmcl_install::validate_version_name(&new_name) {
            self.shell.page_toast(&self.page_toast, &err.to_string());
            return;
        }
        if version_dir(&self.root_path, &new_name).exists() {
            self.shell.page_toast(&self.page_toast, "实例已经存在");
            return;
        }
        // 分类可能还在防抖窗口里；和改名共用一把锁，先在旧名字下写完分类。
        self.cancel_category_flush();
        let old = self.name.clone();
        let root = self.root_path.clone();
        let category = self.category.clone();
        let lock = Arc::clone(&self.category_write_lock);
        self.busy = Some(Busy::Rename);
        sender.oneshot_command(async move {
            let _writing = lock.lock().await;
            let reference = VersionRef::new(root.clone(), old.clone());
            let instance = InstanceLock::acquire(&reference).await;
            let category_error = write_category(&root, &old, &category, &instance)
                .await
                .err()
                .map(|err| (category, format!("{err:#}")));
            match rename_instance(&root, &old, &new_name).await {
                Ok(()) => GeneralCmd::Renamed {
                    old,
                    new: new_name,
                    category_error,
                },
                Err(err) => GeneralCmd::RenameFailed {
                    error: format!("{err:#}"),
                    category_error,
                },
            }
        });
    }

    fn handle_command(&mut self, message: GeneralCmd, sender: &ComponentSender<Self>) {
        match message {
            GeneralCmd::CategoryWritten => {}
            GeneralCmd::AutoIcon { generation, kind } => {
                if generation != self.auto_icon_generation {
                    return;
                }
                self.auto_icon = kind;
                if self.icon_mode == IconMode::Auto {
                    self.texture = kind.texture();
                }
            }
            GeneralCmd::CategoryWriteFailed { attempted, detail } => {
                self.on_category_write_failed(attempted, detail);
            }
            GeneralCmd::Deleted => {
                self.busy = None;
                self.shell.page_toast(&self.page_toast, "已删除实例");
                let _ = sender.output(GeneralOut::Deleted {
                    name: self.name.clone(),
                });
            }
            GeneralCmd::DeleteFailed(err) => {
                self.busy = None;
                self.shell
                    .page_toast(&self.page_toast, &format!("删除实例失败：{err}"));
            }
            GeneralCmd::Renamed {
                old,
                new,
                category_error,
            } => {
                self.busy = None;
                self.name = new.clone();
                if let Some((attempted, detail)) = category_error {
                    self.on_category_write_failed(attempted, detail);
                }
                self.refresh_auto_icon(sender);
                self.shell.page_toast(&self.page_toast, "已重命名实例");
                let _ = sender.output(GeneralOut::Renamed { old, new });
            }
            GeneralCmd::RenameFailed {
                error,
                category_error,
            } => {
                if let Some((attempted, detail)) = category_error {
                    self.on_category_write_failed(attempted, detail);
                }
                self.busy = None;
                self.shell
                    .page_toast(&self.page_toast, &format!("重命名实例失败：{error}"));
            }
            GeneralCmd::IconSaved => {
                self.busy = None;
                self.icon_mode = IconMode::Custom;
            }
            GeneralCmd::IconSaveFailed(err) => {
                self.busy = None;
                self.revert_icon_from_disk();
                self.shell
                    .page_toast(&self.page_toast, &format!("写入实例图标失败：{err}"));
            }
            GeneralCmd::AutoIconCleared(Ok(())) => {
                self.busy = None;
                self.icon_mode = IconMode::Auto;
                self.texture = self.auto_icon.texture();
            }
            GeneralCmd::AutoIconCleared(Err(err)) => {
                self.busy = None;
                self.revert_icon_from_disk();
                self.shell.page_toast(&self.page_toast, &err);
            }
            GeneralCmd::AdjustTaskBuilt(Ok(graph)) => {
                let task_name = format!("调整 {}", self.name);
                let handle = self.shell.run(task_name, graph.0);
                self.shell.open_tasks();
                sender.oneshot_command(async move {
                    let result = match handle.finished().await {
                        Ok(_) => Ok(()),
                        Err(err) => Err(format!("应用调整失败：{err}")),
                    };
                    GeneralCmd::AdjustFinished(result)
                });
            }
            GeneralCmd::AdjustTaskBuilt(Err(err)) => {
                self.busy = None;
                self.shell.page_toast(&self.page_toast, &err);
            }
            GeneralCmd::AdjustFinished(Ok(())) => {
                self.busy = None;
                self.reload_adjust_state();
                self.refresh_auto_icon(sender);
                self.shell.page_toast(&self.page_toast, "已应用调整");
            }
            GeneralCmd::AdjustFinished(Err(err)) => {
                self.busy = None;
                self.shell.page_toast(&self.page_toast, &err);
            }
        }
    }
}

fn current_item(loader: &CurrentLoader) -> VersionItem {
    VersionItem {
        id: loader.id.clone(),
        label: loader.label.clone(),
        kind: String::new(),
        badges: Vec::new(),
        release_time: None,
        note: None,
    }
}

/// 把分类写到指定实例：空分类删掉键；调用方必须持有该实例的锁。
async fn write_category(
    root: &Path,
    name: &str,
    category: &str,
    lock: &InstanceLock,
) -> anyhow::Result<()> {
    if category.trim().is_empty() {
        clear_instance_category(root, name, lock).await
    } else {
        write_instance_category(root, name, category, lock).await
    }
}
