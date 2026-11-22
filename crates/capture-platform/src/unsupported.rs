use capture_core::CapturedImage;

use crate::{Error, MonitorCapture, MonitorInfo, Result, WindowInfo};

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
