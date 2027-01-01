//! 「实例」分类的图标状态与后台操作。

use std::path::PathBuf;

use dmcl_config::{
    InstanceIcon as StoredIcon, InstanceMetadata, read_instance_metadata, update_instance_metadata,
};
use dmcl_game::{InstanceLock, VersionRef, detect_version};
use dmcl_mcmeta::layout::version_dir;
use relm4::gtk::gdk;
use relm4::prelude::*;

use super::{Busy, GeneralCmd, GeneralPage};
use crate::widgets::category_picker::CategoryPickerMsg;
use crate::widgets::icon_picker::IconPickerInit;
use crate::widgets::instance_icon::{IconChoice, IconKind, save_png};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum IconMode {
    Auto,
    Builtin(StoredIcon),
    Custom,
}

pub(super) fn icon_picker_init(page: &GeneralPage, window: gtk::Window) -> IconPickerInit {
    let logo = version_dir(&page.root_path, &page.name).join("logo.png");
    let current = match page.icon_mode {
        IconMode::Auto => IconChoice::Auto,
        IconMode::Builtin(icon) => IconChoice::Builtin(icon),
        IconMode::Custom => IconChoice::Custom(logo.clone()),
    };
    IconPickerInit {
        window,
        current,
        auto_texture: page.auto_icon.texture(),
        existing_custom: page.has_logo.then_some(logo),
    }
}

impl GeneralPage {
    /// 异步读取实例元数据与自动图标；读取完成前整页显示加载状态。
    pub(super) fn start_initial_load(&mut self, sender: &ComponentSender<Self>) {
        self.auto_icon_generation += 1;
        let generation = self.auto_icon_generation;
        let root = self.root_path.clone();
        let name = self.name.clone();
        sender.oneshot_command(async move {
            let reference = VersionRef::new(root.clone(), name.clone());
            let metadata_future = read_instance_metadata(&root, &name);
            let detect_future = detect_version(&reference);
            let (metadata, detected) = tokio::join!(metadata_future, detect_future);
            let auto_icon = match detected {
                Ok(detected) => IconKind::from_detected(&detected),
                Err(_) => IconKind::Broken,
            };
            let logo = version_dir(&root, &name).join("logo.png");
            let has_logo = tokio::fs::metadata(&logo)
                .await
                .is_ok_and(|metadata| metadata.is_file());
            GeneralCmd::InitialLoaded {
                generation,
                metadata,
                auto_icon,
                has_logo,
            }
        });
    }

    pub(super) fn on_initial_loaded(
        &mut self,
        generation: u64,
        metadata: InstanceMetadata,
        auto_icon: IconKind,
        has_logo: bool,
    ) {
        if generation != self.auto_icon_generation {
            return;
        }
        self.auto_icon = auto_icon;
        self.category = metadata.category.unwrap_or_default();
        let _ = self
            .category_picker
            .sender()
            .send(CategoryPickerMsg::SetCategory(self.category.clone()));
        self.apply_icon_state(has_logo, metadata.icon);
        self.loading = false;
    }

    pub(super) fn refresh_auto_icon(&mut self, sender: &ComponentSender<Self>) {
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

    pub(super) fn apply_icon_state(&mut self, has_logo: bool, stored: Option<StoredIcon>) {
        let logo = version_dir(&self.root_path, &self.name).join("logo.png");
        self.has_logo = has_logo;
        if stored == Some(StoredIcon::Custom) && has_logo {
            self.icon_mode = IconMode::Custom;
            self.texture = gdk::Texture::from_filename(&logo)
                .ok()
                .or_else(|| self.auto_icon.texture());
        } else if let Some((stored, kind)) =
            stored.and_then(|icon| IconKind::from_stored(icon).map(|kind| (icon, kind)))
        {
            self.icon_mode = IconMode::Builtin(stored);
            self.texture = kind.texture();
        } else {
            self.icon_mode = IconMode::Auto;
            self.texture = self.auto_icon.texture();
        }
    }

    pub(super) fn reload_icon_from_disk(&self, sender: &ComponentSender<Self>) {
        let root = self.root_path.clone();
        let name = self.name.clone();
        sender.oneshot_command(async move {
            let metadata = read_instance_metadata(&root, &name).await;
            let logo = version_dir(&root, &name).join("logo.png");
            let has_logo = tokio::fs::metadata(&logo)
                .await
                .is_ok_and(|metadata| metadata.is_file());
            GeneralCmd::IconStateLoaded {
                has_logo,
                builtin: metadata.icon,
            }
        });
    }

    pub(super) fn on_icon_state_loaded(&mut self, has_logo: bool, stored: Option<StoredIcon>) {
        self.busy = None;
        self.set_icon_dialog_busy(false);
        self.apply_icon_state(has_logo, stored);
    }

    pub(super) fn pick_icon_choice(&mut self, choice: IconChoice, sender: &ComponentSender<Self>) {
        match choice {
            IconChoice::Auto => self.pick_auto_icon(sender),
            IconChoice::Builtin(icon) => self.pick_builtin_icon(icon, sender),
            IconChoice::Custom(path) => self.pick_icon(path, sender),
        }
    }

    pub(super) fn pick_auto_icon(&mut self, sender: &ComponentSender<Self>) {
        if self.is_busy() || self.icon_mode == IconMode::Auto {
            return;
        }
        self.icon_mode = IconMode::Auto;
        self.texture = self.auto_icon.texture();
        let root = self.root_path.clone();
        let name = self.name.clone();
        self.busy = Some(Busy::Icon);
        self.set_icon_dialog_busy(true);
        sender.command(move |out, _| async move {
            let reference = VersionRef::new(root.clone(), name.clone());
            let lock = InstanceLock::acquire(&reference).await;
            let result = update_instance_metadata(&root, &name, &lock, |metadata| {
                metadata.icon = None;
            })
            .await
            .map_err(|err| format!("切换为自动图标失败：{err:#}"));
            let _ = out.send(GeneralCmd::AutoIconCleared(result));
        });
    }

    pub(super) fn pick_builtin_icon(&mut self, icon: StoredIcon, sender: &ComponentSender<Self>) {
        if self.is_busy() || self.icon_mode == IconMode::Builtin(icon) {
            return;
        }
        let Some(kind) = IconKind::from_stored(icon) else {
            return;
        };
        self.icon_mode = IconMode::Builtin(icon);
        self.texture = kind.texture();
        let root = self.root_path.clone();
        let name = self.name.clone();
        self.busy = Some(Busy::Icon);
        self.set_icon_dialog_busy(true);
        sender.command(move |out, _| async move {
            let reference = VersionRef::new(root.clone(), name.clone());
            let lock = InstanceLock::acquire(&reference).await;
            let result = update_instance_metadata(&root, &name, &lock, move |metadata| {
                metadata.icon = Some(icon);
            })
            .await
            .map_err(|err| format!("切换内置图标失败：{err:#}"));
            let message = match result {
                Ok(()) => GeneralCmd::IconSaved,
                Err(err) => GeneralCmd::IconSaveFailed(err),
            };
            let _ = out.send(message);
        });
    }

    pub(super) fn pick_icon(&mut self, path: PathBuf, sender: &ComponentSender<Self>) {
        if self.is_busy() {
            return;
        }
        let Some(texture) = gdk::Texture::from_filename(&path).ok() else {
            self.shell.page_toast(&self.page_toast, "无法读取图标图片");
            return;
        };
        self.icon_mode = IconMode::Custom;
        self.texture = Some(texture);
        self.has_logo = true;
        let root = self.root_path.clone();
        let name = self.name.clone();
        let destination = version_dir(&root, &name).join("logo.png");
        self.busy = Some(Busy::Icon);
        self.set_icon_dialog_busy(true);
        sender.command(move |out, _| async move {
            let saved = tokio::task::spawn_blocking(move || save_png(&path, &destination))
                .await
                .unwrap_or_else(|err| Err(format!("图标保存任务失败：{err}")));
            if let Err(err) = saved {
                let _ = out.send(GeneralCmd::IconSaveFailed(err));
                return;
            }
            let reference = VersionRef::new(root.clone(), name.clone());
            let lock = InstanceLock::acquire(&reference).await;
            let result = update_instance_metadata(&root, &name, &lock, |metadata| {
                metadata.icon = Some(StoredIcon::Custom);
            })
            .await
            .map_err(|err| format!("写入自定义图标记录失败：{err:#}"));
            let message = match result {
                Ok(()) => GeneralCmd::IconSaved,
                Err(err) => GeneralCmd::IconSaveFailed(err),
            };
            let _ = out.send(message);
        });
    }

    pub(super) fn apply_auto_icon(&mut self, generation: u64, kind: IconKind) {
        if generation != self.auto_icon_generation {
            return;
        }
        self.auto_icon = kind;
        if self.icon_mode == IconMode::Auto {
            self.texture = kind.texture();
        }
    }

    pub(super) fn on_icon_saved(&mut self) {
        self.busy = None;
        self.set_icon_dialog_busy(false);
    }

    pub(super) fn on_icon_save_failed(&mut self, err: String, sender: &ComponentSender<Self>) {
        self.shell
            .page_toast(&self.page_toast, &format!("保存实例图标失败：{err}"));
        self.reload_icon_from_disk(sender);
    }

    pub(super) fn on_auto_icon_cleared(
        &mut self,
        result: Result<(), String>,
        sender: &ComponentSender<Self>,
    ) {
        match result {
            Ok(()) => {
                self.busy = None;
                self.set_icon_dialog_busy(false);
                self.icon_mode = IconMode::Auto;
                self.texture = self.auto_icon.texture();
            }
            Err(err) => {
                self.shell.page_toast(&self.page_toast, &err);
                self.reload_icon_from_disk(sender);
            }
        }
    }
}
