//! 实例配置警告的启动前确认框。
//!
//! 加载时发现恢复需要已经先备份原文件并写回修复结果（或默认配置）；弹窗说明备份与写回
//! 结果，确认后使用恢复后的配置启动。

use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk;

use crate::config::ConfigError;
use crate::gui::gtk4::app::config_warning::{backup_and_writeback_summary, warning_message};

/// 在启动链开始前弹一个模态确认框。
///
/// 「取消」是默认响应；只有点「继续启动」才调用 `on_continue`。
pub(crate) fn show<F, C>(
    parent: &impl IsA<gtk::Widget>,
    error: &ConfigError,
    on_continue: F,
    on_cancel: C,
) where
    F: Fn() + 'static,
    C: Fn() + 'static,
{
    let body = backup_and_writeback_summary(error);
    let dialog = adw::AlertDialog::new(Some("实例配置有警告"), body.as_deref());
    dialog.add_response("cancel", "取消");
    dialog.add_response("continue", "继续启动");
    dialog.set_response_appearance("continue", adw::ResponseAppearance::Suggested);
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");

    let list = gtk::Box::new(gtk::Orientation::Vertical, 10);
    for warning in &error.warnings {
        let item = gtk::Box::new(gtk::Orientation::Vertical, 2);
        let message = gtk::Label::new(Some(&warning_message(warning)));
        message.set_xalign(0.0);
        message.set_wrap(true);
        message.set_max_width_chars(48);
        message.add_css_class("heading");
        let detail = gtk::Label::new(Some(&warning.reason));
        detail.set_xalign(0.0);
        detail.set_wrap(true);
        detail.set_max_width_chars(52);
        detail.add_css_class("caption");
        detail.add_css_class("dim-label");
        item.append(&message);
        item.append(&detail);
        list.append(&item);
    }

    let scroll = gtk::ScrolledWindow::new();
    scroll.set_hscrollbar_policy(gtk::PolicyType::Never);
    scroll.set_max_content_height(320);
    scroll.set_propagate_natural_height(true);
    scroll.set_child(Some(&list));
    dialog.set_extra_child(Some(&scroll));

    dialog.connect_response(None, move |_, response| {
        if response == "continue" {
            on_continue();
        } else {
            on_cancel();
        }
    });
    dialog.present(Some(parent));
}
