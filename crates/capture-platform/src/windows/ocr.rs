use ::windows::Graphics::Imaging::{BitmapAlphaMode, BitmapPixelFormat, SoftwareBitmap};
use ::windows::Media::Ocr::{OcrEngine, OcrResult};
use ::windows::Storage::Streams::DataWriter;
use capture_core::{CapturedImage, PixelFormat};

use crate::{Error, Result};

/// Runs offline Windows native OCR (`Windows.Media.Ocr`) on an image, returning
/// clean multi-line text with superfluous CJK inter-character spaces removed.
pub(crate) fn recognize_text(image: &CapturedImage) -> Result<String> {
    if image.width == 0 || image.height == 0 {
        return Err(Error::Capture("OCR image is empty"));
    }
    let width = i32::try_from(image.width).map_err(|_| Error::Capture("OCR width overflow"))?;
    let height = i32::try_from(image.height).map_err(|_| Error::Capture("OCR height overflow"))?;

    let bgra = to_tight_bgra8(image)?;
    let writer = DataWriter::new()?;
    writer.WriteBytes(&bgra)?;
    let buffer = writer.DetachBuffer()?;

    let bitmap = SoftwareBitmap::CreateCopyWithAlphaFromBuffer(
        &buffer,
        BitmapPixelFormat::Bgra8,
        width,
        height,
        BitmapAlphaMode::Ignore,
    )?;

    let engine = OcrEngine::TryCreateFromUserProfileLanguages()?;
    let result = engine.RecognizeAsync(&bitmap)?.get()?;
    format_ocr_result(&result)
}

fn to_tight_bgra8(image: &CapturedImage) -> Result<Vec<u8>> {
    let row_bytes = (image.width as usize) * 4;
    if image.format == PixelFormat::Bgra8 && image.stride >= row_bytes {
        let mut out = Vec::with_capacity(row_bytes * image.height as usize);
        for y in 0..image.height as usize {
            let start = y * image.stride;
            out.extend_from_slice(&image.pixels[start..start + row_bytes]);
        }
        return Ok(out);
    }
    let mut rgba = image.to_rgba8_sdr()?;
    for px in rgba.pixels.chunks_exact_mut(4) {
        px.swap(0, 2);
        px[3] = 255;
    }
    if rgba.stride == row_bytes {
        Ok(rgba.pixels)
    } else {
        let mut out = Vec::with_capacity(row_bytes * rgba.height as usize);
        for y in 0..rgba.height as usize {
            let start = y * rgba.stride;
            out.extend_from_slice(&rgba.pixels[start..start + row_bytes]);
        }
        Ok(out)
    }
}

fn format_ocr_result(result: &OcrResult) -> Result<String> {
    let lines = result.Lines()?;
    let count = lines.Size()?;
    let mut out_lines = Vec::with_capacity(count as usize);
    for i in 0..count {
        let line = lines.GetAt(i)?;
        let words = line.Words()?;
        let word_count = words.Size()?;
        let mut parts = Vec::with_capacity(word_count as usize);
        for j in 0..word_count {
            let text = words.GetAt(j)?.Text()?.to_string();
            if !text.is_empty() {
                parts.push(text);
            }
        }
        out_lines.push(join_ocr_words(&parts));
    }
    Ok(out_lines.join("\r\n").trim().to_owned())
}

/// Joins OCR word tokens on a single line without inserting artificial spaces
/// between adjacent CJK characters/punctuation, while keeping spaces between
/// Latin/ASCII words.
fn join_ocr_words(words: &[String]) -> String {
    let mut line = String::new();
    let mut prev_cjk = false;
    for (idx, word) in words.iter().enumerate() {
        let first_ch = word.chars().next();
        let last_ch = word.chars().last();
        let curr_starts_cjk = first_ch.is_some_and(is_cjk_or_fullwidth);
        if idx > 0 && !(prev_cjk || curr_starts_cjk) {
            line.push(' ');
        }
        line.push_str(word);
        prev_cjk = last_ch.is_some_and(is_cjk_or_fullwidth);
    }
    line
}

fn is_cjk_or_fullwidth(ch: char) -> bool {
    let u = ch as u32;
    (0x2E80..=0x9FFF).contains(&u)
        || (0x3000..=0x303F).contains(&u)
        || (0xFF00..=0xFFEF).contains(&u)
        || (0xF900..=0xFAFF).contains(&u)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn joins_cjk_without_extra_spaces_and_preserves_english_spaces() {
        let words = vec![
            "杭州".to_owned(),
            "树木".to_owned(),
            "共".to_owned(),
            "70,970".to_owned(),
            "株".to_owned(),
        ];
        assert_eq!(join_ocr_words(&words), "杭州树木共70,970株");

        let en = vec!["Capture".to_owned(), "Tool".to_owned(), "v0.2.0".to_owned()];
        assert_eq!(join_ocr_words(&en), "Capture Tool v0.2.0");
    }
}
