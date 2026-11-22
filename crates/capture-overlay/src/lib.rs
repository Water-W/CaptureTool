use capture_core::Rect;
use capture_platform::{MonitorCapture, WindowInfo};

#[cfg(any(windows, test))]
mod state;
#[cfg(not(windows))]
mod unsupported;
#[cfg(windows)]
mod windows;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OverlayAction {
    CopyToClipboard,
    SaveAndCopy,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OverlayOutcome {
    Confirmed { region: Rect, action: OverlayAction },
    Cancelled,
}

#[derive(Debug)]
pub struct OverlayRequest<'a> {
    pub captures: &'a [MonitorCapture],
    pub windows: &'a [WindowInfo],
}

#[derive(Debug)]
pub enum OverlayError {
    UnsupportedPlatform,
    InvalidCapture(&'static str),
    Image(capture_core::Error),
    #[cfg(windows)]
    Windows(::windows::core::Error),
}

impl std::fmt::Display for OverlayError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnsupportedPlatform => f.write_str("the capture overlay requires Windows"),
            Self::InvalidCapture(reason) => f.write_str(reason),
            Self::Image(error) => write!(f, "{error}"),
            #[cfg(windows)]
            Self::Windows(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for OverlayError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Image(error) => Some(error),
            #[cfg(windows)]
            Self::Windows(error) => Some(error),
            _ => None,
        }
    }
}

impl From<capture_core::Error> for OverlayError {
    fn from(error: capture_core::Error) -> Self {
        Self::Image(error)
    }
}

#[cfg(windows)]
impl From<::windows::core::Error> for OverlayError {
    fn from(error: ::windows::core::Error) -> Self {
        Self::Windows(error)
    }
}

pub fn run_overlay(request: &OverlayRequest<'_>) -> Result<OverlayOutcome, OverlayError> {
    #[cfg(windows)]
    use self::windows as backend;
    #[cfg(not(windows))]
    use self::unsupported as backend;

    backend::run(request)
}
