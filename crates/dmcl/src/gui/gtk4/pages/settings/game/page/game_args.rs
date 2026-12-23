//! 游戏参数分组：追加到游戏命令行的参数。

use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk;
use relm4::prelude::*;

use crate::gui::gtk4::pages::settings::common::collapse_expander;

use super::state::group_subtitle;

#[derive(Debug, Clone)]
pub(super) struct GameArgsSync {
    pub allow_inherit: bool,
    pub inherited: bool,
    pub value: String,
    pub global: String,
}

#[derive(Debug)]
pub(super) enum GameArgsMsg {
    Sync(GameArgsSync),
    Changed(String),
}

#[derive(Debug)]
pub(super) enum GameArgsOut {
    Inherit,
    Changed(String),
}

pub(super) struct GameArgsGroup {
    allow_inherit: bool,
    inherited: bool,
    value: String,
    global: String,
}

impl GameArgsGroup {
    fn from_sync(sync: GameArgsSync) -> Self {
        Self {
            allow_inherit: sync.allow_inherit,
            inherited: sync.inherited,
            value: sync.value,
            global: sync.global,
        }
    }

    fn subtitle(&self) -> String {
        group_subtitle(self.inherited, game_args_label(&self.value))
    }
}

#[relm4::component(pub(super))]
impl SimpleComponent for GameArgsGroup {
    type Init = GameArgsSync;
    type Input = GameArgsMsg;
    type Output = GameArgsOut;

    view! {
        adw::ExpanderRow {
            set_title: "游戏参数",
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
                set_subtitle: &game_args_label(&model.global),
                add_suffix = &gtk::Image {
                    set_icon_name: Some("object-select-symbolic"),
                    add_css_class: "accent",
                    set_valign: gtk::Align::Center,
                    #[watch]
                    set_visible: model.inherited,
                },
                connect_activated[sender] => move |row| {
                    collapse_expander(row);
                    let _ = sender.output(GameArgsOut::Inherit);
                },
            },

            #[name(entry)]
            add_row = &adw::EntryRow {
                set_title: "附加参数",
                #[watch]
                set_sensitive: !model.inherited,
                #[track = "model.value != entry.text().as_str()"]
                #[block_signal(entry_handler)]
                set_text: &model.value,
                connect_changed[sender] => move |entry| {
                    sender.input(GameArgsMsg::Changed(entry.text().to_string()));
                } @entry_handler,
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

    fn update(&mut self, message: Self::Input, sender: ComponentSender<Self>) {
        match message {
            GameArgsMsg::Sync(sync) => *self = Self::from_sync(sync),
            GameArgsMsg::Changed(value) => {
                if self.value == value {
                    return;
                }
                self.value = value.clone();
                let _ = sender.output(GameArgsOut::Changed(value));
            }
        }
    }
}

fn game_args_label(args: &str) -> String {
    let args = args.trim();
    if args.is_empty() {
        "未设置".to_string()
    } else {
        args.to_string()
    }
}
