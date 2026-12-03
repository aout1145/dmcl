//! `gtk4.*` 段：GTK4 前端的界面偏好。

use serde::{Deserialize, Serialize};

/// 字体缩放百分比的下限。
pub const FONT_SCALE_MIN: u32 = 80;
/// 字体缩放百分比的上限。
pub const FONT_SCALE_MAX: u32 = 150;

/// `gtk4.*` 段。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Gtk4Config {
    /// 界面颜色样式。
    pub theme: Gtk4Theme,
    /// 界面强调色。
    pub accent: Gtk4Accent,
    /// 界面文字缩放百分比；100 表示跟随系统字号。
    #[serde(deserialize_with = "deserialize_font_scale")]
    pub font_scale: u32,
    /// 界面渲染器。
    pub renderer: Gtk4Renderer,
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
            font_scale: 100,
            renderer: Gtk4Renderer::Auto,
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

/// 界面渲染器。
///
/// 对应 GTK 的 `GSK_RENDERER`；`Auto` 不设置环境变量，交给 GTK 自己选。
/// Windows 上的 GPU 选项还会在启动时追加 `GDK_DEBUG=dcomp`，具体见
/// `gui::gtk4::app::renderer`。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Gtk4Renderer {
    /// 交给 GTK 选择。
    #[default]
    Auto,
    /// OpenGL。
    OpenGl,
    /// Vulkan。
    Vulkan,
    /// 软件渲染（Cairo）。
    Cairo,
}

/// `dacite gui --renderer` 的取值，与配置文件里的名字一致。
impl std::str::FromStr for Gtk4Renderer {
    type Err = String;

    fn from_str(name: &str) -> Result<Self, Self::Err> {
        match name {
            "auto" => Ok(Self::Auto),
            "opengl" => Ok(Self::OpenGl),
            "vulkan" => Ok(Self::Vulkan),
            "cairo" => Ok(Self::Cairo),
            other => Err(format!(
                "未知的渲染器 {other}（可用：auto、opengl、vulkan、cairo）"
            )),
        }
    }
}

fn deserialize_font_scale<'de, D>(deserializer: D) -> Result<u32, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = u32::deserialize(deserializer)?;
    if (FONT_SCALE_MIN..=FONT_SCALE_MAX).contains(&value) {
        Ok(value)
    } else {
        Err(serde::de::Error::custom(format!(
            "字体缩放比例必须在 {FONT_SCALE_MIN}% 到 {FONT_SCALE_MAX}% 之间"
        )))
    }
}
