//! 「实例」分类的调整（加载器与补丁）状态与后台操作。

use std::sync::Arc;

use dmcl_install::{LoaderKind, PatchUpdate, update_patches_task};
use relm4::gtk::prelude::*;
use relm4::prelude::*;

use super::super::loaders::{
    CurrentLoader, LoaderSupport, PatchSupport, loader_support, read_patch_support,
};
use super::super::patches::{PatchEditor, PatchesDialog, PatchesDialogInit};
use super::{AdjustGraph, Busy, GeneralCmd, GeneralMsg, GeneralPage};
use crate::gui::gtk4::pages::download::common::loader_select::{LOADER_KINDS, LoaderMcContext};
use crate::gui::gtk4::pages::download::common::version_select::VersionItem;

/// 实例能否调整加载器 / 补丁；互斥状态放在一个 enum 里。
#[derive(Debug, Clone)]
pub(super) enum AdjustSupport {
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

pub(super) fn current_item(loader: &CurrentLoader) -> VersionItem {
    VersionItem {
        id: loader.id.clone(),
        label: loader.label.clone(),
        kind: String::new(),
        badges: Vec::new(),
        release_time: None,
        note: None,
    }
}

impl GeneralPage {
    pub(super) fn loader_supported(&self) -> bool {
        self.adjust_support.is_supported()
    }

    pub(super) fn mc_version(&self) -> &str {
        self.adjust_support.mc_version()
    }

    pub(super) fn loader_reason(&self) -> &str {
        self.adjust_support.reason()
    }

    pub(super) fn can_apply_adjustments(&self) -> bool {
        self.loader_supported() && !self.is_busy() && self.is_dirty()
    }

    pub(super) fn adjust_hint(&self) -> String {
        if self.busy == Some(Busy::Apply) {
            "正在应用调整…".to_string()
        } else if self.is_dirty() {
            "有尚未应用的调整更改。".to_string()
        } else {
            "调整与当前实例一致。".to_string()
        }
    }

    pub(super) fn sync_editor_loaders(&mut self) {
        let selected = self.loaders.selected();
        if let Some(editor) = &mut self.patch_editor {
            editor.sync_loaders(&selected);
        }
    }

    pub(super) fn reload_adjust_state(&mut self) {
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

    pub(super) fn apply_loader_support(&mut self, support: LoaderSupport) {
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

    pub(super) fn apply_adjustments(&mut self, sender: &ComponentSender<Self>) {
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

    pub(super) fn open_patches_dialog(&mut self, sender: &ComponentSender<Self>) {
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

    pub(super) fn on_loader_changed(&mut self, kind: LoaderKind, item: Option<VersionItem>) {
        self.loaders.update_selection(kind, item);
        self.sync_editor_loaders();
    }

    pub(super) fn on_patches_dialog_closed(&mut self, editor: PatchEditor) {
        self.patches_dialog = None;
        self.patch_editor = Some(editor);
    }

    pub(super) fn on_adjust_task_built(
        &mut self,
        result: Result<AdjustGraph, String>,
        sender: &ComponentSender<Self>,
    ) {
        match result {
            Ok(graph) => {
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
            Err(err) => {
                self.busy = None;
                self.shell.page_toast(&self.page_toast, &err);
            }
        }
    }

    pub(super) fn on_adjust_finished(
        &mut self,
        result: Result<(), String>,
        sender: &ComponentSender<Self>,
    ) {
        self.busy = None;
        match result {
            Ok(()) => {
                self.reload_adjust_state();
                self.refresh_auto_icon(sender);
                self.shell.page_toast(&self.page_toast, "已应用调整");
            }
            Err(err) => {
                self.shell.page_toast(&self.page_toast, &err);
            }
        }
    }
}
