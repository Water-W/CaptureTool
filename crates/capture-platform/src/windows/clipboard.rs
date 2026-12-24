use std::os::windows::ffi::OsStrExt;
use std::path::Path;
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

const CF_DIB: u32 = 8;
const CF_UNICODETEXT: u32 = 13;
const CF_HDROP: u32 = 15;
const CF_DIBV5: u32 = 17;

pub(crate) fn copy_text_to_clipboard(text: &str) -> Result<()> {
    let mut utf16_bytes = Vec::with_capacity((text.len() + 1) * 2);
    for unit in text.encode_utf16().chain(Some(0)) {
        utf16_bytes.extend_from_slice(&unit.to_le_bytes());
    }
    let payload = ClipboardMemory::new(&utf16_bytes)?;
    let owner = ClipboardOwner::new()?;
    let _clipboard = OpenClipboardGuard::open(owner.0)?;
    unsafe { EmptyClipboard()? };
    payload.publish(CF_UNICODETEXT)?;
    Ok(())
}

pub(crate) fn copy_image_to_clipboard(image: &CapturedImage, png_bytes: &[u8]) -> Result<()> {
    if png_bytes.is_empty() {
        return Err(Error::Capture("PNG clipboard data is empty"));
    }
    let png_format = unsafe { RegisterClipboardFormatW(w!("PNG")) };
    if png_format == 0 {
        return Err(WinError::from_win32().into());
    }
    let png = ClipboardMemory::new(png_bytes)?;
    let dib = ClipboardMemory::new(&image.encode_dib()?)?;
    let dib_v5 = ClipboardMemory::new(&image.encode_dib_v5()?)?;
    // EmptyClipboard requires a real owner HWND for subsequent SetClipboardData calls.
    let owner = ClipboardOwner::new()?;
    let _clipboard = OpenClipboardGuard::open(owner.0)?;
    unsafe { EmptyClipboard()? };
    png.publish(png_format)?;
    dib.publish(CF_DIB)?;
    dib_v5.publish(CF_DIBV5)?;
    Ok(())
}

pub(crate) fn copy_file_to_clipboard(path: &Path) -> Result<()> {
    let bytes = encode_dropfiles_utf16(path)?;
    let dropfiles = ClipboardMemory::new(&bytes)?;
    let owner = ClipboardOwner::new()?;
    let _clipboard = OpenClipboardGuard::open(owner.0)?;
    unsafe { EmptyClipboard()? };
    dropfiles.publish(CF_HDROP)?;
    Ok(())
}

fn encode_dropfiles_utf16(path: &Path) -> Result<Vec<u8>> {
    let wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    if wide.is_empty() {
        return Err(Error::Capture("file clipboard path is empty"));
    }
    // Win32 DROPFILES header (20 bytes): pFiles=20, pt=(0,0), fNC=0, fWide=1.
    let mut bytes = Vec::with_capacity(20 + (wide.len() + 2) * 2);
    bytes.extend_from_slice(&20u32.to_le_bytes());
    bytes.extend_from_slice(&0i32.to_le_bytes());
    bytes.extend_from_slice(&0i32.to_le_bytes());
    bytes.extend_from_slice(&0u32.to_le_bytes());
    bytes.extend_from_slice(&1u32.to_le_bytes());
    for unit in wide {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    // Double null terminator for the file list.
    bytes.extend_from_slice(&[0u8; 4]);
    Ok(bytes)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dropfiles_header_and_double_null_utf16_are_valid() {
        let path = Path::new(r"C:\tmp\a.mp4");
        let bytes = encode_dropfiles_utf16(path).unwrap();
        assert_eq!(u32::from_le_bytes(bytes[0..4].try_into().unwrap()), 20);
        assert_eq!(u32::from_le_bytes(bytes[16..20].try_into().unwrap()), 1); // fWide = TRUE
        assert_eq!(&bytes[bytes.len() - 4..], &[0, 0, 0, 0]); // double NUL UTF-16
    }
}
