//! 进程优先级分组：低 / 正常 / 高。

use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk;
use relm4::prelude::*;

use crate::config::ProcessPriority;
use crate::gui::gtk4::pages::settings::common::collapse_expander;

use super::state::{group_subtitle, option_selected};

#[derive(Debug, Clone)]
pub(super) struct PrioritySync {
    pub allow_inherit: bool,
    pub inherited: bool,
    pub value: ProcessPriority,
    pub global: ProcessPriority,
}

#[derive(Debug)]
pub(super) enum PriorityMsg {
    Sync(PrioritySync),
}

#[derive(Debug)]
pub(super) enum PriorityOut {
    Inherit,
    Select(ProcessPriority),
}

pub(super) struct PriorityGroup {
    allow_inherit: bool,
    inherited: bool,
    value: ProcessPriority,
    global: ProcessPriority,
}

impl PriorityGroup {
    fn from_sync(sync: PrioritySync) -> Self {
        Self {
            allow_inherit: sync.allow_inherit,
            inherited: sync.inherited,
            value: sync.value,
            global: sync.global,
        }
    }

    fn subtitle(&self) -> String {
        group_subtitle(self.inherited, priority_label(self.value))
    }

    fn selected(&self, value: ProcessPriority) -> bool {
        option_selected(self.inherited, self.value == value)
    }
}

#[relm4::component(pub(super))]
impl SimpleComponent for PriorityGroup {
    type Init = PrioritySync;
    type Input = PriorityMsg;
    type Output = PriorityOut;

    view! {
        adw::ExpanderRow {
            set_title: "进程优先级",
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
                set_subtitle: &priority_label(model.global),
                add_suffix = &gtk::Image {
                    set_icon_name: Some("object-select-symbolic"),
                    add_css_class: "accent",
                    set_valign: gtk::Align::Center,
                    #[watch]
                    set_visible: model.inherited,
                },
                connect_activated[sender] => move |row| {
                    collapse_expander(row);
                    let _ = sender.output(PriorityOut::Inherit);
                },
            },

            add_row = &adw::ActionRow {
                set_title: "低",
                set_subtitle: "低于正常优先级",
                set_use_markup: false,
                set_activatable: true,
                add_suffix = &gtk::Image {
                    set_icon_name: Some("object-select-symbolic"),
                    add_css_class: "accent",
                    set_valign: gtk::Align::Center,
                    #[watch]
                    set_visible: model.selected(ProcessPriority::Low),
                },
                connect_activated[sender] => move |row| {
                    collapse_expander(row);
                    let _ = sender.output(PriorityOut::Select(ProcessPriority::Low));
                },
            },

            add_row = &adw::ActionRow {
                set_title: "正常",
                set_subtitle: "系统默认",
                set_use_markup: false,
                set_activatable: true,
                add_suffix = &gtk::Image {
                    set_icon_name: Some("object-select-symbolic"),
                    add_css_class: "accent",
                    set_valign: gtk::Align::Center,
                    #[watch]
                    set_visible: model.selected(ProcessPriority::Normal),
                },
                connect_activated[sender] => move |row| {
                    collapse_expander(row);
                    let _ = sender.output(PriorityOut::Select(ProcessPriority::Normal));
                },
            },

            add_row = &adw::ActionRow {
                set_title: "高",
                set_subtitle: "高于正常优先级",
                set_use_markup: false,
                set_activatable: true,
                add_suffix = &gtk::Image {
                    set_icon_name: Some("object-select-symbolic"),
                    add_css_class: "accent",
                    set_valign: gtk::Align::Center,
                    #[watch]
                    set_visible: model.selected(ProcessPriority::High),
                },
                connect_activated[sender] => move |row| {
                    collapse_expander(row);
                    let _ = sender.output(PriorityOut::Select(ProcessPriority::High));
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
            PriorityMsg::Sync(sync) => *self = Self::from_sync(sync),
        }
    }
}

fn priority_label(priority: ProcessPriority) -> String {
    match priority {
        ProcessPriority::Low => "低",
        ProcessPriority::Normal => "正常",
        ProcessPriority::High => "高",
    }
    .to_string()
}
