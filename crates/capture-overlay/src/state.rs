use capture_core::Rect;
use capture_platform::WindowInfo;

use crate::{OverlayAction, OverlayOutcome};

pub(super) type Point = (i32, i32);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum OverlayPhase {
    Hovering,
    DraggingNew { anchor_x: i32, anchor_y: i32, current_x: i32, current_y: i32, moved: bool },
    Selected { rect: Rect },
    Resizing { handle: ResizeHandle, origin_rect: Rect, anchor_x: i32, anchor_y: i32 },
    Moving { origin_rect: Rect, anchor_x: i32, anchor_y: i32 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ResizeHandle {
    NorthWest, North, NorthEast, East, SouthEast, South, SouthWest, West,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ActionButton {
    Copy, Save, Cancel,
}

#[derive(Clone, Copy)]
pub(super) enum Key {
    Escape, Enter, Copy, Save, Arrow(i32, i32),
}

pub(super) struct Toolbar {
    pub rect: Rect,
}

impl Toolbar {
    pub fn new(selection: Rect, bounds: Rect) -> Self {
        let width = bounds.width.min(324);
        let height = bounds.height.min(40);
        let x = i64::from(selection.x) + (i64::from(selection.width) - i64::from(width)) / 2;
        let below = selection.bottom() + 8;
        let y = if below + i64::from(height) <= bounds.bottom() {
            below
        } else {
            i64::from(selection.y) - 8 - i64::from(height)
        };
        Self { rect: Rect {
            x: x.clamp(i64::from(bounds.x), bounds.right() - i64::from(width)) as i32,
            y: y.clamp(i64::from(bounds.y), bounds.bottom() - i64::from(height)) as i32,
            width, height,
        } }
    }

    pub fn buttons(&self) -> [(ActionButton, Rect); 3] {
        let buttons = [ActionButton::Copy, ActionButton::Save, ActionButton::Cancel];
        std::array::from_fn(|index| {
                let i = index as u32;
                let button = buttons[index];
                let start = self.rect.width * i / 3;
                let end = self.rect.width * (i + 1) / 3;
                (button, Rect { x: self.rect.x + start as i32, width: end - start, ..self.rect })
            })
    }

    fn hit(&self, point: Point) -> Option<ActionButton> {
        self.buttons().into_iter().find_map(|(button, rect)| {
            rect.contains(point.0, point.1).then_some(button)
        })
    }
}

pub(super) fn handles(rect: Rect) -> [(ResizeHandle, Point); 8] {
    use ResizeHandle::*;
    let (left, top) = (rect.x, rect.y);
    let (right, bottom) = ((rect.right() - 1) as i32, (rect.bottom() - 1) as i32);
    let (mid_x, mid_y) = (((i64::from(left) + i64::from(right)) / 2) as i32, ((i64::from(top) + i64::from(bottom)) / 2) as i32);
    [
        (NorthWest, (left, top)), (North, (mid_x, top)), (NorthEast, (right, top)),
        (East, (right, mid_y)), (SouthEast, (right, bottom)), (South, (mid_x, bottom)),
        (SouthWest, (left, bottom)), (West, (left, mid_y)),
    ]
}

pub(super) fn hit_handle(rect: Rect, point: Point) -> Option<ResizeHandle> {
    handles(rect).into_iter()
        .filter_map(|(handle, (x, y))| {
            let (dx, dy) = (point.0.abs_diff(x), point.1.abs_diff(y));
            (dx <= 5 && dy <= 5).then(|| (dx * dx + dy * dy, handle))
        })
        .min_by_key(|(distance, _)| *distance)
        .map(|(_, handle)| handle)
}

pub(super) struct State<'a> {
    pub phase: OverlayPhase,
    pub cursor: Point,
    bounds: Rect,
    monitors: &'a [Rect],
    windows: &'a [WindowInfo],
    anchor_snap: Option<Rect>,
}

impl<'a> State<'a> {
    pub fn new(bounds: Rect, monitors: &'a [Rect], windows: &'a [WindowInfo], cursor: Point) -> Self {
        Self { phase: OverlayPhase::Hovering, cursor, bounds, monitors, windows, anchor_snap: None }
    }

    fn snapped(&self) -> Option<Rect> {
        self.windows.iter()
            .filter(|w| w.rect.contains(self.cursor.0, self.cursor.1))
            .min_by_key(|w| w.z_order)
            .and_then(|w| w.rect.intersect(self.bounds))
    }

    pub fn selection(&self) -> Option<Rect> {
        match self.phase {
            OverlayPhase::Hovering => self.snapped(),
            OverlayPhase::DraggingNew { moved: false, .. } => self.anchor_snap,
            OverlayPhase::DraggingNew { anchor_x, anchor_y, current_x, current_y, .. } => {
                Rect::from_points((anchor_x, anchor_y), (current_x, current_y)).intersect(self.bounds)
            }
            OverlayPhase::Selected { rect } => Some(rect),
            OverlayPhase::Moving { origin_rect, anchor_x, anchor_y } => {
                Some(translate(origin_rect, self.bounds, delta(self.cursor, (anchor_x, anchor_y))))
            }
            OverlayPhase::Resizing { handle, origin_rect, anchor_x, anchor_y } => {
                Some(resize(origin_rect, self.bounds, handle, delta(self.cursor, (anchor_x, anchor_y))))
            }
        }
    }

    pub fn toolbar(&self) -> Option<Toolbar> {
        let OverlayPhase::Selected { rect } = self.phase else { return None };
        let monitor = self.monitors.iter().copied()
            .filter_map(|monitor| {
                let overlap = rect.intersect(monitor)?;
                Some((u64::from(overlap.width) * u64::from(overlap.height), monitor))
            })
            .max_by_key(|(area, _)| *area)
            .map_or(self.bounds, |(_, monitor)| monitor);
        Some(Toolbar::new(rect, monitor))
    }

    pub fn toolbar_hit(&self) -> Option<ActionButton> {
        self.toolbar()?.hit(self.cursor)
    }

    pub fn left_down(&mut self, point: Point, double: bool) -> Option<OverlayOutcome> {
        self.cursor = point;
        let (anchor_x, anchor_y) = point;
        self.anchor_snap = None;
        match self.phase {
            OverlayPhase::Selected { rect } => {
                if let Some(button) = self.toolbar_hit() {
                    return Some(match button {
                        ActionButton::Copy => confirm(rect, OverlayAction::CopyToClipboard),
                        ActionButton::Save => confirm(rect, OverlayAction::SaveAndCopy),
                        ActionButton::Cancel => OverlayOutcome::Cancelled,
                    });
                }
                let inside = rect.contains(anchor_x, anchor_y);
                if double && inside {
                    return Some(confirm(rect, OverlayAction::CopyToClipboard));
                }
                if let Some(handle) = hit_handle(rect, point) {
                    self.phase = OverlayPhase::Resizing { handle, origin_rect: rect, anchor_x, anchor_y };
                    return None;
                }
                if inside {
                    self.phase = OverlayPhase::Moving { origin_rect: rect, anchor_x, anchor_y };
                    return None;
                }
            }
            OverlayPhase::Hovering => self.anchor_snap = self.snapped(),
            _ => return None,
        }
        self.phase = OverlayPhase::DraggingNew {
            anchor_x, anchor_y, current_x: anchor_x, current_y: anchor_y, moved: false,
        };
        None
    }

    pub fn mouse_move(&mut self, point: Point) {
        self.cursor = point;
        if let OverlayPhase::DraggingNew { anchor_x, anchor_y, current_x, current_y, moved } = &mut self.phase {
            (*current_x, *current_y) = point;
            *moved |= anchor_x.abs_diff(point.0).max(anchor_y.abs_diff(point.1)) >= 4;
        }
    }

    pub fn left_up(&mut self, point: Point) {
        self.mouse_move(point);
        if self.is_dragging() {
            self.phase = self.selection().map_or(OverlayPhase::Hovering, |rect| OverlayPhase::Selected { rect });
            self.anchor_snap = None;
        }
    }

    pub fn is_dragging(&self) -> bool {
        matches!(self.phase, OverlayPhase::DraggingNew { .. } | OverlayPhase::Moving { .. } | OverlayPhase::Resizing { .. })
    }

    pub fn cancel(&mut self) -> Option<OverlayOutcome> {
        if self.phase == OverlayPhase::Hovering {
            return Some(OverlayOutcome::Cancelled);
        }
        self.phase = OverlayPhase::Hovering;
        self.anchor_snap = None;
        None
    }

    pub fn key(&mut self, key: Key, shift: bool) -> Option<OverlayOutcome> {
        if matches!(key, Key::Escape) {
            return self.cancel();
        }
        let OverlayPhase::Selected { rect } = self.phase else { return None };
        match key {
            Key::Enter | Key::Copy => Some(confirm(rect, OverlayAction::CopyToClipboard)),
            Key::Save => Some(confirm(rect, OverlayAction::SaveAndCopy)),
            Key::Arrow(x, y) => {
                let step = if shift { 10 } else { 1 };
                self.phase = OverlayPhase::Selected {
                    rect: translate(rect, self.bounds, (i64::from(x) * step, i64::from(y) * step)),
                };
                None
            }
            Key::Escape => unreachable!(),
        }
    }
}

fn confirm(region: Rect, action: OverlayAction) -> OverlayOutcome {
    OverlayOutcome::Confirmed { region, action }
}

fn delta(point: Point, anchor: Point) -> (i64, i64) {
    (i64::from(point.0) - i64::from(anchor.0), i64::from(point.1) - i64::from(anchor.1))
}

fn translate(rect: Rect, bounds: Rect, (dx, dy): (i64, i64)) -> Rect {
    Rect {
        x: (i64::from(rect.x) + dx).clamp(i64::from(bounds.x), bounds.right() - i64::from(rect.width)) as i32,
        y: (i64::from(rect.y) + dy).clamp(i64::from(bounds.y), bounds.bottom() - i64::from(rect.height)) as i32,
        ..rect
    }
}

fn resize(rect: Rect, bounds: Rect, handle: ResizeHandle, (dx, dy): (i64, i64)) -> Rect {
    use ResizeHandle::*;
    let (mut left, mut top, mut right, mut bottom) = (i64::from(rect.x), i64::from(rect.y), rect.right(), rect.bottom());
    if matches!(handle, NorthWest | West | SouthWest) {
        left = (left + dx).clamp(i64::from(bounds.x), right - 1);
    }
    if matches!(handle, NorthEast | East | SouthEast) {
        right = (right + dx).clamp(left + 1, bounds.right());
    }
    if matches!(handle, NorthWest | North | NorthEast) {
        top = (top + dy).clamp(i64::from(bounds.y), bottom - 1);
    }
    if matches!(handle, SouthWest | South | SouthEast) {
        bottom = (bottom + dy).clamp(top + 1, bounds.bottom());
    }
    Rect { x: left as i32, y: top as i32, width: (right - left) as u32, height: (bottom - top) as u32 }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BOUNDS: Rect = Rect { x: -500, y: -200, width: 1000, height: 600 };

    fn rect(x: i32, y: i32, right: i32, bottom: i32) -> Rect {
        Rect::from_points((x, y), (right, bottom))
    }

    fn selected(rect: Rect) -> State<'static> {
        let mut state = State::new(BOUNDS, &[BOUNDS], &[], (rect.x, rect.y));
        state.phase = OverlayPhase::Selected { rect };
        state
    }

    #[test]
    fn snap_picks_topmost_window_and_click_locks_it() {
        let behind = rect(-25, -25, 80, 80);
        let top = rect(-20, -20, 25, 25);
        let windows = [
            WindowInfo { id: 1, title: String::new(), rect: behind, z_order: 3 },
            WindowInfo { id: 2, title: String::new(), rect: top, z_order: 0 },
        ];
        let mut state = State::new(BOUNDS, &[BOUNDS], &windows, (0, 0));
        assert_eq!(state.selection(), Some(top));
        state.mouse_move((26, 0));
        assert_eq!(state.selection(), Some(behind));
        state.left_down((0, 0), false);
        state.left_up((3, 3));
        assert_eq!(state.phase, OverlayPhase::Selected { rect: top });
        assert_eq!(state.left_down((3, 3), true), Some(confirm(top, OverlayAction::CopyToClipboard)));
    }

    #[test]
    fn drag_crosses_negative_coordinates_and_clamps_on_release() {
        let mut state = State::new(BOUNDS, &[BOUNDS], &[], (-50, -30));
        state.left_down((-50, -30), false);
        state.mouse_move((-46, -26));
        assert_eq!(state.selection(), Some(rect(-50, -30, -46, -26)));
        state.left_up((560, 80));
        assert_eq!(state.selection(), Some(rect(-50, -30, 500, 80)));
        state.left_down((-80, 90), false);
        state.left_up((-40, 90));
        assert_eq!(state.phase, OverlayPhase::Hovering);
    }

    #[test]
    fn all_handles_change_their_own_edges() {
        let origin = rect(-100, -80, 50, 10);
        let expected = [
            rect(-90, -75, 50, 10), rect(-100, -75, 50, 10), rect(-100, -75, 60, 10),
            rect(-100, -80, 60, 10), rect(-100, -80, 60, 15), rect(-100, -80, 50, 15),
            rect(-90, -80, 50, 15), rect(-90, -80, 50, 10),
        ];
        for ((handle, (x, y)), expected) in handles(origin).into_iter().zip(expected) {
            let mut state = selected(origin);
            state.left_down((x, y), false);
            assert!(matches!(state.phase, OverlayPhase::Resizing { handle: actual, .. } if actual == handle));
            state.left_up((x + 10, y + 5));
            assert_eq!(state.phase, OverlayPhase::Selected { rect: expected });
        }
        assert_eq!(resize(origin, BOUNDS, ResizeHandle::NorthWest, (900, 900)), rect(49, 9, 50, 10));
    }

    #[test]
    fn move_and_arrow_keys_clamp_without_shrinking() {
        let mut state = selected(rect(0, 0, 100, 80));
        state.left_down((50, 40), false);
        state.left_up((2000, -900));
        assert_eq!(state.selection(), Some(rect(400, -200, 500, -120)));
        state.key(Key::Arrow(1, 0), true);
        state.key(Key::Arrow(-1, 0), false);
        state.key(Key::Arrow(0, 1), true);
        let expected = rect(399, -190, 499, -110);
        assert_eq!(state.selection(), Some(expected));
        assert_eq!(state.key(Key::Enter, false), Some(confirm(expected, OverlayAction::CopyToClipboard)));
        assert_eq!(state.key(Key::Copy, false), Some(confirm(expected, OverlayAction::CopyToClipboard)));
        assert_eq!(state.key(Key::Save, false), Some(confirm(expected, OverlayAction::SaveAndCopy)));
    }

    #[test]
    fn escape_and_right_click_clear_before_cancelling() {
        let mut state = selected(rect(0, 0, 100, 80));
        state.left_down((50, 40), false);
        assert!(state.is_dragging());
        assert_eq!(state.cancel(), None);
        assert_eq!(state.phase, OverlayPhase::Hovering);
        assert_eq!(state.cancel(), Some(OverlayOutcome::Cancelled));
        state = selected(rect(0, 0, 100, 80));
        state.left_down((0, 0), false);
        assert_eq!(state.key(Key::Escape, false), None);
        assert_eq!(state.phase, OverlayPhase::Hovering);
        assert_eq!(state.key(Key::Escape, false), Some(OverlayOutcome::Cancelled));
    }

    #[test]
    fn toolbar_flips_clamps_and_dispatches_each_button() {
        let selection = rect(360, 340, 500, 400);
        let mut state = selected(selection);
        let toolbar = state.toolbar().unwrap();
        assert!(toolbar.rect.bottom() < i64::from(selection.y));
        assert_eq!(toolbar.rect.right(), BOUNDS.right());
        for ((button, area), (expected_button, expected)) in toolbar.buttons().into_iter().zip([
            (ActionButton::Copy, confirm(selection, OverlayAction::CopyToClipboard)),
            (ActionButton::Save, confirm(selection, OverlayAction::SaveAndCopy)),
            (ActionButton::Cancel, OverlayOutcome::Cancelled),
        ]) {
            assert_eq!(button, expected_button);
            state.mouse_move((area.x, area.y));
            assert_eq!(state.toolbar_hit(), Some(button));
            assert_eq!(state.left_down((area.x, area.y), false), Some(expected));
        }
        let toolbar = Toolbar::new(rect(-500, -180, -490, -130), BOUNDS);
        assert_eq!((toolbar.rect.x, toolbar.rect.y), (-500, -122));
    }
}
