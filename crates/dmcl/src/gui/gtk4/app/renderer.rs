//! 按配置或命令行在 GTK 初始化前选定渲染器。
//!
//! GTK 只在 `gtk::init()` 时读取 `GSK_RENDERER` / `GDK_DEBUG`，而 `RelmApp::new` 里就会
//! 调用 `gtk::init()`。因此环境变量必须在这里注入：设置只能下次启动生效，注入时进程也还
//! 没有起其它线程。

use std::sync::OnceLock;

use crate::config::Gtk4Renderer;

/// 这次启动实际选用的渲染器；首选项用它判断当前渲染器有没有回落。
static STARTUP: OnceLock<Gtk4Renderer> = OnceLock::new();

/// 把本次运行的渲染器选择写入进程环境。
pub(crate) fn apply(renderer: Gtk4Renderer) {
    let _ = STARTUP.set(renderer);
    let Some(name) = gsk_name(renderer) else {
        return;
    };
    // SAFETY: 见模块文档：GTK 初始化前、进程尚未启动其它线程。
    unsafe { std::env::set_var("GSK_RENDERER", name) };

    // Windows 上 GL / Vulkan 的 surface 通过 DirectComposition 呈现。GTK 4.24 起默认
    // 不创建 DComp 设备（只有 `GDK_DEBUG=dcomp` 才启用），缺了它 GPU 渲染器 attach
    // 失败并静默回落到 Cairo。
    #[cfg(windows)]
    if matches!(renderer, Gtk4Renderer::OpenGl | Gtk4Renderer::Vulkan) {
        enable_dcomp();
    }
}

/// 启动时选用的渲染器；`apply` 之前（例如测试）按「自动」处理。
pub(crate) fn startup() -> Gtk4Renderer {
    STARTUP.get().copied().unwrap_or_default()
}

/// 打开 DComp 并保留用户已有的 `GDK_DEBUG`。
#[cfg(windows)]
fn enable_dcomp() {
    let Some(value) = dcomp_debug_value(std::env::var("GDK_DEBUG").ok().as_deref()) else {
        return;
    };
    // SAFETY: 由 `apply` 在 GTK 初始化前、进程尚未启动其它线程时调用。
    unsafe { std::env::set_var("GDK_DEBUG", value) };
}

/// `Auto` 返回 `None`：不碰环境变量，保留用户自己的调试设置。
fn gsk_name(renderer: Gtk4Renderer) -> Option<&'static str> {
    match renderer {
        Gtk4Renderer::Auto => None,
        Gtk4Renderer::OpenGl => Some("gl"),
        Gtk4Renderer::Vulkan => Some("vulkan"),
        Gtk4Renderer::Cairo => Some("cairo"),
    }
}

/// 在已有的 `GDK_DEBUG` 上追加 `dcomp`；已经包含或由 `all` 覆盖时返回 `None`。
///
/// `all` 在 GDK 的解析里是「全开再减掉列出的项」，再追加 `dcomp` 反而会把它关掉。
#[cfg(windows)]
fn dcomp_debug_value(current: Option<&str>) -> Option<String> {
    let current = current.unwrap_or_default();
    let mut has_dcomp = false;
    let mut has_all = false;
    for key in current
        .split([':', ';', ',', ' ', '\t'])
        .filter(|key| !key.is_empty())
    {
        has_dcomp |= key.eq_ignore_ascii_case("dcomp");
        has_all |= key.eq_ignore_ascii_case("all");
    }
    if has_dcomp || has_all {
        return None;
    }
    Some(if current.is_empty() {
        "dcomp".to_string()
    } else {
        format!("{current}:dcomp")
    })
}

#[cfg(all(test, windows))]
mod tests {
    use super::dcomp_debug_value;

    #[test]
    fn dcomp_is_appended_only_when_not_already_enabled() {
        assert_eq!(dcomp_debug_value(None).as_deref(), Some("dcomp"));
        assert_eq!(dcomp_debug_value(Some("")).as_deref(), Some("dcomp"));
        assert_eq!(
            dcomp_debug_value(Some("opengl")).as_deref(),
            Some("opengl:dcomp")
        );
        assert_eq!(dcomp_debug_value(Some("opengl:DCOMP")), None);
        assert_eq!(dcomp_debug_value(Some("all")), None);
    }
}
