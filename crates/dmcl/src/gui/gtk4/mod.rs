#![doc = include_str!("README.md")]

pub(crate) mod app;
pub(crate) mod pages;
pub(crate) mod widgets;

use relm4::gtk;
use relm4::gtk::prelude::*;

use crate::config::{Gtk4Renderer, LoadedConfig};

/// 自绘对话框内容区距左右边框和底边的外框间距。
pub(crate) const DIALOG_PADDING: i32 = 24;
/// 对话框内容与顶栏、底部操作区之间的间距。
pub(crate) const DIALOG_CHROME_SPACING: i32 = 12;

/// 给对话框内容设置外框边距：顶栏下方 12，左右与底边 24。
pub(crate) fn set_dialog_content_margins(widget: &impl IsA<gtk::Widget>) {
    widget.set_margin_top(DIALOG_CHROME_SPACING);
    widget.set_margin_bottom(DIALOG_PADDING);
    widget.set_margin_start(DIALOG_PADDING);
    widget.set_margin_end(DIALOG_PADDING);
}

/// 构造带统一外框边距的对话框内容容器。
pub(crate) fn dialog_content(spacing: i32) -> gtk::Box {
    let content = gtk::Box::new(gtk::Orientation::Vertical, spacing);
    set_dialog_content_margins(&content);
    content
}

/// 给滚动区内、下方还有底部操作区的内容设置边距。
pub(crate) fn set_dialog_scroll_margins(widget: &impl IsA<gtk::Widget>) {
    widget.set_margin_top(DIALOG_CHROME_SPACING);
    widget.set_margin_bottom(DIALOG_CHROME_SPACING);
    widget.set_margin_start(DIALOG_PADDING);
    widget.set_margin_end(DIALOG_PADDING);
}

/// 构造带滚动区边距的对话框内容容器。
pub(crate) fn dialog_scroll_content(spacing: i32) -> gtk::Box {
    let content = gtk::Box::new(gtk::Orientation::Vertical, spacing);
    set_dialog_scroll_margins(&content);
    content
}

/// 给对话框底部操作区或贴近底边的提示设置外框边距；顶部间距由布局决定。
pub(crate) fn set_dialog_bottom_margins(widget: &impl IsA<gtk::Widget>) {
    widget.set_margin_bottom(DIALOG_PADDING);
    widget.set_margin_start(DIALOG_PADDING);
    widget.set_margin_end(DIALOG_PADDING);
}

/// 启动 GTK4 界面；窗口关闭前一直阻塞在主线程。
pub fn run(
    loaded: LoadedConfig,
    startup_root: String,
    renderer: Option<Gtk4Renderer>,
) -> anyhow::Result<()> {
    app::run(loaded, startup_root, renderer)
}
