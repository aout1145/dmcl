//! 快速游玩分组：无 / 单人游戏 / 多人联机 / Realms，每个目标带一个输入框。

use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk;
use relm4::prelude::*;

use crate::config::{QuickPlayConfig, QuickPlayTarget};
use crate::gui::gtk4::PendingText;
use crate::gui::gtk4::pages::settings::common::collapse_expander;

use super::state::{group_subtitle, option_selected};

#[derive(Debug, Clone)]
pub(super) struct QuickPlaySync {
    pub allow_inherit: bool,
    pub inherited: bool,
    pub value: Option<QuickPlayConfig>,
    pub global: Option<QuickPlayConfig>,
}

#[derive(Debug)]
pub(super) enum QuickPlayMsg {
    Sync(QuickPlaySync),
    NoneSelected,
    TargetSelected(QuickPlayTarget),
    ValueChanged(QuickPlayTarget, String),
}

#[derive(Debug)]
pub(super) enum QuickPlayOut {
    Inherit,
    Selected {
        target: Option<QuickPlayTarget>,
        value: String,
    },
    ValueChanged(QuickPlayTarget, String),
}

pub(super) struct QuickPlayGroup {
    allow_inherit: bool,
    inherited: bool,
    value: Option<QuickPlayConfig>,
    global: Option<QuickPlayConfig>,
    /// 三个目标行各自保留的输入草稿；选中的目标与 `value` 同步。
    inputs: [String; 3],
    /// 仅外部同步改写输入草稿时回填输入框。
    pending_inputs: [PendingText; 3],
}

impl QuickPlayGroup {
    fn from_sync(sync: QuickPlaySync) -> Self {
        let mut inputs = [String::new(), String::new(), String::new()];
        if let Some(quick) = &sync.value {
            inputs[target_slot(quick.target)] = quick.value.clone();
        }
        Self {
            allow_inherit: sync.allow_inherit,
            inherited: sync.inherited,
            value: sync.value,
            global: sync.global,
            inputs,
            pending_inputs: std::array::from_fn(|_| PendingText::default()),
        }
    }

    fn apply_sync(&mut self, sync: QuickPlaySync) {
        let value_changed = self.value != sync.value;
        self.allow_inherit = sync.allow_inherit;
        self.inherited = sync.inherited;
        self.global = sync.global;
        self.value = sync.value;
        if value_changed && let Some(quick) = &self.value {
            let slot = target_slot(quick.target);
            if self.inputs[slot] != quick.value {
                self.inputs[slot] = quick.value.clone();
                self.pending_inputs[slot].request(quick.value.clone());
            }
        }
    }

    fn input(&self, target: QuickPlayTarget) -> &str {
        &self.inputs[target_slot(target)]
    }

    fn none_selected(&self) -> bool {
        option_selected(self.inherited, self.value.is_none())
    }

    fn selected(&self, target: QuickPlayTarget) -> bool {
        option_selected(
            self.inherited,
            self.value
                .as_ref()
                .is_some_and(|quick| quick.target == target),
        )
    }

    fn subtitle(&self) -> String {
        group_subtitle(self.inherited, quick_play_label(self.value.as_ref()))
    }
}

#[relm4::component(pub(super))]
impl SimpleComponent for QuickPlayGroup {
    type Init = QuickPlaySync;
    type Input = QuickPlayMsg;
    type Output = QuickPlayOut;

    view! {
        adw::ExpanderRow {
            set_title: "快速游玩",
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
                set_subtitle: &quick_play_label(model.global.as_ref()),
                add_suffix = &gtk::Image {
                    set_icon_name: Some("object-select-symbolic"),
                    add_css_class: "accent",
                    set_valign: gtk::Align::Center,
                    #[watch]
                    set_visible: model.inherited,
                },
                connect_activated[sender] => move |row| {
                    collapse_expander(row);
                    let _ = sender.output(QuickPlayOut::Inherit);
                },
            },

            add_row = &adw::ActionRow {
                set_title: "无",
                set_use_markup: false,
                set_activatable: true,
                add_suffix = &gtk::Image {
                    set_icon_name: Some("object-select-symbolic"),
                    add_css_class: "accent",
                    set_valign: gtk::Align::Center,
                    #[watch]
                    set_visible: model.none_selected(),
                },
                connect_activated[sender] => move |row| {
                    collapse_expander(row);
                    sender.input(QuickPlayMsg::NoneSelected);
                },
            },

            add_row = &adw::ActionRow {
                set_title: "单人游戏",
                set_use_markup: false,
                set_activatable: true,
                add_suffix = &gtk::Entry {
                    set_placeholder_text: Some("世界文件夹名"),
                    set_width_chars: 18,
                    set_valign: gtk::Align::Center,
                    #[watch]
                    set_sensitive: !model.inherited,
                    #[track = "model.pending_inputs[0].is_pending()"]
                    #[block_signal(single_handler)]
                    set_text: model.pending_inputs[0].text(),
                    connect_changed[sender] => move |entry| {
                        sender.input(QuickPlayMsg::ValueChanged(
                            QuickPlayTarget::Singleplayer,
                            entry.text().to_string(),
                        ));
                    } @single_handler,
                },
                add_suffix = &gtk::Image {
                    set_icon_name: Some("object-select-symbolic"),
                    add_css_class: "accent",
                    set_valign: gtk::Align::Center,
                    #[watch]
                    set_visible: model.selected(QuickPlayTarget::Singleplayer),
                },
                connect_activated[sender] => move |_| {
                    sender.input(QuickPlayMsg::TargetSelected(QuickPlayTarget::Singleplayer));
                },
            },

            add_row = &adw::ActionRow {
                set_title: "多人联机",
                set_use_markup: false,
                set_activatable: true,
                add_suffix = &gtk::Entry {
                    set_placeholder_text: Some("服务器地址"),
                    set_width_chars: 18,
                    set_valign: gtk::Align::Center,
                    #[watch]
                    set_sensitive: !model.inherited,
                    #[track = "model.pending_inputs[1].is_pending()"]
                    #[block_signal(multi_handler)]
                    set_text: model.pending_inputs[1].text(),
                    connect_changed[sender] => move |entry| {
                        sender.input(QuickPlayMsg::ValueChanged(
                            QuickPlayTarget::Multiplayer,
                            entry.text().to_string(),
                        ));
                    } @multi_handler,
                },
                add_suffix = &gtk::Image {
                    set_icon_name: Some("object-select-symbolic"),
                    add_css_class: "accent",
                    set_valign: gtk::Align::Center,
                    #[watch]
                    set_visible: model.selected(QuickPlayTarget::Multiplayer),
                },
                connect_activated[sender] => move |_| {
                    sender.input(QuickPlayMsg::TargetSelected(QuickPlayTarget::Multiplayer));
                },
            },

            add_row = &adw::ActionRow {
                set_title: "Realms",
                set_use_markup: false,
                set_activatable: true,
                add_suffix = &gtk::Entry {
                    set_placeholder_text: Some("Realm ID"),
                    set_width_chars: 18,
                    set_valign: gtk::Align::Center,
                    #[watch]
                    set_sensitive: !model.inherited,
                    #[track = "model.pending_inputs[2].is_pending()"]
                    #[block_signal(realms_handler)]
                    set_text: model.pending_inputs[2].text(),
                    connect_changed[sender] => move |entry| {
                        sender.input(QuickPlayMsg::ValueChanged(
                            QuickPlayTarget::Realms,
                            entry.text().to_string(),
                        ));
                    } @realms_handler,
                },
                add_suffix = &gtk::Image {
                    set_icon_name: Some("object-select-symbolic"),
                    add_css_class: "accent",
                    set_valign: gtk::Align::Center,
                    #[watch]
                    set_visible: model.selected(QuickPlayTarget::Realms),
                },
                connect_activated[sender] => move |_| {
                    sender.input(QuickPlayMsg::TargetSelected(QuickPlayTarget::Realms));
                },
            },
        }
    }

    fn init(
        init: Self::Init,
        _root: Self::Root,
        sender: ComponentSender<Self>,
    ) -> ComponentParts<Self> {
        let mut model = Self::from_sync(init);
        let pending = std::array::from_fn(|i| PendingText::new(model.inputs[i].clone()));
        model.pending_inputs = pending;
        let widgets = view_output!();
        ComponentParts { model, widgets }
    }

    fn update(&mut self, message: Self::Input, sender: ComponentSender<Self>) {
        for pending in &mut self.pending_inputs {
            pending.clear();
        }
        match message {
            QuickPlayMsg::Sync(sync) => self.apply_sync(sync),
            QuickPlayMsg::NoneSelected => {
                self.value = None;
                let _ = sender.output(QuickPlayOut::Selected {
                    target: None,
                    value: String::new(),
                });
            }
            QuickPlayMsg::TargetSelected(target) => {
                let value = self.input(target).to_string();
                self.value = Some(QuickPlayConfig {
                    target,
                    value: value.clone(),
                });
                let _ = sender.output(QuickPlayOut::Selected {
                    target: Some(target),
                    value,
                });
            }
            QuickPlayMsg::ValueChanged(target, value) => {
                let slot = target_slot(target);
                if self.inputs[slot] == value
                    && self
                        .value
                        .as_ref()
                        .is_some_and(|quick| quick.target == target && quick.value == value)
                {
                    return;
                }
                self.inputs[slot] = value.clone();
                self.value = Some(QuickPlayConfig {
                    target,
                    value: value.clone(),
                });
                let _ = sender.output(QuickPlayOut::ValueChanged(target, value));
            }
        }
    }
}

fn target_slot(target: QuickPlayTarget) -> usize {
    match target {
        QuickPlayTarget::Singleplayer => 0,
        QuickPlayTarget::Multiplayer => 1,
        QuickPlayTarget::Realms => 2,
    }
}

fn quick_play_target_label(target: QuickPlayTarget) -> &'static str {
    match target {
        QuickPlayTarget::Singleplayer => "单人游戏",
        QuickPlayTarget::Multiplayer => "多人联机",
        QuickPlayTarget::Realms => "Realms",
    }
}

fn quick_play_label(quick: Option<&QuickPlayConfig>) -> String {
    let Some(quick) = quick else {
        return "无".to_string();
    };
    let target = quick_play_target_label(quick.target);
    if quick.value.trim().is_empty() {
        format!("{target}（未填写）")
    } else {
        format!("{target}：{}", quick.value)
    }
}
