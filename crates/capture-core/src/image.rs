use std::borrow::Cow;

use crate::{Error, Rect, Result};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PixelFormat {
    Bgra8,
    Rgba8,
    /// Little-endian IEEE 754 binary16 channels, ordered RGBA.
    Rgba16Float,
}

impl PixelFormat {
    pub const fn bytes_per_pixel(self) -> usize {
        match self {
            Self::Bgra8 | Self::Rgba8 => 4,
            Self::Rgba16Float => 8,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColorSpace {
    Srgb,
    DisplayP3,
    ScRgbLinear,
    Hdr10Pq,
}

#[derive(Clone, Debug)]
pub struct CapturedImage {
    pub width: u32,
    pub height: u32,
    pub stride: usize,
    pub format: PixelFormat,
    pub color_space: ColorSpace,
    pub icc_profile: Option<Vec<u8>>,
    pub sdr_white_level_nits: Option<f32>,
    pub pixels: Vec<u8>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PngEncodeMode {
    #[default]
    Fast,
    Balanced,
}

impl CapturedImage {
    fn row_bytes(&self) -> Result<usize> {
        if self.width == 0 || self.height == 0 {
            return Err(Error::InvalidImage("empty dimensions"));
        }
        let row_bytes = (self.width as usize)
            .checked_mul(self.format.bytes_per_pixel())
            .ok_or(Error::InvalidImage("row size overflow"))?;
        if self.stride < row_bytes {
            return Err(Error::InvalidImage("stride is smaller than the pixel row"));
        }
        let required = self
            .stride
            .checked_mul(self.height as usize - 1)
            .and_then(|offset| offset.checked_add(row_bytes))
            .ok_or(Error::InvalidImage("buffer size overflow"))?;
        if self.pixels.len() < required {
            return Err(Error::InvalidImage("pixel buffer is truncated"));
        }
        Ok(row_bytes)
    }

    fn rows(&self, row_bytes: usize) -> impl DoubleEndedIterator<Item = &[u8]> + '_ {
        (0..self.height as usize).map(move |y| {
            let start = y * self.stride;
            &self.pixels[start..start + row_bytes]
        })
    }

    pub fn crop(&self, rect: Rect) -> Result<Self> {
        self.row_bytes()?;
        if rect.is_empty()
            || rect.x < 0
            || rect.y < 0
            || rect.right() > i64::from(self.width)
            || rect.bottom() > i64::from(self.height)
        {
            return Err(Error::CropOutOfBounds);
        }

        let bytes_per_pixel = self.format.bytes_per_pixel();
        let x = rect.x as usize * bytes_per_pixel;
        let stride = rect.width as usize * bytes_per_pixel;
        let mut pixels = Vec::with_capacity(stride * rect.height as usize);
        for y in rect.y as usize..rect.bottom() as usize {
            let start = y * self.stride + x;
            pixels.extend_from_slice(&self.pixels[start..start + stride]);
        }
        Ok(Self {
            width: rect.width,
            height: rect.height,
            stride,
            format: self.format,
            color_space: self.color_space,
            icc_profile: self.icc_profile.clone(),
            sdr_white_level_nits: self.sdr_white_level_nits,
            pixels,
        })
    }

    /// Packs 8-bit images and converts linear scRGB FP16 to opaque SDR sRGB.
    pub fn to_rgba8_sdr(&self) -> Result<Self> {
        let row_bytes = self.row_bytes()?;
        let stride = self.width as usize * 4;
        let mut pixels = Vec::with_capacity(stride * self.height as usize);
        let mut color_space = self.color_space;
        match self.format {
            PixelFormat::Rgba8 => {
                for row in self.rows(row_bytes) {
                    pixels.extend_from_slice(row);
                }
            }
            PixelFormat::Bgra8 => {
                for row in self.rows(row_bytes) {
                    for pixel in row.chunks_exact(4) {
                        pixels.extend_from_slice(&[pixel[2], pixel[1], pixel[0], 255]);
                    }
                }
            }
            PixelFormat::Rgba16Float => {
                if self.color_space != ColorSpace::ScRgbLinear {
                    return Err(Error::InvalidImage("FP16 SDR conversion requires linear scRGB"));
                }
                color_space = ColorSpace::Srgb;
                let white = self
                    .sdr_white_level_nits
                    .filter(|level| level.is_finite() && *level > 0.0)
                    .unwrap_or(80.0);
                let exposure = 80.0 / white;
                for row in self.rows(row_bytes) {
                    for pixel in row.chunks_exact(8) {
                        let channel = |i: usize| {
                            let value = decode_f16(u16::from_le_bytes([pixel[i], pixel[i + 1]]));
                            if value > 0.0 {
                                (value * exposure).min(65_504.0)
                            } else {
                                0.0
                            }
                        };
                        let rgb = [channel(0), channel(2), channel(4)];
                        let peak = rgb[0].max(rgb[1]).max(rgb[2]);
                        let scale = highlight_scale(peak);
                        pixels.extend_from_slice(&[
                            linear_to_srgb8(rgb[0] * scale),
                            linear_to_srgb8(rgb[1] * scale),
                            linear_to_srgb8(rgb[2] * scale),
                            255,
                        ]);
                    }
                }
            }
        }
        Ok(Self {
            width: self.width,
            height: self.height,
            stride,
            format: PixelFormat::Rgba8,
            color_space,
            icc_profile: self.icc_profile.clone(),
            sdr_white_level_nits: self.sdr_white_level_nits,
            pixels,
        })
    }

    pub fn encode_png(&self, mode: PngEncodeMode) -> Result<Vec<u8>> {
        let rgba = self.rgba_for_export()?;
        let mut bytes = Vec::new();
        let mut info = png::Info::with_size(rgba.width, rgba.height);
        info.color_type = png::ColorType::Rgba;
        info.bit_depth = png::BitDepth::Eight;
        info.icc_profile = rgba.icc_profile.as_deref().map(Cow::Borrowed);
        if info.icc_profile.is_none() && rgba.color_space == ColorSpace::Srgb {
            info.srgb = Some(png::SrgbRenderingIntent::Perceptual);
        }
        let mut encoder = png::Encoder::with_info(&mut bytes, info)?;
        encoder.set_compression(match mode {
            PngEncodeMode::Fast => png::Compression::Fast,
            PngEncodeMode::Balanced => png::Compression::Balanced,
        });
        let mut writer = encoder.write_header()?;
        let pixel_len = rgba.stride * rgba.height as usize;
        writer.write_image_data(&rgba.pixels[..pixel_len])?;
        writer.finish()?;
        Ok(bytes)
    }

    /// Encodes a standard 40-byte `BITMAPINFOHEADER` (`CF_DIB`, `BI_RGB`) without
    /// a `BITMAPFILEHEADER`. Maximally compatible across Windows apps without
    /// relying on `user32` `CF_DIBV5 -> CF_DIB` synthesis.
    pub fn encode_dib(&self) -> Result<Vec<u8>> {
        const HEADER_SIZE: u32 = 40;
        const BI_RGB: u32 = 0;

        let rgba = self.rgba_for_export()?;
        let width = i32::try_from(rgba.width).map_err(|_| Error::InvalidImage("DIB width"))?;
        let height = i32::try_from(rgba.height).map_err(|_| Error::InvalidImage("DIB height"))?;
        let pixel_size = u32::try_from(rgba.stride * rgba.height as usize)
            .map_err(|_| Error::InvalidImage("DIB pixel size"))?;
        let total_size = HEADER_SIZE
            .checked_add(pixel_size)
            .ok_or(Error::InvalidImage("DIB size overflow"))?;
        let mut dib = Vec::with_capacity(total_size as usize);
        dib.extend_from_slice(&HEADER_SIZE.to_le_bytes());
        dib.extend_from_slice(&width.to_le_bytes());
        dib.extend_from_slice(&height.to_le_bytes());
        dib.extend_from_slice(&1u16.to_le_bytes());
        dib.extend_from_slice(&32u16.to_le_bytes());
        for field in [BI_RGB, pixel_size, 0, 0, 0, 0] {
            dib.extend_from_slice(&field.to_le_bytes());
        }
        for row in rgba.rows(rgba.stride).rev() {
            for pixel in row.chunks_exact(4) {
                dib.extend_from_slice(&[pixel[2], pixel[1], pixel[0], 255]);
            }
        }
        Ok(dib)
    }

    /// Encodes a packed `BITMAPV5HEADER` (`CF_DIBV5`, `BI_RGB`, `LCS_SRGB`) without
    /// a `BITMAPFILEHEADER`. Uses `BI_RGB` and omits embedded ICC payloads here
    /// (ICC is preserved losslessly in the companion `PNG` clipboard format) to
    /// avoid third-party `BI_BITFIELDS` / `PROFILE_EMBEDDED` pixel-offset bugs.
    pub fn encode_dib_v5(&self) -> Result<Vec<u8>> {
        const HEADER_SIZE: u32 = 124;
        const BI_RGB: u32 = 0;
        const LCS_SRGB: u32 = 0x7352_4742;
        const LCS_GM_IMAGES: u32 = 4;

        let rgba = self.rgba_for_export()?;
        let width = i32::try_from(rgba.width).map_err(|_| Error::InvalidImage("DIB width"))?;
        let height = i32::try_from(rgba.height).map_err(|_| Error::InvalidImage("DIB height"))?;
        let pixel_size = u32::try_from(rgba.stride * rgba.height as usize)
            .map_err(|_| Error::InvalidImage("DIB pixel size"))?;
        let total_size = HEADER_SIZE
            .checked_add(pixel_size)
            .ok_or(Error::InvalidImage("DIB size overflow"))?;
        let mut dib = Vec::with_capacity(total_size as usize);
        dib.extend_from_slice(&HEADER_SIZE.to_le_bytes());
        dib.extend_from_slice(&width.to_le_bytes());
        dib.extend_from_slice(&height.to_le_bytes());
        dib.extend_from_slice(&1u16.to_le_bytes());
        dib.extend_from_slice(&32u16.to_le_bytes());
        for field in [
            BI_RGB,
            pixel_size,
            0, 0, 0, 0, // Resolution and palette counts.
            0x00FF_0000, 0x0000_FF00, 0x0000_00FF, 0xFF00_0000,
            LCS_SRGB,
        ] {
            dib.extend_from_slice(&field.to_le_bytes());
        }
        dib.resize(108, 0); // Color endpoints and gamma are unused for LCS_SRGB.
        for field in [LCS_GM_IMAGES, 0, 0, 0] {
            dib.extend_from_slice(&field.to_le_bytes());
        }
        for row in rgba.rows(rgba.stride).rev() {
            for pixel in row.chunks_exact(4) {
                dib.extend_from_slice(&[pixel[2], pixel[1], pixel[0], 255]);
            }
        }
        Ok(dib)
    }

    fn rgba_for_export(&self) -> Result<Cow<'_, Self>> {
        let row_bytes = self.row_bytes()?;
        if self.format == PixelFormat::Rgba8 && self.stride == row_bytes {
            Ok(Cow::Borrowed(self))
        } else {
            self.to_rgba8_sdr().map(Cow::Owned)
        }
    }
}

/// Half floats extend exactly into f32, including signed zero and NaN payloads.
#[inline]
fn decode_f16(bits: u16) -> f32 {
    let sign = (u32::from(bits) & 0x8000) << 16;
    let exponent = u32::from((bits >> 10) & 0x1f);
    let mantissa = u32::from(bits & 0x03ff);
    let magnitude = match exponent {
        0 if mantissa != 0 => {
            let shift = mantissa.leading_zeros() - 21;
            ((113 - shift) << 23) | ((mantissa << (13 + shift)) & 0x007f_ffff)
        }
        0 => 0,
        31 => 0x7f80_0000 | (mantissa << 13),
        _ => ((exponent + 112) << 23) | (mantissa << 13),
    };
    f32::from_bits(sign | magnitude)
}

#[inline]
fn highlight_scale(peak: f32) -> f32 {
    const KNEE: f32 = 0.90;
    const HEADROOM: f32 = 1.0 - KNEE;
    if peak <= KNEE {
        return 1.0;
    }
    // Reinhard shoulder, with unit slope at the knee and an asymptote at 1.
    let excess = peak - KNEE;
    (KNEE + HEADROOM * excess / (HEADROOM + excess)) / peak
}

#[inline]
fn linear_to_srgb8(value: f32) -> u8 {
    let encoded = if value <= 0.003_130_8 {
        12.92 * value
    } else {
        1.055 * value.powf(1.0 / 2.4) - 0.055
    };
    (encoded * 255.0).round() as u8
}

#[cfg(test)]
mod tests;
