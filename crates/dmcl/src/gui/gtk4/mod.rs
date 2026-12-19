#![doc = include_str!("README.md")]

pub(crate) mod app;
pub(crate) mod pages;
pub(crate) mod watch;
pub(crate) mod widgets;

use crate::config::{Gtk4Renderer, LoadedConfig};

/// 模态对话框内容区与窗口左右边框的间距。
pub(crate) const DIALOG_HORIZONTAL_PADDING: i32 = 24;
/// 模态对话框内容区与窗口上下边框的间距。
pub(crate) const DIALOG_VERTICAL_PADDING: i32 = 12;

/// 启动 GTK4 界面；窗口关闭前一直阻塞在主线程。
pub fn run(
    loaded: LoadedConfig,
    startup_root: String,
    renderer: Option<Gtk4Renderer>,
) -> anyhow::Result<()> {
    app::run(loaded, startup_root, renderer)
}
