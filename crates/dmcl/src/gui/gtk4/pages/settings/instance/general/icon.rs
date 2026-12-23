//! 「实例」分类的图标状态与后台操作。

use std::path::PathBuf;

use dmcl_game::{VersionRef, detect_version};
use dmcl_mcmeta::layout::version_dir;
use relm4::gtk::gdk;
use relm4::prelude::*;

use super::{Busy, GeneralCmd, GeneralPage};
use crate::gui::gtk4::widgets::instance_icon::{IconKind, save_png};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum IconMode {
    Auto,
    Custom,
}

impl GeneralPage {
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

    pub(super) fn revert_icon_from_disk(&mut self) {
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

    pub(super) fn pick_auto_icon(&mut self, sender: &ComponentSender<Self>) {
        if self.is_busy() || self.icon_mode != IconMode::Custom {
            return;
        }
        self.icon_mode = IconMode::Auto;
        self.texture = self.auto_icon.texture();
        let logo = version_dir(&self.root_path, &self.name).join("logo.png");
        self.busy = Some(Busy::Icon);
        sender.command(move |out, _| async move {
            let result = match tokio::fs::remove_file(&logo).await {
                Ok(()) => Ok(()),
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(err) => Err(format!("无法删除自定义图标：{err}")),
            };
            let _ = out.send(GeneralCmd::AutoIconCleared(result));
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
        let destination = version_dir(&self.root_path, &self.name).join("logo.png");
        self.busy = Some(Busy::Icon);
        sender.spawn_oneshot_command(move || match save_png(&path, &destination) {
            Ok(()) => GeneralCmd::IconSaved,
            Err(err) => GeneralCmd::IconSaveFailed(err),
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
        self.icon_mode = IconMode::Custom;
    }

    pub(super) fn on_icon_save_failed(&mut self, err: String) {
        self.busy = None;
        self.revert_icon_from_disk();
        self.shell
            .page_toast(&self.page_toast, &format!("写入实例图标失败：{err}"));
    }

    pub(super) fn on_auto_icon_cleared(&mut self, result: Result<(), String>) {
        self.busy = None;
        match result {
            Ok(()) => {
                self.icon_mode = IconMode::Auto;
                self.texture = self.auto_icon.texture();
            }
            Err(err) => {
                self.revert_icon_from_disk();
                self.shell.page_toast(&self.page_toast, &err);
            }
        }
    }
}
