//! 自定义信息分组：传给 `--versionType`、显示在游戏主菜单里的文本。

use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk;
use relm4::prelude::*;

use crate::gui::gtk4::PendingText;
use crate::gui::gtk4::pages::settings::common::collapse_expander;

use super::state::group_subtitle;

#[derive(Debug, Clone)]
pub(super) struct CustomInfoSync {
    pub allow_inherit: bool,
    pub inherited: bool,
    pub value: String,
    pub global: String,
}

#[derive(Debug)]
pub(super) enum CustomInfoMsg {
    Sync(CustomInfoSync),
    Changed(String),
}

#[derive(Debug)]
pub(super) enum CustomInfoOut {
    Inherit,
    Changed(String),
}

pub(super) struct CustomInfoGroup {
    allow_inherit: bool,
    inherited: bool,
    value: String,
    global: String,
    /// 仅外部同步改写文本时回填输入框。
    pending_text: PendingText,
}

impl CustomInfoGroup {
    fn from_sync(sync: CustomInfoSync) -> Self {
        Self {
            allow_inherit: sync.allow_inherit,
            inherited: sync.inherited,
            value: sync.value,
            global: sync.global,
            pending_text: PendingText::default(),
        }
    }

    fn subtitle(&self) -> String {
        group_subtitle(self.inherited, custom_info_label(&self.value))
    }
}

#[relm4::component(pub(super))]
impl SimpleComponent for CustomInfoGroup {
    type Init = CustomInfoSync;
    type Input = CustomInfoMsg;
    type Output = CustomInfoOut;

    view! {
        adw::ExpanderRow {
            set_title: "自定义信息",
            set_use_markup: false,
            set_show_enable_switch: false,
            #[watch]
            set_subtitle: &model.subtitle(),

            add_row = &adw::ActionRow {
                set_title: "使用全局配置",
                set_use_markup: false,
                set_activatable: true,
                #[watch]
                set_visible: model.allow_inherit,
                #[watch]
                set_subtitle: &custom_info_label(&model.global),
                add_suffix = &gtk::Image {
                    set_icon_name: Some("object-select-symbolic"),
                    add_css_class: "accent",
                    set_valign: gtk::Align::Center,
                    #[watch]
                    set_visible: model.inherited,
                },
                connect_activated[sender] => move |row| {
                    collapse_expander(row);
                    let _ = sender.output(CustomInfoOut::Inherit);
                },
            },

            add_row = &adw::EntryRow {
                set_title: "版本类型",
                #[track = "model.pending_text.is_pending()"]
                #[block_signal(entry_handler)]
                set_text: model.pending_text.text(),
                connect_changed[sender] => move |entry| {
                    sender.input(CustomInfoMsg::Changed(entry.text().to_string()));
                } @entry_handler,
            },
        }
    }

    fn init(
        init: Self::Init,
        _root: Self::Root,
        sender: ComponentSender<Self>,
    ) -> ComponentParts<Self> {
        let mut model = Self::from_sync(init);
        model.pending_text = PendingText::new(model.value.clone());
        let widgets = view_output!();
        ComponentParts { model, widgets }
    }

    fn update(&mut self, message: Self::Input, sender: ComponentSender<Self>) {
        self.pending_text.clear();
        match message {
            CustomInfoMsg::Sync(sync) => {
                let changed = self.value != sync.value;
                *self = Self::from_sync(sync);
                if changed {
                    self.pending_text.request(self.value.clone());
                }
            }
            CustomInfoMsg::Changed(value) => {
                if self.value == value {
                    return;
                }
                self.value = value.clone();
                let _ = sender.output(CustomInfoOut::Changed(value));
            }
        }
    }
}

fn custom_info_label(info: &str) -> String {
    if info.is_empty() {
        "版本类型".to_string()
    } else {
        info.to_string()
    }
}
