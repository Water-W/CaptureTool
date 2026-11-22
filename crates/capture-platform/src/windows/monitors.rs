use std::collections::HashMap;
use std::ffi::OsString;
use std::mem::size_of;
use std::os::windows::ffi::OsStringExt;
use std::ptr::addr_of_mut;

use ::windows::core::{w, PCWSTR, PWSTR};
use ::windows::Win32::Devices::Display::{
    DisplayConfigGetDeviceInfo, GetDisplayConfigBufferSizes, QueryDisplayConfig,
    DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL, DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
    DISPLAYCONFIG_DEVICE_INFO_HEADER, DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_PATH_INFO,
    DISPLAYCONFIG_SDR_WHITE_LEVEL, DISPLAYCONFIG_SOURCE_DEVICE_NAME, QDC_ONLY_ACTIVE_PATHS,
};
use ::windows::Win32::Foundation::{BOOL, ERROR_INSUFFICIENT_BUFFER, ERROR_SUCCESS, LPARAM, RECT};
use ::windows::Win32::Graphics::Gdi::{
    CreateDCW, DeleteDC, EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFOEXW,
};
use ::windows::Win32::UI::ColorSystem::GetICMProfileW;
use ::windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use ::windows::Win32::UI::WindowsAndMessaging::MONITORINFOF_PRIMARY;

use super::{rect_from_win32, wide_string};
use crate::{MonitorInfo, Result};

pub(crate) fn enumerate_monitors() -> Result<Vec<MonitorInfo>> {
    let mut displays = Vec::<(HMONITOR, MONITORINFOEXW)>::new();
    // EnumDisplayMonitors invokes the callback synchronously.
    unsafe {
        EnumDisplayMonitors(
            HDC::default(),
            None,
            Some(collect_monitor),
            LPARAM((&mut displays as *mut Vec<_>) as isize),
        )
        .ok()?;
    }

    let white_levels = sdr_white_levels();
    let mut monitors = Vec::with_capacity(displays.len());
    for (handle, info) in displays {
        let id = wide_string(&info.szDevice);
        let rect = rect_from_win32(info.monitorInfo.rcMonitor);
        if rect.is_empty() {
            continue;
        }
        let (mut x, mut y) = (96, 96);
        let dpi = unsafe { GetDpiForMonitor(handle, MDT_EFFECTIVE_DPI, &mut x, &mut y) };
        let scale_factor = if dpi.is_ok() && x != 0 { x as f32 / 96.0 } else { 1.0 };
        monitors.push(MonitorInfo {
            name: id.clone(),
            sdr_white_level_nits: white_levels.get(&id).copied(),
            icc_profile: read_icc_profile(&info.szDevice),
            id,
            rect,
            scale_factor,
            is_primary: info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY != 0,
        });
    }
    monitors.sort_by(|a, b| b.is_primary.cmp(&a.is_primary).then_with(|| a.id.cmp(&b.id)));
    Ok(monitors)
}

unsafe extern "system" fn collect_monitor(
    monitor: HMONITOR,
    _: HDC,
    _: *mut RECT,
    data: LPARAM,
) -> BOOL {
    let displays = unsafe { &mut *(data.0 as *mut Vec<(HMONITOR, MONITORINFOEXW)>) };
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
    if unsafe { GetMonitorInfoW(monitor, addr_of_mut!(info).cast()) }.as_bool() {
        displays.push((monitor, info));
    }
    BOOL(1)
}

fn read_icc_profile(device: &[u16]) -> Option<Vec<u8>> {
    let dc = unsafe { CreateDCW(w!("DISPLAY"), PCWSTR(device.as_ptr()), PCWSTR::null(), None) };
    if dc.is_invalid() {
        return None;
    }

    let mut length = 0;
    let _ = unsafe { GetICMProfileW(dc, &mut length, PWSTR::null()) };
    let mut path = vec![0u16; length as usize];
    let found = length != 0
        && unsafe { GetICMProfileW(dc, &mut length, PWSTR(path.as_mut_ptr())) }.as_bool();
    let _ = unsafe { DeleteDC(dc) };
    if !found {
        return None;
    }
    let end = path.iter().position(|&c| c == 0).unwrap_or(path.len());
    std::fs::read(OsString::from_wide(&path[..end])).ok().filter(|icc| !icc.is_empty())
}

fn active_paths() -> Option<Vec<DISPLAYCONFIG_PATH_INFO>> {
    // Sizes can change between the two calls when a display is connected or removed.
    for _ in 0..3 {
        let (mut path_count, mut mode_count) = (0, 0);
        let status = unsafe {
            GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut path_count, &mut mode_count)
        };
        if status != ERROR_SUCCESS {
            return None;
        }
        let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); path_count as usize];
        let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); mode_count as usize];
        let status = unsafe {
            QueryDisplayConfig(
                QDC_ONLY_ACTIVE_PATHS,
                &mut path_count,
                paths.as_mut_ptr(),
                &mut mode_count,
                modes.as_mut_ptr(),
                None,
            )
        };
        match status {
            ERROR_SUCCESS => {
                paths.truncate(path_count as usize);
                return Some(paths);
            }
            ERROR_INSUFFICIENT_BUFFER => continue,
            _ => return None,
        }
    }
    None
}

fn sdr_white_levels() -> HashMap<String, f32> {
    let mut levels = HashMap::new();
    for path in active_paths().unwrap_or_default() {
        let mut source = DISPLAYCONFIG_SOURCE_DEVICE_NAME {
            header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
                size: size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32,
                adapterId: path.sourceInfo.adapterId,
                id: path.sourceInfo.id,
            },
            ..Default::default()
        };
        let mut white = DISPLAYCONFIG_SDR_WHITE_LEVEL {
            header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL,
                size: size_of::<DISPLAYCONFIG_SDR_WHITE_LEVEL>() as u32,
                adapterId: path.targetInfo.adapterId,
                id: path.targetInfo.id,
            },
            ..Default::default()
        };
        // The header describes the size and type of its enclosing device-info packet.
        if unsafe { DisplayConfigGetDeviceInfo(addr_of_mut!(source).cast()) } == ERROR_SUCCESS.0 as i32
            && unsafe { DisplayConfigGetDeviceInfo(addr_of_mut!(white).cast()) } == ERROR_SUCCESS.0 as i32
            && white.SDRWhiteLevel != 0
        {
            levels
                .entry(wide_string(&source.viewGdiDeviceName))
                .or_insert(white.SDRWhiteLevel as f32 * 80.0 / 1000.0);
        }
    }
    levels
}
