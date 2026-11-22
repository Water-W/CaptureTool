use std::ptr;
use std::thread;
use std::time::Duration;

use ::windows::core::{w, Error as WinError, PCWSTR};
use ::windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL, HINSTANCE, HWND};
use ::windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
};
use ::windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use ::windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, HMENU, HWND_MESSAGE, WINDOW_EX_STYLE, WINDOW_STYLE,
};
use capture_core::CapturedImage;

use crate::{Error, Result};

const CF_DIBV5: u32 = 17;

pub(crate) fn copy_image_to_clipboard(image: &CapturedImage, png_bytes: &[u8]) -> Result<()> {
    if png_bytes.is_empty() {
        return Err(Error::Capture("PNG clipboard data is empty"));
    }
    let png_format = unsafe { RegisterClipboardFormatW(w!("PNG")) };
    if png_format == 0 {
        return Err(WinError::from_win32().into());
    }
    let png = ClipboardMemory::new(png_bytes)?;
    let dib = ClipboardMemory::new(&image.encode_dib_v5()?)?;
    // EmptyClipboard requires a real owner HWND for subsequent SetClipboardData calls.
    let owner = ClipboardOwner::new()?;
    let _clipboard = OpenClipboardGuard::open(owner.0)?;
    unsafe { EmptyClipboard()? };
    png.publish(png_format)?;
    dib.publish(CF_DIBV5)?;
    Ok(())
}

struct ClipboardOwner(HWND);

impl ClipboardOwner {
    fn new() -> Result<Self> {
        let window = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("STATIC"),
                PCWSTR::null(),
                WINDOW_STYLE(0),
                0, 0, 0, 0,
                HWND_MESSAGE,
                HMENU::default(),
                HINSTANCE::default(),
                None,
            )?
        };
        Ok(Self(window))
    }
}

impl Drop for ClipboardOwner {
    fn drop(&mut self) {
        let _ = unsafe { DestroyWindow(self.0) };
    }
}

struct OpenClipboardGuard;

impl OpenClipboardGuard {
    fn open(owner: HWND) -> Result<Self> {
        for _ in 0..5 {
            if unsafe { OpenClipboard(owner) }.is_ok() {
                return Ok(Self);
            }
            thread::sleep(Duration::from_millis(8));
        }
        unsafe { OpenClipboard(owner)? };
        Ok(Self)
    }
}

impl Drop for OpenClipboardGuard {
    fn drop(&mut self) {
        let _ = unsafe { CloseClipboard() };
    }
}

struct ClipboardMemory(Option<HGLOBAL>);

impl ClipboardMemory {
    fn new(bytes: &[u8]) -> Result<Self> {
        let handle = unsafe { GlobalAlloc(GMEM_MOVEABLE, bytes.len())? };
        let memory = Self(Some(handle));
        let target = unsafe { GlobalLock(handle) };
        if target.is_null() {
            return Err(WinError::from_win32().into());
        }
        unsafe {
            ptr::copy_nonoverlapping(bytes.as_ptr(), target.cast::<u8>(), bytes.len());
            // A zero return is expected when the lock count reaches zero.
            let _ = GlobalUnlock(handle);
        }
        Ok(memory)
    }

    fn publish(mut self, format: u32) -> Result<()> {
        let handle = self.0.expect("clipboard memory has not been transferred");
        unsafe { SetClipboardData(format, HANDLE(handle.0))? };
        self.0 = None;
        Ok(())
    }
}

impl Drop for ClipboardMemory {
    fn drop(&mut self) {
        if let Some(handle) = self.0 {
            let _ = unsafe { GlobalFree(handle) };
        }
    }
}
