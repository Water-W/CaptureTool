use std::path::PathBuf;

use capture_core::{Annotation, CapturedImage, Rect};
use capture_platform::{MonitorCapture, WindowInfo};

pub mod i18n;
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
    PinToScreen,
    OcrText,
    RecordScreen,
    RecordTutorial,
    LongScreenshot,
}

#[derive(Clone, Debug)]
pub enum TutorialOutcome {
    SavedVideo {
        path: PathBuf,
        steps: u32,
        duration_ms: u64,
    },
    SavedComic {
        png_path: PathBuf,
        html_path: PathBuf,
        image: CapturedImage,
        steps: u32,
    },
    Cancelled,
}

#[derive(Clone, Debug)]
pub enum LongOutcome {
    Completed {
        image: CapturedImage,
        frames: u32,
    },
    Cancelled,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RecordOutcome {
    Saved {
        path: PathBuf,
        frames: u64,
        duration_ms: u64,
    },
    Cancelled,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OverlayOutcome {
    Confirmed {
        region: Rect,
        action: OverlayAction,
        annotations: Vec<Annotation>,
    },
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
    Platform(capture_platform::Error),
    Io(std::io::Error),
    #[cfg(windows)]
    Windows(::windows::core::Error),
}

impl std::fmt::Display for OverlayError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnsupportedPlatform => f.write_str("the capture overlay requires Windows"),
            Self::InvalidCapture(reason) => f.write_str(reason),
            Self::Image(error) => write!(f, "{error}"),
            Self::Platform(error) => write!(f, "{error}"),
            Self::Io(error) => write!(f, "{error}"),
            #[cfg(windows)]
            Self::Windows(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for OverlayError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Image(error) => Some(error),
            Self::Platform(error) => Some(error),
            Self::Io(error) => Some(error),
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

impl From<capture_platform::Error> for OverlayError {
    fn from(error: capture_platform::Error) -> Self {
        Self::Platform(error)
    }
}

impl From<std::io::Error> for OverlayError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error)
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

/// Bakes annotations into an RGBA8 cropped image in exact Z-order, using native
/// DirectWrite typography on Windows for text annotations.
pub fn bake_annotations(
    image: &mut CapturedImage,
    region: Rect,
    annotations: &[Annotation],
) -> Result<(), OverlayError> {
    if annotations.is_empty() {
        return Ok(());
    }
    #[cfg(windows)]
    {
        self::windows::bake_annotations(image, region, annotations)
    }
    #[cfg(not(windows))]
    {
        capture_core::apply_annotations(image, region, annotations)?;
        Ok(())
    }
}

/// Opens a borderless, always-on-top floating Pin-to-Screen window for the
/// given RGBA8 image at `origin` (physical virtual-desktop coordinates).
/// Blocks until the pinned window is closed.
pub fn run_pin_window(
    image: CapturedImage,
    origin: (i32, i32),
    save_dir: Option<PathBuf>,
) -> Result<(), OverlayError> {
    #[cfg(windows)]
    {
        self::windows::run_pin_window(image, origin, save_dir)
    }
    #[cfg(not(windows))]
    {
        let _ = (image, origin, save_dir);
        Err(OverlayError::UnsupportedPlatform)
    }
}

/// Records the given virtual-desktop `region` into an H.264 MP4 file at
/// `output_path` with a floating Pause/Stop/Cancel control bar and border HUD.
/// Blocks until recording is stopped or cancelled.
pub fn run_screen_recorder(
    region: Rect,
    output_path: PathBuf,
    fps: u32,
) -> Result<RecordOutcome, OverlayError> {
    #[cfg(windows)]
    {
        self::windows::run_screen_recorder(region, output_path, fps)
    }
    #[cfg(not(windows))]
    {
        let _ = (region, output_path, fps);
        Err(OverlayError::UnsupportedPlatform)
    }
}

/// Captures a vertically scrolling long screenshot of `region`, supporting both
/// automatic wheel scrolling and manual user scrolling with real-time stitching.
pub fn run_long_screenshot(region: Rect) -> Result<LongOutcome, OverlayError> {
    #[cfg(windows)]
    {
        self::windows::run_long_screenshot(region)
    }
    #[cfg(not(windows))]
    {
        let _ = region;
        Err(OverlayError::UnsupportedPlatform)
    }
}

/// Interactive dual-mode Step Tutorial Recorder:
/// - **Video Mode**: records H.264 MP4 with tracked cursor spotlight halo + numbered click badges & ripples.
/// - **Comic Mode**: captures a numbered, UIA-labeled screenshot on every click/right-click/double-click
///   and composes a vertical step-by-step comic-strip PNG + HTML guide.
pub fn run_tutorial_recorder(
    region: Rect,
    output_dir: PathBuf,
) -> Result<TutorialOutcome, OverlayError> {
    #[cfg(windows)]
    {
        self::windows::run_tutorial_recorder(region, output_dir)
    }
    #[cfg(not(windows))]
    {
        let _ = (region, output_dir);
        Err(OverlayError::UnsupportedPlatform)
    }
}
