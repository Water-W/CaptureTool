use std::path::Path;

use capture_core::{CapturedImage, ColorSpace, PixelFormat, Rect};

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

    /// Captures only the monitor(s) overlapping `region` and crops to `region`.
    pub fn capture_region(&mut self, region: Rect) -> Result<CapturedImage> {
        if region.is_empty() {
            return Err(capture_core::Error::CropOutOfBounds.into());
        }
        let ids: Vec<String> = self
            .monitors()
            .iter()
            .filter(|m| m.rect.intersect(region).is_some())
            .map(|m| m.id.clone())
            .collect();
        if ids.is_empty() {
            return Err(capture_core::Error::CropOutOfBounds.into());
        }
        let mut captures = Vec::with_capacity(ids.len());
        for id in &ids {
            captures.push(self.capture_monitor(id)?);
        }
        crop_virtual_region(&captures, region)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VideoConfig {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bitrate: u32,
}

impl VideoConfig {
    pub fn recommended(width: u32, height: u32, fps: u32) -> Self {
        let fps = fps.clamp(1, 120);
        let pixels = u64::from(width.max(2)) * u64::from(height.max(2));
        // ~0.16 bits per pixel gives crisp text/UI clarity for desktop screen recording.
        let estimated = (pixels * u64::from(fps) * 16) / 100;
        let bitrate = estimated.clamp(2_500_000, 24_000_000) as u32;
        Self { width, height, fps, bitrate }
    }
}

pub struct Mp4VideoEncoder {
    backend: backend::Mp4Encoder,
}

impl Mp4VideoEncoder {
    pub fn new(path: &Path, config: VideoConfig) -> Result<Self> {
        Ok(Self {
            backend: backend::Mp4Encoder::new(path, config)?,
        })
    }

    pub fn dimensions(&self) -> (u32, u32) {
        self.backend.dimensions()
    }

    pub fn write_frame(
        &mut self,
        image: &CapturedImage,
        timestamp_100ns: i64,
        duration_100ns: i64,
    ) -> Result<()> {
        self.backend.write_frame(image, timestamp_100ns, duration_100ns)
    }

    pub fn finish(self) -> Result<()> {
        self.backend.finish()
    }
}

pub fn copy_image_to_clipboard(image: &CapturedImage, png_bytes: &[u8]) -> Result<()> {
    backend::copy_image_to_clipboard(image, png_bytes)
}

/// Places a file path onto the system clipboard (`CF_HDROP` on Windows) so it
/// can be pasted directly into chat apps or file managers with `Ctrl+V`.
pub fn copy_file_to_clipboard(path: &Path) -> Result<()> {
    backend::copy_file_to_clipboard(path)
}

/// Copies a UTF-8 string onto the system clipboard (`CF_UNICODETEXT` on Windows).
pub fn copy_text_to_clipboard(text: &str) -> Result<()> {
    backend::copy_text_to_clipboard(text)
}

/// Runs native offline OCR on an image (`Windows.Media.Ocr` on Windows).
pub fn recognize_text(image: &CapturedImage) -> Result<String> {
    backend::recognize_text(image)
}

/// Crops a physical desktop rectangle. Areas between monitors are transparent.
pub fn crop_virtual_region(captures: &[MonitorCapture], region: Rect) -> Result<CapturedImage> {
    if region.is_empty() {
        return Err(capture_core::Error::CropOutOfBounds.into());
    }
    let local = |rect: Rect, monitor: Rect| -> Result<Rect> {
        Ok(Rect {
            x: i32::try_from(rect.x.abs_diff(monitor.x))
                .map_err(|_| capture_core::Error::CropOutOfBounds)?,
            y: i32::try_from(rect.y.abs_diff(monitor.y))
                .map_err(|_| capture_core::Error::CropOutOfBounds)?,
            ..rect
        })
    };
    if let Some(frame) = captures.iter()
        .find(|frame| frame.monitor.rect.intersect(region) == Some(region))
    {
        return Ok(frame.image.crop(local(region, frame.monitor.rect)?)?);
    }

    let mut overlaps = captures.iter().filter_map(|frame| {
        region.intersect(frame.monitor.rect).map(|rect| (frame, rect))
    }).peekable();
    if overlaps.peek().is_none() {
        return Err(capture_core::Error::CropOutOfBounds.into());
    }
    let stride = (region.width as usize)
        .checked_mul(4)
        .ok_or(Error::Capture("crop row is too large"))?;
    let len = stride.checked_mul(region.height as usize)
        .ok_or(Error::Capture("crop is too large"))?;
    let mut pixels = Vec::new();
    pixels.try_reserve_exact(len).map_err(|_| Error::Capture("crop is too large"))?;
    pixels.resize(len, 0);
    for (frame, rect) in overlaps {
        let source = frame.image.crop(local(rect, frame.monitor.rect)?)?.to_rgba8_sdr()?;
        let x = rect.x.abs_diff(region.x) as usize;
        let y = rect.y.abs_diff(region.y) as usize;
        for (row, bytes) in source.pixels.chunks_exact(source.stride).enumerate() {
            let start = (y + row) * stride + x * 4;
            pixels[start..start + bytes.len()].copy_from_slice(bytes);
        }
    }
    Ok(CapturedImage {
        width: region.width, height: region.height, stride,
        format: PixelFormat::Rgba8, color_space: ColorSpace::Srgb,
        icc_profile: None, sdr_white_level_nits: None, pixels,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(rect: Rect, format: PixelFormat, color_space: ColorSpace, pixels: Vec<u8>) -> MonitorCapture {
        MonitorCapture {
            monitor: MonitorInfo {
                id: String::new(), name: String::new(), rect, scale_factor: 1.0,
                is_primary: false, sdr_white_level_nits: None, icc_profile: None,
            },
            image: CapturedImage {
                width: rect.width, height: rect.height,
                stride: rect.width as usize * format.bytes_per_pixel(),
                format, color_space, icc_profile: Some(vec![1, 2, 3]),
                sdr_white_level_nits: Some(203.0), pixels,
            },
            backend: CaptureBackendKind::DxgiDdaHdr,
            capture_duration_us: 0,
        }
    }

    #[test]
    fn single_monitor_crop_preserves_fp16_bytes_and_metadata() {
        let monitor = Rect::from_points((-2, -3), (0, -2));
        let capture = frame(monitor, PixelFormat::Rgba16Float, ColorSpace::ScRgbLinear, (0..16).collect());
        let image = crop_virtual_region(&[capture], Rect::from_points((-1, -3), (0, -2))).unwrap();
        assert_eq!((image.width, image.height, image.stride), (1, 1, 8));
        assert_eq!(image.pixels, (8..16).collect::<Vec<_>>());
        assert_eq!(image.format, PixelFormat::Rgba16Float);
        assert_eq!(image.color_space, ColorSpace::ScRgbLinear);
        assert_eq!(image.sdr_white_level_nits, Some(203.0));
        assert_eq!(image.icc_profile, Some(vec![1, 2, 3]));
    }

    #[test]
    fn cross_monitor_crop_composites_with_offsets_and_transparent_gaps() {
        let left = frame(Rect::from_points((-2, -1), (0, 1)), PixelFormat::Bgra8, ColorSpace::Srgb,
            vec![3, 2, 1, 0, 6, 5, 4, 0, 9, 8, 7, 0, 12, 11, 10, 0]);
        let right = frame(Rect::from_points((0, 0), (2, 1)), PixelFormat::Rgba16Float, ColorSpace::ScRgbLinear, vec![0; 16]);
        let image = crop_virtual_region(&[left, right], Rect::from_points((-1, -1), (1, 1))).unwrap();
        assert_eq!((image.width, image.height, image.stride), (2, 2, 8));
        assert_eq!(image.format, PixelFormat::Rgba8);
        assert_eq!(image.color_space, ColorSpace::Srgb);
        assert_eq!(image.icc_profile, None);
        assert_eq!(image.pixels, [4, 5, 6, 255, 0, 0, 0, 0, 10, 11, 12, 255, 0, 0, 0, 255]);
    }
}
