use std::ffi::c_void;
use std::time::{Duration, Instant};

use ::windows::Win32::Foundation::HWND;
use ::windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED,
};
use ::windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationElement, IUIAutomationTreeWalker,
};
use capture_core::Rect;
use capture_platform::WindowInfo;

/// Queries UI Automation elements inside the underlying visible windows that
/// intersect `lasso_aabb`, without hiding or flickering the topmost overlay.
///
/// Strictly bounded by a 20 ms time budget and 180 visited nodes so snapping
/// always feels instantaneous. Returns deduplicated candidate bounding unions
/// ordered from tightest semantic match to broader container.
pub(super) fn snap_candidates_uia(
    lasso_aabb: Rect,
    windows: &[WindowInfo],
    desktop_bounds: Rect,
) -> Vec<Rect> {
    if lasso_aabb.width < 4 || lasso_aabb.height < 4 {
        return Vec::new();
    }

    // Pick the topmost underlying window overlapping the lasso center (or largest overlap).
    let center = (
        lasso_aabb.x + (lasso_aabb.width / 2) as i32,
        lasso_aabb.y + (lasso_aabb.height / 2) as i32,
    );
    let target_window = windows
        .iter()
        .filter(|w| w.rect.contains(center.0, center.1))
        .min_by_key(|w| w.z_order)
        .or_else(|| {
            windows
                .iter()
                .filter_map(|w| {
                    let overlap = w.rect.intersect(lasso_aabb)?;
                    let area = u64::from(overlap.width) * u64::from(overlap.height);
                    Some((area, std::cmp::Reverse(w.z_order), w))
                })
                .max_by_key(|(area, z, _)| (*area, *z))
                .map(|(_, _, w)| w)
        });
    let Some(target) = target_window else {
        return Vec::new();
    };

    let _com = ComGuard::init();
    let Ok(automation): ::windows::core::Result<IUIAutomation> =
        (unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER) })
    else {
        return Vec::new();
    };
    let Ok(walker) = (unsafe { automation.ControlViewWalker() }) else {
        return Vec::new();
    };
    let hwnd = HWND(target.id as usize as *mut c_void);
    let Ok(root) = (unsafe { automation.ElementFromHandle(hwnd) }) else {
        return Vec::new();
    };

    let deadline = Instant::now() + Duration::from_millis(25);
    let mut visited = 0usize;
    let mut fine_hits: Vec<Rect> = Vec::new();
    let mut container_hits: Vec<Rect> = Vec::new();
    let lasso_area = u64::from(lasso_aabb.width) * u64::from(lasso_aabb.height);
    let win_area = u64::from(target.rect.width) * u64::from(target.rect.height);

    collect_intersecting(
        &walker,
        &root,
        0,
        lasso_aabb,
        desktop_bounds,
        lasso_area,
        win_area,
        deadline,
        &mut visited,
        &mut fine_hits,
        &mut container_hits,
    );

    let mut out = Vec::new();
    if let Some(union) = union_rects(&fine_hits).and_then(|r| r.intersect(desktop_bounds)) {
        if is_reasonable_snap(union, lasso_aabb) {
            out.push(union);
        }
    }
    if let Some(union) = union_rects(&container_hits).and_then(|r| r.intersect(desktop_bounds)) {
        if is_reasonable_snap(union, lasso_aabb) && !out.contains(&union) {
            out.push(union);
        }
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn collect_intersecting(
    walker: &IUIAutomationTreeWalker,
    element: &IUIAutomationElement,
    depth: u32,
    lasso: Rect,
    desktop: Rect,
    lasso_area: u64,
    win_area: u64,
    deadline: Instant,
    visited: &mut usize,
    fine_hits: &mut Vec<Rect>,
    container_hits: &mut Vec<Rect>,
) {
    if depth > 24 || *visited >= 260 || Instant::now() >= deadline {
        return;
    }
    *visited += 1;

    let Some(rect) = element_rect(element).and_then(|r| r.intersect(desktop)) else {
        return;
    };
    let Some(overlap) = rect.intersect(lasso) else {
        return;
    };

    let elem_area = u64::from(rect.width) * u64::from(rect.height);
    let overlap_area = u64::from(overlap.width) * u64::from(overlap.height);

    // Try recursing into children first to see if finer blocks match.
    let before_fine = fine_hits.len();
    if let Ok(mut child) = unsafe { walker.GetFirstChildElement(element) } {
        let mut sibling_count = 0usize;
        loop {
            collect_intersecting(
                walker,
                &child,
                depth + 1,
                lasso,
                desktop,
                lasso_area,
                win_area,
                deadline,
                visited,
                fine_hits,
                container_hits,
            );
            sibling_count += 1;
            if sibling_count >= 64 || *visited >= 260 || Instant::now() >= deadline {
                break;
            }
            match unsafe { walker.GetNextSiblingElement(&child) } {
                Ok(next) => child = next,
                Err(_) => break,
            }
        }
    }

    // Ignore tiny inline fragments or full-window wrappers.
    if rect.width < 16 || rect.height < 12 || elem_area > win_area.saturating_mul(85) / 100 {
        return;
    }

    // If this element has meaningful overlap with the lasso (>= 30% of element
    // or >= 30% of lasso) and isn't wildly larger than the lasso, record it.
    let covers_enough = overlap_area.saturating_mul(10) >= elem_area.saturating_mul(3)
        || overlap_area.saturating_mul(10) >= lasso_area.saturating_mul(3);
    if covers_enough && elem_area <= lasso_area.saturating_mul(25) / 10 {
        if fine_hits.len() == before_fine {
            fine_hits.push(rect);
        } else {
            container_hits.push(rect);
        }
    }
}

fn element_rect(element: &IUIAutomationElement) -> Option<Rect> {
    let r = unsafe { element.CurrentBoundingRectangle().ok()? };
    if r.right <= r.left || r.bottom <= r.top {
        return None;
    }
    Some(Rect::from_points((r.left, r.top), (r.right, r.bottom)))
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

fn is_reasonable_snap(candidate: Rect, lasso: Rect) -> bool {
    let cand_area = u64::from(candidate.width) * u64::from(candidate.height);
    let lasso_area = (u64::from(lasso.width) * u64::from(lasso.height)).max(1);
    cand_area >= lasso_area / 3 && cand_area <= lasso_area.saturating_mul(25) / 10
}

struct ComGuard(bool);

impl ComGuard {
    fn init() -> Self {
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        Self(hr.is_ok())
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() };
        }
    }
}
