#![forbid(unsafe_code)]

use capture_core::Rect;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OverlayRequest {
    pub monitor_id: String,
    /// Monitor bounds in physical virtual-desktop pixels.
    pub bounds: Rect,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OverlayOutcome {
    /// The selection uses the same physical coordinate space as the request.
    Selected(Rect),
    Cancelled,
}
