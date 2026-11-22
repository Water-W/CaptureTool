#![forbid(unsafe_code)]

//! Rust entry points for the future UniFFI boundary.

pub use capture_core::{CapturedImage, Error, Rect, Result};

use capture_core::PngEncodeMode;

pub fn crop(image: &CapturedImage, rect: Rect) -> Result<CapturedImage> {
    image.crop(rect)
}

pub fn encode_png_fast(image: &CapturedImage) -> Result<Vec<u8>> {
    image.encode_png(PngEncodeMode::Fast)
}
