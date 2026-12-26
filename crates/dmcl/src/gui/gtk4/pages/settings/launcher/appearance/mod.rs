//! 首选项里的「外观」分类：界面颜色样式、强调色、字体大小与渲染器。

use std::cell::LazyCell;
use std::rc::Rc;

use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk;
use relm4::prelude::*;

use crate::config::{Config, FONT_SCALE_MAX, FONT_SCALE_MIN, Gtk4Accent, Gtk4Renderer, Gtk4Theme};
use crate::gui::gtk4::app::{Shell, config_store, renderer};

mod state;

use state::{
    AppearanceState, AppearanceValues, RENDERER_LABELS, active_renderer_label, renderer_from_index,
};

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
    static ACCENT_PROVIDER: LazyCell<gtk::CssProvider> = LazyCell::new(|| {
        let provider = gtk::CssProvider::new();
        gtk::style_context_add_provider_for_display(
            &gtk::gdk::Display::default().expect("GTK 已初始化"),
            &provider,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
        provider
    });
}

/// 应用配置里的强调色。
///
/// libadwaita 只暴露系统强调色，应用级覆盖走它的 CSS 变量；`--accent-color`
/// 由 libadwaita 按当前明暗样式从背景色派生，不需要手动给。
pub(crate) fn apply_accent(accent: Gtk4Accent) {
    ACCENT_PROVIDER.with(|provider| provider.load_from_string(&accent_css(accent)));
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

thread_local! {
    /// 应用级字体缩放。100% 时清空，交给系统和主题决定字号。
    static FONT_PROVIDER: LazyCell<gtk::CssProvider> = LazyCell::new(|| {
        let provider = gtk::CssProvider::new();
        gtk::style_context_add_provider_for_display(
            &gtk::gdk::Display::default().expect("GTK 已初始化"),
            &provider,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
        provider
    });
}

/// 应用配置里的字体缩放百分比。
///
/// 用 `em` 相对系统字号缩放，而不是写死 pt：这样 100% 能跟随系统字体和
/// 桌面环境的文字缩放，跨平台也保持同样的相对效果。
pub(crate) fn apply_font_scale(percent: u32) {
    FONT_PROVIDER.with(|provider| provider.load_from_string(&font_css(percent)));
}

fn font_css(percent: u32) -> String {
    if percent == 100 {
        return String::new();
    }
    format!(":root {{ font-size: {}em; }}", f64::from(percent) / 100.0)
}

/// 「外观」分类收到的消息。
#[derive(Debug)]
pub(crate) enum AppearanceMsg {
    /// 用户选了另一种颜色样式。
    Theme(Gtk4Theme),
    /// 用户选了另一种强调色。
    Accent(Gtk4Accent),
    /// 字体大小输入框里正在输入的文字。
    FontScaleInput(String),
    /// 字体大小 SpinRow 的值变化。
    FontScaleValue(u32),
    /// 用户选了另一种渲染器。
    Renderer(Gtk4Renderer),
    /// 页面显示出来了：读取 GTK 实际生效的渲染器。
    Shown(Option<String>),
    /// 共享配置变了：重新读取外观设置。
    ConfigChanged,
}

/// 「外观」分类的后台命令结果。
#[derive(Debug)]
pub(crate) enum AppearanceCmd {
    RendererSaved(Result<(), String>),
}

pub(crate) struct AppearancePage {
    shell: Rc<Shell>,
    state: AppearanceState,
}

impl AppearancePage {
    fn persist(&self, f: impl FnOnce(&mut Config) + 'static) {
        let shell = Rc::clone(&self.shell);
        config_store::store().update(f, move |err| {
            shell.global_toast(&format!("无法保存外观设置：{err:#}"));
        });
    }
}

#[relm4::component(pub(crate))]
impl Component for AppearancePage {
    type Init = Rc<Shell>;
    type Input = AppearanceMsg;
    type Output = ();
    type CommandOutput = AppearanceCmd;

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
                                set_halign: gtk::Align::Center,
                                set_focus_on_click: false,
                                #[watch]
                                #[block_signal(theme_system_handler)]
                                set_active: model.state.theme() == Gtk4Theme::System,
                                connect_toggled[sender] => move |button| {
                                    if button.is_active() {
                                        sender.input(AppearanceMsg::Theme(Gtk4Theme::System));
                                    }
                                } @theme_system_handler,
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
                                set_halign: gtk::Align::Center,
                                set_focus_on_click: false,
                                #[watch]
                                #[block_signal(theme_light_handler)]
                                set_active: model.state.theme() == Gtk4Theme::Light,
                                connect_toggled[sender] => move |button| {
                                    if button.is_active() {
                                        sender.input(AppearanceMsg::Theme(Gtk4Theme::Light));
                                    }
                                } @theme_light_handler,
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
                                set_halign: gtk::Align::Center,
                                set_focus_on_click: false,
                                #[watch]
                                #[block_signal(theme_dark_handler)]
                                set_active: model.state.theme() == Gtk4Theme::Dark,
                                connect_toggled[sender] => move |button| {
                                    if button.is_active() {
                                        sender.input(AppearanceMsg::Theme(Gtk4Theme::Dark));
                                    }
                                } @theme_dark_handler,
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
                set_description: Some("选择界面使用的强调色。"),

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
                                #[block_signal(accent_system_handler)]
                                set_active: model.state.accent() == Gtk4Accent::FollowSystem,
                                connect_toggled[sender] => move |button| {
                                    if button.is_active() {
                                        sender.input(AppearanceMsg::Accent(Gtk4Accent::FollowSystem));
                                    }
                                } @accent_system_handler,
                            },

                            #[name(accent_blue)]
                            gtk::CheckButton {
                                add_css_class: "blue",
                                set_tooltip_text: Some("蓝色"),
                                set_focus_on_click: false,
                                #[watch]
                                #[block_signal(accent_blue_handler)]
                                set_active: model.state.accent() == Gtk4Accent::Blue,
                                connect_toggled[sender] => move |button| {
                                    if button.is_active() {
                                        sender.input(AppearanceMsg::Accent(Gtk4Accent::Blue));
                                    }
                                } @accent_blue_handler,
                            },

                            #[name(accent_teal)]
                            gtk::CheckButton {
                                add_css_class: "teal",
                                set_tooltip_text: Some("青色"),
                                set_focus_on_click: false,
                                #[watch]
                                #[block_signal(accent_teal_handler)]
                                set_active: model.state.accent() == Gtk4Accent::Teal,
                                connect_toggled[sender] => move |button| {
                                    if button.is_active() {
                                        sender.input(AppearanceMsg::Accent(Gtk4Accent::Teal));
                                    }
                                } @accent_teal_handler,
                            },

                            #[name(accent_green)]
                            gtk::CheckButton {
                                add_css_class: "green",
                                set_tooltip_text: Some("绿色"),
                                set_focus_on_click: false,
                                #[watch]
                                #[block_signal(accent_green_handler)]
                                set_active: model.state.accent() == Gtk4Accent::Green,
                                connect_toggled[sender] => move |button| {
                                    if button.is_active() {
                                        sender.input(AppearanceMsg::Accent(Gtk4Accent::Green));
                                    }
                                } @accent_green_handler,
                            },

                            #[name(accent_yellow)]
                            gtk::CheckButton {
                                add_css_class: "yellow",
                                set_tooltip_text: Some("黄色"),
                                set_focus_on_click: false,
                                #[watch]
                                #[block_signal(accent_yellow_handler)]
                                set_active: model.state.accent() == Gtk4Accent::Yellow,
                                connect_toggled[sender] => move |button| {
                                    if button.is_active() {
                                        sender.input(AppearanceMsg::Accent(Gtk4Accent::Yellow));
                                    }
                                } @accent_yellow_handler,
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
                                #[block_signal(accent_orange_handler)]
                                set_active: model.state.accent() == Gtk4Accent::Orange,
                                connect_toggled[sender] => move |button| {
                                    if button.is_active() {
                                        sender.input(AppearanceMsg::Accent(Gtk4Accent::Orange));
                                    }
                                } @accent_orange_handler,
                            },

                            #[name(accent_red)]
                            gtk::CheckButton {
                                add_css_class: "red",
                                set_tooltip_text: Some("红色"),
                                set_focus_on_click: false,
                                #[watch]
                                #[block_signal(accent_red_handler)]
                                set_active: model.state.accent() == Gtk4Accent::Red,
                                connect_toggled[sender] => move |button| {
                                    if button.is_active() {
                                        sender.input(AppearanceMsg::Accent(Gtk4Accent::Red));
                                    }
                                } @accent_red_handler,
                            },

                            #[name(accent_pink)]
                            gtk::CheckButton {
                                add_css_class: "pink",
                                set_tooltip_text: Some("粉色"),
                                set_focus_on_click: false,
                                #[watch]
                                #[block_signal(accent_pink_handler)]
                                set_active: model.state.accent() == Gtk4Accent::Pink,
                                connect_toggled[sender] => move |button| {
                                    if button.is_active() {
                                        sender.input(AppearanceMsg::Accent(Gtk4Accent::Pink));
                                    }
                                } @accent_pink_handler,
                            },

                            #[name(accent_purple)]
                            gtk::CheckButton {
                                add_css_class: "purple",
                                set_tooltip_text: Some("紫色"),
                                set_focus_on_click: false,
                                #[watch]
                                #[block_signal(accent_purple_handler)]
                                set_active: model.state.accent() == Gtk4Accent::Purple,
                                connect_toggled[sender] => move |button| {
                                    if button.is_active() {
                                        sender.input(AppearanceMsg::Accent(Gtk4Accent::Purple));
                                    }
                                } @accent_purple_handler,
                            },

                            #[name(accent_slate)]
                            gtk::CheckButton {
                                add_css_class: "slate",
                                set_tooltip_text: Some("灰色"),
                                set_focus_on_click: false,
                                #[watch]
                                #[block_signal(accent_slate_handler)]
                                set_active: model.state.accent() == Gtk4Accent::Slate,
                                connect_toggled[sender] => move |button| {
                                    if button.is_active() {
                                        sender.input(AppearanceMsg::Accent(Gtk4Accent::Slate));
                                    }
                                } @accent_slate_handler,
                            },
                        },
                    },
                },
            },

            adw::PreferencesGroup {
                set_title: "文字",
                set_description: Some("调整界面文字大小。图标和间距不随字体缩放。"),

                #[name(font_scale_row)]
                adw::SpinRow {
                    set_title: "字体大小",
                    set_subtitle: "百分比；100% 跟随系统文字大小",
                    set_adjustment: Some(&gtk::Adjustment::new(
                        f64::from(model.state.font_scale()),
                        f64::from(FONT_SCALE_MIN),
                        f64::from(FONT_SCALE_MAX),
                        5.0,
                        10.0,
                        0.0,
                    )),
                    set_climb_rate: 1.0,
                    set_digits: 0,
                    set_numeric: true,
                    #[track = "model.state.spin_needs_sync(font_scale_row.value())"]
                    #[block_signal(font_scale_handler)]
                    set_value: f64::from(model.state.font_scale()),
                    connect_input[sender] => move |row| {
                        sender.input(AppearanceMsg::FontScaleInput(
                            row.text().to_string(),
                        ));
                        None
                    },
                    connect_value_notify[sender] => move |row| {
                        sender.input(AppearanceMsg::FontScaleValue(
                            row.value().round() as u32,
                        ));
                    } @font_scale_handler,
                },
            },

            adw::PreferencesGroup {
                set_title: "渲染（实验性）",
                set_description: Some("选择界面使用的渲染方式。重启 Dacite 后生效。"),

                #[name(renderer_row)]
                adw::ComboRow {
                    set_title: "渲染器",
                    set_model: Some(&gtk::StringList::new(&RENDERER_LABELS)),
                    #[watch]
                    set_subtitle: &model.state.renderer_subtitle(),
                    #[track = "model.state.renderer_index() != renderer_row.selected()"]
                    #[block_signal(renderer_handler)]
                    set_selected: model.state.renderer_index(),
                    connect_selected_notify[sender] => move |row| {
                        sender.input(AppearanceMsg::Renderer(renderer_from_index(row.selected())));
                    } @renderer_handler,
                },
            },
        }
    }

    fn init(
        shell: Self::Init,
        root_widget: Self::Root,
        sender: ComponentSender<Self>,
    ) -> ComponentParts<Self> {
        // 本次启动实际选用的渲染器可能来自命令行，与配置里的保存值不同。
        let initial_renderer = renderer::startup();
        let config = config_store::store().config();
        config.subscribe(sender.input_sender(), |_| AppearanceMsg::ConfigChanged);
        let values = {
            let config = config.read();
            AppearanceValues {
                theme: config.gtk4.theme,
                accent: config.gtk4.accent,
                font_scale: config.gtk4.font_scale,
                renderer: config.gtk4.renderer,
            }
        };
        let model = Self {
            shell,
            state: AppearanceState::new(values, initial_renderer),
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

        // 实际生效的渲染器要等窗口 map 之后才读得到；它只在重启后变化，
        // 每次页面显示时读一次就够。
        let input = sender.input_sender().clone();
        root_widget.connect_map(move |widget| {
            let active = widget
                .native()
                .and_then(|native| native.renderer())
                .map(|renderer| active_renderer_label(renderer.type_().name()));
            let _ = input.send(AppearanceMsg::Shown(active));
        });

        ComponentParts { model, widgets }
    }

    fn update(&mut self, message: Self::Input, sender: ComponentSender<Self>, _root: &Self::Root) {
        match message {
            AppearanceMsg::Theme(theme) => {
                if let Some(theme) = self.state.select_theme(theme) {
                    apply_theme(theme);
                    self.persist(move |config| config.gtk4.theme = theme);
                }
            }
            AppearanceMsg::Accent(accent) => {
                if let Some(accent) = self.state.select_accent(accent) {
                    apply_accent(accent);
                    self.persist(move |config| config.gtk4.accent = accent);
                }
            }
            AppearanceMsg::FontScaleInput(text) => self.state.record_font_input(&text),
            AppearanceMsg::FontScaleValue(raw) => {
                if let Some(font_scale) = self.state.apply_font_spin(raw) {
                    apply_font_scale(font_scale);
                    self.persist(move |config| config.gtk4.font_scale = font_scale);
                }
            }
            AppearanceMsg::Renderer(renderer) => {
                if let Some(renderer) = self.state.select_renderer(renderer) {
                    let saving = config_store::store()
                        .update_async(move |config| config.gtk4.renderer = renderer);
                    sender.oneshot_command(async move {
                        AppearanceCmd::RendererSaved(saving.await.map_err(|err| format!("{err:#}")))
                    });
                }
            }
            AppearanceMsg::Shown(active) => {
                self.state.set_active_renderer(active);
            }
            AppearanceMsg::ConfigChanged => {
                let values = {
                    let config = config_store::store().config();
                    let config = config.read();
                    AppearanceValues {
                        theme: config.gtk4.theme,
                        accent: config.gtk4.accent,
                        font_scale: config.gtk4.font_scale,
                        renderer: config.gtk4.renderer,
                    }
                };
                let changes = self.state.reload(values);
                if let Some(theme) = changes.theme {
                    apply_theme(theme);
                }
                if let Some(accent) = changes.accent {
                    apply_accent(accent);
                }
                if let Some(font_scale) = changes.font_scale {
                    apply_font_scale(font_scale);
                }
            }
        }
    }

    fn update_cmd(
        &mut self,
        message: Self::CommandOutput,
        _sender: ComponentSender<Self>,
        _root: &Self::Root,
    ) {
        match message {
            AppearanceCmd::RendererSaved(result) => match result {
                Ok(()) => self.shell.global_toast("渲染器已保存，重启 Dacite 后生效"),
                Err(err) => self
                    .shell
                    .global_toast(&format!("无法保存渲染器设置：{err}")),
            },
        }
    }
}
