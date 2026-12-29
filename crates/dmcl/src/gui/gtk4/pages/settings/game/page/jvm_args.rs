//! JVM 参数分组：使用默认参数，或用自定义参数取代。

use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk;
use relm4::prelude::*;

use crate::gui::gtk4::PendingText;
use crate::gui::gtk4::pages::settings::common::collapse_expander;

use super::state::{group_subtitle, option_selected};

#[derive(Debug, Clone)]
pub(super) struct JvmArgsSync {
    pub allow_inherit: bool,
    pub inherited: bool,
    pub value: Option<String>,
    pub global: Option<String>,
}

#[derive(Debug)]
pub(super) enum JvmArgsMsg {
    Sync(JvmArgsSync),
    DefaultSelected,
    CustomSelected,
    Changed(String),
}

#[derive(Debug)]
pub(super) enum JvmArgsOut {
    Inherit,
    ModeSelected(bool),
    Changed(String),
}

pub(super) struct JvmArgsGroup {
    allow_inherit: bool,
    inherited: bool,
    value: Option<String>,
    global: Option<String>,
    /// 点击「自定义」后的一次性聚焦请求；聚焦不是 view! 能表达的属性，在 `post_view` 消费。
    focus_request: bool,
    /// 仅外部同步改写文本时回填输入框。
    pending_text: PendingText,
}

impl JvmArgsGroup {
    fn from_sync(sync: JvmArgsSync) -> Self {
        Self {
            allow_inherit: sync.allow_inherit,
            inherited: sync.inherited,
            value: sync.value,
            global: sync.global,
            focus_request: false,
            pending_text: PendingText::default(),
        }
    }

    fn custom(&self) -> bool {
        self.value.is_some()
    }

    fn text(&self) -> &str {
        self.value.as_deref().unwrap_or_default()
    }

    fn subtitle(&self) -> String {
        group_subtitle(self.inherited, jvm_args_label(self.value.as_deref()))
    }

    fn default_selected(&self) -> bool {
        option_selected(self.inherited, !self.custom())
    }

    fn custom_selected(&self) -> bool {
        option_selected(self.inherited, self.custom())
    }
}

#[relm4::component(pub(super))]
impl SimpleComponent for JvmArgsGroup {
    type Init = JvmArgsSync;
    type Input = JvmArgsMsg;
    type Output = JvmArgsOut;

    view! {
        adw::ExpanderRow {
            set_title: "JVM 参数",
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
                set_subtitle: &jvm_args_label(model.global.as_deref()),
                add_suffix = &gtk::Image {
                    set_icon_name: Some("object-select-symbolic"),
                    add_css_class: "accent",
                    set_valign: gtk::Align::Center,
                    #[watch]
                    set_visible: model.inherited,
                },
                connect_activated[sender] => move |row| {
                    collapse_expander(row);
                    let _ = sender.output(JvmArgsOut::Inherit);
                },
            },

            add_row = &adw::ActionRow {
                set_title: "默认",
                set_subtitle: "使用默认 JVM 参数",
                set_use_markup: false,
                set_activatable: true,
                add_suffix = &gtk::Image {
                    set_icon_name: Some("object-select-symbolic"),
                    add_css_class: "accent",
                    set_valign: gtk::Align::Center,
                    #[watch]
                    set_visible: model.default_selected(),
                },
                connect_activated[sender] => move |row| {
                    collapse_expander(row);
                    sender.input(JvmArgsMsg::DefaultSelected);
                },
            },

            add_row = &adw::ActionRow {
                set_title: "自定义",
                set_subtitle: "使用自定义的附加参数",
                set_use_markup: false,
                set_activatable: true,
                add_suffix = &gtk::Image {
                    set_icon_name: Some("object-select-symbolic"),
                    add_css_class: "accent",
                    set_valign: gtk::Align::Center,
                    #[watch]
                    set_visible: model.custom_selected(),
                },
                connect_activated[sender] => move |_| {
                    sender.input(JvmArgsMsg::CustomSelected);
                },
            },

            #[name(jvm_args_entry)]
            add_row = &adw::EntryRow {
                set_title: "附加参数",
                #[watch]
                set_visible: model.custom(),
                #[watch]
                set_sensitive: !model.inherited,
                #[track = "model.pending_text.is_pending()"]
                #[block_signal(entry_handler)]
                set_text: model.pending_text.text(),
                connect_changed[sender] => move |entry| {
                    sender.input(JvmArgsMsg::Changed(entry.text().to_string()));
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
        model.pending_text = PendingText::new(model.text());
        let widgets = view_output!();
        ComponentParts { model, widgets }
    }

    fn update(&mut self, message: Self::Input, sender: ComponentSender<Self>) {
        self.focus_request = false;
        self.pending_text.clear();
        match message {
            JvmArgsMsg::Sync(sync) => {
                let previous = self.text().to_string();
                *self = Self::from_sync(sync);
                if self.text() != previous {
                    let text = self.text().to_string();
                    self.pending_text.request(text);
                }
            }
            JvmArgsMsg::DefaultSelected => {
                let _ = sender.output(JvmArgsOut::ModeSelected(false));
            }
            JvmArgsMsg::CustomSelected => {
                let value = self.text().to_string();
                self.value = Some(value);
                self.focus_request = true;
                let _ = sender.output(JvmArgsOut::ModeSelected(true));
            }
            JvmArgsMsg::Changed(value) => {
                if self.value.as_deref() == Some(value.as_str()) {
                    return;
                }
                self.value = Some(value.clone());
                let _ = sender.output(JvmArgsOut::Changed(value));
            }
        }
    }

    fn post_view() {
        if model.focus_request && !widgets.jvm_args_entry.has_focus() {
            widgets.jvm_args_entry.grab_focus();
        }
    }
}

fn jvm_args_label(args: Option<&str>) -> String {
    match args {
        None => "默认".to_string(),
        Some(args) if args.trim().is_empty() => "自定义（未填写）".to_string(),
        Some(args) => args.to_string(),
    }
}
