//! 首选项里的「外观」分类：界面颜色样式。

use std::rc::Rc;

use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk;
use relm4::prelude::*;

use crate::config::Gtk4Theme;
use crate::gui::gtk4::app::{config_store, Shell};

/// 三色样张的样式。
pub(crate) const CSS: &str = "\
.dmcl-style-switcher { margin: 9px; }
.dmcl-style-switcher checkbutton { padding: 0; min-height: 44px; min-width: 44px; padding: 1px; background-clip: content-box; border-radius: 9999px; box-shadow: inset 0 0 0 1px @borders; }
.dmcl-style-switcher checkbutton:checked { box-shadow: inset 0 0 0 2px @accent_bg_color; }
.dmcl-style-switcher checkbutton.system { background-image: linear-gradient(to bottom right, #fff 49.99%, #202020 50.01%); }
.dmcl-style-switcher checkbutton.light { background-color: #fff; }
.dmcl-style-switcher checkbutton.dark { background-color: #202020; }
.dmcl-style-switcher checkbutton radio { -gtk-icon-source: none; border: none; background: none; box-shadow: none; min-width: 12px; min-height: 12px; border-radius: 9999px; transform: translate(27px, 14px); padding: 2px; }
.dmcl-style-switcher checkbutton radio:checked { -gtk-icon-source: -gtk-icontheme(\"object-select-symbolic\"); background-color: @accent_bg_color; color: @accent_fg_color; }";

/// 应用配置里的主题选择。
///
/// 在构建窗口之前调用，避免先用系统样式画一帧再切换。
pub(crate) fn apply_theme(theme: Gtk4Theme) {
    let scheme = match theme {
        Gtk4Theme::System => adw::ColorScheme::PreferLight,
        Gtk4Theme::Light => adw::ColorScheme::ForceLight,
        Gtk4Theme::Dark => adw::ColorScheme::ForceDark,
    };
    adw::StyleManager::default().set_color_scheme(scheme);
}

/// 「外观」分类收到的消息。
#[derive(Debug)]
pub(crate) enum AppearanceMsg {
    /// 用户选了另一种颜色样式。
    Theme(Gtk4Theme),
    /// 共享配置变了：重新读取主题。
    ConfigChanged,
}

pub(crate) struct AppearancePage {
    shell: Rc<Shell>,
    theme: Gtk4Theme,
}

#[relm4::component(pub(crate))]
impl SimpleComponent for AppearancePage {
    type Init = Rc<Shell>;
    type Input = AppearanceMsg;
    type Output = ();

    view! {
        adw::PreferencesPage {
            adw::PreferencesGroup {
                set_title: "样式",
                set_description: Some("选择界面使用的颜色样式。"),

                adw::PreferencesRow {
                    set_activatable: false,
                    set_focusable: false,

                    #[wrap(Some)]
                    set_child = &gtk::Box {
                        add_css_class: "dmcl-style-switcher",
                        set_orientation: gtk::Orientation::Horizontal,
                        set_spacing: 12,
                        set_hexpand: true,

                        gtk::Box {
                            set_orientation: gtk::Orientation::Vertical,
                            set_spacing: 6,
                            set_hexpand: true,

                            #[name(theme_system)]
                            gtk::CheckButton {
                                add_css_class: "system",
                                set_tooltip_text: Some("跟随系统"),
                                set_halign: gtk::Align::Center,
                                set_focus_on_click: false,
                                #[watch]
                                set_active: model.theme == Gtk4Theme::System,
                                connect_toggled[sender] => move |button| {
                                    if button.is_active() {
                                        sender.input(AppearanceMsg::Theme(Gtk4Theme::System));
                                    }
                                },
                            },

                            gtk::Label {
                                set_label: "跟随系统",
                            },
                        },

                        gtk::Box {
                            set_orientation: gtk::Orientation::Vertical,
                            set_spacing: 6,
                            set_hexpand: true,

                            #[name(theme_light)]
                            gtk::CheckButton {
                                add_css_class: "light",
                                set_tooltip_text: Some("浅色"),
                                set_halign: gtk::Align::Center,
                                set_focus_on_click: false,
                                #[watch]
                                set_active: model.theme == Gtk4Theme::Light,
                                connect_toggled[sender] => move |button| {
                                    if button.is_active() {
                                        sender.input(AppearanceMsg::Theme(Gtk4Theme::Light));
                                    }
                                },
                            },

                            gtk::Label {
                                set_label: "浅色",
                            },
                        },

                        gtk::Box {
                            set_orientation: gtk::Orientation::Vertical,
                            set_spacing: 6,
                            set_hexpand: true,

                            #[name(theme_dark)]
                            gtk::CheckButton {
                                add_css_class: "dark",
                                set_tooltip_text: Some("深色"),
                                set_halign: gtk::Align::Center,
                                set_focus_on_click: false,
                                #[watch]
                                set_active: model.theme == Gtk4Theme::Dark,
                                connect_toggled[sender] => move |button| {
                                    if button.is_active() {
                                        sender.input(AppearanceMsg::Theme(Gtk4Theme::Dark));
                                    }
                                },
                            },

                            gtk::Label {
                                set_label: "深色",
                            },
                        },
                    },
                },
            },
        }
    }

    fn init(
        shell: Self::Init,
        _root: Self::Root,
        sender: ComponentSender<Self>,
    ) -> ComponentParts<Self> {
        let theme = config_store::store().config().read().gtk4.theme;
        let model = Self { shell, theme };
        let widgets = view_output!();

        // 三个色板互斥；分组后点击已选中的那个也不会把它取消。
        widgets.theme_light.set_group(Some(&widgets.theme_system));
        widgets.theme_dark.set_group(Some(&widgets.theme_system));
        widgets
            .theme_system
            .update_property(&[gtk::accessible::Property::Label("跟随系统")]);
        widgets
            .theme_light
            .update_property(&[gtk::accessible::Property::Label("浅色")]);
        widgets
            .theme_dark
            .update_property(&[gtk::accessible::Property::Label("深色")]);

        ComponentParts { model, widgets }
    }

    fn update(&mut self, message: Self::Input, _sender: ComponentSender<Self>) {
        match message {
            AppearanceMsg::Theme(theme) => {
                if self.theme == theme {
                    return;
                }
                self.theme = theme;
                apply_theme(theme);
                let shell = self.shell.clone();
                config_store::store().update(
                    move |config| config.gtk4.theme = theme,
                    move |err| shell.global_toast(&format!("无法保存外观设置：{err:#}")),
                );
            }
            AppearanceMsg::ConfigChanged => {
                let theme = config_store::store().config().read().gtk4.theme;
                if self.theme != theme {
                    self.theme = theme;
                    apply_theme(theme);
                }
            }
        }
    }
}
