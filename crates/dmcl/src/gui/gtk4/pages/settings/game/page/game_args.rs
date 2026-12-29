//! 游戏参数分组：追加到游戏命令行的参数。

use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk;
use relm4::prelude::*;

use crate::gui::gtk4::PendingText;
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
    /// 仅外部同步改写文本时回填输入框。
    pending_text: PendingText,
}

impl GameArgsGroup {
    fn from_sync(sync: GameArgsSync) -> Self {
        Self {
            allow_inherit: sync.allow_inherit,
            inherited: sync.inherited,
            value: sync.value,
            global: sync.global,
            pending_text: PendingText::default(),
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

            add_row = &adw::EntryRow {
                set_title: "附加参数",
                #[track = "model.pending_text.is_pending()"]
                #[block_signal(entry_handler)]
                set_text: model.pending_text.text(),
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
        let mut model = Self::from_sync(init);
        model.pending_text = PendingText::new(model.value.clone());
        let widgets = view_output!();
        ComponentParts { model, widgets }
    }

    fn update(&mut self, message: Self::Input, sender: ComponentSender<Self>) {
        self.pending_text.clear();
        match message {
            GameArgsMsg::Sync(sync) => {
                let changed = self.value != sync.value;
                *self = Self::from_sync(sync);
                if changed {
                    self.pending_text.request(self.value.clone());
                }
            }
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
