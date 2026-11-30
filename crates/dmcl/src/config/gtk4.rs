//! `gtk4.*` 段：GTK4 前端的界面偏好。

use serde::{Deserialize, Serialize};

/// `gtk4.*` 段。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Gtk4Config {
    /// 界面颜色样式。
    pub theme: Gtk4Theme,
    /// 界面强调色。
    pub accent: Gtk4Accent,
    /// 上次关闭时的窗口宽度。
    pub window_width: u32,
    /// 上次关闭时的窗口高度。
    pub window_height: u32,
    /// 上次关闭时是否最大化。
    pub window_maximized: bool,
}

impl Default for Gtk4Config {
    fn default() -> Self {
        Self {
            theme: Gtk4Theme::System,
            accent: Gtk4Accent::FollowSystem,
            window_width: 960,
            window_height: 640,
            window_maximized: false,
        }
    }
}

/// 界面颜色样式。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Gtk4Theme {
    /// 跟随系统。
    #[default]
    System,
    /// 始终使用浅色。
    Light,
    /// 始终使用深色。
    Dark,
}

/// 界面强调色。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Gtk4Accent {
    /// 跟随系统。
    #[default]
    #[serde(rename = "system")]
    FollowSystem,
    /// 蓝色。
    Blue,
    /// 青色。
    Teal,
    /// 绿色。
    Green,
    /// 黄色。
    Yellow,
    /// 橙色。
    Orange,
    /// 红色。
    Red,
    /// 粉色。
    Pink,
    /// 紫色。
    Purple,
    /// 灰色。
    Slate,
}
