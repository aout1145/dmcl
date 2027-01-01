//! 配置。
//!
//! `crates/dmcl-config` 是应用层**唯一**读取配置文件的 crate。它把 `dmcl.json` 与实例
//! 覆盖读成 [`Config`] / [`LaunchConfig`]，并翻译成各业务 crate 需要的 `*Options`。
//!
//! 模块按职责拆分：`model` 是配置数据结构、默认值与校验，`io` 是文件读写、恢复与实例
//! 配置，`convert` 是到各业务 crate Options 的转换。
//!
//! 配置按字段 / 条目严格解析：坏字段回退默认值、动态数组里的坏条目丢弃，未知字段与未知
//! 段忽略并产生警告，其余配置保留。解析与恢复产生 [`ConfigWarning`]，由前端拼文案。
//!
//! **没有全局 `config` 变量**：[`Config`] 就是一个普通值；CLI 直接拿着它，GUI 把它放进
//! 前端的共享仓库、给各页面发只读句柄。各业务 crate 都不知道配置
//! 文件的存在（见各自的 `*Options`）。
//!
//! ## 全局配置（`format: 2`）
//!
//! ```json
//! {
//!   "format": 2,
//!   "launcher": { "update_channel": "stable", "auto_check_updates": true },
//!   "minecraft": {
//!     "roots": [
//!       { "name": "官方启动器", "path": "~/.minecraft", "default": true }
//!     ]
//!   },
//!   "java": {
//!     "installations": [
//!       { "path": "/usr/lib/jvm/java-17/bin", "major": 17, "arch": "x86_64" }
//!     ],
//!     "installer": "autoselect"
//!   },
//!   "accounts": [
//!     { "id": "account:…", "type": "offline", "uuid": "…", "username": "Steve" }
//!   ],
//!   "launch": { "java": "autoselect", "account": "…", … },
//!   "download": { "max_connections": 64, "enable_http_cache": true, … },
//!   "gtk4": { "theme": "system", … }
//! }
//! ```
//!
//! 实例配置位于 `versions/<version_name>/.dmcl/dmcl.json`，带自己的 `format`；`launch`
//! 以类型化的 [`LaunchOverrides`] 逐字段覆盖全局配置。旧格式版本不做迁移，加载时整份
//! 重置为默认值并备份原文件。

mod convert;
mod io;
mod model;
mod warning;

pub use io::instance::LoadedInstanceConfig;
pub use io::{
    LoadedConfig, instance_config_path, read_instance_metadata, update_instance_metadata,
    write_instance_launch,
};
pub use model::account::AccountConfig;
pub use model::account::KeyringTokenStore;
pub use model::download::DownloadConfig;
pub use model::gtk4::{
    FONT_SCALE_MAX, FONT_SCALE_MIN, Gtk4Accent, Gtk4Config, Gtk4Renderer, Gtk4Theme,
};
pub use model::instance::{InstanceIcon, InstanceMetadata};
pub use model::java::{
    JAVA_AUTOSELECT, JavaChoice, JavaConfig, JavaInstallation, JavaInstallations,
    configs_from_details, merge_javas, normalize_java_path, same_java_path,
};
pub use model::java::{configured_java, invalid_java_paths, resolve_from_config, scan_configs};
pub use model::launch::{
    GameIntegrity, JvmCompatibility, LaunchConfig, LaunchOverrides, ProcessPriority,
    QuickPlayConfig, QuickPlayTarget,
};
pub use model::launcher::{LauncherConfig, UpdateChannel};
pub use model::minecraft::{MinecraftConfig, MinecraftRoot};
pub use model::{CONFIG_FORMAT, Config, INSTANCE_CONFIG_FORMAT};
pub use warning::{ConfigError, ConfigWarning, WarningAction};

/// 当前构建的完整显示版本号。
pub const DISPLAY_VERSION: &str = env!("DMCL_DISPLAY_VERSION");

/// 构建时是否开启了由操作系统管理更新（`DMCL_OS_MANAGED_UPDATES=1`）。
pub const OS_MANAGED_UPDATES: bool = matches!(env!("DMCL_OS_MANAGED_UPDATES").as_bytes(), [b'1']);

/// 仅测试使用：每个测试独占的临时目录。
#[cfg(test)]
pub(crate) fn temp_dir(label: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!("dmcl-config-{label}-{}", std::process::id()))
}

#[cfg(test)]
mod tests;
