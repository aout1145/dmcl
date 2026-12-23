//! 游戏完整性分组：启动时如何检查游戏文件。

use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk;
use relm4::prelude::*;

use crate::config::GameIntegrity;
use crate::gui::gtk4::pages::settings::common::collapse_expander;

use super::state::{group_subtitle, option_selected};

#[derive(Debug, Clone)]
pub(super) struct GameIntegritySync {
    pub allow_inherit: bool,
    pub inherited: bool,
    pub value: GameIntegrity,
    pub global: GameIntegrity,
}

#[derive(Debug)]
pub(super) enum GameIntegrityMsg {
    Sync(GameIntegritySync),
}

#[derive(Debug)]
pub(super) enum GameIntegrityOut {
    Inherit,
    Select(GameIntegrity),
}

pub(super) struct GameIntegrityGroup {
    allow_inherit: bool,
    inherited: bool,
    value: GameIntegrity,
    global: GameIntegrity,
}

impl GameIntegrityGroup {
    fn from_sync(sync: GameIntegritySync) -> Self {
        Self {
            allow_inherit: sync.allow_inherit,
            inherited: sync.inherited,
            value: sync.value,
            global: sync.global,
        }
    }

    fn subtitle(&self) -> String {
        group_subtitle(self.inherited, integrity_label(self.value))
    }

    fn selected(&self, value: GameIntegrity) -> bool {
        option_selected(self.inherited, self.value == value)
    }
}

#[relm4::component(pub(super))]
impl SimpleComponent for GameIntegrityGroup {
    type Init = GameIntegritySync;
    type Input = GameIntegrityMsg;
    type Output = GameIntegrityOut;

    view! {
        adw::ExpanderRow {
            set_title: "游戏完整性",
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
                set_subtitle: &integrity_label(model.global),
                add_suffix = &gtk::Image {
                    set_icon_name: Some("object-select-symbolic"),
                    add_css_class: "accent",
                    set_valign: gtk::Align::Center,
                    #[watch]
                    set_visible: model.inherited,
                },
                connect_activated[sender] => move |row| {
                    collapse_expander(row);
                    let _ = sender.output(GameIntegrityOut::Inherit);
                },
            },

            add_row = &adw::ActionRow {
                set_title: "忽略",
                set_subtitle: "不检查游戏文件",
                set_use_markup: false,
                set_activatable: true,
                add_suffix = &gtk::Image {
                    set_icon_name: Some("object-select-symbolic"),
                    add_css_class: "accent",
                    set_valign: gtk::Align::Center,
                    #[watch]
                    set_visible: model.selected(GameIntegrity::Ignore),
                },
                connect_activated[sender] => move |row| {
                    collapse_expander(row);
                    let _ = sender.output(GameIntegrityOut::Select(GameIntegrity::Ignore));
                },
            },

            add_row = &adw::ActionRow {
                set_title: "仅检查",
                set_subtitle: "在不完整时提示",
                set_use_markup: false,
                set_activatable: true,
                add_suffix = &gtk::Image {
                    set_icon_name: Some("object-select-symbolic"),
                    add_css_class: "accent",
                    set_valign: gtk::Align::Center,
                    #[watch]
                    set_visible: model.selected(GameIntegrity::Check),
                },
                connect_activated[sender] => move |row| {
                    collapse_expander(row);
                    let _ = sender.output(GameIntegrityOut::Select(GameIntegrity::Check));
                },
            },

            add_row = &adw::ActionRow {
                set_title: "检查并补全",
                set_subtitle: "自动下载缺失或损坏的文件",
                set_use_markup: false,
                set_activatable: true,
                add_suffix = &gtk::Image {
                    set_icon_name: Some("object-select-symbolic"),
                    add_css_class: "accent",
                    set_valign: gtk::Align::Center,
                    #[watch]
                    set_visible: model.selected(GameIntegrity::Complete),
                },
                connect_activated[sender] => move |row| {
                    collapse_expander(row);
                    let _ = sender.output(GameIntegrityOut::Select(GameIntegrity::Complete));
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
            GameIntegrityMsg::Sync(sync) => *self = Self::from_sync(sync),
        }
    }
}

fn integrity_label(integrity: GameIntegrity) -> String {
    match integrity {
        GameIntegrity::Ignore => "忽略",
        GameIntegrity::Check => "仅检查",
        GameIntegrity::Complete => "检查并补全",
    }
    .to_string()
}
