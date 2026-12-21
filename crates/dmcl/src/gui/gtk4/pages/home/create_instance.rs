//! 「创建实例」模态对话框。
//!
//! 目前只有「自定义」一种创建方式；以后新增整合包 / 导入等入口时继续往列表里加行。

use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk;
use relm4::prelude::*;

use super::{HomeOut, HomePage};

/// 弹出创建实例的方式列表。
pub(crate) fn show(
    parent: &impl IsA<gtk::Widget>,
    sender: &ComponentSender<HomePage>,
    categories: Vec<String>,
) {
    let dialog = adw::Dialog::new();
    dialog.set_title("创建实例");
    // 420 宽时 AdwPreferencesPage 的 12px 页边距叠加 AdwClamp 收窄后左右只有约 12px；
    // 520 宽时约 23px，与其它自绘对话框的 24px 外边距基本一致。
    dialog.set_content_width(520);

    relm4::view! {
        toolbar = adw::ToolbarView {
            add_top_bar = &adw::HeaderBar {},

            #[wrap(Some)]
            set_content = &adw::PreferencesPage {
                add = &adw::PreferencesGroup {
                    add: custom_row = &adw::ActionRow {
                        set_title: "自定义",
                        set_subtitle: "创建自定义的 Minecraft 实例",
                        set_activatable: true,
                    },
                },
            },
        }
    }

    dialog.set_child(Some(&toolbar));
    {
        let dialog = dialog.clone();
        let sender = sender.clone();
        custom_row.connect_activated(move |_| {
            dialog.close();
            let _ = sender.output(HomeOut::CreateCustom {
                categories: categories.clone(),
            });
        });
    }
    dialog.present(Some(parent));
}
