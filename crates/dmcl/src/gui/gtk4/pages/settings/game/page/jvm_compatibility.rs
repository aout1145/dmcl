//! JVM 兼容性分组：启动时如何检查所选 Java 的版本与架构。

use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk;
use relm4::prelude::*;

use crate::config::JvmCompatibility;
use crate::gui::gtk4::pages::settings::common::collapse_expander;

use super::state::{group_subtitle, option_selected};

#[derive(Debug, Clone)]
pub(super) struct JvmCompatibilitySync {
    pub allow_inherit: bool,
    pub inherited: bool,
    pub value: JvmCompatibility,
    pub global: JvmCompatibility,
}

#[derive(Debug)]
pub(super) enum JvmCompatibilityMsg {
    Sync(JvmCompatibilitySync),
}

#[derive(Debug)]
pub(super) enum JvmCompatibilityOut {
    Inherit,
    Select(JvmCompatibility),
}

pub(super) struct JvmCompatibilityGroup {
    allow_inherit: bool,
    inherited: bool,
    value: JvmCompatibility,
    global: JvmCompatibility,
}

impl JvmCompatibilityGroup {
    fn from_sync(sync: JvmCompatibilitySync) -> Self {
        Self {
            allow_inherit: sync.allow_inherit,
            inherited: sync.inherited,
            value: sync.value,
            global: sync.global,
        }
    }

    fn subtitle(&self) -> String {
        group_subtitle(self.inherited, compatibility_label(self.value))
    }

    fn selected(&self, value: JvmCompatibility) -> bool {
        option_selected(self.inherited, self.value == value)
    }
}

#[relm4::component(pub(super))]
impl SimpleComponent for JvmCompatibilityGroup {
    type Init = JvmCompatibilitySync;
    type Input = JvmCompatibilityMsg;
    type Output = JvmCompatibilityOut;

    view! {
        adw::ExpanderRow {
            set_title: "JVM 兼容性",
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
                set_subtitle: &compatibility_label(model.global),
                add_suffix = &gtk::Image {
                    set_icon_name: Some("object-select-symbolic"),
                    add_css_class: "accent",
                    set_valign: gtk::Align::Center,
                    #[watch]
                    set_visible: model.inherited,
                },
                connect_activated[sender] => move |row| {
                    collapse_expander(row);
                    let _ = sender.output(JvmCompatibilityOut::Inherit);
                },
            },

            add_row = &adw::ActionRow {
                set_title: "忽略",
                set_subtitle: "不检查 Java 版本与架构",
                set_use_markup: false,
                set_activatable: true,
                add_suffix = &gtk::Image {
                    set_icon_name: Some("object-select-symbolic"),
                    add_css_class: "accent",
                    set_valign: gtk::Align::Center,
                    #[watch]
                    set_visible: model.selected(JvmCompatibility::Ignore),
                },
                connect_activated[sender] => move |row| {
                    collapse_expander(row);
                    let _ = sender
                        .output(JvmCompatibilityOut::Select(JvmCompatibility::Ignore));
                },
            },

            add_row = &adw::ActionRow {
                set_title: "仅检查",
                set_subtitle: "在不匹配时提示",
                set_use_markup: false,
                set_activatable: true,
                add_suffix = &gtk::Image {
                    set_icon_name: Some("object-select-symbolic"),
                    add_css_class: "accent",
                    set_valign: gtk::Align::Center,
                    #[watch]
                    set_visible: model.selected(JvmCompatibility::Check),
                },
                connect_activated[sender] => move |row| {
                    collapse_expander(row);
                    let _ = sender.output(JvmCompatibilityOut::Select(JvmCompatibility::Check));
                },
            },

            add_row = &adw::ActionRow {
                set_title: "检查并补全",
                set_subtitle: "自动选择且没有合适的 Java 时下载；手动选择时只检查",
                set_use_markup: false,
                set_activatable: true,
                add_suffix = &gtk::Image {
                    set_icon_name: Some("object-select-symbolic"),
                    add_css_class: "accent",
                    set_valign: gtk::Align::Center,
                    #[watch]
                    set_visible: model.selected(JvmCompatibility::Complete),
                },
                connect_activated[sender] => move |row| {
                    collapse_expander(row);
                    let _ = sender
                        .output(JvmCompatibilityOut::Select(JvmCompatibility::Complete));
                },
            },
        }
    }

    fn init(
        init: Self::Init,
        _root: Self::Root,
        sender: ComponentSender<Self>,
    ) -> ComponentParts<Self> {
        let model = Self::from_sync(init);
        let widgets = view_output!();
        ComponentParts { model, widgets }
    }

    fn update(&mut self, message: Self::Input, _sender: ComponentSender<Self>) {
        match message {
            JvmCompatibilityMsg::Sync(sync) => *self = Self::from_sync(sync),
        }
    }
}

fn compatibility_label(compatibility: JvmCompatibility) -> String {
    match compatibility {
        JvmCompatibility::Ignore => "忽略",
        JvmCompatibility::Check => "仅检查",
        JvmCompatibility::Complete => "检查并补全",
    }
    .to_string()
}
