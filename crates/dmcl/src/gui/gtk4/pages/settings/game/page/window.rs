//! 窗口分组：窗口化尺寸预设与全屏。

use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk;
use relm4::prelude::*;

use crate::gui::gtk4::pages::settings::common::collapse_expander;

use super::super::{WINDOW_PRESETS, window_preset};
use super::state::{group_subtitle, option_selected};

/// 与 [`WINDOW_PRESETS`] 对应的下拉显示文字。
const PRESET_LABELS: [&str; 6] = [
    "854 × 480",
    "1280 × 720",
    "1600 × 900",
    "1920 × 1080",
    "2560 × 1440",
    "3840 × 2160",
];

#[derive(Debug, Clone)]
pub(super) struct WindowSync {
    pub allow_inherit: bool,
    pub inherited: bool,
    pub fullscreen: bool,
    pub width: u32,
    pub height: u32,
    pub global_fullscreen: bool,
    pub global_width: u32,
    pub global_height: u32,
}

#[derive(Debug)]
pub(super) enum WindowMsg {
    Sync(WindowSync),
}

#[derive(Debug)]
pub(super) enum WindowOut {
    Inherit,
    PresetSelected(u32),
    FullscreenSelected(bool),
}

pub(super) struct WindowGroup {
    allow_inherit: bool,
    inherited: bool,
    fullscreen: bool,
    width: u32,
    height: u32,
    global_fullscreen: bool,
    global_width: u32,
    global_height: u32,
}

impl WindowGroup {
    fn from_sync(sync: WindowSync) -> Self {
        Self {
            allow_inherit: sync.allow_inherit,
            inherited: sync.inherited,
            fullscreen: sync.fullscreen,
            width: sync.width,
            height: sync.height,
            global_fullscreen: sync.global_fullscreen,
            global_width: sync.global_width,
            global_height: sync.global_height,
        }
    }

    fn preset_index(&self) -> u32 {
        window_preset(self.width, self.height).unwrap_or(0) as u32
    }

    fn preset_sensitive(&self) -> bool {
        !self.inherited && !self.fullscreen
    }

    fn windowed_selected(&self) -> bool {
        option_selected(self.inherited, !self.fullscreen)
    }

    fn fullscreen_selected(&self) -> bool {
        option_selected(self.inherited, self.fullscreen)
    }

    fn subtitle(&self) -> String {
        group_subtitle(
            self.inherited,
            window_label(self.fullscreen, self.width, self.height),
        )
    }

    fn global_label(&self) -> String {
        window_label(
            self.global_fullscreen,
            self.global_width,
            self.global_height,
        )
    }
}

#[relm4::component(pub(super))]
impl SimpleComponent for WindowGroup {
    type Init = WindowSync;
    type Input = WindowMsg;
    type Output = WindowOut;

    view! {
        adw::ExpanderRow {
            set_title: "窗口类型",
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
                set_subtitle: &model.global_label(),
                add_suffix = &gtk::Image {
                    set_icon_name: Some("object-select-symbolic"),
                    add_css_class: "accent",
                    set_valign: gtk::Align::Center,
                    #[watch]
                    set_visible: model.inherited,
                },
                connect_activated[sender] => move |row| {
                    collapse_expander(row);
                    let _ = sender.output(WindowOut::Inherit);
                },
            },

            add_row = &adw::ActionRow {
                set_title: "窗口化",
                set_use_markup: false,
                set_activatable: true,
                #[name(preset_dropdown)]
                add_suffix = &gtk::DropDown::from_strings(&PRESET_LABELS) {
                    set_enable_search: false,
                    set_valign: gtk::Align::Center,
                    #[watch]
                    set_sensitive: model.preset_sensitive(),
                    #[track = "model.preset_index() != preset_dropdown.selected()"]
                    #[block_signal(window_preset_handler)]
                    set_selected: model.preset_index(),
                    connect_selected_notify[sender] => move |dropdown| {
                        let _ = sender.output(WindowOut::PresetSelected(dropdown.selected()));
                    } @window_preset_handler,
                },
                add_suffix = &gtk::Image {
                    set_icon_name: Some("object-select-symbolic"),
                    add_css_class: "accent",
                    set_valign: gtk::Align::Center,
                    #[watch]
                    set_visible: model.windowed_selected(),
                },
                connect_activated[sender] => move |row| {
                    collapse_expander(row);
                    let _ = sender.output(WindowOut::FullscreenSelected(false));
                },
            },

            add_row = &adw::ActionRow {
                set_title: "全屏",
                set_use_markup: false,
                set_activatable: true,
                add_suffix = &gtk::Image {
                    set_icon_name: Some("object-select-symbolic"),
                    add_css_class: "accent",
                    set_valign: gtk::Align::Center,
                    #[watch]
                    set_visible: model.fullscreen_selected(),
                },
                connect_activated[sender] => move |row| {
                    collapse_expander(row);
                    let _ = sender.output(WindowOut::FullscreenSelected(true));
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
            WindowMsg::Sync(sync) => *self = Self::from_sync(sync),
        }
    }
}

fn window_label(fullscreen: bool, width: u32, height: u32) -> String {
    if fullscreen {
        return "全屏".to_string();
    }
    let index = window_preset(width, height).unwrap_or(0);
    let preset = &WINDOW_PRESETS[index];
    format!("窗口化（{} × {}）", preset.width, preset.height)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preset_labels_match_window_presets() {
        for (label, preset) in PRESET_LABELS.iter().zip(WINDOW_PRESETS) {
            assert_eq!(*label, format!("{} × {}", preset.width, preset.height));
        }
    }
}
