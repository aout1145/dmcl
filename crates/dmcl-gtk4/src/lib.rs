#![cfg(feature = "gtk4")]
#![doc = include_str!("../README.md")]

pub(crate) mod app;
pub(crate) mod pages;
mod update;
pub(crate) mod widgets;

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use relm4::gtk;
use relm4::gtk::glib;
use relm4::gtk::prelude::*;

use dmcl_config::{Gtk4Renderer, LoadedConfig};

/// 程序主动改写文本输入框时的一次性回填请求。
///
/// 用户输入只经消息更新 Model，不回写控件；需要程序改写时用 [`PendingText::request`]
/// 记录目标文本，[`PendingText::clear`] 在每次 `update` / `update_cmd` 开头调用，
/// 视图只在 [`PendingText::is_pending`] 为真时回填，避免异步消息滞后时旧值覆盖新输入并
/// 移动光标。
#[derive(Debug, Default)]
pub(crate) struct PendingText(Option<String>);

impl PendingText {
    /// 创建待回填的文本；用于视图首次创建时写入初始值。
    pub(crate) fn new(initial: impl Into<String>) -> Self {
        Self(Some(initial.into()))
    }

    /// 请求在下一次视图刷新时写入新文本。
    pub(crate) fn request(&mut self, text: impl Into<String>) {
        self.0 = Some(text.into());
    }

    /// 清除上一轮的回填请求。
    pub(crate) fn clear(&mut self) {
        self.0 = None;
    }

    pub(crate) fn is_pending(&self) -> bool {
        self.0.is_some()
    }

    pub(crate) fn text(&self) -> &str {
        self.0.as_deref().unwrap_or_default()
    }
}

/// 一次性本地定时器；取消时忽略已经触发的 source。
///
/// `glib::timeout_add_local_once` 的 source 在回调运行后自行销毁，之后再调用
/// `SourceId::remove` 会因为 source 不存在而 panic。用 `fired` 标记区分是否还能取消。
pub(crate) struct OneShotTimer {
    source: glib::SourceId,
    fired: Rc<Cell<bool>>,
}

impl OneShotTimer {
    pub(crate) fn new(duration: Duration, callback: impl FnOnce() + 'static) -> Self {
        let fired = Rc::new(Cell::new(false));
        let flag = Rc::clone(&fired);
        let source = glib::timeout_add_local_once(duration, move || {
            flag.set(true);
            callback();
        });
        Self { source, fired }
    }

    pub(crate) fn cancel(self) {
        if !self.fired.get() {
            self.source.remove();
        }
    }
}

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

/// 已有 GUI 收到第二次启动的唤醒请求时执行的回调。
pub type ActivateHandler = Arc<dyn Fn() + Send + Sync>;

/// 注册唤醒回调的中间层；由应用层接到自己的单实例实现上。
pub(crate) type ActivateRegistrar = Box<dyn FnOnce(ActivateHandler) + Send>;

/// 启动 GTK4 界面；窗口关闭前一直阻塞在主线程。
///
/// `register_activate` 在窗口初始化时被调用一次，传入把已有窗口带到前台的回调。
pub fn run(
    loaded: LoadedConfig,
    startup_root: String,
    renderer: Option<Gtk4Renderer>,
    register_activate: impl FnOnce(ActivateHandler) + Send + 'static,
) -> anyhow::Result<()> {
    app::run(loaded, startup_root, renderer, Box::new(register_activate))
}

/// 用独立、非唯一的应用弹出一个提示框，直到用户确认关闭。
pub fn show_error(heading: &str, body: &str) {
    use relm4::adw::prelude::*;

    let app = relm4::adw::Application::builder()
        .application_id("io.github.aout1145.DMCL.Error")
        .flags(gtk::gio::ApplicationFlags::NON_UNIQUE)
        .build();
    let heading = heading.to_string();
    let body = body.to_string();
    app.connect_activate(move |app| {
        let dialog = relm4::adw::AlertDialog::new(Some(&heading), Some(&body));
        dialog.add_response("ok", "确定");
        dialog.set_default_response(Some("ok"));
        dialog.set_close_response("ok");
        let app = app.clone();
        dialog.connect_response(None, move |dialog, _| {
            dialog.close();
            app.quit();
        });
        dialog.present(None::<&gtk::Window>);
    });
    app.run_with_args::<&str>(&[]);
}
