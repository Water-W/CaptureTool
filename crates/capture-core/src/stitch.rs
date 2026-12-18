use crate::{CapturedImage, ColorSpace, Error, PixelFormat, Result};

const MAX_STITCHED_HEIGHT: usize = 32_000;

/// Result of feeding a newly captured viewport frame into [`ScrollStitcher`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StitchStep {
    /// New vertical content was matched and appended (`added_rows` pixels tall).
    Appended {
        added_rows: u32,
        total_height: u32,
    },
    /// Frame is virtually identical to the previous frame (e.g., reached page bottom).
    NoChange,
    /// Could not confidently match overlap (e.g., scrolled too far in one jump).
    NoOverlap,
    /// Reached maximum stitched height limit.
    HeightLimitReached,
}

/// Incrementally stitches vertically scrolled viewport frames into a single
/// seamless RGBA8 long screenshot, automatically handling sticky top/bottom
/// toolbars and moving scrollbars along the right edge.
pub struct ScrollStitcher {
    width: usize,
    frame_height: usize,
    stride: usize,
    icc_profile: Option<Vec<u8>>,
    /// Accumulated rows above the current sticky footer (sticky header included once at top).
    body_pixels: Vec<u8>,
    /// Current trailing sticky footer rows (kept separate so they stay pinned to the bottom).
    footer_pixels: Vec<u8>,
    /// Most recent viewport frame (RGBA8, tightly packed `width * 4` stride).
    last_frame: Vec<u8>,
    frames: u32,
}

impl ScrollStitcher {
    pub fn new(first_frame: &CapturedImage) -> Result<Self> {
        let rgba = first_frame.to_rgba8_sdr()?;
        if rgba.width == 0 || rgba.height == 0 {
            return Err(Error::InvalidImage("initial scroll frame is empty"));
        }
        let width = rgba.width as usize;
        let frame_height = rgba.height as usize;
        let stride = width * 4;
        let packed = pack_rows(&rgba.pixels, rgba.stride, stride, frame_height);
        Ok(Self {
            width,
            frame_height,
            stride,
            icc_profile: rgba.icc_profile,
            body_pixels: packed.clone(),
            footer_pixels: Vec::new(),
            last_frame: packed,
            frames: 1,
        })
    }

    pub fn width(&self) -> u32 {
        self.width as u32
    }

    pub fn total_height(&self) -> u32 {
        ((self.body_pixels.len() + self.footer_pixels.len()) / self.stride) as u32
    }

    pub fn frames(&self) -> u32 {
        self.frames
    }

    /// Feeds the next viewport frame (must have the same dimensions as the initial frame).
    pub fn push_frame(&mut self, frame: &CapturedImage) -> Result<StitchStep> {
        let rgba = frame.to_rgba8_sdr()?;
        if rgba.width as usize != self.width || rgba.height as usize != self.frame_height {
            return Err(Error::InvalidImage("scroll frame dimensions changed"));
        }
        let curr = pack_rows(&rgba.pixels, rgba.stride, self.stride, self.frame_height);

        // Exclude the rightmost ~18px scrollbar gutter when comparing rows if wide enough.
        let (cmp_x0, cmp_x1) = comparison_x_range(self.width);
        let max_sticky = (self.frame_height / 3).min(240);

        let sticky_top = detect_sticky_top(
            &self.last_frame,
            &curr,
            self.stride,
            self.frame_height,
            max_sticky,
            cmp_x0,
            cmp_x1,
        );
        let sticky_bottom = detect_sticky_bottom(
            &self.last_frame,
            &curr,
            self.stride,
            self.frame_height,
            max_sticky.min(self.frame_height.saturating_sub(sticky_top + 16)),
            cmp_x0,
            cmp_x1,
        );

        let content_top = sticky_top;
        let content_bottom = self.frame_height.saturating_sub(sticky_bottom);
        if content_bottom <= content_top + 8 {
            return Ok(StitchStep::NoChange);
        }
        let content_h = content_bottom - content_top;

        // Check whether the scrollable content band changed at all.
        if band_mad(
            &self.last_frame,
            &curr,
            self.stride,
            content_top,
            content_top,
            content_h,
            cmp_x0,
            cmp_x1,
            2,
            2,
        ) < 1.5
        {
            return Ok(StitchStep::NoChange);
        }

        let Some(dy) = find_scroll_delta(
            &self.last_frame,
            &curr,
            self.stride,
            content_top,
            content_bottom,
            cmp_x0,
            cmp_x1,
        ) else {
            return Ok(StitchStep::NoOverlap);
        };

        let current_total = (self.body_pixels.len() + self.footer_pixels.len()) / self.stride;
        if current_total >= MAX_STITCHED_HEIGHT {
            return Ok(StitchStep::HeightLimitReached);
        }

        // On the first scroll where a sticky footer is detected, trim those footer rows
        // off `body_pixels` (where they were initially stored from frame 1) so the footer
        // appears only once at the very end.
        if self.footer_pixels.is_empty() && sticky_bottom > 0 {
            let trim_bytes = sticky_bottom * self.stride;
            if self.body_pixels.len() > trim_bytes {
                self.body_pixels.truncate(self.body_pixels.len() - trim_bytes);
            }
        }

        let allowed_add = (MAX_STITCHED_HEIGHT - current_total).min(dy);
        let new_rows_start = content_bottom - dy;
        let append_end = new_rows_start + allowed_add;
        self.body_pixels
            .extend_from_slice(&curr[new_rows_start * self.stride..append_end * self.stride]);

        self.footer_pixels.clear();
        if sticky_bottom > 0 {
            self.footer_pixels
                .extend_from_slice(&curr[content_bottom * self.stride..self.frame_height * self.stride]);
        }

        self.last_frame = curr;
        self.frames += 1;

        Ok(StitchStep::Appended {
            added_rows: allowed_add as u32,
            total_height: self.total_height(),
        })
    }

    /// Consumes the stitcher and returns the final seamlessly stitched RGBA8 image.
    pub fn finish(mut self) -> CapturedImage {
        self.body_pixels.extend_from_slice(&self.footer_pixels);
        let height = (self.body_pixels.len() / self.stride) as u32;
        CapturedImage {
            width: self.width as u32,
            height,
            stride: self.stride,
            format: PixelFormat::Rgba8,
            color_space: ColorSpace::Srgb,
            icc_profile: self.icc_profile,
            sdr_white_level_nits: None,
            pixels: self.body_pixels,
        }
    }
}

fn pack_rows(src: &[u8], src_stride: usize, dst_stride: usize, height: usize) -> Vec<u8> {
    if src_stride == dst_stride {
        return src[..dst_stride * height].to_vec();
    }
    let mut out = Vec::with_capacity(dst_stride * height);
    for y in 0..height {
        let row = &src[y * src_stride..y * src_stride + dst_stride];
        out.extend_from_slice(row);
    }
    out
}

fn comparison_x_range(width: usize) -> (usize, usize) {
    if width >= 80 {
        (4, width - 20)
    } else if width >= 24 {
        (0, width - 8)
    } else {
        (0, width)
    }
}

fn row_mad(a: &[u8], b: &[u8], stride: usize, ya: usize, yb: usize, x0: usize, x1: usize, step_x: usize) -> f32 {
    let row_a = &a[ya * stride..ya * stride + stride];
    let row_b = &b[yb * stride..yb * stride + stride];
    let mut sum = 0u64;
    let mut count = 0u64;
    let mut x = x0;
    while x < x1 {
        let i = x * 4;
        sum += u64::from(row_a[i].abs_diff(row_b[i]))
            + u64::from(row_a[i + 1].abs_diff(row_b[i + 1]))
            + u64::from(row_a[i + 2].abs_diff(row_b[i + 2]));
        count += 3;
        x += step_x;
    }
    if count == 0 {
        0.0
    } else {
        sum as f32 / count as f32
    }
}

#[allow(clippy::too_many_arguments)]
fn band_mad(
    a: &[u8],
    b: &[u8],
    stride: usize,
    ya0: usize,
    yb0: usize,
    rows: usize,
    x0: usize,
    x1: usize,
    step_x: usize,
    step_y: usize,
) -> f32 {
    let mut sum = 0.0f64;
    let mut samples = 0u64;
    let mut dy = 0;
    while dy < rows {
        sum += f64::from(row_mad(a, b, stride, ya0 + dy, yb0 + dy, x0, x1, step_x));
        samples += 1;
        dy += step_y;
    }
    if samples == 0 {
        0.0
    } else {
        (sum / samples as f64) as f32
    }
}

fn detect_sticky_top(
    prev: &[u8],
    curr: &[u8],
    stride: usize,
    height: usize,
    max_sticky: usize,
    x0: usize,
    x1: usize,
) -> usize {
    let mut y = 0;
    while y < max_sticky && y < height {
        if row_mad(prev, curr, stride, y, y, x0, x1, 2) > 2.0 {
            break;
        }
        y += 1;
    }
    // Only treat as a real sticky bar if at least 6 contiguous rows stayed frozen
    // AND there is actual scrolling content below (not just a uniform background margin).
    if y >= 6 && has_row_detail(prev, stride, 0, y, x0, x1) {
        y
    } else {
        0
    }
}

fn detect_sticky_bottom(
    prev: &[u8],
    curr: &[u8],
    stride: usize,
    height: usize,
    max_sticky: usize,
    x0: usize,
    x1: usize,
) -> usize {
    let mut count = 0;
    while count < max_sticky && count < height {
        let y = height - 1 - count;
        if row_mad(prev, curr, stride, y, y, x0, x1, 2) > 2.0 {
            break;
        }
        count += 1;
    }
    if count >= 6 && has_row_detail(prev, stride, height - count, height, x0, x1) {
        count
    } else {
        0
    }
}

fn has_row_detail(img: &[u8], stride: usize, y0: usize, y1: usize, x0: usize, x1: usize) -> bool {
    if y1 <= y0 || x1 <= x0 + 4 {
        return false;
    }
    let mut edge_sum = 0u64;
    let mut samples = 0u64;
    for y in (y0..y1).step_by(2) {
        let row = &img[y * stride..y * stride + stride];
        let mut x = x0;
        while x + 2 < x1 {
            let a = x * 4;
            let b = (x + 2) * 4;
            edge_sum += u64::from(row[a].abs_diff(row[b]))
                + u64::from(row[a + 1].abs_diff(row[b + 1]))
                + u64::from(row[a + 2].abs_diff(row[b + 2]));
            samples += 3;
            x += 4;
        }
    }
    samples > 0 && (edge_sum as f32 / samples as f32) > 1.5
}

fn strip_energy(img: &[u8], stride: usize, y0: usize, h: usize, x0: usize, x1: usize) -> u64 {
    let mut energy = 0u64;
    for y in (y0..y0 + h).step_by(2) {
        let row = &img[y * stride..y * stride + stride];
        let mut x = x0;
        while x + 2 < x1 {
            let a = x * 4;
            let b = (x + 2) * 4;
            energy += u64::from(row[a].abs_diff(row[b]))
                + u64::from(row[a + 1].abs_diff(row[b + 1]))
                + u64::from(row[a + 2].abs_diff(row[b + 2]));
            x += 4;
        }
    }
    energy
}

fn find_scroll_delta(
    prev: &[u8],
    curr: &[u8],
    stride: usize,
    content_top: usize,
    content_bottom: usize,
    x0: usize,
    x1: usize,
) -> Option<usize> {
    let content_h = content_bottom.saturating_sub(content_top);
    if content_h < 16 {
        return None;
    }

    // Pick a textured template strip near the bottom of `prev`'s scrollable band
    // so large scroll steps (up to ~75% of viewport height) still overlap, while
    // avoiding blank bottom margins.
    let strip_h = (content_h / 5).clamp(12, 48);
    let search_end = content_bottom.saturating_sub(strip_h);
    let search_start = content_top + (content_h / 2).min(search_end.saturating_sub(content_top));
    let mut template_y = search_end;
    let mut best_energy = 0u64;
    let step = (strip_h / 2).max(4);
    let mut y = search_end;
    loop {
        let e = strip_energy(prev, stride, y, strip_h, x0, x1);
        // Prefer strips closer to the bottom unless an upper strip has significantly more detail.
        if e > best_energy.saturating_mul(12) / 10 || (best_energy == 0 && e > 0) {
            best_energy = e;
            template_y = y;
        }
        if y <= search_start + step {
            break;
        }
        y -= step;
    }

    // We are looking for downward scroll: `prev[template_y ..]` moved up to `curr[curr_y ..]`
    // where `curr_y = template_y - dy`, with `1 <= dy <= template_y - content_top`.
    let max_dy = template_y.saturating_sub(content_top);
    if max_dy == 0 {
        return None;
    }

    // Coarse pass: step 2 in dy, step 4 in x, step 2 in y.
    let mut top_candidates: [(usize, f32); 4] = [(0, f32::MAX); 4];
    let mut dy = 1;
    while dy <= max_dy {
        let curr_y = template_y - dy;
        let mad = band_mad(prev, curr, stride, template_y, curr_y, strip_h, x0, x1, 4, 2);
        if mad < top_candidates[3].1 {
            top_candidates[3] = (dy, mad);
            top_candidates.sort_by(|a, b| a.1.total_cmp(&b.1));
        }
        dy += 2;
    }

    // Fine pass: refine ±2 px around each top candidate and verify across the FULL overlap band.
    let mut best_dy = None;
    let mut best_score = f32::MAX;
    for &(cand_dy, cand_mad) in &top_candidates {
        if cand_dy == 0 || cand_mad > 30.0 {
            continue;
        }
        let lo = cand_dy.saturating_sub(2).max(1);
        let hi = (cand_dy + 2).min(max_dy);
        for d in lo..=hi {
            let overlap_h = content_h - d;
            if overlap_h < 12 {
                continue;
            }
            let full_mad = band_mad(
                prev,
                curr,
                stride,
                content_top + d,
                content_top,
                overlap_h,
                x0,
                x1,
                2,
                2,
            );
            if full_mad < best_score {
                best_score = full_mad;
                best_dy = Some(d);
            }
        }
    }

    // Require strong agreement across the entire overlapping region.
    if best_score <= 10.0 {
        best_dy
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn synthetic_page(width: usize, height: usize) -> Vec<u8> {
        let mut pixels = vec![0u8; width * height * 4];
        for y in 0..height {
            for x in 0..width {
                let i = (y * width + x) * 4;
                let band = (y / 12) as u32;
                let r = ((x as u32 * 5 + y as u32 * 3 + band * 37) % 251) as u8;
                let g = ((x as u32 * 3 + y as u32 * 7 + band * 19) % 241) as u8;
                let b = ((x as u32 * 11 + y as u32 * 2 + band * 53) % 233) as u8;
                pixels[i] = r;
                pixels[i + 1] = g;
                pixels[i + 2] = b;
                pixels[i + 3] = 255;
            }
        }
        pixels
    }

    fn viewport(page: &[u8], width: usize, y_offset: usize, vh: usize) -> CapturedImage {
        let stride = width * 4;
        CapturedImage {
            width: width as u32,
            height: vh as u32,
            stride,
            format: PixelFormat::Rgba8,
            color_space: ColorSpace::Srgb,
            icc_profile: None,
            sdr_white_level_nits: None,
            pixels: page[y_offset * stride..(y_offset + vh) * stride].to_vec(),
        }
    }

    #[test]
    fn stitches_multiple_scrolled_viewports_pixel_accurately() {
        let (w, total_h, vh) = (200, 520, 200);
        let page = synthetic_page(w, total_h);

        let f0 = viewport(&page, w, 0, vh);
        let f1 = viewport(&page, w, 95, vh);
        let f2 = viewport(&page, w, 210, vh);
        let f3 = viewport(&page, w, 320, vh);

        let mut stitcher = ScrollStitcher::new(&f0).unwrap();
        assert_eq!(
            stitcher.push_frame(&f1).unwrap(),
            StitchStep::Appended { added_rows: 95, total_height: 295 }
        );
        assert_eq!(
            stitcher.push_frame(&f2).unwrap(),
            StitchStep::Appended { added_rows: 115, total_height: 410 }
        );
        assert_eq!(
            stitcher.push_frame(&f3).unwrap(),
            StitchStep::Appended { added_rows: 110, total_height: 520 }
        );
        // Duplicate bottom frame reports NoChange.
        assert_eq!(stitcher.push_frame(&f3).unwrap(), StitchStep::NoChange);

        let stitched = stitcher.finish();
        assert_eq!((stitched.width, stitched.height), (w as u32, total_h as u32));
        assert_eq!(stitched.pixels, page);
    }

    #[test]
    fn strips_sticky_header_and_footer_and_ignores_moving_scrollbar() {
        let (w, content_h, vh) = (240, 420, 220);
        let (header_h, footer_h) = (28, 24);
        let inner_vh = vh - header_h - footer_h;
        let content = synthetic_page(w, content_h);
        let header = synthetic_page(w, header_h);
        let footer = synthetic_page(w, footer_h);

        let make_frame = |scroll_y: usize, thumb_y: usize| -> CapturedImage {
            let stride = w * 4;
            let mut pixels = vec![0u8; vh * stride];
            pixels[0..header_h * stride].copy_from_slice(&header);
            pixels[header_h * stride..(header_h + inner_vh) * stride]
                .copy_from_slice(&content[scroll_y * stride..(scroll_y + inner_vh) * stride]);
            pixels[(vh - footer_h) * stride..vh * stride].copy_from_slice(&footer);
            // Draw a moving scrollbar thumb on the rightmost 12px.
            for y in thumb_y..(thumb_y + 30).min(vh - footer_h) {
                for x in (w - 12)..w {
                    let i = y * stride + x * 4;
                    pixels[i] = 240;
                    pixels[i + 1] = 240;
                    pixels[i + 2] = 240;
                    pixels[i + 3] = 255;
                }
            }
            CapturedImage {
                width: w as u32,
                height: vh as u32,
                stride,
                format: PixelFormat::Rgba8,
                color_space: ColorSpace::Srgb,
                icc_profile: None,
                sdr_white_level_nits: None,
                pixels,
            }
        };

        let f0 = make_frame(0, 32);
        let f1 = make_frame(80, 72);
        let f2 = make_frame(160, 112);

        let mut stitcher = ScrollStitcher::new(&f0).unwrap();
        assert_eq!(
            stitcher.push_frame(&f1).unwrap(),
            StitchStep::Appended {
                added_rows: 80,
                total_height: (vh + 80) as u32,
            }
        );
        assert_eq!(
            stitcher.push_frame(&f2).unwrap(),
            StitchStep::Appended {
                added_rows: 80,
                total_height: (vh + 160) as u32,
            }
        );
        let stitched = stitcher.finish();
        assert_eq!(stitched.height, (vh + 160) as u32);
        // Header appears once at the top, footer once at the very bottom.
        let stride = w * 4;
        assert_eq!(&stitched.pixels[0..header_h * stride], &header[..]);
        assert_eq!(
            &stitched.pixels[(stitched.height as usize - footer_h) * stride..],
            &footer[..],
        );
    }
}
