//! 首选项里的「外观」分类：界面颜色样式、强调色、字体大小与渲染器。

use std::cell::{Cell, OnceCell};
use std::rc::Rc;

use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk;
use relm4::prelude::*;

use crate::config::{Gtk4Accent, Gtk4Renderer, Gtk4Theme, FONT_SCALE_MAX, FONT_SCALE_MIN};
use crate::gui::gtk4::app::{config_store, renderer, Shell};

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

thread_local! {
    /// 应用级字体缩放。100% 时清空，交给系统和主题决定字号。
    static FONT_PROVIDER: OnceCell<gtk::CssProvider> = const { OnceCell::new() };
}

/// 应用配置里的字体缩放百分比。
///
/// 用 `em` 相对系统字号缩放，而不是写死 pt：这样 100% 能跟随系统字体和
/// 桌面环境的文字缩放，跨平台也保持同样的相对效果。
pub(crate) fn apply_font_scale(percent: u32) {
    FONT_PROVIDER.with(|cell| {
        let provider = cell.get_or_init(|| {
            let provider = gtk::CssProvider::new();
            gtk::style_context_add_provider_for_display(
                &gtk::gdk::Display::default().expect("GTK 已初始化"),
                &provider,
                gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
            );
            provider
        });
        provider.load_from_string(&font_css(percent));
    });
}

fn font_css(percent: u32) -> String {
    if percent == 100 {
        return String::new();
    }
    format!(":root {{ font-size: {}em; }}", f64::from(percent) / 100.0)
}

const FONT_SCALE_STEP: u32 = 5;

/// 把一次步进方向对齐到相邻的 5 的倍数。
///
/// 只用于 +/- 步进；直接输入的值不经过这里，保留用户输入的任意整数。
fn stepped_font_scale(current: u32, next: u32) -> u32 {
    if next > current {
        ((current / FONT_SCALE_STEP) + 1) * FONT_SCALE_STEP
    } else if next < current {
        ((current - 1) / FONT_SCALE_STEP) * FONT_SCALE_STEP
    } else {
        current
    }
}

/// 「外观」分类收到的消息。
#[derive(Debug)]
pub(crate) enum AppearanceMsg {
    /// 用户选了另一种颜色样式。
    Theme(Gtk4Theme),
    /// 用户选了另一种强调色。
    Accent(Gtk4Accent),
    /// 用户调整了字体缩放比例。
    FontScale(u32),
    /// 用户选了另一种渲染器。
    Renderer(Gtk4Renderer),
    /// 页面显示出来了：读取 GTK 实际生效的渲染器。
    Shown(Option<String>),
    /// 共享配置变了：重新读取外观设置。
    ConfigChanged,
}

pub(crate) struct AppearancePage {
    shell: Rc<Shell>,
    theme: Gtk4Theme,
    accent: Gtk4Accent,
    font_scale: u32,
    renderer: Gtk4Renderer,
    /// 启动时选用的渲染器；可能来自命令行，用来判断「已回落」说的是本次启动的选择。
    initial_renderer: Gtk4Renderer,
    /// GTK 实际生效的渲染器；页面显示后才知道。
    active_renderer: Option<String>,
    /// 同步控件时临时屏蔽信号。
    syncing: Rc<Cell<bool>>,
    /// 字体大小行最近一次显示的值，用来识别 +/- 步进的方向。
    font_scale_value: Rc<Cell<u32>>,
    font_scale_row: adw::SpinRow,
    renderer_row: adw::ComboRow,
}

/// 渲染器选项的顺序，与 [`Gtk4Renderer`] 一一对应。
const RENDERER_LABELS: [&str; 4] = [
    "自动（GTK 默认）",
    "OpenGL（硬件加速）",
    "Vulkan（硬件加速）",
    "软件（Cairo）",
];

fn renderer_index(renderer: Gtk4Renderer) -> u32 {
    match renderer {
        Gtk4Renderer::Auto => 0,
        Gtk4Renderer::OpenGl => 1,
        Gtk4Renderer::Vulkan => 2,
        Gtk4Renderer::Cairo => 3,
    }
}

fn renderer_from_index(index: u32) -> Gtk4Renderer {
    match index {
        1 => Gtk4Renderer::OpenGl,
        2 => Gtk4Renderer::Vulkan,
        3 => Gtk4Renderer::Cairo,
        _ => Gtk4Renderer::Auto,
    }
}

/// 所选渲染器成功启用时需要出现的渲染器名；`Auto` 没有预期值。
fn expected_renderer(renderer: Gtk4Renderer) -> Option<&'static str> {
    match renderer {
        Gtk4Renderer::Auto => None,
        Gtk4Renderer::OpenGl => Some("OpenGL"),
        Gtk4Renderer::Vulkan => Some("Vulkan"),
        Gtk4Renderer::Cairo => Some("软件（Cairo）"),
    }
}

/// 把 GSK 渲染器的类型名换成界面文案。
fn active_renderer_label(name: &str) -> String {
    match name {
        "GskGLRenderer" => "OpenGL".to_string(),
        "GskVulkanRenderer" => "Vulkan".to_string(),
        "GskCairoRenderer" => "软件（Cairo）".to_string(),
        other => other.to_string(),
    }
}

impl AppearancePage {
    fn renderer_subtitle(&self) -> String {
        let Some(active) = self.active_renderer.as_deref() else {
            return String::new();
        };
        // 用户刚改了选择、还没重启时，当前渲染器当然还是旧的，不能说「已回落」。
        let fallen_back = self.renderer == self.initial_renderer
            && expected_renderer(self.renderer).is_some_and(|expected| expected != active);
        if fallen_back {
            format!("当前：{active}（已回落）")
        } else {
            format!("当前：{active}")
        }
    }

    fn sync_renderer_row(&self) {
        self.syncing.set(true);
        self.renderer_row
            .set_selected(renderer_index(self.renderer));
        self.syncing.set(false);
        self.renderer_row.set_subtitle(&self.renderer_subtitle());
    }

    fn sync_font_scale_row(&self) {
        self.font_scale_value.set(self.font_scale);
        let value = f64::from(self.font_scale);
        if self.font_scale_row.value() == value {
            return;
        }
        self.syncing.set(true);
        self.font_scale_row.set_value(value);
        self.syncing.set(false);
    }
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

            adw::PreferencesGroup {
                set_title: "文字",
                set_description: Some("调整界面文字大小。图标和间距不随字体缩放。"),

                #[local_ref]
                font_scale_row -> adw::SpinRow {},
            },

            adw::PreferencesGroup {
                set_title: "渲染（实验性）",
                set_description: Some("选择界面使用的渲染方式。重启 Dacite 后生效。"),

                #[local_ref]
                renderer_row -> adw::ComboRow {},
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
        let (theme, accent, font_scale, renderer) = {
            let config = config.read();
            (
                config.gtk4.theme,
                config.gtk4.accent,
                config.gtk4.font_scale,
                config.gtk4.renderer,
            )
        };
        let syncing = Rc::new(Cell::new(false));
        let font_scale_value = Rc::new(Cell::new(font_scale));
        let typed_font_scale = Rc::new(Cell::new(None::<u32>));

        let font_scale_row = adw::SpinRow::builder()
            .title("字体大小")
            .subtitle("百分比；100% 跟随系统文字大小")
            .adjustment(&gtk::Adjustment::new(
                f64::from(font_scale),
                f64::from(FONT_SCALE_MIN),
                f64::from(FONT_SCALE_MAX),
                f64::from(FONT_SCALE_STEP),
                10.0,
                0.0,
            ))
            .climb_rate(1.0)
            .digits(0)
            .numeric(true)
            .value(f64::from(font_scale))
            .build();
        font_scale_row.connect_input({
            let typed_font_scale = Rc::clone(&typed_font_scale);
            move |row| {
                let value = row
                    .text()
                    .trim()
                    .parse::<f64>()
                    .unwrap_or(0.0)
                    .round()
                    .clamp(f64::from(FONT_SCALE_MIN), f64::from(FONT_SCALE_MAX));
                typed_font_scale.set(Some(value as u32));
                None
            }
        });
        font_scale_row.connect_value_notify({
            let syncing = Rc::clone(&syncing);
            let font_scale_value = Rc::clone(&font_scale_value);
            let typed_font_scale = Rc::clone(&typed_font_scale);
            let sender = sender.clone();
            move |row| {
                if syncing.get() {
                    return;
                }
                let raw = row.value().round() as u32;
                let typed = typed_font_scale.replace(None) == Some(raw);
                let value = if typed {
                    raw
                } else {
                    stepped_font_scale(font_scale_value.get(), raw)
                };
                font_scale_value.set(value);
                if value != raw {
                    syncing.set(true);
                    row.set_value(f64::from(value));
                    syncing.set(false);
                }
                let _ = sender.input_sender().send(AppearanceMsg::FontScale(value));
            }
        });

        let renderer_row = adw::ComboRow::builder()
            .title("渲染器")
            .model(&gtk::StringList::new(&RENDERER_LABELS))
            .selected(renderer_index(renderer))
            .build();
        renderer_row.connect_selected_notify({
            let syncing = Rc::clone(&syncing);
            let sender = sender.clone();
            move |row| {
                if syncing.get() {
                    return;
                }
                let _ = sender
                    .input_sender()
                    .send(AppearanceMsg::Renderer(renderer_from_index(row.selected())));
            }
        });

        // 实际生效的渲染器要等窗口 map 之后才读得到；它只在重启后变化，
        // 每次页面显示时读一次就够。
        root_widget.connect_map({
            let sender = sender.clone();
            move |widget| {
                let active = widget
                    .native()
                    .and_then(|native| native.renderer())
                    .map(|renderer| active_renderer_label(renderer.type_().name()));
                let _ = sender.input_sender().send(AppearanceMsg::Shown(active));
            }
        });

        let model = Self {
            shell,
            theme,
            accent,
            font_scale,
            renderer,
            initial_renderer,
            active_renderer: None,
            syncing,
            font_scale_value,
            font_scale_row: font_scale_row.clone(),
            renderer_row: renderer_row.clone(),
        };
        let widgets = view_output!();
        model.sync_renderer_row();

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
            AppearanceMsg::FontScale(font_scale) => {
                if self.font_scale == font_scale {
                    return;
                }
                self.font_scale = font_scale;
                apply_font_scale(font_scale);
                let shell = self.shell.clone();
                config_store::store().update(
                    move |config| config.gtk4.font_scale = font_scale,
                    move |err| shell.global_toast(&format!("无法保存外观设置：{err:#}")),
                );
            }
            AppearanceMsg::Renderer(renderer) => {
                if self.renderer == renderer {
                    return;
                }
                self.renderer = renderer;
                self.renderer_row.set_subtitle(&self.renderer_subtitle());
                let shell = self.shell.clone();
                let saving = config_store::store()
                    .update_async(move |config| config.gtk4.renderer = renderer);
                relm4::spawn_local(async move {
                    match saving.await {
                        Ok(()) => shell.global_toast("渲染器已保存，重启 Dacite 后生效"),
                        Err(err) => {
                            shell.global_toast(&format!("无法保存渲染器设置：{err:#}"));
                        }
                    }
                });
            }
            AppearanceMsg::Shown(active) => {
                if self.active_renderer == active {
                    return;
                }
                self.active_renderer = active;
                self.renderer_row.set_subtitle(&self.renderer_subtitle());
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
                let font_scale = config.gtk4.font_scale;
                if self.font_scale != font_scale {
                    self.font_scale = font_scale;
                    apply_font_scale(font_scale);
                    self.sync_font_scale_row();
                }
                let renderer = config.gtk4.renderer;
                if self.renderer != renderer {
                    self.renderer = renderer;
                    self.sync_renderer_row();
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn font_scale_step_aligns_to_multiples_of_five() {
        assert_eq!(stepped_font_scale(100, 105), 105);
        assert_eq!(stepped_font_scale(100, 95), 95);
        assert_eq!(stepped_font_scale(103, 108), 105);
        assert_eq!(stepped_font_scale(103, 98), 100);
        assert_eq!(stepped_font_scale(105, 111), 110);
        assert_eq!(stepped_font_scale(103, 113), 105);
        assert_eq!(stepped_font_scale(148, 150), 150);
        assert_eq!(stepped_font_scale(82, 80), 80);
        assert_eq!(
            stepped_font_scale(FONT_SCALE_MAX, FONT_SCALE_MAX),
            FONT_SCALE_MAX
        );
    }
}
