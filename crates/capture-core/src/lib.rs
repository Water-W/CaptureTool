#![forbid(unsafe_code)]

mod annotate;
mod image;
mod rect;
mod snap;
mod stitch;

pub use annotate::{
    apply_annotation, apply_annotations, arrow_geometry, Annotation, Color,
};
pub use image::{CapturedImage, ColorSpace, PixelFormat, PngEncodeMode};
pub use rect::Rect;
pub use snap::{
    points_bounds, refine_rect_edges_bgra, snap_edge_x_bgra, snap_edge_y_bgra,
    snap_lasso_bgra, snap_lasso_candidates_bgra,
};
pub use stitch::{ScrollStitcher, StitchStep};

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug)]
pub enum Error {
    InvalidImage(&'static str),
    CropOutOfBounds,
    Png(png::EncodingError),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidImage(reason) => write!(f, "invalid image: {reason}"),
            Self::CropOutOfBounds => f.write_str("crop must be non-empty and inside the image"),
            Self::Png(error) => write!(f, "PNG encoding failed: {error}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Png(error) => Some(error),
            _ => None,
        }
    }
}

impl From<png::EncodingError> for Error {
    fn from(error: png::EncodingError) -> Self {
        Self::Png(error)
    }
}
