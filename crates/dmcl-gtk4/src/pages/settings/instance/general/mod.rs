//! 实例设置页的「实例」分类：图标、名称、分类、整合包、调整（加载器与补丁）与删除。
//!
//! 页面直接改实例目录里的文件：图标是 `logo.png`，分类在 `.dmcl/dmcl.json`，加载器与补丁
//! 通过版本历史 `.dmcl/patches.json` 重建；补丁在模态对话框里编辑，关闭后连同加载器选择一起
//! 在本页「应用」。文件操作都走后台命令，Model 只保存展示状态和子组件控制器。

mod adjust;
mod icon;
mod modpack;
mod page;
mod rename;

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use dmcl_content::VersionSummary;
use dmcl_game::{InstanceLock, VersionRef};
use dmcl_install::{InstallOutcome, LoaderKind};
use dmcl_mcmeta::layout::version_dir;
use dmcl_modpack::{Modpack, ModpackMetadata};
use dmcl_task::TaskGraph;
use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk;
use relm4::gtk::gdk;
use relm4::gtk::glib;
use relm4::prelude::*;

use crate::app::{ConfigRef, PageToast, Shell};
use crate::pages::download::common::loader_select::LoaderSelector;
use crate::pages::download::common::version_select::VersionItem;
use crate::widgets::category_picker::{CategoryPicker, CategoryPickerMsg};
use crate::widgets::icon_picker::{IconPicker, IconPickerMsg, IconPickerOut};
use crate::widgets::instance_icon::IconKind;
use dmcl_config::{
    InstanceIcon as StoredIcon, InstanceMetadata, read_instance_metadata, update_instance_metadata,
};

use self::adjust::AdjustSupport;
use self::icon::{IconMode, icon_picker_init};
use self::modpack::{ModpackUpdateState, PendingModpackUpgrade};
use self::rename::{RenameDialog, RenameDialogInit, RenameDialogOut};
use super::files::{delete_instance, rename_instance};
use super::patches::{PatchEditor, PatchesDialog};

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
    ModpackUpgrade,
}

/// 图标来源：自动按版本 / 加载器，或用户自定义 `logo.png`。
#[derive(Debug)]
pub(crate) enum GeneralMsg {
    /// 页面完成初始化后启动首次版本识别。
    Started,
    RenameRequested,
    RenameDialog(RenameDialogOut),
    OpenIconDialog,
    IconDialog(IconPickerOut),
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
    OpenModpackPage,
    ModpackUpgradeRequested,
    ModpackFilePicked(PathBuf),
    ModpackUpgradeConfirmed,
    ModpackUpgradeCancelled,
}

/// `TaskGraph` 没有 `Debug`；命令结果需要 `Debug`，用一层只打印类型的包装。
pub(crate) struct AdjustGraph(TaskGraph<InstallOutcome>);

impl std::fmt::Debug for AdjustGraph {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("AdjustGraph")
    }
}

pub(crate) struct ModpackGraph(pub(super) TaskGraph<InstallOutcome>);

impl std::fmt::Debug for ModpackGraph {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ModpackGraph")
    }
}

#[derive(Debug)]
pub(crate) enum GeneralCmd {
    InitialLoaded {
        generation: u64,
        metadata: InstanceMetadata,
        auto_icon: IconKind,
        has_logo: bool,
    },
    AutoIcon {
        generation: u64,
        kind: IconKind,
    },
    IconStateLoaded {
        has_logo: bool,
        builtin: Option<StoredIcon>,
    },
    CategoryWritten,
    CategoryWriteFailed {
        attempted: String,
        detail: String,
        actual: String,
    },
    Deleted,
    DeleteFailed(String),
    Renamed {
        old: String,
        new: String,
        category_error: Option<(String, String, String)>,
    },
    RenameFailed {
        error: String,
        category_error: Option<(String, String, String)>,
    },
    IconSaved,
    IconSaveFailed(String),
    AutoIconCleared(Result<(), String>),
    AdjustTaskBuilt(Result<AdjustGraph, String>),
    AdjustFinished(Result<(), String>),
    ModpackChecked {
        generation: u64,
        result: Result<Option<VersionSummary>, String>,
    },
    ModpackLocalResolved {
        generation: u64,
        result: Result<Box<Modpack>, String>,
    },
    ModpackPrepared {
        generation: u64,
        version: VersionSummary,
        dir: PathBuf,
        pack: Box<Modpack>,
    },
    ModpackPrepareFailed {
        generation: u64,
        error: String,
    },
    ModpackTaskBuilt {
        generation: u64,
        dir: Option<PathBuf>,
        result: Result<ModpackGraph, String>,
    },
    ModpackUpdated {
        generation: u64,
        result: Result<(), String>,
    },
    ModpackIcon(Option<gdk::Texture>),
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
    /// `logo.png` 是否存在；切到自动或内置图标后仍保留，可直接切回自定义。
    has_logo: bool,
    icon_dialog: Option<Controller<IconPicker>>,
    /// 实例元数据还没读完时整页显示加载状态。
    loading: bool,
    loaders: LoaderSelector,
    adjust_support: AdjustSupport,
    /// 待应用的补丁状态；打开对话框时把副本交给它，关闭时再替换回来。
    patch_editor: Option<PatchEditor>,
    patches_dialog: Option<Controller<PatchesDialog>>,
    rename_dialog: Option<Controller<RenameDialog>>,
    busy: Option<Busy>,
    auto_icon_generation: u64,
    reported_dirty: bool,
    modpack: Option<ModpackMetadata>,
    modpack_icon: Option<gdk::Texture>,
    modpack_update: ModpackUpdateState,
    pending_modpack: Option<PendingModpackUpgrade>,
    modpack_generation: u64,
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

    pub(super) fn icon_subtitle(&self) -> String {
        match self.icon_mode {
            IconMode::Auto => "自动按版本与加载器选择".to_string(),
            IconMode::Builtin(icon) => match IconKind::from_stored(icon) {
                Some(kind) => format!("内置图标：{}", kind.label()),
                None => "自定义图片".to_string(),
            },
            IconMode::Custom => "自定义图片".to_string(),
        }
    }

    fn finish_update(&mut self, sender: &ComponentSender<Self>) {
        let dirty = self.is_dirty();
        if dirty != self.reported_dirty {
            self.reported_dirty = dirty;
            let _ = sender.output(GeneralOut::Dirty(dirty));
        }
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
        sender.command(move |out, _| async move {
            let _writing = lock.lock().await;
            let instance_lock =
                InstanceLock::acquire(&VersionRef::new(root.clone(), name.clone())).await;
            let message = match write_category(&root, &name, &category, &instance_lock).await {
                Ok(()) => GeneralCmd::CategoryWritten,
                Err(err) => {
                    drop(instance_lock);
                    let actual = read_instance_metadata(&root, &name)
                        .await
                        .category
                        .unwrap_or_default();
                    GeneralCmd::CategoryWriteFailed {
                        attempted: category,
                        detail: format!("{err:#}"),
                        actual,
                    }
                }
            };
            let _ = out.send(message);
        });
    }

    fn show_icon_dialog(&mut self, sender: &ComponentSender<Self>) {
        if self.is_busy() || self.loading || self.icon_dialog.is_some() {
            return;
        }
        let Some(window) = relm4::main_adw_application().active_window() else {
            return;
        };
        let controller = IconPicker::builder()
            .launch(icon_picker_init(self, window))
            .forward(sender.input_sender(), GeneralMsg::IconDialog);
        self.icon_dialog = Some(controller);
    }

    pub(super) fn set_icon_dialog_busy(&self, busy: bool) {
        if let Some(dialog) = &self.icon_dialog {
            let _ = dialog.sender().send(IconPickerMsg::SetBusy(busy));
        }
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

    fn on_category_write_failed(&mut self, attempted: String, detail: String, actual: String) {
        if self.category != attempted {
            return;
        }
        self.category = actual.clone();
        let _ = self
            .category_picker
            .sender()
            .send(CategoryPickerMsg::SetCategory(actual));
        self.shell
            .page_toast(&self.page_toast, &format!("保存实例分类失败：{detail}"));
    }

    fn handle(&mut self, message: GeneralMsg, sender: &ComponentSender<Self>) {
        match message {
            GeneralMsg::Started => {
                self.start_initial_load(sender);
                self.load_modpack_icon(sender);
                self.start_modpack_update_check(sender);
            }
            GeneralMsg::RenameRequested => self.show_rename_dialog(sender),
            GeneralMsg::RenameDialog(out) => match out {
                RenameDialogOut::Closed => self.rename_dialog = None,
                RenameDialogOut::Confirmed(new_name) => {
                    self.start_rename(new_name, sender);
                }
            },
            GeneralMsg::OpenIconDialog => self.show_icon_dialog(sender),
            GeneralMsg::IconDialog(out) => match out {
                IconPickerOut::Closed => self.icon_dialog = None,
                IconPickerOut::Picked(choice) => self.pick_icon_choice(choice, sender),
            },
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
                sender.command(move |out, _| async move {
                    let reference = VersionRef::new(root.clone(), name.clone());
                    let _instance = InstanceLock::acquire(&reference).await;
                    let message = match delete_instance(&root, &name).await {
                        Ok(()) => GeneralCmd::Deleted,
                        Err(err) => GeneralCmd::DeleteFailed(format!("{err:#}")),
                    };
                    let _ = out.send(message);
                });
            }
            GeneralMsg::DiscardChanges => self.reload_adjust_state(),
            GeneralMsg::LoaderChanged { kind, item } => self.on_loader_changed(kind, item),
            GeneralMsg::OpenPatches => self.open_patches_dialog(sender),
            GeneralMsg::PatchesDialogClosed(editor) => self.on_patches_dialog_closed(editor),
            GeneralMsg::ApplyAdjustments => self.apply_adjustments(sender),
            GeneralMsg::OpenModpackPage => self.open_modpack_page(),
            GeneralMsg::ModpackUpgradeRequested => self.request_modpack_upgrade(sender),
            GeneralMsg::ModpackFilePicked(path) => self.pick_modpack_file_for_upgrade(path, sender),
            GeneralMsg::ModpackUpgradeConfirmed => self.on_modpack_upgrade_confirmed(sender),
            GeneralMsg::ModpackUpgradeCancelled => self.on_modpack_upgrade_cancelled(),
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
        sender.command(move |out, _| async move {
            let _writing = lock.lock().await;
            let reference = VersionRef::new(root.clone(), old.clone());
            let instance = InstanceLock::acquire(&reference).await;
            let category_error = match write_category(&root, &old, &category, &instance).await {
                Ok(()) => None,
                Err(err) => {
                    let actual = read_instance_metadata(&root, &old)
                        .await
                        .category
                        .unwrap_or_default();
                    Some((category, format!("{err:#}"), actual))
                }
            };
            let message = match rename_instance(&root, &old, &new_name).await {
                Ok(()) => GeneralCmd::Renamed {
                    old,
                    new: new_name,
                    category_error,
                },
                Err(err) => GeneralCmd::RenameFailed {
                    error: format!("{err:#}"),
                    category_error,
                },
            };
            let _ = out.send(message);
        });
    }

    fn handle_command(&mut self, message: GeneralCmd, sender: &ComponentSender<Self>) {
        match message {
            GeneralCmd::CategoryWritten => {}
            GeneralCmd::InitialLoaded {
                generation,
                metadata,
                auto_icon,
                has_logo,
            } => self.on_initial_loaded(generation, metadata, auto_icon, has_logo),
            GeneralCmd::AutoIcon { generation, kind } => {
                self.apply_auto_icon(generation, kind);
            }
            GeneralCmd::IconStateLoaded { has_logo, builtin } => {
                self.on_icon_state_loaded(has_logo, builtin);
            }
            GeneralCmd::CategoryWriteFailed {
                attempted,
                detail,
                actual,
            } => {
                self.on_category_write_failed(attempted, detail, actual);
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
                if let Some((attempted, detail, actual)) = category_error {
                    self.on_category_write_failed(attempted, detail, actual);
                }
                self.refresh_auto_icon(sender);
                self.shell.page_toast(&self.page_toast, "已重命名实例");
                let _ = sender.output(GeneralOut::Renamed { old, new });
            }
            GeneralCmd::RenameFailed {
                error,
                category_error,
            } => {
                if let Some((attempted, detail, actual)) = category_error {
                    self.on_category_write_failed(attempted, detail, actual);
                }
                self.busy = None;
                self.shell
                    .page_toast(&self.page_toast, &format!("重命名实例失败：{error}"));
            }
            GeneralCmd::IconSaved => self.on_icon_saved(),
            GeneralCmd::IconSaveFailed(err) => self.on_icon_save_failed(err, sender),
            GeneralCmd::AutoIconCleared(result) => self.on_auto_icon_cleared(result, sender),
            GeneralCmd::AdjustTaskBuilt(result) => self.on_adjust_task_built(result, sender),
            GeneralCmd::AdjustFinished(result) => self.on_adjust_finished(result, sender),
            GeneralCmd::ModpackChecked { generation, result } => {
                self.on_modpack_checked(generation, result);
            }
            GeneralCmd::ModpackLocalResolved { generation, result } => {
                self.on_modpack_local_resolved(generation, result, sender);
            }
            GeneralCmd::ModpackPrepared {
                generation,
                version,
                dir,
                pack,
            } => {
                self.on_modpack_prepared(generation, version, dir, pack, sender);
            }
            GeneralCmd::ModpackPrepareFailed { generation, error } => {
                self.on_modpack_prepare_failed(generation, error);
            }
            GeneralCmd::ModpackTaskBuilt {
                generation,
                dir,
                result,
            } => {
                self.on_modpack_task_built(generation, dir, result, sender);
            }
            GeneralCmd::ModpackUpdated { generation, result } => {
                self.on_modpack_updated(generation, result, sender);
            }
            GeneralCmd::ModpackIcon(texture) => {
                self.modpack_icon = texture;
            }
        }
    }
}

/// 把分类写到指定实例：空分类由更新函数归一化为 `None` 并删除该键；调用方必须持有该实例的锁。
async fn write_category(
    root: &Path,
    name: &str,
    category: &str,
    lock: &InstanceLock,
) -> anyhow::Result<()> {
    let category = category.to_string();
    update_instance_metadata(root, name, lock, move |metadata| {
        metadata.category = Some(category);
    })
    .await
}
