use std::mem::size_of;

use ::windows::Win32::Foundation::{BOOL, HWND, LPARAM, RECT};
use ::windows::Win32::Graphics::Dwm::{
    DwmGetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS,
};
use ::windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClassNameW, GetWindowLongW, GetWindowRect, GetWindowTextLengthW, GetWindowTextW,
    IsIconic, IsWindowVisible, GWL_EXSTYLE, WS_EX_TOOLWINDOW,
};

use super::{rect_from_win32, wide_string};
use crate::{Result, WindowInfo};

pub(crate) fn enumerate_windows() -> Result<Vec<WindowInfo>> {
    let mut windows = Vec::<WindowInfo>::new();
    // EnumWindows calls back synchronously in Z-order.
    unsafe { EnumWindows(Some(collect_window), LPARAM((&mut windows as *mut Vec<_>) as isize))? };
    Ok(windows)
}

unsafe extern "system" fn collect_window(hwnd: HWND, data: LPARAM) -> BOOL {
    let windows = unsafe { &mut *(data.0 as *mut Vec<WindowInfo>) };
    if let Some(window) = window_info(hwnd, windows.len()) {
        windows.push(window);
    }
    BOOL(1)
}

fn window_info(hwnd: HWND, z_order: usize) -> Option<WindowInfo> {
    unsafe {
        if !IsWindowVisible(hwnd).as_bool()
            || IsIconic(hwnd).as_bool()
            || (GetWindowLongW(hwnd, GWL_EXSTYLE) as u32) & WS_EX_TOOLWINDOW.0 != 0
        {
            return None;
        }

        let mut class = [0u16; 256];
        GetClassNameW(hwnd, &mut class);
        if matches!(
            wide_string(&class).as_str(),
            "Progman" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd"
        ) {
            return None;
        }

        let mut cloaked = 0u32;
        if DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            (&mut cloaked as *mut u32).cast(),
            size_of::<u32>() as u32,
        )
        .is_ok()
            && cloaked != 0
        {
            return None;
        }

        let mut bounds = RECT::default();
        if DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            (&mut bounds as *mut RECT).cast(),
            size_of::<RECT>() as u32,
        )
        .is_err()
        {
            GetWindowRect(hwnd, &mut bounds).ok()?;
        }
        let rect = rect_from_win32(bounds);
        if rect.is_empty() {
            return None;
        }

        let mut title = vec![0; GetWindowTextLengthW(hwnd).max(0) as usize + 1];
        GetWindowTextW(hwnd, &mut title);
        Some(WindowInfo {
            id: hwnd.0 as usize as u64,
            title: wide_string(&title),
            rect,
            z_order,
        })
    }
}
