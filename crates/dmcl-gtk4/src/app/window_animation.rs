//! Windows 下保留 GTK4 CSD 窗口的系统过渡动画。
//!
//! GTK4 在 Windows 默认使用 CSD，realize 时通过 `gdk_toplevel_set_decorated(FALSE)` 让 GDK
//! 清掉 `WS_CAPTION`、`WS_SYSMENU`、`WS_THICKFRAME`、`WS_MAXIMIZEBOX`。DWM 依据这些样式位
//! 判断窗口是否播放最小化 / 最大化 / 还原等过渡动画，因此 CSD 窗口会瞬切。
//!
//! 这里在窗口 realize、首次显示之前子类化 HWND：补回原生框架样式，用 `WM_NCCALCSIZE` 把
//! 客户区覆盖整个窗口（不显示原生标题栏），并在 GDK 改样式时保住这几位。GDK 按 CSD 清样式
//! 时会同时用 `AdjustWindowRectEx` 的边框差值移动 / 缩放窗口；样式位被保住后这个差值就是错的，
//! 每次布局都会让窗口缩小一段。子类过程在同一轮 `SetWindowPos` 里恢复调整前的矩形，退出全屏
//! 后的同类调整也一并抵消。全屏的 `WS_POPUP` 放行。使用 `GTK_CSD=0` 的原生装饰窗口已有框架
//! 样式，不再接管。
//!
//! Windows 在窗口首次显示时会先按样式画出原生框架，`WM_NCCALCSIZE` 的结果要等窗口可见后
//! 重新计算才生效，所以显示前先 DWM cloak，map 后补一次框架刷新再取消 cloak，避免首帧绘制
//! 前闪出原生标题栏。

use std::mem::size_of;
use std::ptr::null_mut;

use relm4::gtk;
use relm4::gtk::glib::translate::ToGlibPtr;
use relm4::gtk::prelude::*;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Dwm::{DWMWA_CLOAK, DwmSetWindowAttribute};
use windows_sys::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
};
use windows_sys::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GWL_STYLE, GetWindowLongPtrW, GetWindowRect, IsZoomed, MINMAXINFO, NCCALCSIZE_PARAMS,
    STYLESTRUCT, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOOWNERZORDER, SWP_NOSIZE,
    SWP_NOZORDER, SetWindowLongPtrW, SetWindowPos, WINDOWPOS, WM_GETMINMAXINFO, WM_NCCALCSIZE,
    WM_NCDESTROY, WM_STYLECHANGING, WM_WINDOWPOSCHANGING, WS_CAPTION, WS_MAXIMIZEBOX,
    WS_MINIMIZEBOX, WS_POPUP, WS_SYSMENU, WS_THICKFRAME,
};

/// DWM 播放系统过渡动画所需的顶层窗口样式位。
const FRAME_STYLES: u32 = WS_CAPTION | WS_SYSMENU | WS_THICKFRAME | WS_MINIMIZEBOX | WS_MAXIMIZEBOX;
const SUBCLASS_ID: usize = 0xD3C7;

unsafe extern "C" {
    /// GDK Win32 后端返回 surface 对应的 HWND；`GdkSurface` 的 GObject 指针以 `c_void` 传入。
    fn gdk_win32_surface_get_handle(surface: *mut std::ffi::c_void) -> HWND;
}

/// 对尚未 realize 的顶层窗口启用系统过渡动画；需在首次 present 之前调用。
pub(crate) fn enable(window: &gtk::Window) {
    window.connect_realize(|widget| {
        let Some(surface) = widget.surface() else {
            return;
        };
        let surface_ptr: *mut gtk::gdk::ffi::GdkSurface = surface.to_glib_none().0;
        // SAFETY: surface 已由 GTK realize，且 GDK 后端为 Win32。
        let hwnd = unsafe { gdk_win32_surface_get_handle(surface_ptr.cast::<std::ffi::c_void>()) };
        // SAFETY: hwnd 是本线程创建的存活顶层窗口。
        let style = unsafe { GetWindowLongPtrW(hwnd, GWL_STYLE) } as u32;
        // GTK_CSD=0 时 GDK 已保留原生装饰，不要再接管客户区把系统标题栏盖掉。
        if has_frame_styles(style) {
            return;
        }
        let state = Box::into_raw(Box::new(WindowState::default()));
        // SAFETY: hwnd 存活；子类过程只处理窗口消息并在销毁时释放 state。
        unsafe {
            if SetWindowSubclass(hwnd, Some(window_proc), SUBCLASS_ID, state as usize) == 0 {
                drop(Box::from_raw(state));
                return;
            }
            set_cloaked(hwnd, true);
            apply_frame_styles(hwnd);
        }
        // 第一次 map 时窗口已经 ShowWindow，再刷一次框架并取消 cloak。
        widget.connect_map(|widget| {
            let Some(surface) = widget.surface() else {
                return;
            };
            let surface_ptr: *mut gtk::gdk::ffi::GdkSurface = surface.to_glib_none().0;
            // SAFETY: surface 已映射，GDK 后端为 Win32，hwnd 存活。
            unsafe {
                let hwnd = gdk_win32_surface_get_handle(surface_ptr.cast::<std::ffi::c_void>());
                apply_frame_styles(hwnd);
                set_cloaked(hwnd, false);
            }
        });
    });
}

/// 禁止 / 恢复 DWM 合成该窗口；失败的平台（或 DWM 未合成）忽略，随后仍会刷新框架。
unsafe fn set_cloaked(hwnd: HWND, cloaked: bool) {
    let value: i32 = i32::from(cloaked);
    // SAFETY: hwnd 是本线程的存活窗口，value 在调用期间有效。
    let _ = unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_CLOAK as u32,
            (&raw const value).cast(),
            size_of::<i32>() as u32,
        )
    };
}

/// 每个窗口的子类过程私有状态。
#[derive(Default)]
struct WindowState {
    /// GDK 清框架样式后的下一次 `SetWindowPos` 要恢复到的窗口矩形。
    pending_rect: Option<RECT>,
}

impl WindowState {
    /// 记录 GDK 清框架样式的尝试；`current_rect` 仅在需要抵消边框差值时查询窗口矩形。
    fn note_style_change(
        &mut self,
        old: u32,
        new: u32,
        current_rect: impl FnOnce() -> Option<RECT>,
    ) {
        if old & FRAME_STYLES == FRAME_STYLES
            && new & FRAME_STYLES != FRAME_STYLES
            && new & WS_POPUP == 0
        {
            self.pending_rect = current_rect();
        }
    }
}

/// 补回框架样式并让系统重新计算客户区。
unsafe fn apply_frame_styles(hwnd: HWND) {
    // SAFETY: hwnd 是本线程的存活窗口。
    let style = unsafe { GetWindowLongPtrW(hwnd, GWL_STYLE) } as u32;
    let style = preserve_frame_styles(style);
    // SAFETY: 同上；修改样式后必须触发 WM_NCCALCSIZE 重新布局客户区。
    unsafe {
        SetWindowLongPtrW(hwnd, GWL_STYLE, style as isize);
        let _ = SetWindowPos(
            hwnd,
            null_mut(),
            0,
            0,
            0,
            0,
            SWP_FRAMECHANGED
                | SWP_NOMOVE
                | SWP_NOSIZE
                | SWP_NOZORDER
                | SWP_NOOWNERZORDER
                | SWP_NOACTIVATE,
        );
    }
}

/// 窗口是否带有完整的原生框架样式且不是弹出 / 全屏风格。
fn has_frame_styles(style: u32) -> bool {
    style & FRAME_STYLES == FRAME_STYLES && style & WS_POPUP == 0
}

/// GDK 试图清掉框架样式时保留它们；全屏的 `WS_POPUP` 风格不改。
fn preserve_frame_styles(style: u32) -> u32 {
    if style & WS_POPUP != 0 {
        style
    } else {
        style | FRAME_STYLES
    }
}

/// 最大化时把客户区夹到显示器工作区；还原时保持提议的窗口矩形。
fn client_rect(proposed: RECT, work_area: Option<RECT>) -> RECT {
    let Some(work) = work_area else {
        return proposed;
    };
    RECT {
        left: proposed.left.max(work.left),
        top: proposed.top.max(work.top),
        right: proposed.right.min(work.right),
        bottom: proposed.bottom.min(work.bottom),
    }
}

/// GDK 按 CSD 无样式计算最大化位置，会多算任务栏偏移；带原生框架样式时改回工作区原点。
fn clear_csd_max_position(style: u32, info: &mut MINMAXINFO) {
    if has_frame_styles(style) {
        info.ptMaxPosition.x = 0;
        info.ptMaxPosition.y = 0;
    }
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    subclass_id: usize,
    refdata: usize,
) -> LRESULT {
    let state = refdata as *mut WindowState;
    match message {
        WM_NCCALCSIZE => {
            if lparam == 0 {
                // SAFETY: 参数原样转发给下一个窗口过程。
                return unsafe { DefSubclassProc(hwnd, message, wparam, lparam) };
            }
            // SAFETY: WM_NCCALCSIZE 的 lParam 依 wParam 指向 NCCALCSIZE_PARAMS 或 RECT。
            let rect = unsafe {
                if wparam != 0 {
                    &mut (*(lparam as *mut NCCALCSIZE_PARAMS)).rgrc[0]
                } else {
                    &mut *(lparam as *mut RECT)
                }
            };
            let work_area = maximized_work_area(hwnd);
            *rect = client_rect(*rect, work_area);
            // 返回 0 表示客户区就是上面修改后的矩形，不保留系统标题栏与边框。
            return 0;
        }
        WM_STYLECHANGING => {
            if wparam as i32 == GWL_STYLE && lparam != 0 {
                // SAFETY: GWL_STYLE 的 WM_STYLECHANGING 的 lParam 指向可写的 STYLESTRUCT。
                let styles = unsafe { &mut *(lparam as *mut STYLESTRUCT) };
                let new = styles.styleNew;
                // SAFETY: state 在窗口销毁前有效。
                let state = unsafe { &mut *state };
                state.note_style_change(styles.styleOld, new, || {
                    let mut rect = RECT::default();
                    // SAFETY: hwnd 是存活窗口。
                    (unsafe { GetWindowRect(hwnd, &mut rect) } != 0).then_some(rect)
                });
                styles.styleNew = preserve_frame_styles(new);
            }
        }
        WM_WINDOWPOSCHANGING => {
            if lparam != 0 {
                // SAFETY: state 在窗口销毁前有效；lParam 指向 WINDOWPOS。
                let state = unsafe { &mut *state };
                if let Some(rect) = state.pending_rect.take() {
                    let pos = unsafe { &mut *(lparam as *mut WINDOWPOS) };
                    pos.x = rect.left;
                    pos.y = rect.top;
                    pos.cx = rect.right - rect.left;
                    pos.cy = rect.bottom - rect.top;
                }
            }
        }
        WM_GETMINMAXINFO => {
            // SAFETY: 先让 GDK 按 CSD 填写最小 / 最大尺寸约束。
            let result = unsafe { DefSubclassProc(hwnd, message, wparam, lparam) };
            if lparam != 0 {
                // SAFETY: WM_GETMINMAXINFO 的 lParam 指向 MINMAXINFO。
                let info = unsafe { &mut *(lparam as *mut MINMAXINFO) };
                // SAFETY: hwnd 是存活窗口。
                let style = unsafe { GetWindowLongPtrW(hwnd, GWL_STYLE) } as u32;
                clear_csd_max_position(style, info);
            }
            return result;
        }
        WM_NCDESTROY => {
            // SAFETY: 窗口销毁前移除子类过程并释放私有状态。
            unsafe {
                RemoveWindowSubclass(hwnd, Some(window_proc), subclass_id);
                drop(Box::from_raw(state));
            }
        }
        _ => {}
    }
    // SAFETY: 其余消息原样转发给 GDK 的窗口过程。
    unsafe { DefSubclassProc(hwnd, message, wparam, lparam) }
}

/// 最大化时返回最近显示器的工作区；还原状态或查询失败返回 `None`。
fn maximized_work_area(hwnd: HWND) -> Option<RECT> {
    // SAFETY: hwnd 是本线程的存活窗口。
    if unsafe { IsZoomed(hwnd) } == 0 {
        return None;
    }
    // SAFETY: 同上；MONITOR_DEFAULTTONEAREST 保证返回有效显示器。
    let monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
    if monitor.is_null() {
        return None;
    }
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: info 已设置 cbSize，monitor 是有效显示器句柄。
    if unsafe { GetMonitorInfoW(monitor, &mut info) } == 0 {
        return None;
    }
    Some(info.rcWork)
}

#[cfg(test)]
mod tests {
    use windows_sys::Win32::Foundation::POINT;
    use windows_sys::Win32::UI::WindowsAndMessaging::WS_OVERLAPPEDWINDOW;

    use super::*;

    fn bounds(rect: RECT) -> (i32, i32, i32, i32) {
        (rect.left, rect.top, rect.right, rect.bottom)
    }

    #[test]
    fn frame_styles_survive_csd_strip_but_not_fullscreen() {
        let stripped = WS_CAPTION | WS_SYSMENU | WS_THICKFRAME | WS_MAXIMIZEBOX;
        let csd = WS_OVERLAPPEDWINDOW & !stripped;
        assert!(!has_frame_styles(csd));
        assert!(has_frame_styles(preserve_frame_styles(csd)));

        let fullscreen = WS_POPUP;
        assert_eq!(preserve_frame_styles(fullscreen), fullscreen);
        let popup_with_frame_bits = fullscreen | FRAME_STYLES;
        assert_eq!(
            preserve_frame_styles(popup_with_frame_bits),
            popup_with_frame_bits
        );
        assert!(!has_frame_styles(popup_with_frame_bits));
    }

    #[test]
    fn csd_style_strip_restores_window_rect() {
        let current = RECT {
            left: 200,
            top: 100,
            right: 1200,
            bottom: 900,
        };
        let stripped = WS_CAPTION | WS_SYSMENU | WS_THICKFRAME | WS_MAXIMIZEBOX;
        let mut state = WindowState::default();
        state.note_style_change(FRAME_STYLES, WS_OVERLAPPEDWINDOW & !stripped, || {
            Some(current)
        });
        assert_eq!(
            bounds(
                state
                    .pending_rect
                    .take()
                    .expect("应抵消 GDK 的边框差值调整")
            ),
            bounds(current)
        );

        // 进全屏改 WS_POPUP、退出时恢复框架样式都不应触发矩形修正。
        state.note_style_change(FRAME_STYLES, WS_POPUP, || Some(current));
        state.note_style_change(WS_POPUP, FRAME_STYLES, || Some(current));
        assert!(state.pending_rect.is_none());
    }

    #[test]
    fn max_position_cleared_only_for_styled_window() {
        let mut info = MINMAXINFO {
            ptMaxPosition: POINT { x: 40, y: 60 },
            ..Default::default()
        };
        clear_csd_max_position(WS_POPUP, &mut info);
        assert_eq!((info.ptMaxPosition.x, info.ptMaxPosition.y), (40, 60));
        clear_csd_max_position(FRAME_STYLES, &mut info);
        assert_eq!((info.ptMaxPosition.x, info.ptMaxPosition.y), (0, 0));
    }

    #[test]
    fn maximized_rect_is_clamped_to_work_area() {
        let work = RECT {
            left: 100,
            top: 0,
            right: 1380,
            bottom: 1040,
        };
        let overhang = RECT {
            left: 92,
            top: -8,
            right: 1388,
            bottom: 1048,
        };
        assert_eq!(
            bounds(client_rect(overhang, Some(work))),
            (100, 0, 1380, 1040)
        );
        assert_eq!(bounds(client_rect(overhang, None)), (92, -8, 1388, 1048));

        let restored = RECT {
            left: 200,
            top: 100,
            right: 1200,
            bottom: 900,
        };
        assert_eq!(bounds(client_rect(restored, None)), (200, 100, 1200, 900));
    }
}
