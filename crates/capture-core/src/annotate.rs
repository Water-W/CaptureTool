use crate::{CapturedImage, Error, PixelFormat, Rect, Result};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Color {
    pub const RED: Self = Self::rgb(0xFF, 0x3B, 0x30);
    pub const ORANGE: Self = Self::rgb(0xFF, 0x95, 0x00);
    pub const YELLOW: Self = Self::rgb(0xFF, 0xCC, 0x00);
    pub const GREEN: Self = Self::rgb(0x34, 0xC7, 0x59);
    pub const CYAN: Self = Self::rgb(0x00, 0xB8, 0xFF);
    pub const WHITE: Self = Self::rgb(0xFF, 0xFF, 0xFF);
    pub const BLACK: Self = Self::rgb(0x18, 0x18, 0x1B);

    pub const PALETTE: [Self; 7] = [
        Self::RED,
        Self::ORANGE,
        Self::YELLOW,
        Self::GREEN,
        Self::CYAN,
        Self::WHITE,
        Self::BLACK,
    ];

    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }

    pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Annotation {
    Rect {
        rect: Rect,
        color: Color,
        stroke: u32,
    },
    Ellipse {
        rect: Rect,
        color: Color,
        stroke: u32,
    },
    Arrow {
        start: (i32, i32),
        end: (i32, i32),
        color: Color,
        stroke: u32,
    },
    Brush {
        points: Vec<(i32, i32)>,
        color: Color,
        stroke: u32,
    },
    Highlighter {
        points: Vec<(i32, i32)>,
        color: Color,
        stroke: u32,
    },
    Step {
        center: (i32, i32),
        number: u32,
        color: Color,
        radius: u32,
    },
    Mosaic {
        rect: Rect,
        block_size: u32,
    },
    Text {
        origin: (i32, i32),
        text: String,
        color: Color,
        font_size: u32,
    },
}

/// Applies all non-text annotations in order onto an RGBA8 image whose top-left
/// corner corresponds to `region.x, region.y` in virtual desktop coordinates.
///
/// Text annotations are skipped here when a platform text rasterizer (e.g.
/// DirectWrite on Windows) handles them, or callers can iterate annotations
/// individually via [`apply_annotation`].
pub fn apply_annotations(
    image: &mut CapturedImage,
    region: Rect,
    annotations: &[Annotation],
) -> Result<()> {
    for annotation in annotations {
        apply_annotation(image, region, annotation)?;
    }
    Ok(())
}

/// Applies a single annotation onto an RGBA8 image. Returns `Ok(false)` for
/// [`Annotation::Text`] so platform backends can render native typography in
/// exact Z-order.
pub fn apply_annotation(
    image: &mut CapturedImage,
    region: Rect,
    annotation: &Annotation,
) -> Result<bool> {
    if image.format != PixelFormat::Rgba8 {
        return Err(Error::InvalidImage("annotations require Rgba8 format"));
    }
    if image.width == 0 || image.height == 0 {
        return Err(Error::InvalidImage("empty dimensions"));
    }
    let row_bytes = (image.width as usize)
        .checked_mul(4)
        .ok_or(Error::InvalidImage("row size overflow"))?;
    if image.stride < row_bytes
        || image
            .stride
            .checked_mul(image.height as usize - 1)
            .and_then(|o| o.checked_add(row_bytes))
            .is_none_or(|req| image.pixels.len() < req)
    {
        return Err(Error::InvalidImage("pixel buffer is truncated"));
    }

    match annotation {
        Annotation::Rect { rect, color, stroke } => {
            draw_rect(image, region, *rect, *color, (*stroke).max(1));
            Ok(true)
        }
        Annotation::Ellipse { rect, color, stroke } => {
            draw_ellipse(image, region, *rect, *color, (*stroke).max(1));
            Ok(true)
        }
        Annotation::Arrow { start, end, color, stroke } => {
            draw_arrow(image, region, *start, *end, *color, (*stroke).max(1));
            Ok(true)
        }
        Annotation::Brush { points, color, stroke } => {
            draw_brush(image, region, points, *color, (*stroke).max(1));
            Ok(true)
        }
        Annotation::Highlighter { points, color, stroke } => {
            draw_highlighter(image, region, points, *color, (*stroke).max(4));
            Ok(true)
        }
        Annotation::Mosaic { rect, block_size } => {
            draw_mosaic(image, region, *rect, (*block_size).max(2));
            Ok(true)
        }
        Annotation::Text { .. } | Annotation::Step { .. } => Ok(false),
    }
}

fn to_local(point: (i32, i32), region: Rect) -> (f32, f32) {
    (
        (i64::from(point.0) - i64::from(region.x)) as f32,
        (i64::from(point.1) - i64::from(region.y)) as f32,
    )
}

#[inline]
fn blend_pixel(image: &mut CapturedImage, x: i32, y: i32, color: Color, coverage: f32) {
    if x < 0 || y < 0 || x as u32 >= image.width || y as u32 >= image.height {
        return;
    }
    let alpha = (f32::from(color.a) / 255.0) * coverage.clamp(0.0, 1.0);
    if alpha <= 0.0 {
        return;
    }
    let offset = y as usize * image.stride + x as usize * 4;
    let dst = &mut image.pixels[offset..offset + 4];
    if alpha >= 0.999 {
        dst[0] = color.r;
        dst[1] = color.g;
        dst[2] = color.b;
        dst[3] = 255;
        return;
    }
    let inv = 1.0 - alpha;
    dst[0] = (f32::from(color.r) * alpha + f32::from(dst[0]) * inv).round() as u8;
    dst[1] = (f32::from(color.g) * alpha + f32::from(dst[1]) * inv).round() as u8;
    dst[2] = (f32::from(color.b) * alpha + f32::from(dst[2]) * inv).round() as u8;
    dst[3] = (255.0 * alpha + f32::from(dst[3]) * inv).round().min(255.0) as u8;
}

fn fill_rect_local(image: &mut CapturedImage, x0: i64, y0: i64, x1: i64, y1: i64, color: Color) {
    let min_x = x0.max(0).min(i64::from(image.width)) as i32;
    let min_y = y0.max(0).min(i64::from(image.height)) as i32;
    let max_x = x1.max(0).min(i64::from(image.width)) as i32;
    let max_y = y1.max(0).min(i64::from(image.height)) as i32;
    for y in min_y..max_y {
        for x in min_x..max_x {
            blend_pixel(image, x, y, color, 1.0);
        }
    }
}

fn draw_rect(image: &mut CapturedImage, region: Rect, rect: Rect, color: Color, stroke: u32) {
    if rect.is_empty() {
        return;
    }
    let left = i64::from(rect.x) - i64::from(region.x);
    let top = i64::from(rect.y) - i64::from(region.y);
    let right = left + i64::from(rect.width);
    let bottom = top + i64::from(rect.height);
    let s = i64::from(stroke);
    if s * 2 >= i64::from(rect.width) || s * 2 >= i64::from(rect.height) {
        fill_rect_local(image, left, top, right, bottom, color);
        return;
    }
    fill_rect_local(image, left, top, right, top + s, color);
    fill_rect_local(image, left, bottom - s, right, bottom, color);
    fill_rect_local(image, left, top + s, left + s, bottom - s, color);
    fill_rect_local(image, right - s, top + s, right, bottom - s, color);
}

fn draw_ellipse(image: &mut CapturedImage, region: Rect, rect: Rect, color: Color, stroke: u32) {
    if rect.is_empty() {
        return;
    }
    let rx = rect.width as f32 * 0.5;
    let ry = rect.height as f32 * 0.5;
    if rx < 0.5 || ry < 0.5 {
        return;
    }
    let cx = (i64::from(rect.x) - i64::from(region.x)) as f32 + rx;
    let cy = (i64::from(rect.y) - i64::from(region.y)) as f32 + ry;
    let half_s = stroke as f32 * 0.5;

    let min_x = ((cx - rx - half_s - 1.5).floor() as i32).max(0);
    let min_y = ((cy - ry - half_s - 1.5).floor() as i32).max(0);
    let max_x = ((cx + rx + half_s + 1.5).ceil() as i32).min(image.width as i32 - 1);
    let max_y = ((cy + ry + half_s + 1.5).ceil() as i32).min(image.height as i32 - 1);

    for y in min_y..=max_y {
        let dy = (y as f32 + 0.5) - cy;
        for x in min_x..=max_x {
            let dx = (x as f32 + 0.5) - cx;
            // First-order approximate signed distance to ellipse boundary.
            let nx = dx / rx;
            let ny = dy / ry;
            let norm = (nx * nx + ny * ny).sqrt();
            let grad = ((nx / rx).powi(2) + (ny / ry).powi(2)).sqrt();
            let dist = if grad > 1e-6 {
                (norm - 1.0).abs() / grad
            } else {
                rx.min(ry)
            };
            let coverage = (half_s + 0.5 - dist).clamp(0.0, 1.0);
            if coverage > 0.0 {
                blend_pixel(image, x, y, color, coverage);
            }
        }
    }
}

fn draw_capsule(
    image: &mut CapturedImage,
    a: (f32, f32),
    b: (f32, f32),
    radius: f32,
    color: Color,
) {
    let min_x = ((a.0.min(b.0) - radius - 1.0).floor() as i32).max(0);
    let min_y = ((a.1.min(b.1) - radius - 1.0).floor() as i32).max(0);
    let max_x = ((a.0.max(b.0) + radius + 1.0).ceil() as i32).min(image.width as i32 - 1);
    let max_y = ((a.1.max(b.1) + radius + 1.0).ceil() as i32).min(image.height as i32 - 1);

    let dx = b.0 - a.0;
    let dy = b.1 - a.1;
    let len_sq = dx * dx + dy * dy;

    for y in min_y..=max_y {
        let py = y as f32 + 0.5;
        for x in min_x..=max_x {
            let px = x as f32 + 0.5;
            let t = if len_sq > 1e-6 {
                (((px - a.0) * dx + (py - a.1) * dy) / len_sq).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let cx = a.0 + t * dx;
            let cy = a.1 + t * dy;
            let dist = ((px - cx) * (px - cx) + (py - cy) * (py - cy)).sqrt();
            let coverage = (radius + 0.5 - dist).clamp(0.0, 1.0);
            if coverage > 0.0 {
                blend_pixel(image, x, y, color, coverage);
            }
        }
    }
}

fn fill_triangle(
    image: &mut CapturedImage,
    p0: (f32, f32),
    p1: (f32, f32),
    p2: (f32, f32),
    color: Color,
) {
    let min_x = (p0.0.min(p1.0).min(p2.0).floor() as i32 - 1).max(0);
    let min_y = (p0.1.min(p1.1).min(p2.1).floor() as i32 - 1).max(0);
    let max_x = (p0.0.max(p1.0).max(p2.0).ceil() as i32 + 1).min(image.width as i32 - 1);
    let max_y = (p0.1.max(p1.1).max(p2.1).ceil() as i32 + 1).min(image.height as i32 - 1);

    let edge = |a: (f32, f32), b: (f32, f32), p: (f32, f32)| -> f32 {
        (p.0 - a.0) * (b.1 - a.1) - (p.1 - a.1) * (b.0 - a.0)
    };
    let area = edge(p0, p1, p2);
    if area.abs() < 1e-4 {
        return;
    }
    let sign = area.signum();
    let e01_len = ((p1.0 - p0.0).hypot(p1.1 - p0.1)).max(1e-4);
    let e12_len = ((p2.0 - p1.0).hypot(p2.1 - p1.1)).max(1e-4);
    let e20_len = ((p0.0 - p2.0).hypot(p0.1 - p2.1)).max(1e-4);

    for y in min_y..=max_y {
        let py = y as f32 + 0.5;
        for x in min_x..=max_x {
            let px = x as f32 + 0.5;
            let p = (px, py);
            let d0 = edge(p0, p1, p) * sign / e01_len;
            let d1 = edge(p1, p2, p) * sign / e12_len;
            let d2 = edge(p2, p0, p) * sign / e20_len;
            let min_d = d0.min(d1).min(d2);
            let coverage = (min_d + 0.5).clamp(0.0, 1.0);
            if coverage > 0.0 {
                blend_pixel(image, x, y, color, coverage);
            }
        }
    }
}

/// Computes the arrow shaft endpoint and triangular head vertices for shared
/// geometry between CPU export and GPU preview.
pub fn arrow_geometry(
    start: (f32, f32),
    end: (f32, f32),
    stroke: f32,
) -> Option<((f32, f32), [(f32, f32); 3])> {
    let dx = end.0 - start.0;
    let dy = end.1 - start.1;
    let len = dx.hypot(dy);
    if len < 1.0 {
        return None;
    }
    let ux = dx / len;
    let uy = dy / len;
    let head_len = (stroke * 3.8).max(12.0).min(len * 0.65);
    let head_half_width = head_len * 0.42;
    let base = (end.0 - ux * head_len, end.1 - uy * head_len);
    let shaft_end = (end.0 - ux * (head_len * 0.72), end.1 - uy * (head_len * 0.72));
    let left = (base.0 - uy * head_half_width, base.1 + ux * head_half_width);
    let right = (base.0 + uy * head_half_width, base.1 - ux * head_half_width);
    Some((shaft_end, [end, left, right]))
}

fn draw_arrow(
    image: &mut CapturedImage,
    region: Rect,
    start: (i32, i32),
    end: (i32, i32),
    color: Color,
    stroke: u32,
) {
    let a = to_local(start, region);
    let b = to_local(end, region);
    let Some((shaft_end, [tip, left, right])) = arrow_geometry(a, b, stroke as f32) else {
        return;
    };
    draw_capsule(image, a, shaft_end, stroke as f32 * 0.5, color);
    fill_triangle(image, tip, left, right, color);
}

fn draw_brush(
    image: &mut CapturedImage,
    region: Rect,
    points: &[(i32, i32)],
    color: Color,
    stroke: u32,
) {
    if points.is_empty() {
        return;
    }
    let radius = stroke as f32 * 0.5;
    if points.len() == 1 {
        let p = to_local(points[0], region);
        draw_capsule(image, p, p, radius, color);
        return;
    }
    for pair in points.windows(2) {
        let a = to_local(pair[0], region);
        let b = to_local(pair[1], region);
        draw_capsule(image, a, b, radius, color);
    }
}

/// Renders a uniform semi-transparent highlighter stroke without dark joint blobs
/// by taking the max capsule coverage across all segments before blending once.
fn draw_highlighter(
    image: &mut CapturedImage,
    region: Rect,
    points: &[(i32, i32)],
    color: Color,
    stroke: u32,
) {
    if points.is_empty() {
        return;
    }
    let local_pts: Vec<(f32, f32)> = points.iter().map(|&p| to_local(p, region)).collect();
    let radius = stroke as f32 * 0.5;
    let (mut min_xf, mut max_xf) = (local_pts[0].0, local_pts[0].0);
    let (mut min_yf, mut max_yf) = (local_pts[0].1, local_pts[0].1);
    for &(x, y) in &local_pts[1..] {
        min_xf = min_xf.min(x);
        max_xf = max_xf.max(x);
        min_yf = min_yf.min(y);
        max_yf = max_yf.max(y);
    }
    let min_x = ((min_xf - radius - 1.0).floor() as i32).max(0);
    let min_y = ((min_yf - radius - 1.0).floor() as i32).max(0);
    let max_x = ((max_xf + radius + 1.0).ceil() as i32).min(image.width as i32 - 1);
    let max_y = ((max_yf + radius + 1.0).ceil() as i32).min(image.height as i32 - 1);
    if min_x > max_x || min_y > max_y {
        return;
    }

    let translucent = Color::rgba(color.r, color.g, color.b, 96);
    for y in min_y..=max_y {
        let py = y as f32 + 0.5;
        for x in min_x..=max_x {
            let px = x as f32 + 0.5;
            let mut min_dist = f32::MAX;
            if local_pts.len() == 1 {
                let (ax, ay) = local_pts[0];
                min_dist = (px - ax).hypot(py - ay);
            } else {
                for pair in local_pts.windows(2) {
                    let (ax, ay) = pair[0];
                    let (bx, by) = pair[1];
                    let dx = bx - ax;
                    let dy = by - ay;
                    let len_sq = dx * dx + dy * dy;
                    let t = if len_sq > 1e-6 {
                        (((px - ax) * dx + (py - ay) * dy) / len_sq).clamp(0.0, 1.0)
                    } else {
                        0.0
                    };
                    let d = (px - (ax + t * dx)).hypot(py - (ay + t * dy));
                    if d < min_dist {
                        min_dist = d;
                    }
                }
            }
            let coverage = (radius + 0.5 - min_dist).clamp(0.0, 1.0);
            if coverage > 0.0 {
                blend_pixel(image, x, y, translucent, coverage);
            }
        }
    }
}

fn draw_mosaic(image: &mut CapturedImage, region: Rect, rect: Rect, block_size: u32) {
    let Some(clip) = rect.intersect(region) else {
        return;
    };
    let x0 = (i64::from(clip.x) - i64::from(region.x)) as u32;
    let y0 = (i64::from(clip.y) - i64::from(region.y)) as u32;
    let x1 = (x0 + clip.width).min(image.width);
    let y1 = (y0 + clip.height).min(image.height);
    let block = block_size.max(2);

    let mut by = y0;
    while by < y1 {
        let bh = (by + block).min(y1);
        let mut bx = x0;
        while bx < x1 {
            let bw = (bx + block).min(x1);
            let mut sum = [0u64; 4];
            let mut count = 0u64;
            for y in by..bh {
                let row = y as usize * image.stride;
                for x in bx..bw {
                    let off = row + x as usize * 4;
                    for (c, s) in sum.iter_mut().enumerate() {
                        *s += u64::from(image.pixels[off + c]);
                    }
                    count += 1;
                }
            }
            if count > 0 {
                let avg = [
                    (sum[0] / count) as u8,
                    (sum[1] / count) as u8,
                    (sum[2] / count) as u8,
                    (sum[3] / count) as u8,
                ];
                for y in by..bh {
                    let row = y as usize * image.stride;
                    for x in bx..bw {
                        let off = row + x as usize * 4;
                        image.pixels[off..off + 4].copy_from_slice(&avg);
                    }
                }
            }
            bx = bw;
        }
        by = bh;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ColorSpace;

    fn blank_image(width: u32, height: u32) -> CapturedImage {
        let stride = width as usize * 4;
        CapturedImage {
            width,
            height,
            stride,
            format: PixelFormat::Rgba8,
            color_space: ColorSpace::Srgb,
            icc_profile: None,
            sdr_white_level_nits: None,
            pixels: vec![0, 0, 0, 255].repeat((width * height) as usize),
        }
    }

    fn pixel(img: &CapturedImage, x: u32, y: u32) -> [u8; 4] {
        let off = y as usize * img.stride + x as usize * 4;
        img.pixels[off..off + 4].try_into().unwrap()
    }

    #[test]
    fn rect_outline_draws_border_and_keeps_interior_unchanged() {
        let region = Rect { x: 100, y: 50, width: 20, height: 20 };
        let mut img = blank_image(20, 20);
        let ann = Annotation::Rect {
            rect: Rect { x: 102, y: 52, width: 10, height: 10 },
            color: Color::RED,
            stroke: 2,
        };
        assert_eq!(apply_annotation(&mut img, region, &ann).unwrap(), true);
        assert_eq!(pixel(&img, 2, 2), [0xFF, 0x3B, 0x30, 255]);
        assert_eq!(pixel(&img, 11, 11), [0xFF, 0x3B, 0x30, 255]);
        assert_eq!(pixel(&img, 6, 6), [0, 0, 0, 255]);
        assert_eq!(pixel(&img, 1, 1), [0, 0, 0, 255]);
    }

    #[test]
    fn arrow_and_brush_draw_pixels_in_local_space() {
        let region = Rect { x: -20, y: -10, width: 40, height: 40 };
        let mut img = blank_image(40, 40);
        let arrow = Annotation::Arrow {
            start: (-15, 0),
            end: (10, 0),
            color: Color::CYAN,
            stroke: 4,
        };
        let brush = Annotation::Brush {
            points: vec![(-10, 10), (0, 10), (0, 20)],
            color: Color::GREEN,
            stroke: 3,
        };
        apply_annotations(&mut img, region, &[arrow, brush]).unwrap();
        // Midpoint of arrow shaft (-5, 0) -> local (15, 10)
        assert_eq!(pixel(&img, 15, 10), [0x00, 0xB8, 0xFF, 255]);
        // Brush corner (0, 10) -> local (20, 20)
        assert_eq!(pixel(&img, 20, 20), [0x34, 0xC7, 0x59, 255]);
    }

    #[test]
    fn mosaic_averages_pixels_per_block() {
        let region = Rect { x: 0, y: 0, width: 4, height: 4 };
        let mut img = blank_image(4, 4);
        // Top-left 2x2: two white pixels, two black pixels -> average ~127
        img.pixels[0..4].copy_from_slice(&[200, 100, 50, 255]);
        img.pixels[4..8].copy_from_slice(&[100, 200, 150, 255]);
        img.pixels[16..20].copy_from_slice(&[200, 100, 50, 255]);
        img.pixels[20..24].copy_from_slice(&[100, 200, 150, 255]);
        let mosaic = Annotation::Mosaic {
            rect: Rect { x: 0, y: 0, width: 2, height: 2 },
            block_size: 2,
        };
        apply_annotation(&mut img, region, &mosaic).unwrap();
        assert_eq!(pixel(&img, 0, 0), [150, 150, 100, 255]);
        assert_eq!(pixel(&img, 1, 1), [150, 150, 100, 255]);
        // Outside mosaic stays untouched
        assert_eq!(pixel(&img, 3, 3), [0, 0, 0, 255]);
    }

    #[test]
    fn text_annotation_returns_false_for_platform_rendering() {
        let region = Rect { x: 0, y: 0, width: 10, height: 10 };
        let mut img = blank_image(10, 10);
        let text = Annotation::Text {
            origin: (2, 2),
            text: "Hi".to_owned(),
            color: Color::WHITE,
            font_size: 16,
        };
        assert_eq!(apply_annotation(&mut img, region, &text).unwrap(), false);
    }

    #[test]
    fn ellipse_and_highlighter_blend_cleanly_without_joint_artifacts() {
        let region = Rect { x: 0, y: 0, width: 40, height: 40 };
        let mut img = blank_image(40, 40);
        // Fill white background to verify semi-transparent highlighter keeps background legible.
        img.pixels.fill(255);
        let hi = Annotation::Highlighter {
            points: vec![(5, 20), (20, 20), (35, 20)],
            color: Color::YELLOW,
            stroke: 12,
        };
        apply_annotation(&mut img, region, &hi).unwrap();
        // Joint at (20, 20) and non-joint at (12, 20) must have identical blended color!
        assert_eq!(pixel(&img, 12, 20), pixel(&img, 20, 20));
        assert!(pixel(&img, 20, 20)[2] < 200); // tinted yellow, not pure white

        let ellipse = Annotation::Ellipse {
            rect: Rect { x: 4, y: 4, width: 32, height: 32 },
            color: Color::RED,
            stroke: 2,
        };
        assert_eq!(apply_annotation(&mut img, region, &ellipse).unwrap(), true);
        // Top of ellipse ring at (20, 4)
        assert_eq!(pixel(&img, 20, 4)[0], 255);
    }
}
