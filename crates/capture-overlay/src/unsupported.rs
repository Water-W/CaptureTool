use crate::{OverlayError, OverlayOutcome, OverlayRequest};

pub(super) fn run(_: &OverlayRequest<'_>) -> Result<OverlayOutcome, OverlayError> {
    Err(OverlayError::UnsupportedPlatform)
}
