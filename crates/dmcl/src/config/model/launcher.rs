//! `launcher.*` 段：启动器自身的行为设置（更新渠道与启动检查开关）。

use serde::{Deserialize, Serialize};

/// `launcher.*` 段。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LauncherConfig {
    /// 检查哪个发布渠道。
    pub update_channel: UpdateChannel,
    /// 启动 GUI 时是否在后台检查更新。
    pub auto_check_updates: bool,
}

impl Default for LauncherConfig {
    fn default() -> Self {
        Self {
            update_channel: UpdateChannel::default(),
            auto_check_updates: true,
        }
    }
}

/// 更新检查渠道。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UpdateChannel {
    /// 正式 Release（`v<version>` tag）。
    Stable,
    /// `nightly` prerelease，每次推送到 main 覆盖。
    Nightly,
}

impl UpdateChannel {
    /// 当前运行构建对应的默认渠道。
    pub fn for_current_build() -> Self {
        if env!("DMCL_BUILD_CHANNEL") == "stable" {
            Self::Stable
        } else {
            Self::Nightly
        }
    }
}

impl Default for UpdateChannel {
    fn default() -> Self {
        Self::for_current_build()
    }
}
