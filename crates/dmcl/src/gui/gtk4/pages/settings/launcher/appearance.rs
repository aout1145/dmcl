//! 首选项里的「外观」分类：界面颜色样式与强调色。

use std::cell::OnceCell;
use std::rc::Rc;

use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk;
use relm4::prelude::*;

use crate::config::{Gtk4Accent, Gtk4Theme};
use crate::gui::gtk4::app::{config_store, Shell};

/// 外观分类的样式：主题三色样张与强调色样张。
pub(crate) const CSS: &str = "\
.dmcl-style-switcher { margin: 9px; }
.dmcl-style-switcher checkbutton { padding: 0; min-height: 44px; min-width: 44px; padding: 1px; background-clip: content-box; border-radius: 9999px; box-shadow: inset 0 0 0 1px @borders; }
.dmcl-style-switcher checkbutton:checked { box-shadow: inset 0 0 0 2px var(--accent-bg-color); }
.dmcl-style-switcher checkbutton.system { background-image: linear-gradient(to bottom right, #fff 49.99%, #202020 50.01%); }
.dmcl-style-switcher checkbutton.light { background-color: #fff; }
.dmcl-style-switcher checkbutton.dark { background-color: #202020; }
.dmcl-style-switcher checkbutton radio { -gtk-icon-source: none; border: none; background: none; box-shadow: none; min-width: 12px; min-height: 12px; border-radius: 9999px; transform: translate(27px, 14px); padding: 2px; }
.dmcl-style-switcher checkbutton radio:checked { -gtk-icon-source: -gtk-icontheme(\"object-select-symbolic\"); background-color: var(--accent-bg-color); color: var(--accent-fg-color); }
.dmcl-accent-switcher checkbutton { min-width: 24px; min-height: 24px; padding: 3px; background: var(--accent-bg-color); background-clip: content-box; border-radius: 9999px; outline: none; box-shadow: none; }
.dmcl-accent-switcher checkbutton:checked { box-shadow: 0 0 0 3px var(--accent-bg-color); }
.dmcl-accent-switcher checkbutton:focus:focus-visible { box-shadow: 0 0 0 3px color-mix(in srgb, var(--accent-color) 30%, transparent); }
.dmcl-accent-switcher checkbutton:checked:focus:focus-visible { box-shadow: 0 0 0 3px var(--accent-bg-color), 0 0 0 6px color-mix(in srgb, var(--accent-color) 30%, transparent); }
.dmcl-accent-switcher checkbutton.system { background-color: transparent; background-image: linear-gradient(to bottom right, var(--light-2) 49.99%, @accent_bg_color 50.01%); }
.dmcl-accent-switcher checkbutton.blue { --accent-bg-color: var(--accent-blue); }
.dmcl-accent-switcher checkbutton.teal { --accent-bg-color: var(--accent-teal); }
.dmcl-accent-switcher checkbutton.green { --accent-bg-color: var(--accent-green); }
.dmcl-accent-switcher checkbutton.yellow { --accent-bg-color: var(--accent-yellow); }
.dmcl-accent-switcher checkbutton.orange { --accent-bg-color: var(--accent-orange); }
.dmcl-accent-switcher checkbutton.red { --accent-bg-color: var(--accent-red); }
.dmcl-accent-switcher checkbutton.pink { --accent-bg-color: var(--accent-pink); }
.dmcl-accent-switcher checkbutton.purple { --accent-bg-color: var(--accent-purple); }
.dmcl-accent-switcher checkbutton.slate { --accent-bg-color: var(--accent-slate); }
.dmcl-accent-switcher checkbutton.blue, .dmcl-accent-switcher checkbutton.teal, .dmcl-accent-switcher checkbutton.green, .dmcl-accent-switcher checkbutton.yellow, .dmcl-accent-switcher checkbutton.orange, .dmcl-accent-switcher checkbutton.red, .dmcl-accent-switcher checkbutton.pink, .dmcl-accent-switcher checkbutton.purple, .dmcl-accent-switcher checkbutton.slate { --accent-color: oklab(from var(--accent-bg-color) var(--standalone-color-oklab)); }
.dmcl-accent-switcher checkbutton radio { -gtk-icon-source: none; min-width: 0; min-height: 0; padding: 0; border: none; background: none; box-shadow: none; }";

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

thread_local! {
    /// 应用级强调色覆盖。切换时重载同一个 provider，避免反复注册。
    static ACCENT_PROVIDER: OnceCell<gtk::CssProvider> = const { OnceCell::new() };
}

/// 应用配置里的强调色。
///
/// libadwaita 只暴露系统强调色，应用级覆盖走它的 CSS 变量；`--accent-color`
/// 由 libadwaita 按当前明暗样式从背景色派生，不需要手动给。
pub(crate) fn apply_accent(accent: Gtk4Accent) {
    ACCENT_PROVIDER.with(|cell| {
        let provider = cell.get_or_init(|| {
            let provider = gtk::CssProvider::new();
            gtk::style_context_add_provider_for_display(
                &gtk::gdk::Display::default().expect("GTK 已初始化"),
                &provider,
                gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
            );
            provider
        });
        provider.load_from_string(&accent_css(accent));
    });
}

fn accent_css(accent: Gtk4Accent) -> String {
    let color = match accent {
        Gtk4Accent::FollowSystem => return String::new(),
        Gtk4Accent::Blue => "var(--accent-blue)",
        Gtk4Accent::Teal => "var(--accent-teal)",
        Gtk4Accent::Green => "var(--accent-green)",
        Gtk4Accent::Yellow => "var(--accent-yellow)",
        Gtk4Accent::Orange => "var(--accent-orange)",
        Gtk4Accent::Red => "var(--accent-red)",
        Gtk4Accent::Pink => "var(--accent-pink)",
        Gtk4Accent::Purple => "var(--accent-purple)",
        Gtk4Accent::Slate => "var(--accent-slate)",
    };
    format!(":root {{ --accent-bg-color: {color}; }}")
}

/// 「外观」分类收到的消息。
#[derive(Debug)]
pub(crate) enum AppearanceMsg {
    /// 用户选了另一种颜色样式。
    Theme(Gtk4Theme),
    /// 用户选了另一种强调色。
    Accent(Gtk4Accent),
    /// 共享配置变了：重新读取外观设置。
    ConfigChanged,
}

pub(crate) struct AppearancePage {
    shell: Rc<Shell>,
    theme: Gtk4Theme,
    accent: Gtk4Accent,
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

            adw::PreferencesGroup {
                set_title: "强调色",
                set_description: Some("「跟随系统」使用桌面环境设置的强调色。"),

                adw::PreferencesRow {
                    set_activatable: false,
                    set_focusable: false,

                    #[wrap(Some)]
                    set_child = &gtk::Box {
                        set_orientation: gtk::Orientation::Vertical,
                        set_spacing: 12,
                        set_halign: gtk::Align::Center,
                        set_valign: gtk::Align::Center,
                        set_margin_top: 12,
                        set_margin_bottom: 12,

                        gtk::Box {
                            add_css_class: "dmcl-accent-switcher",
                            set_orientation: gtk::Orientation::Horizontal,
                            set_spacing: 12,
                            set_halign: gtk::Align::Center,

                            #[name(accent_system)]
                            gtk::CheckButton {
                                add_css_class: "system",
                                set_tooltip_text: Some("跟随系统"),
                                set_focus_on_click: false,
                                #[watch]
                                set_active: model.accent == Gtk4Accent::FollowSystem,
                                connect_toggled[sender] => move |button| {
                                    if button.is_active() {
                                        sender.input(AppearanceMsg::Accent(Gtk4Accent::FollowSystem));
                                    }
                                },
                            },

                            #[name(accent_blue)]
                            gtk::CheckButton {
                                add_css_class: "blue",
                                set_tooltip_text: Some("蓝色"),
                                set_focus_on_click: false,
                                #[watch]
                                set_active: model.accent == Gtk4Accent::Blue,
                                connect_toggled[sender] => move |button| {
                                    if button.is_active() {
                                        sender.input(AppearanceMsg::Accent(Gtk4Accent::Blue));
                                    }
                                },
                            },

                            #[name(accent_teal)]
                            gtk::CheckButton {
                                add_css_class: "teal",
                                set_tooltip_text: Some("青色"),
                                set_focus_on_click: false,
                                #[watch]
                                set_active: model.accent == Gtk4Accent::Teal,
                                connect_toggled[sender] => move |button| {
                                    if button.is_active() {
                                        sender.input(AppearanceMsg::Accent(Gtk4Accent::Teal));
                                    }
                                },
                            },

                            #[name(accent_green)]
                            gtk::CheckButton {
                                add_css_class: "green",
                                set_tooltip_text: Some("绿色"),
                                set_focus_on_click: false,
                                #[watch]
                                set_active: model.accent == Gtk4Accent::Green,
                                connect_toggled[sender] => move |button| {
                                    if button.is_active() {
                                        sender.input(AppearanceMsg::Accent(Gtk4Accent::Green));
                                    }
                                },
                            },

                            #[name(accent_yellow)]
                            gtk::CheckButton {
                                add_css_class: "yellow",
                                set_tooltip_text: Some("黄色"),
                                set_focus_on_click: false,
                                #[watch]
                                set_active: model.accent == Gtk4Accent::Yellow,
                                connect_toggled[sender] => move |button| {
                                    if button.is_active() {
                                        sender.input(AppearanceMsg::Accent(Gtk4Accent::Yellow));
                                    }
                                },
                            },
                        },

                        gtk::Box {
                            add_css_class: "dmcl-accent-switcher",
                            set_orientation: gtk::Orientation::Horizontal,
                            set_spacing: 12,
                            set_halign: gtk::Align::Center,

                            #[name(accent_orange)]
                            gtk::CheckButton {
                                add_css_class: "orange",
                                set_tooltip_text: Some("橙色"),
                                set_focus_on_click: false,
                                #[watch]
                                set_active: model.accent == Gtk4Accent::Orange,
                                connect_toggled[sender] => move |button| {
                                    if button.is_active() {
                                        sender.input(AppearanceMsg::Accent(Gtk4Accent::Orange));
                                    }
                                },
                            },

                            #[name(accent_red)]
                            gtk::CheckButton {
                                add_css_class: "red",
                                set_tooltip_text: Some("红色"),
                                set_focus_on_click: false,
                                #[watch]
                                set_active: model.accent == Gtk4Accent::Red,
                                connect_toggled[sender] => move |button| {
                                    if button.is_active() {
                                        sender.input(AppearanceMsg::Accent(Gtk4Accent::Red));
                                    }
                                },
                            },

                            #[name(accent_pink)]
                            gtk::CheckButton {
                                add_css_class: "pink",
                                set_tooltip_text: Some("粉色"),
                                set_focus_on_click: false,
                                #[watch]
                                set_active: model.accent == Gtk4Accent::Pink,
                                connect_toggled[sender] => move |button| {
                                    if button.is_active() {
                                        sender.input(AppearanceMsg::Accent(Gtk4Accent::Pink));
                                    }
                                },
                            },

                            #[name(accent_purple)]
                            gtk::CheckButton {
                                add_css_class: "purple",
                                set_tooltip_text: Some("紫色"),
                                set_focus_on_click: false,
                                #[watch]
                                set_active: model.accent == Gtk4Accent::Purple,
                                connect_toggled[sender] => move |button| {
                                    if button.is_active() {
                                        sender.input(AppearanceMsg::Accent(Gtk4Accent::Purple));
                                    }
                                },
                            },

                            #[name(accent_slate)]
                            gtk::CheckButton {
                                add_css_class: "slate",
                                set_tooltip_text: Some("灰色"),
                                set_focus_on_click: false,
                                #[watch]
                                set_active: model.accent == Gtk4Accent::Slate,
                                connect_toggled[sender] => move |button| {
                                    if button.is_active() {
                                        sender.input(AppearanceMsg::Accent(Gtk4Accent::Slate));
                                    }
                                },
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
        let accent = config_store::store().config().read().gtk4.accent;
        let model = Self {
            shell,
            theme,
            accent,
        };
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

        // 强调色样张同样互斥；「跟随系统」是第一个，其余都跟它分组。
        let swatches = [
            (&widgets.accent_system, "跟随系统"),
            (&widgets.accent_blue, "蓝色"),
            (&widgets.accent_teal, "青色"),
            (&widgets.accent_green, "绿色"),
            (&widgets.accent_yellow, "黄色"),
            (&widgets.accent_orange, "橙色"),
            (&widgets.accent_red, "红色"),
            (&widgets.accent_pink, "粉色"),
            (&widgets.accent_purple, "紫色"),
            (&widgets.accent_slate, "灰色"),
        ];
        for (button, _) in swatches.iter().skip(1) {
            button.set_group(Some(swatches[0].0));
        }
        for (button, label) in swatches {
            button.update_property(&[gtk::accessible::Property::Label(label)]);
        }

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
            AppearanceMsg::Accent(accent) => {
                if self.accent == accent {
                    return;
                }
                self.accent = accent;
                apply_accent(accent);
                let shell = self.shell.clone();
                config_store::store().update(
                    move |config| config.gtk4.accent = accent,
                    move |err| shell.global_toast(&format!("无法保存外观设置：{err:#}")),
                );
            }
            AppearanceMsg::ConfigChanged => {
                let config = config_store::store().config();
                let config = config.read();
                let theme = config.gtk4.theme;
                if self.theme != theme {
                    self.theme = theme;
                    apply_theme(theme);
                }
                let accent = config.gtk4.accent;
                if self.accent != accent {
                    self.accent = accent;
                    apply_accent(accent);
                }
            }
        }
    }
}
