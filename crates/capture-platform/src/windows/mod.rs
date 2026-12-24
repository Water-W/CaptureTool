mod clipboard;
mod dpi;
mod dxgi;
mod gdi;
mod monitors;
mod mp4;
mod ocr;
mod windows_enum;

use std::collections::HashMap;
use std::time::Instant;

use ::windows::Win32::Foundation::RECT;
use capture_core::{CapturedImage, ColorSpace, PixelFormat, Rect};

use crate::{CaptureBackendKind, Error, MonitorCapture, MonitorInfo, Result};

pub(crate) use clipboard::{copy_file_to_clipboard, copy_image_to_clipboard, copy_text_to_clipboard};
pub(crate) use dpi::enable_high_dpi_awareness;
pub(crate) use monitors::enumerate_monitors;
pub(crate) use mp4::Mp4Encoder;
pub(crate) use ocr::recognize_text;
pub(crate) use windows_enum::enumerate_windows;

pub(crate) struct Capturer {
    monitors: Vec<MonitorInfo>,
    outputs: HashMap<String, dxgi::Output>,
}

impl Capturer {
    pub(crate) fn new() -> Result<Self> {
        Ok(Self {
            monitors: enumerate_monitors()?,
            outputs: dxgi::prewarm()?,
        })
    }

    pub(crate) fn monitors(&self) -> &[MonitorInfo] {
        &self.monitors
    }

    pub(crate) fn capture_all_monitors(&mut self) -> Result<Vec<MonitorCapture>> {
        self.monitors
            .iter()
            .map(|monitor| capture(monitor, self.outputs.get_mut(&monitor.id)))
            .collect()
    }

    pub(crate) fn capture_monitor(&mut self, monitor_id: &str) -> Result<MonitorCapture> {
        let monitor = self
            .monitors
            .iter()
            .find(|monitor| monitor.id == monitor_id)
            .ok_or_else(|| Error::MonitorNotFound(monitor_id.to_owned()))?;
        capture(monitor, self.outputs.get_mut(monitor_id))
    }
}

fn capture(monitor: &MonitorInfo, dxgi: Option<&mut dxgi::Output>) -> Result<MonitorCapture> {
    let start = Instant::now();
    let frame = match dxgi {
        Some(output) => output.capture(monitor)?,
        None => None,
    };
    let (image, backend) = match frame {
        Some(frame) => frame,
        None => (gdi::capture(monitor)?, CaptureBackendKind::GdiFallback),
    };
    Ok(MonitorCapture {
        monitor: monitor.clone(),
        image,
        backend,
        capture_duration_us: start.elapsed().as_micros().min(u64::MAX as u128) as u64,
    })
}

fn rect_from_win32(rect: RECT) -> Rect {
    Rect {
        x: rect.left,
        y: rect.top,
        width: (i64::from(rect.right) - i64::from(rect.left)).max(0) as u32,
        height: (i64::from(rect.bottom) - i64::from(rect.top)).max(0) as u32,
    }
}

fn wide_string(buffer: &[u16]) -> String {
    let end = buffer.iter().position(|&c| c == 0).unwrap_or(buffer.len());
    String::from_utf16_lossy(&buffer[..end])
}

fn captured_image(
    monitor: &MonitorInfo,
    width: u32,
    height: u32,
    format: PixelFormat,
    pixels: Vec<u8>,
) -> CapturedImage {
    let hdr = format == PixelFormat::Rgba16Float;
    CapturedImage {
        width,
        height,
        stride: width as usize * format.bytes_per_pixel(),
        format,
        color_space: if hdr { ColorSpace::ScRgbLinear } else { ColorSpace::Srgb },
        icc_profile: if hdr { None } else { monitor.icc_profile.clone() },
        sdr_white_level_nits: monitor.sdr_white_level_nits,
        pixels,
    }
}
