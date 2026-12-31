//! 版本隔离分组：每个版本是否使用独立的游戏目录。

use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk;
use relm4::prelude::*;

use crate::pages::settings::common::collapse_expander;

use super::state::{group_subtitle, option_selected};

/// 父组件推给版本隔离分组的只读快照。
#[derive(Debug, Clone)]
pub(super) struct VersionIsolationSync {
    pub allow_inherit: bool,
    pub inherited: bool,
    pub value: bool,
    pub global: bool,
    /// 整合包实例强制开启版本隔离，相关选项不可修改。
    pub forced: bool,
}

#[derive(Debug)]
pub(super) enum VersionIsolationMsg {
    Sync(VersionIsolationSync),
}

#[derive(Debug)]
pub(super) enum VersionIsolationOut {
    Inherit,
    Select(bool),
}

pub(super) struct VersionIsolationGroup {
    allow_inherit: bool,
    inherited: bool,
    value: bool,
    global: bool,
    forced: bool,
}

impl VersionIsolationGroup {
    fn from_sync(sync: VersionIsolationSync) -> Self {
        Self {
            allow_inherit: sync.allow_inherit,
            inherited: sync.inherited,
            value: sync.value,
            global: sync.global,
            forced: sync.forced,
        }
    }

    fn subtitle(&self) -> String {
        if self.forced {
            "始终开启（整合包实例）".to_string()
        } else {
            group_subtitle(self.inherited, isolation_label(self.value))
        }
    }

    fn selected(&self, value: bool) -> bool {
        option_selected(self.inherited, self.value == value)
    }
}

#[relm4::component(pub(super))]
impl SimpleComponent for VersionIsolationGroup {
    type Init = VersionIsolationSync;
    type Input = VersionIsolationMsg;
    type Output = VersionIsolationOut;

    view! {
        adw::ExpanderRow {
            set_title: "版本隔离",
            set_use_markup: false,
            set_show_enable_switch: false,
            #[watch]
            set_subtitle: &model.subtitle(),

            add_row = &adw::ActionRow {
                set_title: "使用全局配置",
                set_use_markup: false,
                set_activatable: true,
                #[watch]
                set_visible: model.allow_inherit && !model.forced,
                #[watch]
                set_subtitle: &isolation_label(model.global),
                add_suffix = &gtk::Image {
                    set_icon_name: Some("object-select-symbolic"),
                    add_css_class: "accent",
                    set_valign: gtk::Align::Center,
                    #[watch]
                    set_visible: model.inherited,
                },
                connect_activated[sender] => move |row| {
                    collapse_expander(row);
                    let _ = sender.output(VersionIsolationOut::Inherit);
                },
            },

            add_row = &adw::ActionRow {
                set_title: "始终开启",
                set_subtitle: "整合包实例固定使用独立的游戏目录",
                set_use_markup: false,
                set_activatable: false,
                #[watch]
                set_visible: model.forced,
                add_suffix = &gtk::Image {
                    set_icon_name: Some("object-select-symbolic"),
                    add_css_class: "accent",
                    set_valign: gtk::Align::Center,
                },
            },

            add_row = &adw::ActionRow {
                set_title: "开启",
                set_subtitle: "每个版本使用独立的游戏目录",
                set_use_markup: false,
                set_activatable: true,
                #[watch]
                set_visible: !model.forced,
                add_suffix = &gtk::Image {
                    set_icon_name: Some("object-select-symbolic"),
                    add_css_class: "accent",
                    set_valign: gtk::Align::Center,
                    #[watch]
                    set_visible: model.selected(true),
                },
                connect_activated[sender] => move |row| {
                    collapse_expander(row);
                    let _ = sender.output(VersionIsolationOut::Select(true));
                },
            },

            add_row = &adw::ActionRow {
                set_title: "关闭",
                set_subtitle: "共用 Minecraft 根目录",
                set_use_markup: false,
                set_activatable: true,
                #[watch]
                set_visible: !model.forced,
                add_suffix = &gtk::Image {
                    set_icon_name: Some("object-select-symbolic"),
                    add_css_class: "accent",
                    set_valign: gtk::Align::Center,
                    #[watch]
                    set_visible: model.selected(false),
                },
                connect_activated[sender] => move |row| {
                    collapse_expander(row);
                    let _ = sender.output(VersionIsolationOut::Select(false));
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
            VersionIsolationMsg::Sync(sync) => *self = Self::from_sync(sync),
        }
    }
}

fn isolation_label(enabled: bool) -> String {
    if enabled {
        "开启".to_string()
    } else {
        "关闭".to_string()
    }
}
