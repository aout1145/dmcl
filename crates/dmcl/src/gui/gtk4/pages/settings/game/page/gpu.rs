//! 显卡偏好分组：启动游戏时是否优先使用独立显卡。

use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk;
use relm4::prelude::*;

use crate::gui::gtk4::pages::settings::common::collapse_expander;

use super::state::{group_subtitle, option_selected};

#[derive(Debug, Clone)]
pub(super) struct GpuPreferenceSync {
    pub allow_inherit: bool,
    pub inherited: bool,
    pub value: bool,
    pub global: bool,
}

#[derive(Debug)]
pub(super) enum GpuPreferenceMsg {
    Sync(GpuPreferenceSync),
}

#[derive(Debug)]
pub(super) enum GpuPreferenceOut {
    Inherit,
    Select(bool),
}

pub(super) struct GpuPreferenceGroup {
    allow_inherit: bool,
    inherited: bool,
    value: bool,
    global: bool,
}

impl GpuPreferenceGroup {
    fn from_sync(sync: GpuPreferenceSync) -> Self {
        Self {
            allow_inherit: sync.allow_inherit,
            inherited: sync.inherited,
            value: sync.value,
            global: sync.global,
        }
    }

    fn subtitle(&self) -> String {
        group_subtitle(self.inherited, preference_label(self.value))
    }

    fn selected(&self, value: bool) -> bool {
        option_selected(self.inherited, self.value == value)
    }
}

#[relm4::component(pub(super))]
impl SimpleComponent for GpuPreferenceGroup {
    type Init = GpuPreferenceSync;
    type Input = GpuPreferenceMsg;
    type Output = GpuPreferenceOut;

    view! {
        adw::ExpanderRow {
            set_title: "显卡偏好",
            set_use_markup: false,
            set_show_enable_switch: false,
            set_visible: cfg!(any(target_os = "linux", target_os = "windows")),
            #[watch]
            set_subtitle: &model.subtitle(),

            add_row = &adw::ActionRow {
                set_title: "使用全局配置",
                set_use_markup: false,
                set_activatable: true,
                #[watch]
                set_visible: model.allow_inherit,
                #[watch]
                set_subtitle: &preference_label(model.global),
                add_suffix = &gtk::Image {
                    set_icon_name: Some("object-select-symbolic"),
                    add_css_class: "accent",
                    set_valign: gtk::Align::Center,
                    #[watch]
                    set_visible: model.inherited,
                },
                connect_activated[sender] => move |row| {
                    collapse_expander(row);
                    let _ = sender.output(GpuPreferenceOut::Inherit);
                },
            },

            add_row = &adw::ActionRow {
                set_title: "优先独立显卡",
                set_subtitle: "启动游戏时请求使用独立显卡",
                set_use_markup: false,
                set_activatable: true,
                add_suffix = &gtk::Image {
                    set_icon_name: Some("object-select-symbolic"),
                    add_css_class: "accent",
                    set_valign: gtk::Align::Center,
                    #[watch]
                    set_visible: model.selected(true),
                },
                connect_activated[sender] => move |row| {
                    collapse_expander(row);
                    let _ = sender.output(GpuPreferenceOut::Select(true));
                },
            },

            add_row = &adw::ActionRow {
                set_title: "不指定",
                set_subtitle: "使用系统默认显卡",
                set_use_markup: false,
                set_activatable: true,
                add_suffix = &gtk::Image {
                    set_icon_name: Some("object-select-symbolic"),
                    add_css_class: "accent",
                    set_valign: gtk::Align::Center,
                    #[watch]
                    set_visible: model.selected(false),
                },
                connect_activated[sender] => move |row| {
                    collapse_expander(row);
                    let _ = sender.output(GpuPreferenceOut::Select(false));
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
            GpuPreferenceMsg::Sync(sync) => *self = Self::from_sync(sync),
        }
    }
}

fn preference_label(enabled: bool) -> String {
    if enabled {
        "开启".to_string()
    } else {
        "关闭".to_string()
    }
}
