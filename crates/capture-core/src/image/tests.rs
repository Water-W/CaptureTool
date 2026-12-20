use std::io::Cursor;

use super::*;

fn image(format: PixelFormat) -> CapturedImage {
    CapturedImage {
        width: 2,
        height: 2,
        stride: 10,
        format,
        color_space: ColorSpace::Srgb,
        icc_profile: Some(vec![1, 2, 3, 4]),
        sdr_white_level_nits: Some(160.0),
        pixels: vec![1, 2, 3, 0, 4, 5, 6, 1, 99, 99, 7, 8, 9, 2, 10, 11, 12, 3],
    }
}

#[test]
fn crop_packs_pixels_and_preserves_metadata() {
    let source = image(PixelFormat::Bgra8);
    let result = source.crop(Rect::from_points((1, 0), (2, 2))).unwrap();
    assert_eq!((result.width, result.height, result.stride), (1, 2, 4));
    assert_eq!(result.pixels, [4, 5, 6, 1, 10, 11, 12, 3]);
    assert_eq!(result.format, source.format);
    assert_eq!(result.color_space, source.color_space);
    assert_eq!(result.icc_profile, source.icc_profile);
    assert_eq!(result.sdr_white_level_nits, source.sdr_white_level_nits);
    assert!(matches!(
        source.crop(Rect::from_points((-1, 0), (1, 1))),
        Err(Error::CropOutOfBounds)
    ));
}

#[test]
fn bgra_swizzle_discards_padding_and_forces_opaque_alpha() {
    let result = image(PixelFormat::Bgra8).to_rgba8_sdr().unwrap();
    assert_eq!(result.format, PixelFormat::Rgba8);
    assert_eq!(result.stride, 8);
    assert_eq!(result.pixels, [3, 2, 1, 255, 6, 5, 4, 255, 9, 8, 7, 255, 12, 11, 10, 255]);
}

#[test]
fn truncated_source_is_rejected() {
    let mut source = image(PixelFormat::Rgba8);
    source.pixels.pop();
    assert!(matches!(source.to_rgba8_sdr(), Err(Error::InvalidImage(_))));
    assert!(matches!(source.encode_png(PngEncodeMode::Fast), Err(Error::InvalidImage(_))));
}

#[test]
fn half_decoder_handles_subnormals_and_special_values() {
    assert_eq!(decode_f16(0x0001), 2.0f32.powi(-24));
    assert_eq!(decode_f16(0x03ff), 1023.0 * 2.0f32.powi(-24));
    assert_eq!(decode_f16(0x0400), 2.0f32.powi(-14));
    assert_eq!(decode_f16(0x8000).to_bits(), (-0.0f32).to_bits());
    assert_eq!(decode_f16(0x7bff), 65_504.0);
    assert_eq!(decode_f16(0xfc00), f32::NEG_INFINITY);
    assert!(decode_f16(0x7e00).is_nan());
}

#[test]
fn hdr_tone_mapping_preserves_black_sdr_and_highlight_order() {
    let image = CapturedImage {
        width: 5,
        height: 1,
        stride: 40,
        format: PixelFormat::Rgba16Float,
        color_space: ColorSpace::ScRgbLinear,
        icc_profile: None,
        sdr_white_level_nits: None,
        pixels: [0u16, 0x3800, 0x3c00, 0x4400, 0x7e00]
            .into_iter()
            .flat_map(|v| [v, v, v, 0].into_iter().flat_map(u16::to_le_bytes))
            .collect(),
    };
    let rgba = image.to_rgba8_sdr().unwrap();
    assert_eq!(rgba.color_space, ColorSpace::Srgb);
    assert_eq!(&rgba.pixels[..8], &[0, 0, 0, 255, 188, 188, 188, 255]);
    let white = rgba.pixels[8];
    let hdr = rgba.pixels[12];
    assert!((248..=254).contains(&white));
    assert!(hdr > white);
    assert_eq!(&rgba.pixels[16..], &[0, 0, 0, 255]);

    let mut brighter_desktop = image;
    brighter_desktop.sdr_white_level_nits = Some(160.0);
    let rgba = brighter_desktop.to_rgba8_sdr().unwrap();
    assert_eq!(rgba.pixels[8], 188);
    assert!(rgba.pixels[12] >= white);
}

#[test]
fn png_round_trips_padded_rgba_and_embeds_icc() {
    let mut source = image(PixelFormat::Rgba8);
    // The PNG codec round-trips the opaque payload without interpreting ICC tags.
    let mut profile = vec![0; 132];
    profile[..4].copy_from_slice(&132u32.to_be_bytes());
    profile[16..20].copy_from_slice(b"RGB ");
    profile[36..40].copy_from_slice(b"acsp");
    source.icc_profile = Some(profile.clone());
    for mode in [PngEncodeMode::Fast, PngEncodeMode::Balanced] {
        let png = source.encode_png(mode).unwrap();
        let mut reader = png::Decoder::new(Cursor::new(png)).read_info().unwrap();
        assert_eq!(reader.info().icc_profile.as_deref(), Some(profile.as_slice()));
        assert!(reader.info().srgb.is_none());
        let mut pixels = vec![0; reader.output_buffer_size().unwrap()];
        let frame = reader.next_frame(&mut pixels).unwrap();
        assert_eq!((frame.width, frame.height), (2, 2));
        assert_eq!(&pixels[..frame.buffer_size()], &[1, 2, 3, 0, 4, 5, 6, 1, 7, 8, 9, 2, 10, 11, 12, 3]);
    }
    source.icc_profile = None;
    let png = source.encode_png(PngEncodeMode::default()).unwrap();
    let reader = png::Decoder::new(Cursor::new(png)).read_info().unwrap();
    assert_eq!(reader.info().srgb, Some(png::SrgbRenderingIntent::Perceptual));
}

#[test]
fn dib_and_dib_v5_use_bi_rgb_bottom_up_bgra_without_offset_hazards() {
    let dib = image(PixelFormat::Rgba8).encode_dib().unwrap();
    let field = |buf: &[u8], offset: usize| {
        u32::from_le_bytes(buf[offset..offset + 4].try_into().unwrap())
    };
    assert_eq!(field(&dib, 0), 40);
    assert_eq!(field(&dib, 4), 2);
    assert_eq!(field(&dib, 8), 2);
    assert_eq!(field(&dib, 16), 0); // BI_RGB
    assert_eq!(field(&dib, 20), 16);
    assert_eq!(&dib[40..], &[9, 8, 7, 255, 12, 11, 10, 255, 3, 2, 1, 255, 6, 5, 4, 255]);

    let dib5 = image(PixelFormat::Rgba8).encode_dib_v5().unwrap();
    assert_eq!(field(&dib5, 0), 124);
    assert_eq!(field(&dib5, 4), 2);
    assert_eq!(field(&dib5, 8), 2);
    assert_eq!(field(&dib5, 16), 0); // BI_RGB
    assert_eq!(field(&dib5, 20), 16);
    assert_eq!(field(&dib5, 56), 0x7352_4742); // LCS_SRGB
    assert_eq!(field(&dib5, 112), 0);
    assert_eq!(field(&dib5, 116), 0);
    assert_eq!(&dib5[124..], &[9, 8, 7, 255, 12, 11, 10, 255, 3, 2, 1, 255, 6, 5, 4, 255]);
}
