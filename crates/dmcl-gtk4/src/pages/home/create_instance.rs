//! 「创建实例」模态对话框。
//!
//! 提供「自定义」与「整合包」两种创建方式。

use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk::glib;
use relm4::prelude::*;

/// 创建实例对话框发给主页的输出。
#[derive(Debug)]
pub(crate) enum CreateInstanceOut {
    CreateCustom,
    CreateModpack,
    Closed,
}

/// 创建实例对话框收到的消息。
#[derive(Debug)]
pub(crate) enum CreateInstanceMsg {
    CreateCustom,
    CreateModpack,
    Closed,
}

/// 创建实例的方式选择框。
pub(crate) struct CreateInstanceDialog {
    dialog: adw::Dialog,
}

#[relm4::component(pub(crate))]
impl SimpleComponent for CreateInstanceDialog {
    type Init = ();
    type Input = CreateInstanceMsg;
    type Output = CreateInstanceOut;

    view! {
        adw::Dialog {
            set_title: "创建实例",
            // 420 宽时 AdwPreferencesPage 的 12px 页边距叠加 AdwClamp 收窄后左右只有约 12px；
            // 520 宽时约 23px，与其它自绘对话框的 24px 外边距基本一致。
            set_content_width: 520,
            connect_closed[sender] => move |_| {
                sender.input(CreateInstanceMsg::Closed);
            },

            #[wrap(Some)]
            set_child = &adw::ToolbarView {
                add_top_bar = &adw::HeaderBar {},

                #[wrap(Some)]
                set_content = &adw::PreferencesPage {
                    add = &adw::PreferencesGroup {
                        add = &adw::ActionRow {
                            set_title: "自定义",
                            set_subtitle: "创建自定义的 Minecraft 实例",
                            set_activatable: true,
                            connect_activated[sender] => move |_| {
                                sender.input(CreateInstanceMsg::CreateCustom);
                            },
                        },
                        add = &adw::ActionRow {
                            set_title: "整合包",
                            set_subtitle: "从本地 Modrinth / CurseForge 整合包文件创建实例",
                            set_activatable: true,
                            connect_activated[sender] => move |_| {
                                sender.input(CreateInstanceMsg::CreateModpack);
                            },
                        },
                    },
                },
            },
        }
    }

    fn init(
        _init: Self::Init,
        root: Self::Root,
        sender: ComponentSender<Self>,
    ) -> ComponentParts<Self> {
        let model = CreateInstanceDialog {
            dialog: root.clone(),
        };
        let widgets = view_output!();
        let parent = relm4::main_adw_application().active_window();
        glib::idle_add_local_once(move || {
            root.present(parent.as_ref());
        });
        ComponentParts { model, widgets }
    }

    fn update(&mut self, message: Self::Input, sender: ComponentSender<Self>) {
        match message {
            CreateInstanceMsg::CreateCustom => {
                let _ = sender.output(CreateInstanceOut::CreateCustom);
                self.dialog.close();
            }
            CreateInstanceMsg::CreateModpack => {
                let _ = sender.output(CreateInstanceOut::CreateModpack);
                self.dialog.close();
            }
            CreateInstanceMsg::Closed => {
                let _ = sender.output(CreateInstanceOut::Closed);
            }
        }
    }
}
