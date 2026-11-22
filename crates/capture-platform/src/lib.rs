use capture_core::{CapturedImage, Rect};

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
use macos as backend;

#[cfg(not(windows))]
mod unsupported;
#[cfg(not(any(windows, target_os = "macos")))]
use unsupported as backend;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows as backend;

#[derive(Clone, Debug)]
pub struct MonitorInfo {
    pub id: String,
    pub name: String,
    pub rect: Rect,
    pub scale_factor: f32,
    pub is_primary: bool,
    pub sdr_white_level_nits: Option<f32>,
    pub icc_profile: Option<Vec<u8>>,
}

#[derive(Clone, Debug)]
pub struct WindowInfo {
    pub id: u64,
    pub title: String,
    pub rect: Rect,
    pub z_order: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaptureBackendKind {
    DxgiDdaHdr,
    DxgiDdaSdr,
    GdiFallback,
    ScreenCaptureKit,
}

#[derive(Clone, Debug)]
pub struct MonitorCapture {
    pub monitor: MonitorInfo,
    pub image: CapturedImage,
    pub backend: CaptureBackendKind,
    pub capture_duration_us: u64,
}

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug)]
pub enum Error {
    Unsupported(&'static str),
    MonitorNotFound(String),
    Capture(&'static str),
    Image(capture_core::Error),
    #[cfg(windows)]
    Windows(::windows::core::Error),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unsupported(operation) => {
                write!(f, "{operation} is unavailable on {}", std::env::consts::OS)
            }
            Self::MonitorNotFound(id) => write!(f, "monitor not found: {id}"),
            Self::Capture(reason) => f.write_str(reason),
            Self::Image(error) => write!(f, "{error}"),
            #[cfg(windows)]
            Self::Windows(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Image(error) => Some(error),
            #[cfg(windows)]
            Self::Windows(error) => Some(error),
            _ => None,
        }
    }
}

impl From<capture_core::Error> for Error {
    fn from(error: capture_core::Error) -> Self {
        Self::Image(error)
    }
}

#[cfg(windows)]
impl From<::windows::core::Error> for Error {
    fn from(error: ::windows::core::Error) -> Self {
        Self::Windows(error)
    }
}

/// Call early, before creating windows or reading desktop geometry.
pub fn enable_high_dpi_awareness() -> Result<()> {
    backend::enable_high_dpi_awareness()
}

pub fn enumerate_monitors() -> Result<Vec<MonitorInfo>> {
    backend::enumerate_monitors()
}

pub fn enumerate_windows() -> Result<Vec<WindowInfo>> {
    backend::enumerate_windows()
}

pub struct ScreenCapturer {
    backend: backend::Capturer,
}

impl ScreenCapturer {
    pub fn new() -> Result<Self> {
        Ok(Self {
            backend: backend::Capturer::new()?,
        })
    }

    /// Monitor inventory for this capturer, in enumeration order.
    pub fn monitors(&self) -> &[MonitorInfo] {
        self.backend.monitors()
    }

    pub fn capture_all_monitors(&mut self) -> Result<Vec<MonitorCapture>> {
        self.backend.capture_all_monitors()
    }

    pub fn capture_monitor(&mut self, monitor_id: &str) -> Result<MonitorCapture> {
        self.backend.capture_monitor(monitor_id)
    }
}

pub fn copy_image_to_clipboard(image: &CapturedImage, png_bytes: &[u8]) -> Result<()> {
    backend::copy_image_to_clipboard(image, png_bytes)
}
