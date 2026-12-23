//! 外观分类的纯状态与派生逻辑。
//!
//! 不依赖 GTK：主题、强调色、字体缩放和渲染器的选择、配置重新读取后的差异计算，
//! 以及字体大小步进与渲染器文案都在这里，便于直接单测。

use crate::config::{FONT_SCALE_MAX, FONT_SCALE_MIN, Gtk4Accent, Gtk4Renderer, Gtk4Theme};

const FONT_SCALE_STEP: u32 = 5;

/// 渲染器选项的顺序，与 [`Gtk4Renderer`] 一一对应。
pub(super) const RENDERER_LABELS: [&str; 4] = [
    "自动（GTK 默认）",
    "OpenGL（硬件加速）",
    "Vulkan（硬件加速）",
    "软件（Cairo）",
];

/// 从配置读到的外观设置快照。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct AppearanceValues {
    pub theme: Gtk4Theme,
    pub accent: Gtk4Accent,
    pub font_scale: u32,
    pub renderer: Gtk4Renderer,
}

/// 配置重新读取后需要实际应用的变更。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(super) struct AppearanceChanges {
    pub theme: Option<Gtk4Theme>,
    pub accent: Option<Gtk4Accent>,
    pub font_scale: Option<u32>,
    pub renderer: Option<Gtk4Renderer>,
}

#[derive(Debug)]
pub(super) struct AppearanceState {
    theme: Gtk4Theme,
    accent: Gtk4Accent,
    font_scale: u32,
    renderer: Gtk4Renderer,
    /// 启动时选用的渲染器；可能来自命令行，用来判断「已回落」说的是本次启动的选择。
    initial_renderer: Gtk4Renderer,
    /// GTK 实际生效的渲染器；页面显示后才知道。
    active_renderer: Option<String>,
    /// 字体大小输入框最近一次手动输入解析出的值，用来区分手动输入与步进。
    typed_font_scale: Option<u32>,
}

impl AppearanceState {
    pub(super) fn new(values: AppearanceValues, initial_renderer: Gtk4Renderer) -> Self {
        Self {
            theme: values.theme,
            accent: values.accent,
            font_scale: values.font_scale,
            renderer: values.renderer,
            initial_renderer,
            active_renderer: None,
            typed_font_scale: None,
        }
    }

    pub(super) fn theme(&self) -> Gtk4Theme {
        self.theme
    }

    pub(super) fn accent(&self) -> Gtk4Accent {
        self.accent
    }

    pub(super) fn font_scale(&self) -> u32 {
        self.font_scale
    }

    pub(super) fn renderer_index(&self) -> u32 {
        renderer_index(self.renderer)
    }

    /// 选择颜色样式；返回真正变化后的值。
    pub(super) fn select_theme(&mut self, theme: Gtk4Theme) -> Option<Gtk4Theme> {
        if self.theme == theme {
            return None;
        }
        self.theme = theme;
        Some(theme)
    }

    /// 选择强调色；返回真正变化后的值。
    pub(super) fn select_accent(&mut self, accent: Gtk4Accent) -> Option<Gtk4Accent> {
        if self.accent == accent {
            return None;
        }
        self.accent = accent;
        Some(accent)
    }

    /// 选择渲染器；返回真正变化后的值。
    pub(super) fn select_renderer(&mut self, renderer: Gtk4Renderer) -> Option<Gtk4Renderer> {
        if self.renderer == renderer {
            return None;
        }
        self.renderer = renderer;
        Some(renderer)
    }

    /// 记录输入框里正在输入的文字；解析规则与界面保持一致。
    pub(super) fn record_font_input(&mut self, text: &str) {
        let value = text
            .trim()
            .parse::<f64>()
            .unwrap_or(0.0)
            .round()
            .clamp(f64::from(FONT_SCALE_MIN), f64::from(FONT_SCALE_MAX)) as u32;
        self.typed_font_scale = Some(value);
    }

    /// 字体大小 SpinRow 的数值变化：手动输入保留任意整数，步进对齐到 5 的倍数。
    /// 返回值只在字体缩放真正改变时给出。
    pub(super) fn apply_font_spin(&mut self, raw: u32) -> Option<u32> {
        let raw = raw.clamp(FONT_SCALE_MIN, FONT_SCALE_MAX);
        let typed = self.typed_font_scale.take() == Some(raw);
        let value = if typed {
            raw
        } else {
            stepped_font_scale(self.font_scale, raw)
        };
        if self.font_scale == value {
            return None;
        }
        self.font_scale = value;
        Some(value)
    }

    /// 视图是否要按模型回写 SpinRow 的值；正在手动输入时不要覆盖输入框。
    pub(super) fn spin_needs_sync(&self, current: f64) -> bool {
        self.typed_font_scale.is_none() && f64::from(self.font_scale) != current
    }

    /// 实际生效的渲染器要等窗口 map 之后才读得到。
    pub(super) fn set_active_renderer(&mut self, active: Option<String>) -> bool {
        if self.active_renderer == active {
            return false;
        }
        self.active_renderer = active;
        true
    }

    pub(super) fn renderer_subtitle(&self) -> String {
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

    /// 共享配置改了：只返回与当前模型不同的项。
    pub(super) fn reload(&mut self, values: AppearanceValues) -> AppearanceChanges {
        let mut changes = AppearanceChanges::default();
        if self.theme != values.theme {
            self.theme = values.theme;
            changes.theme = Some(values.theme);
        }
        if self.accent != values.accent {
            self.accent = values.accent;
            changes.accent = Some(values.accent);
        }
        if self.font_scale != values.font_scale {
            self.font_scale = values.font_scale;
            self.typed_font_scale = None;
            changes.font_scale = Some(values.font_scale);
        }
        if self.renderer != values.renderer {
            self.renderer = values.renderer;
            changes.renderer = Some(values.renderer);
        }
        changes
    }
}

/// 把一次步进方向对齐到相邻的 5 的倍数。
///
/// 只用于 +/- 步进；直接输入的值不经过这里，保留用户输入的任意整数。
pub(super) fn stepped_font_scale(current: u32, next: u32) -> u32 {
    if next > current {
        ((current / FONT_SCALE_STEP) + 1) * FONT_SCALE_STEP
    } else if next < current {
        ((current - 1) / FONT_SCALE_STEP) * FONT_SCALE_STEP
    } else {
        current
    }
}

pub(super) fn renderer_index(renderer: Gtk4Renderer) -> u32 {
    match renderer {
        Gtk4Renderer::Auto => 0,
        Gtk4Renderer::OpenGl => 1,
        Gtk4Renderer::Vulkan => 2,
        Gtk4Renderer::Cairo => 3,
    }
}

pub(super) fn renderer_from_index(index: u32) -> Gtk4Renderer {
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
pub(super) fn active_renderer_label(name: &str) -> String {
    match name {
        "GskGLRenderer" => "OpenGL".to_string(),
        "GskVulkanRenderer" => "Vulkan".to_string(),
        "GskCairoRenderer" => "软件（Cairo）".to_string(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn values(renderer: Gtk4Renderer) -> AppearanceValues {
        AppearanceValues {
            theme: Gtk4Theme::System,
            accent: Gtk4Accent::FollowSystem,
            font_scale: 100,
            renderer,
        }
    }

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

    #[test]
    fn typed_font_scale_is_preserved_and_not_overwritten_by_spin_sync() {
        let mut state = AppearanceState::new(values(Gtk4Renderer::Auto), Gtk4Renderer::Auto);
        state.record_font_input("113");
        // 输入消息本身不应该把输入框改回模型里的旧值。
        assert!(!state.spin_needs_sync(113.0));
        assert_eq!(state.apply_font_spin(113), Some(113));
        assert_eq!(state.font_scale(), 113);
        // 结果与控件一致后不再回写。
        assert!(!state.spin_needs_sync(113.0));
    }

    #[test]
    fn spin_step_from_typed_unaligned_value_aligns_to_five() {
        let mut state = AppearanceState::new(values(Gtk4Renderer::Auto), Gtk4Renderer::Auto);
        state.record_font_input("103");
        assert_eq!(state.apply_font_spin(103), Some(103));
        // 用户按 + 一次，控件给 108；步进对齐到 105，并需要同步回控件。
        assert_eq!(state.apply_font_spin(108), Some(105));
        assert!(state.spin_needs_sync(108.0));
        assert!(!state.spin_needs_sync(105.0));
    }

    #[test]
    fn selecting_the_same_value_reports_no_change() {
        let mut state = AppearanceState::new(values(Gtk4Renderer::Auto), Gtk4Renderer::Auto);
        assert_eq!(state.select_theme(Gtk4Theme::System), None);
        assert_eq!(state.select_theme(Gtk4Theme::Dark), Some(Gtk4Theme::Dark));
        assert_eq!(
            state.select_accent(Gtk4Accent::Blue),
            Some(Gtk4Accent::Blue)
        );
        assert_eq!(state.select_accent(Gtk4Accent::Blue), None);
        assert_eq!(
            state.select_renderer(Gtk4Renderer::Vulkan),
            Some(Gtk4Renderer::Vulkan)
        );
        assert_eq!(state.select_renderer(Gtk4Renderer::Vulkan), None);
    }

    #[test]
    fn reload_reports_only_changed_fields() {
        let mut state = AppearanceState::new(values(Gtk4Renderer::Auto), Gtk4Renderer::Auto);
        let changes = state.reload(AppearanceValues {
            theme: Gtk4Theme::Dark,
            accent: Gtk4Accent::FollowSystem,
            font_scale: 120,
            renderer: Gtk4Renderer::Auto,
        });
        assert_eq!(changes.theme, Some(Gtk4Theme::Dark));
        assert_eq!(changes.accent, None);
        assert_eq!(changes.font_scale, Some(120));
        assert_eq!(changes.renderer, None);
        assert_eq!(state.theme(), Gtk4Theme::Dark);
        assert_eq!(state.font_scale(), 120);

        let unchanged = state.reload(AppearanceValues {
            theme: Gtk4Theme::Dark,
            accent: Gtk4Accent::FollowSystem,
            font_scale: 120,
            renderer: Gtk4Renderer::Auto,
        });
        assert_eq!(unchanged, AppearanceChanges::default());
    }

    #[test]
    fn renderer_subtitle_reports_only_when_the_startup_choice_fell_back() {
        let mut state = AppearanceState::new(values(Gtk4Renderer::OpenGl), Gtk4Renderer::OpenGl);
        assert_eq!(state.renderer_subtitle(), "");
        state.set_active_renderer(Some("OpenGL".to_string()));
        assert_eq!(state.renderer_subtitle(), "当前：OpenGL");

        let mut fallback = AppearanceState::new(values(Gtk4Renderer::Vulkan), Gtk4Renderer::Vulkan);
        fallback.set_active_renderer(Some("OpenGL".to_string()));
        assert_eq!(fallback.renderer_subtitle(), "当前：OpenGL（已回落）");

        // 用户还没重启就改了选项：当前渲染器还是旧值，但不能说新选项已回落。
        let mut changed = AppearanceState::new(values(Gtk4Renderer::Vulkan), Gtk4Renderer::Vulkan);
        changed.set_active_renderer(Some("OpenGL".to_string()));
        changed.select_renderer(Gtk4Renderer::Cairo);
        assert_eq!(changed.renderer_subtitle(), "当前：OpenGL");
    }

    #[test]
    fn renderer_index_round_trips() {
        for renderer in [
            Gtk4Renderer::Auto,
            Gtk4Renderer::OpenGl,
            Gtk4Renderer::Vulkan,
            Gtk4Renderer::Cairo,
        ] {
            assert_eq!(renderer_from_index(renderer_index(renderer)), renderer);
        }
        assert_eq!(renderer_from_index(99), Gtk4Renderer::Auto);
    }
}
