use crate::Rect;

/// Snaps a freehand lasso trajectory to nearby visual cards / bordered UI blocks
/// or foreground content within a BGRA8 image whose top-left sits at `origin`
/// in virtual desktop coordinates.
///
/// Two-stage strategy:
/// 1. **Visual Card / Bordered Block Detection**:
///    Extracts straight horizontal & vertical edge segments in a generous ROI
///    around the stroke, finds the innermost closed rectangular card enclosing
///    each sampled stroke point, filters out outer container frames hit while
///    crossing gaps between cards, and returns the exact union of all touched cards.
/// 2. **Foreground Gutter Fallback**:
///    When no closed rectangular cards are detected (e.g. borderless text or
///    icons on a uniform page), expands/shrinks the stroke AABB against the
///    local perimeter background and snaps edges to linear gradients.
pub fn snap_lasso_bgra(
    bgra: &[u8],
    width: u32,
    height: u32,
    stride: usize,
    origin: (i32, i32),
    lasso: &[(i32, i32)],
) -> Option<Rect> {
    snap_lasso_candidates_bgra(bgra, width, height, stride, origin, lasso)
        .into_iter()
        .next()
}

/// Multi-cue computer-vision smart selection returning ranked candidate rectangles
/// (from tightest object/card match to broader container/edge refinement):
/// 1. **Perceptual Foreground/Background Segmentation + Morphological Closing** (GrabCut-lite)
///    when the user encircles an irregular object, rounded pill, icon, avatar, or text block.
/// 2. **Rounded-Corner-Aware Visual Card Grid Detection** (handles HiDPI `border-radius` up to 36px).
/// 3. **Edge-Stopped Perceptual Seeded Flood-Fill** when the user slashes/scribbles across
///    borderless or rounded UI blocks.
/// 4. **1D Sobel Edge-Projection Refinement & Perimeter Gutter Fallback**.
pub fn snap_lasso_candidates_bgra(
    bgra: &[u8],
    width: u32,
    height: u32,
    stride: usize,
    origin: (i32, i32),
    lasso: &[(i32, i32)],
) -> Vec<Rect> {
    if lasso.is_empty() || width == 0 || height == 0 {
        return Vec::new();
    }
    let image_bounds = Rect { x: origin.0, y: origin.1, width, height };
    let Some(aabb) = points_bounds(lasso).and_then(|r| r.intersect(image_bounds)) else {
        return Vec::new();
    };
    if aabb.width < 4 || aabb.height < 4 {
        return vec![aabb];
    }

    let img_area = u64::from(width) * u64::from(height);
    let aabb_area = u64::from(aabb.width) * u64::from(aabb.height);
    let encircling = is_encircling_lasso(lasso, aabb);
    let mut out: Vec<Rect> = Vec::new();
    let push_unique = |out: &mut Vec<Rect>, r: Rect| {
        if let Some(clamped) = r.intersect(image_bounds) {
            if !clamped.is_empty() && !out.iter().any(|e| nearly_same(*e, clamped)) {
                out.push(clamped);
            }
        }
    };

    // Cue 1: Rounded-corner-aware bordered card detection (works for both encircling & slash).
    let card_match = detect_touched_cards_bgra(bgra, width, height, stride, origin, lasso, aabb)
        .filter(|cards_union| {
            let card_area = u64::from(cards_union.width) * u64::from(cards_union.height);
            let is_box_lasso = aabb.width >= 60 && aabb.height >= 60;
            let exploded = card_area > img_area.saturating_mul(65) / 100
                || (is_box_lasso && card_area > aabb_area.saturating_mul(3));
            !exploded && card_area >= aabb_area / 5
        });

    // Cue 2: Perceptual FG/BG segmentation (ideal when user circles around an object/bubble/icon).
    let fg_seg = if encircling {
        segment_enclosed_foreground_bgra(bgra, width, height, stride, origin, lasso, aabb)
    } else {
        None
    };

    // Cue 3: Edge-stopped perceptual flood-fill from stroke seeds (ideal for slashing through pills/cards).
    let flood = if !encircling {
        region_grow_scribble_bgra(bgra, width, height, stride, origin, lasso, aabb)
    } else {
        None
    };

    // Rank cues depending on gesture intent:
    // - If user circled around something, tight FG segmentation (snapped to clean local edges)
    //   beats an oversized outer card, unless a bordered card tightly matches inside the loop.
    if encircling {
        match (card_match, fg_seg) {
            (Some(card), Some(fg)) => {
                let card_area = u64::from(card.width) * u64::from(card.height);
                // If card is neatly inside or close to the lasso, prefer crisp card bounds first.
                if card_area <= aabb_area.saturating_mul(24) / 10 {
                    push_unique(&mut out, card);
                    push_unique(&mut out, fg);
                } else {
                    push_unique(&mut out, fg);
                    push_unique(&mut out, card);
                }
            }
            (Some(card), None) => push_unique(&mut out, card),
            (None, Some(fg)) => push_unique(&mut out, fg),
            (None, None) => {}
        }
    } else {
        if let Some(card) = card_match {
            push_unique(&mut out, card);
        }
        if let Some(grown) = flood {
            push_unique(&mut out, grown);
        }
        if let Some(fg) = segment_enclosed_foreground_bgra(bgra, width, height, stride, origin, lasso, aabb) {
            push_unique(&mut out, fg);
        }
    }

    // Cue 4: 1D Sobel edge-projection refinement around the lasso AABB.
    if let Some(refined) = refine_rect_edges_bgra(bgra, width, height, stride, origin, aabb, 32) {
        push_unique(&mut out, refined);
    }

    if out.is_empty() {
        if let Some(fb) = fallback_perimeter_snap(bgra, stride, image_bounds, origin, aabb) {
            push_unique(&mut out, fb);
        }
    }

    out
}

/// Snaps a vertical edge (`target_x`) to the strongest sharp vertical contrast
/// line in `bgra` within `[target_x - radius, target_x + radius]` over rows
/// `[y_min, y_max]`. Uses 1D horizontal gradient projection + edge-continuity
/// scoring so real panel/card/image borders win over text or texture noise.
pub fn snap_edge_x_bgra(
    bgra: &[u8],
    width: u32,
    height: u32,
    stride: usize,
    origin: (i32, i32),
    target_x: i32,
    y_min: i32,
    y_max: i32,
    radius: i32,
) -> Option<i32> {
    if width < 4 || height < 4 || radius <= 0 {
        return None;
    }
    let w = width as i32;
    let h = height as i32;
    let local_x = target_x - origin.0;
    let x0 = (local_x - radius).max(1);
    let x1 = (local_x + radius).min(w - 2);
    if x0 > x1 {
        return None;
    }
    let ly0 = (y_min - origin.1).clamp(0, h - 1);
    let ly1 = (y_max - origin.1).clamp(0, h - 1);
    if ly1 < ly0 + 6 {
        return None;
    }
    if (ly1 as usize) * stride + ((x1 + 1) as usize) * 4 >= bgra.len() {
        return None;
    }

    let span = (ly1 - ly0 + 1) as usize;
    let y_step = if span > 240 { 3 } else if span > 100 { 2 } else { 1 };
    let count = (x1 - x0 + 1) as usize;
    let mut scores = vec![0.0f32; count];

    for (idx, x) in (x0..=x1).enumerate() {
        let mut grad_sum = 0u64;
        let mut strong_hits = 0u64;
        let mut samples = 0u64;
        let mut y = ly0;
        while y <= ly1 {
            let row = (y as usize) * stride;
            let off_l = row + ((x - 1) as usize) * 4;
            let off_r = row + (x as usize) * 4;
            let d = bgra_max_diff(bgra, off_l, off_r);
            grad_sum += u64::from(d);
            if d >= 14 {
                strong_hits += 1;
            }
            samples += 1;
            y += y_step;
        }
        if samples > 0 {
            let mean_grad = grad_sum as f32 / samples as f32;
            let continuity = strong_hits as f32 / samples as f32;
            // Require both noticeable contrast and reasonable vertical continuity.
            if mean_grad >= 8.0 && continuity >= 0.35 {
                scores[idx] = mean_grad * (0.4 + 0.6 * continuity);
            }
        }
    }

    pick_best_edge_peak(&scores, x0, local_x, radius).map(|lx| origin.0 + lx)
}

/// Snaps a horizontal edge (`target_y`) to the strongest sharp horizontal contrast
/// line in `bgra` within `[target_y - radius, target_y + radius]` over columns
/// `[x_min, x_max]`.
pub fn snap_edge_y_bgra(
    bgra: &[u8],
    width: u32,
    height: u32,
    stride: usize,
    origin: (i32, i32),
    target_y: i32,
    x_min: i32,
    x_max: i32,
    radius: i32,
) -> Option<i32> {
    if width < 4 || height < 4 || radius <= 0 {
        return None;
    }
    let w = width as i32;
    let h = height as i32;
    let local_y = target_y - origin.1;
    let y0 = (local_y - radius).max(1);
    let y1 = (local_y + radius).min(h - 2);
    if y0 > y1 {
        return None;
    }
    let lx0 = (x_min - origin.0).clamp(0, w - 1);
    let lx1 = (x_max - origin.0).clamp(0, w - 1);
    if lx1 < lx0 + 6 {
        return None;
    }
    if ((y1 + 1) as usize) * stride + (lx1 as usize) * 4 + 3 >= bgra.len() {
        return None;
    }

    let span = (lx1 - lx0 + 1) as usize;
    let x_step = if span > 240 { 3 } else if span > 100 { 2 } else { 1 };
    let count = (y1 - y0 + 1) as usize;
    let mut scores = vec![0.0f32; count];

    for (idx, y) in (y0..=y1).enumerate() {
        let row_prev = ((y - 1) as usize) * stride;
        let row_curr = (y as usize) * stride;
        let mut grad_sum = 0u64;
        let mut strong_hits = 0u64;
        let mut samples = 0u64;
        let mut x = lx0;
        while x <= lx1 {
            let dx = (x as usize) * 4;
            let d = bgra_max_diff(bgra, row_prev + dx, row_curr + dx);
            grad_sum += u64::from(d);
            if d >= 14 {
                strong_hits += 1;
            }
            samples += 1;
            x += x_step;
        }
        if samples > 0 {
            let mean_grad = grad_sum as f32 / samples as f32;
            let continuity = strong_hits as f32 / samples as f32;
            if mean_grad >= 8.0 && continuity >= 0.35 {
                scores[idx] = mean_grad * (0.4 + 0.6 * continuity);
            }
        }
    }

    pick_best_edge_peak(&scores, y0, local_y, radius).map(|ly| origin.1 + ly)
}

fn pick_best_edge_peak(scores: &[f32], start: i32, target: i32, radius: i32) -> Option<i32> {
    if scores.is_empty() {
        return None;
    }
    let avg: f32 = scores.iter().sum::<f32>() / scores.len() as f32;
    let mut best: Option<(f32, i32)> = None;
    for (i, &score) in scores.iter().enumerate() {
        if score <= 0.0 {
            continue;
        }
        // Must be a local maximum (or tie with immediate neighbor) and stand out from noise.
        let left_ok = i == 0 || score >= scores[i - 1];
        let right_ok = i + 1 == scores.len() || score >= scores[i + 1];
        if !left_ok || !right_ok || score < avg * 1.4 {
            continue;
        }
        let coord = start + i as i32;
        let dist = (coord - target).abs() as f32;
        let proximity = 1.0 - 0.35 * (dist / (radius as f32 + 1.0));
        let weighted = score * proximity;
        if best.is_none_or(|(b, _)| weighted > b) {
            best = Some((weighted, coord));
        }
    }
    best.map(|(_, coord)| coord)
}

/// Refines all 4 sides of a rough rectangle against nearby strong visual edges
/// within `radius` pixels. Returns `None` if fewer than 2 sides found a clean edge.
pub fn refine_rect_edges_bgra(
    bgra: &[u8],
    width: u32,
    height: u32,
    stride: usize,
    origin: (i32, i32),
    rect: Rect,
    radius: i32,
) -> Option<Rect> {
    let image_bounds = Rect { x: origin.0, y: origin.1, width, height };
    let rect = rect.intersect(image_bounds)?;
    let r = radius.min((rect.width.min(rect.height) / 2).max(8) as i32);
    let y0 = rect.y;
    let y1 = (rect.bottom() - 1) as i32;
    let x0 = rect.x;
    let x1 = (rect.right() - 1) as i32;

    let left = snap_edge_x_bgra(bgra, width, height, stride, origin, x0, y0, y1, r);
    let right = snap_edge_x_bgra(bgra, width, height, stride, origin, x1, y0, y1, r);
    let top = snap_edge_y_bgra(bgra, width, height, stride, origin, y0, x0, x1, r);
    let bottom = snap_edge_y_bgra(bgra, width, height, stride, origin, y1, x0, x1, r);

    let hits = [left.is_some(), right.is_some(), top.is_some(), bottom.is_some()]
        .into_iter()
        .filter(|&h| h)
        .count();
    if hits < 2 {
        return None;
    }

    let nl = left.unwrap_or(x0);
    let nr = right.unwrap_or(x1);
    let nt = top.unwrap_or(y0);
    let nb = bottom.unwrap_or(y1);
    if nr <= nl + 4 || nb <= nt + 4 {
        return None;
    }
    Rect::from_points((nl, nt), (nr, nb)).intersect(image_bounds)
}

pub fn points_bounds(points: &[(i32, i32)]) -> Option<Rect> {
    let &(first_x, first_y) = points.first()?;
    let (mut min_x, mut max_x) = (first_x, first_x);
    let (mut min_y, mut max_y) = (first_y, first_y);
    for &(x, y) in &points[1..] {
        min_x = min_x.min(x);
        max_x = max_x.max(x);
        min_y = min_y.min(y);
        max_y = max_y.max(y);
    }
    let width = max_x.abs_diff(min_x).saturating_add(1);
    let height = max_y.abs_diff(min_y).saturating_add(1);
    Some(Rect { x: min_x, y: min_y, width, height })
}

const EDGE_THRESHOLD: u8 = 20;
const MIN_EDGE_LEN: i32 = 32;
const MAX_GAP: i32 = 3;
const CARD_ROI_PAD: i32 = 140;
const MAX_CANDIDATES_PER_SIDE: usize = 16;

#[derive(Clone, Copy, Debug)]
struct HSeg {
    y: i32,
    x0: i32,
    x1: i32,
}

#[derive(Clone, Copy, Debug)]
struct VSeg {
    x: i32,
    y0: i32,
    y1: i32,
}

fn detect_touched_cards_bgra(
    bgra: &[u8],
    width: u32,
    height: u32,
    stride: usize,
    origin: (i32, i32),
    lasso: &[(i32, i32)],
    aabb: Rect,
) -> Option<Rect> {
    let image_bounds = Rect { x: origin.0, y: origin.1, width, height };
    let roi = Rect::from_points(
        (aabb.x.saturating_sub(CARD_ROI_PAD), aabb.y.saturating_sub(CARD_ROI_PAD)),
        (
            (aabb.right() + i64::from(CARD_ROI_PAD)).min(i64::from(i32::MAX)) as i32,
            (aabb.bottom() + i64::from(CARD_ROI_PAD)).min(i64::from(i32::MAX)) as i32,
        ),
    )
    .intersect(image_bounds)?;

    let rx0 = (i64::from(roi.x) - i64::from(origin.0)) as usize;
    let ry0 = (i64::from(roi.y) - i64::from(origin.1)) as usize;
    let rw = roi.width as usize;
    let rh = roi.height as usize;
    if rw < 8 || rh < 8 || (ry0 + rh - 1) * stride + (rx0 + rw) * 4 > bgra.len() {
        return None;
    }

    let h_segs = extract_h_segments_bgra(bgra, stride, rx0, ry0, rw, rh);
    let v_segs = extract_v_segments_bgra(bgra, stride, rx0, ry0, rw, rh);
    if h_segs.len() < 2 || v_segs.len() < 2 {
        return None;
    }

    let samples = sample_stroke(lasso, 8);
    let mut cards: Vec<Rect> = Vec::new();
    for (sx, sy) in samples {
        let lx = sx - roi.x;
        let ly = sy - roi.y;
        if lx <= 0 || ly <= 0 || lx >= rw as i32 - 1 || ly >= rh as i32 - 1 {
            continue;
        }
        if let Some(local_card) = find_enclosing_card(lx, ly, &h_segs, &v_segs) {
            let world = Rect {
                x: roi.x + local_card.x,
                y: roi.y + local_card.y,
                width: local_card.width,
                height: local_card.height,
            };
            if !cards.iter().any(|existing| nearly_same(*existing, world)) {
                cards.push(world);
            }
        }
    }

    if cards.is_empty() {
        return None;
    }

    // Drop parent container frames (e.g. an outer border or whole window hit
    // when the stroke crossed a dark gap between individual cards).
    let filtered: Vec<Rect> = cards
        .iter()
        .copied()
        .filter(|candidate| {
            let contained: Vec<Rect> = cards
                .iter()
                .copied()
                .filter(|other| strictly_contains(*candidate, *other))
                .collect();
            if contained.len() >= 2 {
                return false;
            }
            if let Some(&inner) = contained.first() {
                let outer_area = u64::from(candidate.width) * u64::from(candidate.height);
                let inner_area = u64::from(inner.width) * u64::from(inner.height);
                if inner.width >= 44 && inner.height >= 44 && outer_area > inner_area * 2 {
                    return false;
                }
            }
            true
        })
        .collect();

    let chosen = if filtered.is_empty() { &cards } else { &filtered };
    union_rects(chosen)?.intersect(image_bounds)
}

fn sample_stroke(stroke: &[(i32, i32)], step: i32) -> Vec<(i32, i32)> {
    let mut out = Vec::new();
    if stroke.is_empty() {
        return out;
    }
    out.push(stroke[0]);
    for pair in stroke.windows(2) {
        let (x0, y0) = pair[0];
        let (x1, y1) = pair[1];
        let dist = ((x1 - x0) as f32).hypot((y1 - y0) as f32);
        let n = (dist / step as f32).ceil().max(1.0) as i32;
        for i in 1..=n {
            let t = i as f32 / n as f32;
            let x = (x0 as f32 + (x1 - x0) as f32 * t).round() as i32;
            let y = (y0 as f32 + (y1 - y0) as f32 * t).round() as i32;
            if out.last() != Some(&(x, y)) {
                out.push((x, y));
            }
        }
    }
    out
}

#[inline]
fn bgra_max_diff(bgra: &[u8], off_a: usize, off_b: usize) -> u8 {
    let db = bgra[off_a].abs_diff(bgra[off_b]);
    let dg = bgra[off_a + 1].abs_diff(bgra[off_b + 1]);
    let dr = bgra[off_a + 2].abs_diff(bgra[off_b + 2]);
    db.max(dg).max(dr)
}

fn extract_h_segments_bgra(
    bgra: &[u8],
    stride: usize,
    rx0: usize,
    ry0: usize,
    rw: usize,
    rh: usize,
) -> Vec<HSeg> {
    let mut raw = Vec::new();
    for y in 1..rh {
        let row_prev = (ry0 + y - 1) * stride + rx0 * 4;
        let row_curr = (ry0 + y) * stride + rx0 * 4;
        let mut start: Option<i32> = None;
        let mut last_hit = 0i32;
        for x in 0..rw {
            let dx = x * 4;
            let strong = bgra_max_diff(bgra, row_prev + dx, row_curr + dx) >= EDGE_THRESHOLD;
            if strong {
                if start.is_none() {
                    start = Some(x as i32);
                }
                last_hit = x as i32;
            } else if let Some(s) = start {
                if x as i32 - last_hit > MAX_GAP {
                    if last_hit - s + 1 >= MIN_EDGE_LEN {
                        raw.push(HSeg { y: y as i32, x0: s, x1: last_hit });
                    }
                    start = None;
                }
            }
        }
        if let Some(s) = start {
            if last_hit - s + 1 >= MIN_EDGE_LEN {
                raw.push(HSeg { y: y as i32, x0: s, x1: last_hit });
            }
        }
    }
    merge_h_segments(raw)
}

fn merge_h_segments(segs: Vec<HSeg>) -> Vec<HSeg> {
    let mut merged: Vec<HSeg> = Vec::with_capacity(segs.len() / 2 + 1);
    for seg in segs {
        if let Some(prev) = merged.iter_mut().rev().take(20).find(|p| {
            (seg.y - p.y).abs() <= 2
                && (seg.x0 - p.x0).abs() <= 8
                && (seg.x1 - p.x1).abs() <= 8
        }) {
            prev.x0 = prev.x0.min(seg.x0);
            prev.x1 = prev.x1.max(seg.x1);
            continue;
        }
        merged.push(seg);
    }
    merged
}

fn extract_v_segments_bgra(
    bgra: &[u8],
    stride: usize,
    rx0: usize,
    ry0: usize,
    rw: usize,
    rh: usize,
) -> Vec<VSeg> {
    // Row-major scan with per-column active run state for cache locality on HiDPI/4K screens.
    let mut starts = vec![-1i32; rw];
    let mut last_hits = vec![0i32; rw];
    let mut raw = Vec::new();

    for y in 0..rh {
        let row = (ry0 + y) * stride + rx0 * 4;
        let yi = y as i32;
        for x in 1..rw {
            let off = row + x * 4;
            let strong = bgra_max_diff(bgra, off - 4, off) >= EDGE_THRESHOLD;
            if strong {
                if starts[x] < 0 {
                    starts[x] = yi;
                }
                last_hits[x] = yi;
            } else if starts[x] >= 0 && yi - last_hits[x] > MAX_GAP {
                if last_hits[x] - starts[x] + 1 >= MIN_EDGE_LEN {
                    raw.push(VSeg { x: x as i32, y0: starts[x], y1: last_hits[x] });
                }
                starts[x] = -1;
            }
        }
    }
    for x in 1..rw {
        if starts[x] >= 0 && last_hits[x] - starts[x] + 1 >= MIN_EDGE_LEN {
            raw.push(VSeg { x: x as i32, y0: starts[x], y1: last_hits[x] });
        }
    }
    raw.sort_unstable_by_key(|s| (s.x, s.y0));
    merge_v_segments(raw)
}

fn merge_v_segments(segs: Vec<VSeg>) -> Vec<VSeg> {
    let mut merged: Vec<VSeg> = Vec::with_capacity(segs.len() / 2 + 1);
    for seg in segs {
        if let Some(prev) = merged.iter_mut().rev().take(20).find(|p| {
            (seg.x - p.x).abs() <= 2
                && (seg.y0 - p.y0).abs() <= 8
                && (seg.y1 - p.y1).abs() <= 8
        }) {
            prev.y0 = prev.y0.min(seg.y0);
            prev.y1 = prev.y1.max(seg.y1);
            continue;
        }
        merged.push(seg);
    }
    merged
}

fn coverage_ratio(seg_a: i32, seg_b: i32, span_a: i32, span_b: i32) -> f32 {
    let span = (span_b - span_a).max(1);
    let overlap = (seg_b.min(span_b) - seg_a.max(span_a)).max(0);
    overlap as f32 / span as f32
}

fn find_enclosing_card(px: i32, py: i32, h_segs: &[HSeg], v_segs: &[VSeg]) -> Option<Rect> {
    let mut tops: Vec<HSeg> = h_segs
        .iter()
        .copied()
        .filter(|s| s.y < py && s.x0 <= px && s.x1 >= px)
        .collect();
    let mut bottoms: Vec<HSeg> = h_segs
        .iter()
        .copied()
        .filter(|s| s.y > py && s.x0 <= px && s.x1 >= px)
        .collect();
    let mut lefts: Vec<VSeg> = v_segs
        .iter()
        .copied()
        .filter(|s| s.x < px && s.y0 <= py && s.y1 >= py)
        .collect();
    let mut rights: Vec<VSeg> = v_segs
        .iter()
        .copied()
        .filter(|s| s.x > px && s.y0 <= py && s.y1 >= py)
        .collect();

    if tops.is_empty() || bottoms.is_empty() || lefts.is_empty() || rights.is_empty() {
        return None;
    }

    tops.sort_by_key(|s| py - s.y);
    bottoms.sort_by_key(|s| s.y - py);
    lefts.sort_by_key(|s| px - s.x);
    rights.sort_by_key(|s| s.x - px);

    tops.truncate(MAX_CANDIDATES_PER_SIDE);
    bottoms.truncate(MAX_CANDIDATES_PER_SIDE);
    lefts.truncate(MAX_CANDIDATES_PER_SIDE);
    rights.truncate(MAX_CANDIDATES_PER_SIDE);

    let mut best: Option<(u64, Rect)> = None;

    for l in &lefts {
        for r in &rights {
            let width = r.x - l.x + 1;
            if width < MIN_EDGE_LEN {
                continue;
            }
            let x_tol = 22.min(width / 4);
            for t in &tops {
                if t.x0 > l.x + x_tol || t.x1 < r.x - x_tol {
                    continue;
                }
                if coverage_ratio(t.x0, t.x1, l.x, r.x) < 0.58 {
                    continue;
                }
                for b in &bottoms {
                    let height = b.y - t.y + 1;
                    if height < MIN_EDGE_LEN {
                        continue;
                    }
                    let area = width as u64 * height as u64;
                    if best.is_some_and(|(best_area, _)| area >= best_area) {
                        continue;
                    }
                    let y_tol = 18.min(height / 5);
                    if b.x0 > l.x + x_tol || b.x1 < r.x - x_tol {
                        continue;
                    }
                    if l.y0 > t.y + y_tol || l.y1 < b.y - y_tol {
                        continue;
                    }
                    if r.y0 > t.y + y_tol || r.y1 < b.y - y_tol {
                        continue;
                    }
                    if coverage_ratio(b.x0, b.x1, l.x, r.x) < 0.58 {
                        continue;
                    }
                    if coverage_ratio(l.y0, l.y1, t.y, b.y) < 0.58 {
                        continue;
                    }
                    if coverage_ratio(r.y0, r.y1, t.y, b.y) < 0.58 {
                        continue;
                    }
                    best = Some((
                        area,
                        Rect {
                            x: l.x,
                            y: t.y,
                            width: width as u32,
                            height: height as u32,
                        },
                    ));
                }
            }
        }
    }

    best.map(|(_, rect)| rect)
}

fn nearly_same(a: Rect, b: Rect) -> bool {
    a.x.abs_diff(b.x) <= 5
        && a.y.abs_diff(b.y) <= 5
        && a.right().abs_diff(b.right()) <= 5
        && a.bottom().abs_diff(b.bottom()) <= 5
}

/// Human-perceptual Redmean squared RGB distance (`0 .. ~585_000`), roughly
/// monotonic with CIE ΔE while requiring zero floating-point math.
#[inline]
fn perceptual_dist_sq(a: [u8; 3], b: [u8; 3]) -> u32 {
    let r_mean = (i32::from(a[2]) + i32::from(b[2])) / 2;
    let db = i32::from(a[0]) - i32::from(b[0]);
    let dg = i32::from(a[1]) - i32::from(b[1]);
    let dr = i32::from(a[2]) - i32::from(b[2]);
    let wr = 512 + r_mean;
    let wg = 1024;
    let wb = 767 - r_mean;
    (((wr * dr * dr) + (wg * dg * dg) + (wb * db * db)) >> 8).max(0) as u32
}

#[inline]
fn pixel_bgr(bgra: &[u8], stride: usize, x: usize, y: usize) -> [u8; 3] {
    let off = y * stride + x * 4;
    [bgra[off], bgra[off + 1], bgra[off + 2]]
}

fn is_encircling_lasso(lasso: &[(i32, i32)], aabb: Rect) -> bool {
    if lasso.len() < 6 || aabb.width < 24 || aabb.height < 24 {
        return false;
    }
    let first = lasso[0];
    let last = *lasso.last().unwrap();
    let close_dist = ((first.0 - last.0) as f32).hypot((first.1 - last.1) as f32);
    let diag = (aabb.width as f32).hypot(aabb.height as f32).max(1.0);
    if close_dist <= diag * 0.45 {
        return true;
    }
    // Also treat U-shaped / 4-quadrant loops around a center as encircling.
    let cx = aabb.x + (aabb.width / 2) as i32;
    let cy = aabb.y + (aabb.height / 2) as i32;
    let mut quad_mask = 0u8;
    for &(x, y) in lasso {
        let q = ((x >= cx) as u8) | (((y >= cy) as u8) << 1);
        quad_mask |= 1 << q;
    }
    quad_mask == 0b1111
}

/// GrabCut-inspired perceptual Foreground/Background segmentation inside an
/// encircling lasso:
/// 1. Builds up to 4 dominant background color clusters from the lasso perimeter.
/// 2. Classifies interior pixels against the background palette + local edges.
/// 3. Applies morphological closing (dilate + erode) to merge letters, icons,
///    and rounded cards into coherent blobs, strips tiny specks, and returns
///    the tight foreground bounding box (gently snapped to nearby crisp lines).
fn segment_enclosed_foreground_bgra(
    bgra: &[u8],
    width: u32,
    height: u32,
    stride: usize,
    origin: (i32, i32),
    lasso: &[(i32, i32)],
    aabb: Rect,
) -> Option<Rect> {
    let image_bounds = Rect { x: origin.0, y: origin.1, width, height };
    let aabb = aabb.intersect(image_bounds)?;
    if aabb.width < 16 || aabb.height < 16 {
        return None;
    }

    // 1. Sample background colors along the stroke & AABB perimeter.
    let mut bg_samples: Vec<[u8; 3]> = Vec::with_capacity(256);
    for &(wx, wy) in sample_stroke(lasso, 6).iter() {
        let lx = wx - origin.0;
        let ly = wy - origin.1;
        if lx >= 0 && ly >= 0 && (lx as u32) < width && (ly as u32) < height {
            bg_samples.push(pixel_bgr(bgra, stride, lx as usize, ly as usize));
        }
    }
    if bg_samples.len() < 8 {
        return None;
    }
    let palette = dominant_color_clusters(&bg_samples, 4);
    if palette.is_empty() {
        return None;
    }

    // Downsample grid step (1px for normal regions, 2px..4px for huge 4K regions) so runtime < 5ms.
    let max_dim = aabb.width.max(aabb.height);
    let step = if max_dim > 1200 { 4 } else if max_dim > 480 { 2 } else { 1 } as usize;
    let gw = (aabb.width as usize).div_ceil(step);
    let gh = (aabb.height as usize).div_ceil(step);
    if gw < 6 || gh < 6 {
        return None;
    }

    let ax0 = (i64::from(aabb.x) - i64::from(origin.0)) as usize;
    let ay0 = (i64::from(aabb.y) - i64::from(origin.1)) as usize;

    // 2. Build raw foreground mask inside the lasso polygon (or inner 92% of AABB).
    let poly: Vec<(i32, i32)> = sample_stroke(lasso, (step * 4).max(4) as i32);
    let mut mask = vec![0u8; gw * gh];
    // Perceptual threshold (~18 RGB units squared in Redmean space ≈ 3 * 18^2 = 972).
    const FG_DIST_SQ: u32 = 950;

    for gy in 0..gh {
        let py = (ay0 + gy * step).min(height as usize - 1);
        let wy = origin.1 + py as i32;
        for gx in 0..gw {
            let px = (ax0 + gx * step).min(width as usize - 1);
            let wx = origin.0 + px as i32;
            if !point_inside_polygon((wx, wy), &poly) {
                continue;
            }
            let c = pixel_bgr(bgra, stride, px, py);
            let min_bg_d = palette
                .iter()
                .map(|&bg| perceptual_dist_sq(c, bg))
                .min()
                .unwrap_or(0);
            if min_bg_d >= FG_DIST_SQ {
                mask[gy * gw + gx] = 1;
            }
        }
    }

    // 3. Morphological closing (radius 2 grid cells) to bridge text characters & icon parts,
    // followed by 1-cell opening to drop single-pixel noise specks.
    let closed = morph_erode(&morph_dilate(&mask, gw, gh, 2), gw, gh, 2);
    let cleaned = morph_dilate(&morph_erode(&closed, gw, gh, 1), gw, gh, 1);

    // 4. Keep connected components that aren't tiny specks and compute tight foreground box.
    let fg_bbox = connected_components_tight_box(&cleaned, gw, gh)?;
    let (gx0, gy0, gx1, gy1) = fg_bbox;

    let raw_left = aabb.x + (gx0 * step) as i32;
    let raw_top = aabb.y + (gy0 * step) as i32;
    let raw_right = (aabb.x + ((gx1 + 1) * step) as i32).min(aabb.right() as i32);
    let raw_bottom = (aabb.y + ((gy1 + 1) * step) as i32).min(aabb.bottom() as i32);
    if raw_right <= raw_left + 6 || raw_bottom <= raw_top + 6 {
        return None;
    }
    let aabb_area = u64::from(aabb.width) * u64::from(aabb.height);
    let tight = Rect::from_points((raw_left, raw_top), (raw_right, raw_bottom));
    let tight_area = u64::from(tight.width) * u64::from(tight.height);
    if tight_area < aabb_area / 25 || tight_area > aabb_area.saturating_mul(98) / 100 {
        return None;
    }

    // Snap any side within ±10px of a sharp border line (e.g. rounded card straight sides),
    // otherwise preserve the exact tight foreground boundary!
    let snap_r = (10 * step).min(16) as i32;
    let sl = snap_edge_x_bgra(bgra, width, height, stride, origin, tight.x, tight.y, tight.bottom() as i32 - 1, snap_r)
        .unwrap_or(tight.x);
    let sr = snap_edge_x_bgra(bgra, width, height, stride, origin, tight.right() as i32, tight.y, tight.bottom() as i32 - 1, snap_r)
        .unwrap_or(tight.right() as i32);
    let st = snap_edge_y_bgra(bgra, width, height, stride, origin, tight.y, tight.x, tight.right() as i32 - 1, snap_r)
        .unwrap_or(tight.y);
    let sb = snap_edge_y_bgra(bgra, width, height, stride, origin, tight.bottom() as i32, tight.x, tight.right() as i32 - 1, snap_r)
        .unwrap_or(tight.bottom() as i32);

    if sr > sl + 6 && sb > st + 6 {
        Rect::from_points((sl, st), (sr, sb)).intersect(image_bounds)
    } else {
        tight.intersect(image_bounds)
    }
}

/// Edge-stopped perceptual flood-fill from points along a scribble/slash stroke,
/// naturally capturing rounded-corner pills, buttons, chat bubbles, and cards.
fn region_grow_scribble_bgra(
    bgra: &[u8],
    width: u32,
    height: u32,
    stride: usize,
    origin: (i32, i32),
    lasso: &[(i32, i32)],
    aabb: Rect,
) -> Option<Rect> {
    let image_bounds = Rect { x: origin.0, y: origin.1, width, height };
    let pad = 220i32;
    let roi = Rect::from_points(
        (aabb.x.saturating_sub(pad), aabb.y.saturating_sub(pad)),
        (
            (aabb.right() + i64::from(pad)).min(i64::from(i32::MAX)) as i32,
            (aabb.bottom() + i64::from(pad)).min(i64::from(i32::MAX)) as i32,
        ),
    )
    .intersect(image_bounds)?;

    let step = if roi.width.max(roi.height) > 700 { 2 } else { 1 } as usize;
    let gw = (roi.width as usize) / step;
    let gh = (roi.height as usize) / step;
    if gw < 8 || gh < 8 {
        return None;
    }

    let rx0 = (i64::from(roi.x) - i64::from(origin.0)) as usize;
    let ry0 = (i64::from(roi.y) - i64::from(origin.1)) as usize;

    let mut visited = vec![0u8; gw * gh];
    let mut queue = std::collections::VecDeque::new();
    let mut min_gx = gw;
    let mut max_gx = 0usize;
    let mut min_gy = gh;
    let mut max_gy = 0usize;
    let mut flooded_cells = 0usize;

    let seeds = sample_stroke(lasso, 12);
    for (sx, sy) in seeds {
        if sx < roi.x || sy < roi.y {
            continue;
        }
        let gx = ((sx - roi.x) as usize) / step;
        let gy = ((sy - roi.y) as usize) / step;
        if gx >= gw || gy >= gh || visited[gy * gw + gx] != 0 {
            continue;
        }
        let seed_color = pixel_bgr(bgra, stride, rx0 + gx * step, ry0 + gy * step);
        visited[gy * gw + gx] = 1;
        queue.push_back((gx, gy, seed_color));

        let mut region_cells = Vec::new();
        while let Some((cx, cy, sc)) = queue.pop_front() {
            region_cells.push((cx, cy));
            if region_cells.len() > (gw * gh * 60) / 100 {
                // Seed landed on the outer page background and leaked everywhere; discard this seed!
                region_cells.clear();
                queue.clear();
                break;
            }
            let curr_c = pixel_bgr(bgra, stride, rx0 + cx * step, ry0 + cy * step);
            for (nx, ny) in [
                (cx.wrapping_sub(1), cy),
                (cx + 1, cy),
                (cx, cy.wrapping_sub(1)),
                (cx, cy + 1),
            ] {
                if nx >= gw || ny >= gh || visited[ny * gw + nx] != 0 {
                    continue;
                }
                let next_c = pixel_bgr(bgra, stride, rx0 + nx * step, ry0 + ny * step);
                // Stop at sharp neighbor edge OR excessive color drift from seed.
                if perceptual_dist_sq(curr_c, next_c) <= 750
                    && perceptual_dist_sq(sc, next_c) <= 3200
                {
                    visited[ny * gw + nx] = 1;
                    queue.push_back((nx, ny, sc));
                }
            }
        }

        if region_cells.len() >= 16 {
            for (cx, cy) in region_cells {
                min_gx = min_gx.min(cx);
                max_gx = max_gx.max(cx);
                min_gy = min_gy.min(cy);
                max_gy = max_gy.max(cy);
                flooded_cells += 1;
            }
        }
    }

    if flooded_cells < 16 || min_gx > max_gx || min_gy > max_gy {
        return None;
    }

    let left = roi.x + (min_gx * step) as i32;
    let top = roi.y + (min_gy * step) as i32;
    let right = roi.x + ((max_gx + 1) * step) as i32;
    let bottom = roi.y + ((max_gy + 1) * step) as i32;
    let rect = Rect::from_points((left, top), (right, bottom)).intersect(image_bounds)?;
    let img_area = u64::from(width) * u64::from(height);
    if u64::from(rect.width) * u64::from(rect.height) > img_area.saturating_mul(60) / 100 {
        return None;
    }
    Some(rect)
}

fn dominant_color_clusters(samples: &[[u8; 3]], max_k: usize) -> Vec<[u8; 3]> {
    // Quantize BGR into 5-bit bins (32x32x32) and merge nearby dominant bins.
    let mut counts = [(0u32, [0u64; 3], 0u16); 64];
    let mut used = 0usize;
    for &c in samples {
        let key = (((c[0] >> 4) as u16) << 8) | (((c[1] >> 4) as u16) << 4) | ((c[2] >> 4) as u16);
        if let Some(slot) = counts[..used].iter_mut().find(|s| s.2 == key) {
            slot.0 += 1;
            slot.1[0] += u64::from(c[0]);
            slot.1[1] += u64::from(c[1]);
            slot.1[2] += u64::from(c[2]);
        } else if used < counts.len() {
            counts[used] = (1, [u64::from(c[0]), u64::from(c[1]), u64::from(c[2])], key);
            used += 1;
        }
    }
    counts[..used].sort_unstable_by(|a, b| b.0.cmp(&a.0));
    let mut out: Vec<[u8; 3]> = Vec::with_capacity(max_k);
    for &(cnt, sum, _) in &counts[..used] {
        if cnt == 0 {
            continue;
        }
        let avg = [
            (sum[0] / u64::from(cnt)) as u8,
            (sum[1] / u64::from(cnt)) as u8,
            (sum[2] / u64::from(cnt)) as u8,
        ];
        if !out.iter().any(|&e| perceptual_dist_sq(e, avg) < 600) {
            out.push(avg);
            if out.len() >= max_k {
                break;
            }
        }
    }
    out
}

fn point_inside_polygon((px, py): (i32, i32), poly: &[(i32, i32)]) -> bool {
    if poly.len() < 3 {
        return true;
    }
    let mut inside = false;
    let mut j = poly.len() - 1;
    for i in 0..poly.len() {
        let (xi, yi) = poly[i];
        let (xj, yj) = poly[j];
        let intersects = ((yi > py) != (yj > py))
            && ((px as i64)
                < (xj - xi) as i64 * (py - yi) as i64 / ((yj - yi) as i64).max(1).min(-1) // handled below
            );
        let _ = intersects;
        if (yi > py) != (yj > py) {
            let dy = (yj - yi) as f32;
            let x_cross = xi as f32 + (xj - xi) as f32 * (py - yi) as f32 / dy;
            if (px as f32) < x_cross {
                inside = !inside;
            }
        }
        j = i;
    }
    inside
}

fn morph_dilate(mask: &[u8], w: usize, h: usize, r: usize) -> Vec<u8> {
    let mut horiz = vec![0u8; w * h];
    for y in 0..h {
        let row = y * w;
        for x in 0..w {
            let x0 = x.saturating_sub(r);
            let x1 = (x + r).min(w - 1);
            if mask[row + x0..=row + x1].contains(&1) {
                horiz[row + x] = 1;
            }
        }
    }
    let mut out = vec![0u8; w * h];
    for y in 0..h {
        let y0 = y.saturating_sub(r);
        let y1 = (y + r).min(h - 1);
        for x in 0..w {
            for ny in y0..=y1 {
                if horiz[ny * w + x] != 0 {
                    out[y * w + x] = 1;
                    break;
                }
            }
        }
    }
    out
}

fn morph_erode(mask: &[u8], w: usize, h: usize, r: usize) -> Vec<u8> {
    let mut horiz = vec![0u8; w * h];
    for y in 0..h {
        let row = y * w;
        for x in 0..w {
            if x < r || x + r >= w {
                continue;
            }
            if mask[row + x - r..=row + x + r].iter().all(|&v| v != 0) {
                horiz[row + x] = 1;
            }
        }
    }
    let mut out = vec![0u8; w * h];
    for y in r..h.saturating_sub(r) {
        for x in 0..w {
            let mut all = true;
            for ny in (y - r)..=(y + r) {
                if horiz[ny * w + x] == 0 {
                    all = false;
                    break;
                }
            }
            if all {
                out[y * w + x] = 1;
            }
        }
    }
    out
}

fn connected_components_tight_box(mask: &[u8], w: usize, h: usize) -> Option<(usize, usize, usize, usize)> {
    let mut seen = vec![0u8; w * h];
    let mut stack = Vec::new();
    let min_cells = ((w * h) / 200).max(4);
    let mut found = false;
    let (mut bx0, mut by0, mut bx1, mut by1) = (w, h, 0usize, 0usize);

    for y in 0..h {
        for x in 0..w {
            let idx = y * w + x;
            if mask[idx] == 0 || seen[idx] != 0 {
                continue;
            }
            seen[idx] = 1;
            stack.push((x, y));
            let mut count = 0usize;
            let (mut cx0, mut cy0, mut cx1, mut cy1) = (x, y, x, y);
            while let Some((px, py)) = stack.pop() {
                count += 1;
                cx0 = cx0.min(px);
                cy0 = cy0.min(py);
                cx1 = cx1.max(px);
                cy1 = cy1.max(py);
                for (nx, ny) in [
                    (px.wrapping_sub(1), py),
                    (px + 1, py),
                    (px, py.wrapping_sub(1)),
                    (px, py + 1),
                ] {
                    if nx < w && ny < h {
                        let nidx = ny * w + nx;
                        if mask[nidx] != 0 && seen[nidx] == 0 {
                            seen[nidx] = 1;
                            stack.push((nx, ny));
                        }
                    }
                }
            }
            if count >= min_cells {
                found = true;
                bx0 = bx0.min(cx0);
                by0 = by0.min(cy0);
                bx1 = bx1.max(cx1);
                by1 = by1.max(cy1);
            }
        }
    }
    found.then_some((bx0, by0, bx1, by1))
}

fn strictly_contains(outer: Rect, inner: Rect) -> bool {
    let margin = 5i64;
    i64::from(outer.x) <= i64::from(inner.x) + margin
        && i64::from(outer.y) <= i64::from(inner.y) + margin
        && outer.right() >= inner.right() - margin
        && outer.bottom() >= inner.bottom() - margin
        && (u64::from(outer.width) * u64::from(outer.height))
            > (u64::from(inner.width) * u64::from(inner.height)) * 5 / 4
}

fn union_rects(rects: &[Rect]) -> Option<Rect> {
    let first = *rects.first()?;
    let (mut left, mut top, mut right, mut bottom) =
        (first.x, first.y, first.right(), first.bottom());
    for r in &rects[1..] {
        left = left.min(r.x);
        top = top.min(r.y);
        right = right.max(r.right());
        bottom = bottom.max(r.bottom());
    }
    Some(Rect {
        x: left,
        y: top,
        width: (right - i64::from(left)).clamp(1, i64::from(u32::MAX)) as u32,
        height: (bottom - i64::from(top)).clamp(1, i64::from(u32::MAX)) as u32,
    })
}

fn fallback_perimeter_snap(
    bgra: &[u8],
    stride: usize,
    image_bounds: Rect,
    origin: (i32, i32),
    aabb: Rect,
) -> Option<Rect> {
    let margin: i32 = 64;
    let search = Rect::from_points(
        (aabb.x.saturating_sub(margin), aabb.y.saturating_sub(margin)),
        (
            (aabb.right() + i64::from(margin)).min(i64::from(i32::MAX)) as i32,
            (aabb.bottom() + i64::from(margin)).min(i64::from(i32::MAX)) as i32,
        ),
    )
    .intersect(image_bounds)?;

    let sx0 = (i64::from(search.x) - i64::from(origin.0)) as usize;
    let sy0 = (i64::from(search.y) - i64::from(origin.1)) as usize;
    let sw = search.width as usize;
    let sh = search.height as usize;
    if sw < 4 || sh < 4 || (sy0 + sh - 1) * stride + (sx0 + sw) * 4 > bgra.len() {
        return Some(aabb);
    }

    let bg = estimate_perimeter_bg(bgra, stride, sx0, sy0, sw, sh);

    let mut left = (i64::from(aabb.x) - i64::from(search.x)) as usize;
    let mut top = (i64::from(aabb.y) - i64::from(search.y)) as usize;
    let mut right = ((aabb.right() - i64::from(search.x)) as usize).min(sw);
    let mut bottom = ((aabb.bottom() - i64::from(search.y)) as usize).min(sh);

    let col_fg = |x: usize, y0: usize, y1: usize| -> usize {
        let mut count = 0usize;
        for y in y0..y1 {
            let off = (sy0 + y) * stride + (sx0 + x) * 4;
            if color_dist_bgra(&bgra[off..off + 4], bg) > 22 {
                count += 1;
            }
        }
        count
    };
    let row_fg = |y: usize, x0: usize, x1: usize| -> usize {
        let mut count = 0usize;
        let row_base = (sy0 + y) * stride;
        for x in x0..x1 {
            let off = row_base + (sx0 + x) * 4;
            if color_dist_bgra(&bgra[off..off + 4], bg) > 22 {
                count += 1;
            }
        }
        count
    };

    let min_col_fg = ((bottom - top) / 40).max(2);
    let min_row_fg = ((right - left) / 40).max(2);

    while left > 0 && col_fg(left, top, bottom) >= min_col_fg && col_fg(left - 1, top, bottom) >= min_col_fg {
        left -= 1;
    }
    while right < sw
        && col_fg(right.saturating_sub(1), top, bottom) >= min_col_fg
        && col_fg(right, top, bottom) >= min_col_fg
    {
        right += 1;
    }
    while top > 0 && row_fg(top, left, right) >= min_row_fg && row_fg(top - 1, left, right) >= min_row_fg {
        top -= 1;
    }
    while bottom < sh
        && row_fg(bottom.saturating_sub(1), left, right) >= min_row_fg
        && row_fg(bottom, left, right) >= min_row_fg
    {
        bottom += 1;
    }

    while left + 8 < right && col_fg(left, top, bottom) < min_col_fg {
        left += 1;
    }
    while right > left + 8 && col_fg(right - 1, top, bottom) < min_col_fg {
        right -= 1;
    }
    while top + 8 < bottom && row_fg(top, left, right) < min_row_fg {
        top += 1;
    }
    while bottom > top + 8 && row_fg(bottom - 1, left, right) < min_row_fg {
        bottom -= 1;
    }

    left = snap_vertical_edge(bgra, stride, sx0, sy0, sw, left, top, bottom);
    right = snap_vertical_edge(bgra, stride, sx0, sy0, sw, right.saturating_sub(1), top, bottom) + 1;
    top = snap_horizontal_edge(bgra, stride, sx0, sy0, sh, top, left, right);
    bottom = snap_horizontal_edge(bgra, stride, sx0, sy0, sh, bottom.saturating_sub(1), left, right) + 1;

    Rect {
        x: search.x + left as i32,
        y: search.y + top as i32,
        width: (right.saturating_sub(left)).max(1) as u32,
        height: (bottom.saturating_sub(top)).max(1) as u32,
    }
    .intersect(image_bounds)
}

fn estimate_perimeter_bg(
    bgra: &[u8],
    stride: usize,
    sx0: usize,
    sy0: usize,
    sw: usize,
    sh: usize,
) -> [u8; 3] {
    let mut bins = vec![0u32; 4096];
    let mut best_bin = 0usize;
    let mut best_count = 0u32;
    let mut record = |x: usize, y: usize| {
        let off = (sy0 + y) * stride + (sx0 + x) * 4;
        let b = (bgra[off] >> 4) as usize;
        let g = (bgra[off + 1] >> 4) as usize;
        let r = (bgra[off + 2] >> 4) as usize;
        let idx = (r << 8) | (g << 4) | b;
        bins[idx] += 1;
        if bins[idx] > best_count {
            best_count = bins[idx];
            best_bin = idx;
        }
    };
    let step_x = (sw / 32).max(1);
    let step_y = (sh / 32).max(1);
    for x in (0..sw).step_by(step_x) {
        record(x, 0);
        record(x, sh - 1);
    }
    for y in (0..sh).step_by(step_y) {
        record(0, y);
        record(sw - 1, y);
    }
    let r = (((best_bin >> 8) & 0xF) * 17) as u8;
    let g = (((best_bin >> 4) & 0xF) * 17) as u8;
    let b = ((best_bin & 0xF) * 17) as u8;
    [b, g, r]
}

#[inline]
fn color_dist_bgra(px: &[u8], bg_bgr: [u8; 3]) -> u32 {
    u32::from(px[0].abs_diff(bg_bgr[0]))
        + u32::from(px[1].abs_diff(bg_bgr[1]))
        + u32::from(px[2].abs_diff(bg_bgr[2]))
}

#[inline]
fn luma(px: &[u8]) -> i32 {
    (i32::from(px[2]) * 77 + i32::from(px[1]) * 150 + i32::from(px[0]) * 29) >> 8
}

fn snap_vertical_edge(
    bgra: &[u8],
    stride: usize,
    sx0: usize,
    sy0: usize,
    sw: usize,
    x_hint: usize,
    y0: usize,
    y1: usize,
) -> usize {
    if sw < 3 || y1 <= y0 + 2 {
        return x_hint;
    }
    let lo = x_hint.saturating_sub(5).max(1);
    let hi = (x_hint + 5).min(sw - 2);
    let span = (y1 - y0) as u64;
    let mut best_x = x_hint;
    let mut best_score = 0u64;
    for x in lo..=hi {
        let mut grad = 0u64;
        for y in y0..y1 {
            let row = (sy0 + y) * stride;
            let a = luma(&bgra[row + (sx0 + x - 1) * 4..row + (sx0 + x - 1) * 4 + 4]);
            let b = luma(&bgra[row + (sx0 + x + 1) * 4..row + (sx0 + x + 1) * 4 + 4]);
            grad += a.abs_diff(b) as u64;
        }
        if grad > span * 12 && grad > best_score {
            best_score = grad;
            best_x = x;
        }
    }
    best_x
}

fn snap_horizontal_edge(
    bgra: &[u8],
    stride: usize,
    sx0: usize,
    sy0: usize,
    sh: usize,
    y_hint: usize,
    x0: usize,
    x1: usize,
) -> usize {
    if sh < 3 || x1 <= x0 + 2 {
        return y_hint;
    }
    let lo = y_hint.saturating_sub(5).max(1);
    let hi = (y_hint + 5).min(sh - 2);
    let span = (x1 - x0) as u64;
    let mut best_y = y_hint;
    let mut best_score = 0u64;
    for y in lo..=hi {
        let row_a = (sy0 + y - 1) * stride;
        let row_b = (sy0 + y + 1) * stride;
        let mut grad = 0u64;
        for x in x0..x1 {
            let a = luma(&bgra[row_a + (sx0 + x) * 4..row_a + (sx0 + x) * 4 + 4]);
            let b = luma(&bgra[row_b + (sx0 + x) * 4..row_b + (sx0 + x) * 4 + 4]);
            grad += a.abs_diff(b) as u64;
        }
        if grad > span * 12 && grad > best_score {
            best_score = grad;
            best_y = y;
        }
    }
    best_y
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paint_card(
        bgra: &mut [u8],
        stride: usize,
        x0: usize,
        y0: usize,
        x1: usize,
        y1: usize,
        fill: [u8; 4],
    ) {
        for y in y0..y1 {
            for x in x0..x1 {
                let off = y * stride + x * 4;
                bgra[off..off + 4].copy_from_slice(&fill);
            }
        }
    }

    fn stroke_card(
        bgra: &mut [u8],
        stride: usize,
        x0: usize,
        y0: usize,
        x1: usize,
        y1: usize,
        border: [u8; 4],
    ) {
        for x in x0..x1 {
            let top = y0 * stride + x * 4;
            let bot = (y1 - 1) * stride + x * 4;
            bgra[top..top + 4].copy_from_slice(&border);
            bgra[bot..bot + 4].copy_from_slice(&border);
        }
        for y in y0..y1 {
            let left = y * stride + x0 * 4;
            let right = y * stride + (x1 - 1) * 4;
            bgra[left..left + 4].copy_from_slice(&border);
            bgra[right..right + 4].copy_from_slice(&border);
        }
    }

    #[test]
    fn lasso_around_two_cards_snaps_to_their_combined_bounds() {
        let (w, h) = (200u32, 160u32);
        let stride = w as usize * 4;
        let mut bgra = vec![250, 250, 250, 255].repeat((w * h) as usize);
        paint_card(&mut bgra, stride, 30, 40, 90, 110, [40, 40, 40, 255]);
        paint_card(&mut bgra, stride, 100, 40, 160, 110, [60, 50, 40, 255]);

        let lasso = vec![(38, 46), (170, 48), (168, 122), (35, 118)];
        let snapped = snap_lasso_bgra(&bgra, w, h, stride, (0, 0), &lasso).unwrap();

        assert!((snapped.x - 30).abs() <= 2, "left={} expected ~30", snapped.x);
        assert!((snapped.y - 40).abs() <= 2, "top={} expected ~40", snapped.y);
        assert!((snapped.right() - 160).abs() <= 2, "right={} expected ~160", snapped.right());
        assert!((snapped.bottom() - 110).abs() <= 2, "bottom={} expected ~110", snapped.bottom());
    }

    #[test]
    fn game_card_grid_lasso_snaps_to_touched_cards_not_outer_frame() {
        let (w, h) = (640u32, 440u32);
        let stride = w as usize * 4;
        let mut bgra = vec![16, 12, 10, 255].repeat((w * h) as usize);

        // Outer yellow frame surrounding the whole card grid
        stroke_card(&mut bgra, stride, 40, 30, 600, 400, [60, 190, 220, 255]);

        // Top row: 4 hero cards (cyan border)
        let top_cards = [
            (60, 50, 185, 200),
            (198, 50, 323, 200),
            (336, 50, 461, 200),
            (474, 50, 580, 200),
        ];
        // Bottom row: 5 hero cards (pink/red border)
        let bot_cards = [
            (60, 220, 155, 380),
            (168, 220, 263, 380),
            (276, 220, 371, 380),
            (384, 220, 479, 380),
            (492, 220, 580, 380),
        ];
        for (x0, y0, x1, y1) in top_cards {
            paint_card(&mut bgra, stride, x0, y0, x1, y1, [90, 65, 45, 255]);
            stroke_card(&mut bgra, stride, x0, y0, x1, y1, [255, 184, 0, 255]);
        }
        for (x0, y0, x1, y1) in bot_cards {
            paint_card(&mut bgra, stride, x0, y0, x1, y1, [70, 45, 75, 255]);
            stroke_card(&mut bgra, stride, x0, y0, x1, y1, [120, 80, 240, 255]);
        }

        // Stroke through top cards 1..=4 and bottom cards 1..=4, crossing the dark gap
        let lasso = vec![
            (120, 160),
            (250, 120),
            (400, 95),
            (510, 140),
            (430, 310),
            (320, 300),
            (210, 270),
            (110, 260),
            (120, 160),
        ];
        let snapped = snap_lasso_bgra(&bgra, w, h, stride, (0, 0), &lasso).unwrap();
        assert!((snapped.x - 60).abs() <= 2, "left={} expected ~60", snapped.x);
        assert!((snapped.y - 50).abs() <= 2, "top={} expected ~50", snapped.y);
        assert!((snapped.right() - 580).abs() <= 2, "right={} expected ~580", snapped.right());
        assert!((snapped.bottom() - 380).abs() <= 2, "bottom={} expected ~380", snapped.bottom());

        // Stroke touching ONLY top card 2 and bottom card 2 -> should NOT include top card 3/4 or outer frame!
        let partial = vec![(240, 120), (220, 290)];
        let snapped_partial = snap_lasso_bgra(&bgra, w, h, stride, (0, 0), &partial).unwrap();
        assert!((snapped_partial.x - 168).abs() <= 2, "left={} expected ~168", snapped_partial.x);
        assert!((snapped_partial.y - 50).abs() <= 2, "top={} expected ~50", snapped_partial.y);
        assert!((snapped_partial.right() - 323).abs() <= 2, "right={} expected ~323", snapped_partial.right());
        assert!((snapped_partial.bottom() - 380).abs() <= 2, "bottom={} expected ~380", snapped_partial.bottom());
    }

    #[test]
    fn magnetic_edge_snap_locks_onto_sharp_panel_borders() {
        let (w, h) = (400u32, 300u32);
        let stride = (w as usize) * 4;
        let mut bgra = vec![240u8; stride * h as usize];
        // Draw a distinct dark panel at x=100..280, y=60..220
        paint_card(&mut bgra, stride, 100, 60, 280, 220, [40, 45, 55, 255]);

        // Cursor slightly off each border should snap cleanly onto 100, 280, 60, 220.
        let sx_l = snap_edge_x_bgra(&bgra, w, h, stride, (0, 0), 109, 70, 210, 20).unwrap();
        let sx_r = snap_edge_x_bgra(&bgra, w, h, stride, (0, 0), 271, 70, 210, 20).unwrap();
        let sy_t = snap_edge_y_bgra(&bgra, w, h, stride, (0, 0), 52, 110, 270, 20).unwrap();
        let sy_b = snap_edge_y_bgra(&bgra, w, h, stride, (0, 0), 228, 110, 270, 20).unwrap();
        assert!((sx_l - 100).abs() <= 1, "sx_l={sx_l}");
        assert!((sx_r - 280).abs() <= 1, "sx_r={sx_r}");
        assert!((sy_t - 60).abs() <= 1, "sy_t={sy_t}");
        assert!((sy_b - 220).abs() <= 1, "sy_b={sy_b}");

        // Refining a rough rectangle around the panel snaps all 4 sides cleanly.
        let rough = Rect::from_points((88, 49), (292, 232));
        let refined = refine_rect_edges_bgra(&bgra, w, h, stride, (0, 0), rough, 24).unwrap();
        assert!((refined.x - 100).abs() <= 1);
        assert!((refined.y - 60).abs() <= 1);
        assert!((refined.right() - 280).abs() <= 1);
        assert!((refined.bottom() - 220).abs() <= 1);
    }

    #[test]
    fn segments_rounded_pill_and_irregular_cluster_via_encircling_and_scribble() {
        let (w, h) = (420u32, 300u32);
        let stride = (w as usize) * 4;
        // Soft light-gray webpage background
        let mut bgra = vec![238u8; stride * h as usize];

        // Draw a rounded pill / chat bubble (x=110..310, y=90..190, corner radius=28px!)
        for y in 90..190i32 {
            for x in 110..310i32 {
                let cx = x.clamp(110 + 28, 310 - 28);
                let cy = y.clamp(90 + 28, 190 - 28);
                let d2 = (x - cx) * (x - cx) + (y - cy) * (y - cy);
                if d2 <= 28 * 28 {
                    let off = (y as usize) * stride + (x as usize) * 4;
                    bgra[off..off + 4].copy_from_slice(&[245, 135, 45, 255]);
                }
            }
        }

        // 1. Loose circle drawn generously outside the rounded chat bubble
        let loop_lasso = vec![
            (75, 65),
            (210, 58),
            (345, 70),
            (350, 215),
            (205, 225),
            (72, 210),
            (75, 65),
        ];
        let snapped = snap_lasso_bgra(&bgra, w, h, stride, (0, 0), &loop_lasso).unwrap();
        assert!((snapped.x - 110).abs() <= 6, "left={}", snapped.x);
        assert!((snapped.y - 90).abs() <= 6, "top={}", snapped.y);
        assert!((snapped.right() - 310).abs() <= 6, "right={}", snapped.right());
        assert!((snapped.bottom() - 190).abs() <= 6, "bottom={}", snapped.bottom());

        // 2. Quick short slash right across the middle of the rounded pill
        let slash = vec![(170, 125), (245, 155)];
        let slashed = snap_lasso_bgra(&bgra, w, h, stride, (0, 0), &slash).unwrap();
        assert!((slashed.x - 110).abs() <= 4, "slash left={}", slashed.x);
        assert!((slashed.y - 90).abs() <= 4, "slash top={}", slashed.y);
        assert!((slashed.right() - 310).abs() <= 4, "slash right={}", slashed.right());
        assert!((slashed.bottom() - 190).abs() <= 4, "slash bottom={}", slashed.bottom());
    }
}
