//! `gtk4.*` 段：GTK4 前端的界面偏好。

use serde::{Deserialize, Serialize};

/// `gtk4.*` 段。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Gtk4Config {
    /// 界面颜色样式。
    pub theme: Gtk4Theme,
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
