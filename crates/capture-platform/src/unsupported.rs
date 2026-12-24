use std::path::Path;

use capture_core::CapturedImage;

use crate::{Error, MonitorCapture, MonitorInfo, Result, VideoConfig, WindowInfo};

pub(crate) fn enable_high_dpi_awareness() -> Result<()> {
    Ok(())
}

pub(crate) fn enumerate_monitors() -> Result<Vec<MonitorInfo>> {
    Err(Error::Unsupported("monitor enumeration"))
}

pub(crate) fn enumerate_windows() -> Result<Vec<WindowInfo>> {
    Err(Error::Unsupported("window enumeration"))
}

pub(crate) fn copy_image_to_clipboard(_: &CapturedImage, _: &[u8]) -> Result<()> {
    Err(Error::Unsupported("image clipboard"))
}

pub(crate) fn copy_file_to_clipboard(_: &Path) -> Result<()> {
    Err(Error::Unsupported("file clipboard"))
}

pub(crate) fn copy_text_to_clipboard(_: &str) -> Result<()> {
    Err(Error::Unsupported("text clipboard"))
}

pub(crate) fn recognize_text(_: &CapturedImage) -> Result<String> {
    Err(Error::Unsupported("native OCR"))
}

pub(crate) struct Capturer;

impl Capturer {
    pub(crate) fn new() -> Result<Self> {
        Err(Error::Unsupported("screen capture"))
    }

    pub(crate) fn monitors(&self) -> &[MonitorInfo] {
        &[]
    }

    pub(crate) fn capture_all_monitors(&mut self) -> Result<Vec<MonitorCapture>> {
        Err(Error::Unsupported("screen capture"))
    }

    pub(crate) fn capture_monitor(&mut self, _: &str) -> Result<MonitorCapture> {
        Err(Error::Unsupported("screen capture"))
    }
}

pub(crate) struct Mp4Encoder;

impl Mp4Encoder {
    pub(crate) fn new(_: &Path, _: VideoConfig) -> Result<Self> {
        Err(Error::Unsupported("MP4 screen recording"))
    }

    pub(crate) fn dimensions(&self) -> (u32, u32) {
        (0, 0)
    }

    pub(crate) fn write_frame(&mut self, _: &CapturedImage, _: i64, _: i64) -> Result<()> {
        Err(Error::Unsupported("MP4 screen recording"))
    }

    pub(crate) fn finish(self) -> Result<()> {
        Err(Error::Unsupported("MP4 screen recording"))
    }
}
