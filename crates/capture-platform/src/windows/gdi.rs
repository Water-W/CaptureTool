use std::ffi::c_void;
use std::mem::size_of;
use std::slice;

use ::windows::core::Error as WinError;
use ::windows::Win32::Foundation::{HANDLE, HWND};
use ::windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GdiFlush, GetDC,
    ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, CAPTUREBLT, DIB_RGB_COLORS, HDC,
    HGDIOBJ, SRCCOPY,
};
use capture_core::{CapturedImage, PixelFormat};

use super::captured_image;
use crate::{Error, MonitorInfo, Result};

pub(super) fn capture(monitor: &MonitorInfo) -> Result<CapturedImage> {
    let rect = monitor.rect;
    let width = i32::try_from(rect.width).map_err(|_| Error::Capture("GDI width is too large"))?;
    let height = i32::try_from(rect.height).map_err(|_| Error::Capture("GDI height is too large"))?;
    let length = (rect.width as usize)
        .checked_mul(rect.height as usize)
        .and_then(|pixels| pixels.checked_mul(4))
        .filter(|&bytes| bytes > 0 && bytes <= isize::MAX as usize)
        .ok_or(Error::Capture("invalid GDI image dimensions"))?;

    let pixels = unsafe {
        let desktop = GetDC(HWND::default());
        if desktop.is_invalid() {
            return Err(WinError::from_win32().into());
        }
        let desktop = DesktopDc(desktop);
        let memory = CreateCompatibleDC(desktop.0);
        if memory.is_invalid() {
            return Err(WinError::from_win32().into());
        }
        let memory = MemoryDc(memory);

        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut c_void = std::ptr::null_mut();
        let bitmap =
            CreateDIBSection(desktop.0, &info, DIB_RGB_COLORS, &mut bits, HANDLE::default(), 0)?;
        let bitmap = Bitmap(HGDIOBJ(bitmap.0));
        let previous = SelectObject(memory.0, bitmap.0);
        if previous.is_invalid() {
            return Err(WinError::from_win32().into());
        }
        let _selection = Selection { dc: memory.0, previous };
        BitBlt(memory.0, 0, 0, width, height, desktop.0, rect.x, rect.y, SRCCOPY | CAPTUREBLT)?;
        GdiFlush().ok()?;
        if bits.is_null() {
            return Err(Error::Capture("GDI returned no DIB pixels"));
        }
        slice::from_raw_parts(bits.cast::<u8>(), length).to_vec()
    };
    Ok(captured_image(monitor, rect.width, rect.height, PixelFormat::Bgra8, pixels))
}

struct DesktopDc(HDC);

impl Drop for DesktopDc {
    fn drop(&mut self) {
        unsafe { ReleaseDC(HWND::default(), self.0) };
    }
}

struct MemoryDc(HDC);

impl Drop for MemoryDc {
    fn drop(&mut self) {
        let _ = unsafe { DeleteDC(self.0) };
    }
}

struct Bitmap(HGDIOBJ);

impl Drop for Bitmap {
    fn drop(&mut self) {
        let _ = unsafe { DeleteObject(self.0) };
    }
}

struct Selection {
    dc: HDC,
    previous: HGDIOBJ,
}

impl Drop for Selection {
    fn drop(&mut self) {
        unsafe { SelectObject(self.dc, self.previous) };
    }
}
