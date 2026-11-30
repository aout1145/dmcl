//! `gtk4.*` 段：GTK4 前端的界面偏好。

use serde::{Deserialize, Serialize};

/// `gtk4.*` 段。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Gtk4Config {
    /// 界面颜色样式。
    pub theme: Gtk4Theme,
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
