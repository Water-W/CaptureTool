use ::windows::Win32::Foundation::E_ACCESSDENIED;
use ::windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};

use crate::Result;

pub(crate) fn enable_high_dpi_awareness() -> Result<()> {
    // Windows permits setting process DPI awareness only once.
    match unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) } {
        Err(error) if error.code() == E_ACCESSDENIED => Ok(()),
        result => Ok(result?),
    }
}
