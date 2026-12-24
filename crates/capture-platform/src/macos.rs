// ScreenCaptureKit and the native clipboard will replace these stubs.
pub(crate) use crate::unsupported::{
    copy_file_to_clipboard, copy_image_to_clipboard, copy_text_to_clipboard,
    enable_high_dpi_awareness, enumerate_monitors, enumerate_windows, recognize_text, Capturer,
    Mp4Encoder,
};
