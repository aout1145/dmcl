//! 实例图标的来源、内置素材与自动选择规则。
//!
//! 安装页和主页共用同一套图标：主页优先读取 `versions/<name>/logo.png`，没有自定义图标
//! 时按版本类型与加载器自动选择；安装页只做预览，自动图标不落盘，用户选的自定义图片在
//! 安装成功后才写入 `logo.png`。

use std::path::{Path, PathBuf};

use relm4::gtk::gdk::prelude::*;
use relm4::gtk::prelude::*;
use relm4::gtk::{self, gdk, gio, glib};

use dmcl_config::InstanceIcon as StoredIcon;
use dmcl_game::{DetectedLoaderKind, DetectedVersion, DetectedVersionKind};
use dmcl_install::LoaderKind;

const VANILLA_RELEASE: &[u8] = include_bytes!("../../assets/icons/vanilla_release.png");
const VANILLA_SNAPSHOT: &[u8] = include_bytes!("../../assets/icons/vanilla_snapshot.png");
const VANILLA_OLD: &[u8] = include_bytes!("../../assets/icons/vanilla_old.png");
const FORGE: &[u8] = include_bytes!("../../assets/icons/forge.png");
const NEOFORGE: &[u8] = include_bytes!("../../assets/icons/neoforge.png");
const FABRIC: &[u8] = include_bytes!("../../assets/icons/fabric.png");
const OPTIFINE: &[u8] = include_bytes!("../../assets/icons/optifine.png");
const BROKEN: &[u8] = include_bytes!("../../assets/icons/broken.png");

/// 对话框「内置图标」里可供用户选择的图标；不包含自动、自定义与识别失败的红石块。
pub(crate) const BUILTIN_ICONS: [(StoredIcon, IconKind); 7] = [
    (StoredIcon::Release, IconKind::Release),
    (StoredIcon::Snapshot, IconKind::Snapshot),
    (StoredIcon::Old, IconKind::Old),
    (StoredIcon::Forge, IconKind::Forge),
    (StoredIcon::NeoForge, IconKind::NeoForge),
    (StoredIcon::Fabric, IconKind::Fabric),
    (StoredIcon::OptiFine, IconKind::OptiFine),
];

/// 用户在图标选择对话框里明确选定的图标来源。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum IconChoice {
    /// 按版本类型与加载器自动选择，不写图标文件或元数据。
    Auto,
    /// 显式选择的内置图标，记在实例配置 `instance.icon`。
    Builtin(StoredIcon),
    /// 用户选择的本地图片（安装成功后转成 `logo.png`）。
    Custom(PathBuf),
}

/// 一个内置的实例图标。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum IconKind {
    Release,
    Snapshot,
    Old,
    Forge,
    NeoForge,
    Fabric,
    OptiFine,
    /// 版本 JSON 读不出来，或者识别不出版本类型。
    Broken,
}

impl IconKind {
    fn bytes(self) -> &'static [u8] {
        match self {
            Self::Release => VANILLA_RELEASE,
            Self::Snapshot => VANILLA_SNAPSHOT,
            Self::Old => VANILLA_OLD,
            Self::Forge => FORGE,
            Self::NeoForge => NEOFORGE,
            Self::Fabric => FABRIC,
            Self::OptiFine => OPTIFINE,
            Self::Broken => BROKEN,
        }
    }

    pub(crate) fn texture(self) -> Option<gdk::Texture> {
        gdk::Texture::from_bytes(&glib::Bytes::from_static(self.bytes())).ok()
    }

    pub(crate) fn from_stored(icon: StoredIcon) -> Option<Self> {
        Some(match icon {
            StoredIcon::Release => Self::Release,
            StoredIcon::Snapshot => Self::Snapshot,
            StoredIcon::Old => Self::Old,
            StoredIcon::Forge => Self::Forge,
            StoredIcon::NeoForge => Self::NeoForge,
            StoredIcon::Fabric => Self::Fabric,
            StoredIcon::OptiFine => Self::OptiFine,
            StoredIcon::Custom => return None,
        })
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Release => "正式版",
            Self::Snapshot => "快照版",
            Self::Old => "远古版",
            Self::Forge => "Forge",
            Self::NeoForge => "NeoForge",
            Self::Fabric => "Fabric",
            Self::OptiFine => "OptiFine",
            Self::Broken => "无法识别",
        }
    }

    /// 安装页的自动图标：加载器优先于原版类型，Forge 又优先于其它加载器。
    pub(crate) fn auto(mc_kind: Option<&str>, loaders: &[LoaderKind]) -> Self {
        for (kind, icon) in [
            (LoaderKind::Forge, Self::Forge),
            (LoaderKind::NeoForge, Self::NeoForge),
            (LoaderKind::Fabric, Self::Fabric),
            (LoaderKind::OptiFine, Self::OptiFine),
        ] {
            if loaders.contains(&kind) {
                return icon;
            }
        }

        mc_kind
            .and_then(Self::from_version_kind)
            .unwrap_or(Self::Broken)
    }

    /// 已安装实例的自动图标：同样由加载器压过原版类型。
    pub(crate) fn from_detected(detected: &DetectedVersion) -> Self {
        for kind in [
            DetectedLoaderKind::Forge,
            DetectedLoaderKind::NeoForge,
            DetectedLoaderKind::Fabric,
            DetectedLoaderKind::OptiFine,
        ] {
            if detected.loaders.iter().any(|loader| loader.kind == kind) {
                return match kind {
                    DetectedLoaderKind::Forge => Self::Forge,
                    DetectedLoaderKind::NeoForge => Self::NeoForge,
                    DetectedLoaderKind::Fabric => Self::Fabric,
                    DetectedLoaderKind::OptiFine => Self::OptiFine,
                };
            }
        }

        match detected.kind {
            Some(DetectedVersionKind::Release) => Self::Release,
            Some(DetectedVersionKind::Snapshot) => Self::Snapshot,
            Some(DetectedVersionKind::Old) => Self::Old,
            None => Self::Broken,
        }
    }

    fn from_version_kind(kind: &str) -> Option<Self> {
        match kind {
            "release" => Some(Self::Release),
            "snapshot" => Some(Self::Snapshot),
            "old" | "old_alpha" | "old_beta" | "alpha" | "beta" => Some(Self::Old),
            _ => None,
        }
    }
}

/// 磁贴 / 预览里显示的图标来源。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum InstanceIcon {
    /// 内置素材。
    Asset(IconKind),
    /// 用户选择的本地图片（安装成功后转成 `logo.png`）。
    File(PathBuf),
    /// 在线获取的整合包图标字节（安装时直接写入 `logo.png`）。
    Bytes(Vec<u8>),
}

impl InstanceIcon {
    pub(crate) fn texture(&self) -> Option<gdk::Texture> {
        match self {
            Self::Asset(kind) => kind.texture(),
            Self::File(path) => gdk::Texture::from_filename(path).ok(),
            Self::Bytes(bytes) => {
                gdk::Texture::from_bytes(&glib::Bytes::from_owned(bytes.clone())).ok()
            }
        }
    }
}

/// 把用户选择的图片转成 PNG 写入目标路径。
pub(crate) fn save_png(source: &Path, destination: &Path) -> Result<(), String> {
    let texture =
        gdk::Texture::from_filename(source).map_err(|err| format!("无法读取图标图片：{err}"))?;
    texture
        .save_to_png(destination)
        .map_err(|err| format!("无法写入图标 PNG：{err}"))
}

/// 弹出「选择实例图标」对话框，选中后在 GTK 主线程交给回调。
///
/// 调用方在回调里用克隆的 `input_sender().send(...)` 把选中的路径送回组件并忽略失败。
pub(crate) fn choose_icon_file(on_pick: impl FnOnce(PathBuf) + 'static) {
    let Some(parent) = relm4::main_adw_application().active_window() else {
        return;
    };
    let dialog = gtk::FileDialog::builder()
        .title("选择实例图标")
        .accept_label("选择")
        .build();
    dialog.open(Some(&parent), None::<&gio::Cancellable>, move |result| {
        if let Some(path) = result.ok().and_then(|file| file.path()) {
            on_pick(path);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_icon_prefers_loaders_and_forge_wins_over_optifine() {
        let loaders = [LoaderKind::OptiFine, LoaderKind::Forge];
        assert_eq!(IconKind::auto(Some("release"), &loaders), IconKind::Forge);

        let loaders = [LoaderKind::OptiFine, LoaderKind::Fabric];
        assert_eq!(IconKind::auto(Some("snapshot"), &loaders), IconKind::Fabric);
    }

    #[test]
    fn auto_icon_falls_back_to_the_minecraft_kind() {
        assert_eq!(IconKind::auto(Some("release"), &[]), IconKind::Release);
        assert_eq!(IconKind::auto(Some("snapshot"), &[]), IconKind::Snapshot);
        assert_eq!(IconKind::auto(Some("old"), &[]), IconKind::Old);
        assert_eq!(IconKind::auto(None, &[]), IconKind::Broken);
        assert_eq!(IconKind::auto(Some("unobfuscated"), &[]), IconKind::Broken);
    }

    #[test]
    fn detected_loaders_override_the_version_kind() {
        let mut detected = DetectedVersion {
            kind: Some(DetectedVersionKind::Release),
            ..Default::default()
        };
        assert_eq!(IconKind::from_detected(&detected), IconKind::Release);

        detected.loaders = vec![dmcl_game::DetectedLoader {
            kind: DetectedLoaderKind::OptiFine,
            version: None,
        }];
        assert_eq!(IconKind::from_detected(&detected), IconKind::OptiFine);

        detected.loaders.push(dmcl_game::DetectedLoader {
            kind: DetectedLoaderKind::Forge,
            version: None,
        });
        assert_eq!(IconKind::from_detected(&detected), IconKind::Forge);
    }

    #[test]
    fn detected_without_kind_or_loader_is_broken() {
        assert_eq!(
            IconKind::from_detected(&DetectedVersion::default()),
            IconKind::Broken
        );
    }

    #[test]
    fn every_builtin_icon_is_a_png() {
        for kind in [
            IconKind::Release,
            IconKind::Snapshot,
            IconKind::Old,
            IconKind::Forge,
            IconKind::NeoForge,
            IconKind::Fabric,
            IconKind::OptiFine,
            IconKind::Broken,
        ] {
            assert!(kind.bytes().starts_with(b"\x89PNG\r\n\x1a\n"));
        }
    }
}
