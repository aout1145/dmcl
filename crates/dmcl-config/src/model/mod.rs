//! 配置模型：全局配置结构、各段类型、默认值与选择项校验。

pub(crate) mod account;
pub(crate) mod download;
pub(crate) mod gtk4;
pub(crate) mod instance;
pub(crate) mod java;
pub(crate) mod launch;
pub(crate) mod launcher;
pub(crate) mod minecraft;

use account::AccountConfig;
use download::DownloadConfig;
use gtk4::Gtk4Config;
use java::JavaConfig;
use launch::LaunchConfig;
use launcher::LauncherConfig;
use minecraft::MinecraftConfig;
use serde::{Deserialize, Serialize};

use crate::warning::ConfigWarning;

/// 当前全局配置文件格式版本；不兼容的旧版本直接重置为默认值。
pub const CONFIG_FORMAT: u64 = 2;

/// 实例 `.dmcl/dmcl.json` 的格式版本；与全局配置一起使用当前版本。
pub const INSTANCE_CONFIG_FORMAT: u64 = 2;

/// 整份全局配置文档。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub format: u64,
    pub launcher: LauncherConfig,
    pub minecraft: MinecraftConfig,
    pub java: JavaConfig,
    pub accounts: Vec<AccountConfig>,
    pub launch: LaunchConfig,
    pub download: DownloadConfig,
    pub gtk4: Gtk4Config,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            format: CONFIG_FORMAT,
            launcher: LauncherConfig::default(),
            minecraft: MinecraftConfig::default(),
            java: JavaConfig::default(),
            accounts: Vec::new(),
            launch: LaunchConfig::default(),
            download: DownloadConfig::default(),
            gtk4: Gtk4Config::default(),
        }
    }
}

impl Config {
    /// 校验跨字段约束并修复失效选择；返回所有警告。
    pub(crate) fn validate(&mut self) -> Vec<ConfigWarning> {
        let mut warnings = self.minecraft.validate();
        warnings.extend(self.java.validate());
        warnings.extend(account::validate_accounts(&mut self.accounts));
        warnings.extend(account::validate_selection(
            &mut self.launch,
            &self.accounts,
        ));
        warnings.extend(java::validate_launch_selection(
            &mut self.launch,
            &self.java.installations,
        ));
        warnings
    }
}
