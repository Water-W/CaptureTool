use capture_core::{Annotation, Color, Rect};
use capture_platform::WindowInfo;

use crate::{OverlayAction, OverlayOutcome};

pub(super) type Point = (i32, i32);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum AnnotationTool {
    Rect,
    Ellipse,
    Arrow,
    Brush,
    Highlighter,
    Step,
    Mosaic,
    Text,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum StrokeSize {
    Small,
    Medium,
    Large,
}

impl StrokeSize {
    pub const fn stroke_px(self) -> u32 {
        match self {
            Self::Small => 2,
            Self::Medium => 4,
            Self::Large => 8,
        }
    }

    pub const fn mosaic_block_px(self) -> u32 {
        match self {
            Self::Small => 8,
            Self::Medium => 12,
            Self::Large => 18,
        }
    }

    pub const fn font_size_px(self) -> u32 {
        match self {
            Self::Small => 18,
            Self::Medium => 26,
            Self::Large => 36,
        }
    }

    pub const fn highlighter_px(self) -> u32 {
        match self {
            Self::Small => 14,
            Self::Medium => 22,
            Self::Large => 32,
        }
    }

    pub const fn step_radius_px(self) -> u32 {
        match self {
            Self::Small => 12,
            Self::Medium => 16,
            Self::Large => 22,
        }
    }

    pub const fn step(self, delta: i32) -> Self {
        match (self, delta > 0, delta < 0) {
            (Self::Small, true, _) => Self::Medium,
            (Self::Medium, true, _) => Self::Large,
            (Self::Large, _, true) => Self::Medium,
            (Self::Medium, _, true) => Self::Small,
            _ => self,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum OverlayPhase {
    Hovering,
    DraggingNew { anchor_x: i32, anchor_y: i32, current_x: i32, current_y: i32, moved: bool },
    Selected { rect: Rect },
    Resizing { handle: ResizeHandle, origin_rect: Rect, anchor_x: i32, anchor_y: i32 },
    Moving { origin_rect: Rect, anchor_x: i32, anchor_y: i32 },
    Drawing {
        selection: Rect,
        tool: AnnotationTool,
        anchor: Point,
        current: Point,
        points: Vec<Point>,
    },
    EditingText {
        selection: Rect,
        origin: Point,
        text: String,
    },
    Lasso {
        anchor: Point,
        points: Vec<Point>,
        moved: bool,
        was_hovering: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ResizeHandle {
    NorthWest, North, NorthEast, East, SouthEast, South, SouthWest, West,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ToolbarButton {
    Tool(AnnotationTool),
    Undo,
    Redo,
    Ocr,
    Pin,
    Record,
    Tutorial,
    Long,
    Copy,
    Save,
    Cancel,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum StyleButton {
    Color(usize),
    Size(StrokeSize),
}

#[derive(Clone, Copy)]
pub(super) enum Key {
    Escape,
    Enter,
    Backspace,
    Copy,
    Save,
    Pin,
    Ocr,
    Record,
    Tutorial,
    Long,
    Undo,
    Redo,
    Tool(AnnotationTool),
    Arrow(i32, i32),
}

pub(super) struct Toolbar {
    pub rect: Rect,
    pub placed_below: bool,
}

impl Toolbar {
    const BUTTONS: [(ToolbarButton, u32); 18] = [
        (ToolbarButton::Tool(AnnotationTool::Rect), 42),
        (ToolbarButton::Tool(AnnotationTool::Ellipse), 42),
        (ToolbarButton::Tool(AnnotationTool::Arrow), 42),
        (ToolbarButton::Tool(AnnotationTool::Brush), 42),
        (ToolbarButton::Tool(AnnotationTool::Highlighter), 42),
        (ToolbarButton::Tool(AnnotationTool::Step), 42),
        (ToolbarButton::Tool(AnnotationTool::Mosaic), 44),
        (ToolbarButton::Tool(AnnotationTool::Text), 42),
        (ToolbarButton::Undo, 42),
        (ToolbarButton::Redo, 42),
        (ToolbarButton::Ocr, 44),
        (ToolbarButton::Pin, 44),
        (ToolbarButton::Record, 44),
        (ToolbarButton::Tutorial, 44),
        (ToolbarButton::Long, 50),
        (ToolbarButton::Copy, 46),
        (ToolbarButton::Save, 46),
        (ToolbarButton::Cancel, 48),
    ];
    const TOTAL_WEIGHT: u32 =
        42 + 42 + 42 + 42 + 42 + 42 + 44 + 42 + 42 + 42 + 44 + 44 + 44 + 44 + 50 + 46 + 46 + 48;
    const HEIGHT: u32 = 40;

    pub fn new(selection: Rect, bounds: Rect, scale: f32) -> Self {
        let scale = scale.clamp(1.0, 3.0);
        let scaled_w = (Self::TOTAL_WEIGHT as f32 * scale).round() as u32;
        let scaled_h = (Self::HEIGHT as f32 * scale).round() as u32;
        let gap = (10.0 * scale).round() as i64;
        let width = bounds.width.min(scaled_w);
        let height = bounds.height.min(scaled_h);
        let x = i64::from(selection.x) + (i64::from(selection.width) - i64::from(width)) / 2;
        let below = selection.bottom() + gap;
        let placed_below = below + i64::from(height) <= bounds.bottom();
        let y = if placed_below {
            below
        } else {
            i64::from(selection.y) - gap - i64::from(height)
        };
        Self {
            rect: Rect {
                x: x.clamp(i64::from(bounds.x), bounds.right() - i64::from(width)) as i32,
                y: y.clamp(i64::from(bounds.y), bounds.bottom() - i64::from(height)) as i32,
                width,
                height,
            },
            placed_below,
        }
    }

    pub fn buttons(&self) -> [(ToolbarButton, Rect); 18] {
        let mut cursor = 0u32;
        std::array::from_fn(|index| {
            let (button, weight) = Self::BUTTONS[index];
            let start = self.rect.width * cursor / Self::TOTAL_WEIGHT;
            cursor += weight;
            let end = self.rect.width * cursor / Self::TOTAL_WEIGHT;
            (
                button,
                Rect {
                    x: self.rect.x + start as i32,
                    width: end - start,
                    ..self.rect
                },
            )
        })
    }

    fn hit(&self, point: Point) -> Option<ToolbarButton> {
        self.buttons()
            .into_iter()
            .find_map(|(button, rect)| rect.contains(point.0, point.1).then_some(button))
    }
}

pub(super) struct StyleBar {
    pub rect: Rect,
}

impl StyleBar {
    const WIDTH: u32 = 300;
    const HEIGHT: u32 = 36;

    pub fn new(toolbar: &Toolbar, bounds: Rect, scale: f32) -> Self {
        let scale = scale.clamp(1.0, 3.0);
        let scaled_w = (Self::WIDTH as f32 * scale).round() as u32;
        let scaled_h = (Self::HEIGHT as f32 * scale).round() as u32;
        let gap = (8.0 * scale).round() as i64;
        let width = bounds.width.min(scaled_w);
        let height = bounds.height.min(scaled_h);
        let x = i64::from(toolbar.rect.x)
            .clamp(i64::from(bounds.x), bounds.right() - i64::from(width));
        let below = toolbar.rect.bottom() + gap;
        let above = i64::from(toolbar.rect.y) - gap - i64::from(height);
        let y = if toolbar.placed_below {
            if below + i64::from(height) <= bounds.bottom() {
                below
            } else {
                above
            }
        } else if above >= i64::from(bounds.y) {
            above
        } else {
            below
        };
        Self {
            rect: Rect {
                x: x as i32,
                y: y.clamp(i64::from(bounds.y), bounds.bottom() - i64::from(height)) as i32,
                width,
                height,
            },
        }
    }

    pub fn items(&self) -> [(StyleButton, Rect); 10] {
        let count = 10u32;
        let buttons = [
            StyleButton::Size(StrokeSize::Small),
            StyleButton::Size(StrokeSize::Medium),
            StyleButton::Size(StrokeSize::Large),
            StyleButton::Color(0),
            StyleButton::Color(1),
            StyleButton::Color(2),
            StyleButton::Color(3),
            StyleButton::Color(4),
            StyleButton::Color(5),
            StyleButton::Color(6),
        ];
        std::array::from_fn(|index| {
            let i = index as u32;
            let start = self.rect.width * i / count;
            let end = self.rect.width * (i + 1) / count;
            (
                buttons[index],
                Rect {
                    x: self.rect.x + start as i32,
                    width: end - start,
                    ..self.rect
                },
            )
        })
    }

    fn hit(&self, point: Point) -> Option<StyleButton> {
        self.items()
            .into_iter()
            .find_map(|(item, rect)| rect.contains(point.0, point.1).then_some(item))
    }
}

pub(super) fn handles(rect: Rect) -> [(ResizeHandle, Point); 8] {
    use ResizeHandle::*;
    let (left, top) = (rect.x, rect.y);
    let (right, bottom) = ((rect.right() - 1) as i32, (rect.bottom() - 1) as i32);
    let (mid_x, mid_y) = (
        ((i64::from(left) + i64::from(right)) / 2) as i32,
        ((i64::from(top) + i64::from(bottom)) / 2) as i32,
    );
    [
        (NorthWest, (left, top)), (North, (mid_x, top)), (NorthEast, (right, top)),
        (East, (right, mid_y)), (SouthEast, (right, bottom)), (South, (mid_x, bottom)),
        (SouthWest, (left, bottom)), (West, (left, mid_y)),
    ]
}

pub(super) fn hit_handle(rect: Rect, point: Point, scale: f32) -> Option<ResizeHandle> {
    let radius = (5.0 * scale.clamp(1.0, 3.0)).round() as u32;
    handles(rect)
        .into_iter()
        .filter_map(|(handle, (x, y))| {
            let (dx, dy) = (point.0.abs_diff(x), point.1.abs_diff(y));
            (dx <= radius && dy <= radius).then(|| (dx * dx + dy * dy, handle))
        })
        .min_by_key(|(distance, _)| *distance)
        .map(|(_, handle)| handle)
}

pub(super) struct State<'a> {
    pub phase: OverlayPhase,
    pub cursor: Point,
    pub active_tool: Option<AnnotationTool>,
    pub color_index: usize,
    pub size: StrokeSize,
    pub annotations: Vec<Annotation>,
    pub magnetic_active: bool,
    pub magnetic_guides: (Option<i32>, Option<i32>),
    pub copied_hex: Option<String>,
    redo_stack: Vec<Annotation>,
    snap_candidates: Vec<Rect>,
    snap_index: usize,
    bounds: Rect,
    monitors: &'a [Rect],
    monitor_scales: Vec<f32>,
    windows: &'a [WindowInfo],
    anchor_snap: Option<Rect>,
}

impl<'a> State<'a> {
    pub fn new(bounds: Rect, monitors: &'a [Rect], windows: &'a [WindowInfo], cursor: Point) -> Self {
        Self {
            phase: OverlayPhase::Hovering,
            cursor,
            active_tool: None,
            color_index: 0,
            size: StrokeSize::Medium,
            annotations: Vec::new(),
            magnetic_active: false,
            magnetic_guides: (None, None),
            copied_hex: None,
            redo_stack: Vec::new(),
            snap_candidates: Vec::new(),
            snap_index: 0,
            bounds,
            monitors,
            monitor_scales: vec![1.0; monitors.len()],
            windows,
            anchor_snap: None,
        }
    }

    pub fn with_scales(mut self, scales: Vec<f32>) -> Self {
        self.monitor_scales = scales
            .into_iter()
            .map(|s| if s.is_finite() { s.clamp(1.0, 3.0) } else { 1.0 })
            .collect();
        self
    }

    pub fn has_snap_cycle(&self) -> bool {
        matches!(self.phase, OverlayPhase::Selected { .. })
            && self.active_tool.is_none()
            && self.snap_candidates.len() > 1
    }

    pub fn snap_cycle_status(&self) -> Option<(usize, usize)> {
        self.has_snap_cycle().then_some((self.snap_index + 1, self.snap_candidates.len()))
    }

    pub fn cycle_snap(&mut self, delta: i32) -> bool {
        if !self.has_snap_cycle() || delta == 0 {
            return false;
        }
        let len = self.snap_candidates.len();
        self.snap_index = if delta > 0 {
            (self.snap_index + 1) % len
        } else {
            (self.snap_index + len - 1) % len
        };
        self.phase = OverlayPhase::Selected { rect: self.snap_candidates[self.snap_index] };
        true
    }

    /// Handles a mouse wheel notch (`delta > 0` = scroll up, `delta < 0` = scroll down).
    /// When an annotation tool is active, adjusts stroke/font size; otherwise cycles
    /// through smart-lasso snap candidates if available.
    pub fn wheel(&mut self, delta: i32) -> bool {
        if delta == 0 {
            return false;
        }
        if self.active_tool.is_some()
            && matches!(self.phase, OverlayPhase::Selected { .. } | OverlayPhase::EditingText { .. })
        {
            let next = self.size.step(delta);
            if next != self.size {
                self.size = next;
                return true;
            }
            return false;
        }
        self.cycle_snap(if delta > 0 { -1 } else { 1 })
    }

    pub fn current_color(&self) -> Color {
        Color::PALETTE[self.color_index % Color::PALETTE.len()]
    }

    pub fn can_undo(&self) -> bool {
        !self.annotations.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo_stack.is_empty()
    }

    pub fn is_editing_text(&self) -> bool {
        matches!(self.phase, OverlayPhase::EditingText { .. })
    }

    fn snapped(&self) -> Option<Rect> {
        self.windows
            .iter()
            .filter(|w| w.rect.contains(self.cursor.0, self.cursor.1))
            .min_by_key(|w| w.z_order)
            .and_then(|w| w.rect.intersect(self.bounds))
    }

    pub fn selection(&self) -> Option<Rect> {
        match &self.phase {
            OverlayPhase::Hovering => self.snapped(),
            OverlayPhase::DraggingNew { moved: false, .. } => self.anchor_snap,
            OverlayPhase::DraggingNew { anchor_x, anchor_y, current_x, current_y, .. } => {
                Rect::from_points((*anchor_x, *anchor_y), (*current_x, *current_y))
                    .intersect(self.bounds)
            }
            OverlayPhase::Selected { rect } => Some(*rect),
            OverlayPhase::Moving { origin_rect, anchor_x, anchor_y } => {
                Some(translate(*origin_rect, self.bounds, delta(self.cursor, (*anchor_x, *anchor_y))))
            }
            OverlayPhase::Resizing { handle, origin_rect, anchor_x, anchor_y } => {
                Some(resize(*origin_rect, self.bounds, *handle, delta(self.cursor, (*anchor_x, *anchor_y))))
            }
            OverlayPhase::Drawing { selection, .. } | OverlayPhase::EditingText { selection, .. } => {
                Some(*selection)
            }
            OverlayPhase::Lasso { points, moved: true, .. } => {
                capture_core::points_bounds(points).and_then(|r| r.intersect(self.bounds))
            }
            OverlayPhase::Lasso { moved: false, .. } => self.snapped(),
        }
    }

    pub fn active_annotation(&self) -> Option<Annotation> {
        match &self.phase {
            OverlayPhase::Drawing { tool, anchor, current, points, .. } => {
                self.build_drawing_annotation(*tool, *anchor, *current, points)
            }
            OverlayPhase::EditingText { origin, text, .. } => Some(Annotation::Text {
                origin: *origin,
                text: text.clone(),
                color: self.current_color(),
                font_size: self.size.font_size_px(),
            }),
            _ => None,
        }
    }

    fn build_drawing_annotation(
        &self,
        tool: AnnotationTool,
        anchor: Point,
        current: Point,
        points: &[Point],
    ) -> Option<Annotation> {
        match tool {
            AnnotationTool::Rect => {
                let rect = Rect::from_points(anchor, current);
                (!rect.is_empty()).then_some(Annotation::Rect {
                    rect,
                    color: self.current_color(),
                    stroke: self.size.stroke_px(),
                })
            }
            AnnotationTool::Ellipse => {
                let rect = Rect::from_points(anchor, current);
                (!rect.is_empty()).then_some(Annotation::Ellipse {
                    rect,
                    color: self.current_color(),
                    stroke: self.size.stroke_px(),
                })
            }
            AnnotationTool::Arrow => {
                (anchor != current).then_some(Annotation::Arrow {
                    start: anchor,
                    end: current,
                    color: self.current_color(),
                    stroke: self.size.stroke_px(),
                })
            }
            AnnotationTool::Brush => (!points.is_empty()).then(|| Annotation::Brush {
                points: points.to_vec(),
                color: self.current_color(),
                stroke: self.size.stroke_px(),
            }),
            AnnotationTool::Highlighter => (!points.is_empty()).then_some(Annotation::Highlighter {
                points: points.to_vec(),
                color: self.current_color(),
                stroke: self.size.highlighter_px(),
            }),
            AnnotationTool::Mosaic => {
                let rect = Rect::from_points(anchor, current);
                (!rect.is_empty()).then_some(Annotation::Mosaic {
                    rect,
                    block_size: self.size.mosaic_block_px(),
                })
            }
            AnnotationTool::Text | AnnotationTool::Step => None,
        }
    }

    fn monitor_for(&self, rect: Rect) -> (Rect, f32) {
        self.monitors
            .iter()
            .enumerate()
            .filter_map(|(idx, &monitor)| {
                let overlap = rect.intersect(monitor)?;
                let scale = self.monitor_scales.get(idx).copied().unwrap_or(1.0);
                Some((u64::from(overlap.width) * u64::from(overlap.height), monitor, scale))
            })
            .max_by_key(|(area, _, _)| *area)
            .map_or((self.bounds, 1.0), |(_, monitor, scale)| (monitor, scale))
    }

    pub fn scale_for(&self, rect: Rect) -> f32 {
        self.monitor_for(rect).1
    }

    pub fn toolbar(&self) -> Option<Toolbar> {
        let rect = match self.phase {
            OverlayPhase::Selected { rect } | OverlayPhase::EditingText { selection: rect, .. } => {
                rect
            }
            _ => return None,
        };
        let (monitor, scale) = self.monitor_for(rect);
        Some(Toolbar::new(rect, monitor, scale))
    }

    pub fn style_bar(&self) -> Option<StyleBar> {
        self.active_tool?;
        let toolbar = self.toolbar()?;
        let selection = self.selection()?;
        let (monitor, scale) = self.monitor_for(selection);
        Some(StyleBar::new(&toolbar, monitor, scale))
    }

    pub fn toolbar_hit(&self) -> Option<ToolbarButton> {
        self.toolbar()?.hit(self.cursor)
    }

    pub fn style_hit(&self) -> Option<StyleButton> {
        self.style_bar()?.hit(self.cursor)
    }

    fn commit_text(&mut self) {
        let prev = std::mem::replace(&mut self.phase, OverlayPhase::Hovering);
        if let OverlayPhase::EditingText { selection, origin, text } = prev {
            if !text.trim().is_empty() {
                self.annotations.push(Annotation::Text {
                    origin,
                    text,
                    color: self.current_color(),
                    font_size: self.size.font_size_px(),
                });
                self.redo_stack.clear();
            }
            self.phase = OverlayPhase::Selected { rect: selection };
        } else {
            self.phase = prev;
        }
    }

    pub fn undo(&mut self) -> bool {
        if let Some(item) = self.annotations.pop() {
            self.redo_stack.push(item);
            true
        } else {
            false
        }
    }

    pub fn redo(&mut self) -> bool {
        if let Some(item) = self.redo_stack.pop() {
            self.annotations.push(item);
            true
        } else {
            false
        }
    }

    fn toggle_tool(&mut self, tool: AnnotationTool) {
        self.commit_text();
        if self.active_tool == Some(tool) {
            self.active_tool = None;
        } else {
            self.active_tool = Some(tool);
        }
    }

    fn confirm(&mut self, region: Rect, action: OverlayAction) -> OverlayOutcome {
        self.commit_text();
        OverlayOutcome::Confirmed {
            region,
            action,
            annotations: std::mem::take(&mut self.annotations),
        }
    }

    pub fn left_down(&mut self, point: Point, double: bool) -> Option<OverlayOutcome> {
        self.cursor = point;
        let (anchor_x, anchor_y) = point;
        self.anchor_snap = None;

        // Check toolbar & style bar hits first (works in both Selected and EditingText).
        if let Some(button) = self.toolbar_hit() {
            let rect = self.selection()?;
            return match button {
                ToolbarButton::Tool(tool) => {
                    self.toggle_tool(tool);
                    None
                }
                ToolbarButton::Undo => {
                    self.commit_text();
                    self.undo();
                    None
                }
                ToolbarButton::Redo => {
                    self.commit_text();
                    self.redo();
                    None
                }
                ToolbarButton::Ocr => Some(self.confirm(rect, OverlayAction::OcrText)),
                ToolbarButton::Pin => Some(self.confirm(rect, OverlayAction::PinToScreen)),
                ToolbarButton::Record => Some(self.confirm(rect, OverlayAction::RecordScreen)),
                ToolbarButton::Tutorial => Some(self.confirm(rect, OverlayAction::RecordTutorial)),
                ToolbarButton::Long => Some(self.confirm(rect, OverlayAction::LongScreenshot)),
                ToolbarButton::Copy => Some(self.confirm(rect, OverlayAction::CopyToClipboard)),
                ToolbarButton::Save => Some(self.confirm(rect, OverlayAction::SaveAndCopy)),
                ToolbarButton::Cancel => Some(OverlayOutcome::Cancelled),
            };
        }
        if let Some(item) = self.style_hit() {
            match item {
                StyleButton::Color(index) => self.color_index = index,
                StyleButton::Size(size) => self.size = size,
            }
            return None;
        }

        if self.is_editing_text() {
            self.commit_text();
        }

        match self.phase {
            OverlayPhase::Selected { rect } => {
                let inside = rect.contains(anchor_x, anchor_y);
                if let Some(tool) = self.active_tool {
                    if inside {
                        if tool == AnnotationTool::Text {
                            self.phase = OverlayPhase::EditingText {
                                selection: rect,
                                origin: point,
                                text: String::new(),
                            };
                        } else if tool == AnnotationTool::Step {
                            let next_num = self
                                .annotations
                                .iter()
                                .filter(|a| matches!(a, Annotation::Step { .. }))
                                .count() as u32
                                + 1;
                            self.annotations.push(Annotation::Step {
                                center: point,
                                number: next_num,
                                color: self.current_color(),
                                radius: self.size.step_radius_px(),
                            });
                            self.redo_stack.clear();
                        } else {
                            let points = if matches!(
                                tool,
                                AnnotationTool::Brush | AnnotationTool::Highlighter
                            ) {
                                vec![point]
                            } else {
                                Vec::new()
                            };
                            self.phase = OverlayPhase::Drawing {
                                selection: rect,
                                tool,
                                anchor: point,
                                current: point,
                                points,
                            };
                        }
                        return None;
                    }
                    // Clicking outside while a tool is active does nothing so users
                    // don't accidentally discard their annotations.
                    return None;
                }

                if double && inside {
                    return Some(self.confirm(rect, OverlayAction::CopyToClipboard));
                }
                let scale = self.scale_for(rect);
                if let Some(handle) = hit_handle(rect, point, scale) {
                    self.phase = OverlayPhase::Resizing {
                        handle,
                        origin_rect: rect,
                        anchor_x,
                        anchor_y,
                    };
                    return None;
                }
                if inside {
                    self.phase = OverlayPhase::Moving {
                        origin_rect: rect,
                        anchor_x,
                        anchor_y,
                    };
                    return None;
                }
                // Starting a brand-new selection clears prior annotations.
                self.annotations.clear();
                self.redo_stack.clear();
                self.snap_candidates.clear();
            }
            OverlayPhase::Hovering => self.anchor_snap = self.snapped(),
            _ => return None,
        }
        self.snap_candidates.clear();
        self.phase = OverlayPhase::DraggingNew {
            anchor_x,
            anchor_y,
            current_x: anchor_x,
            current_y: anchor_y,
            moved: false,
        };
        None
    }

    pub fn right_down(&mut self, point: Point) {
        self.cursor = point;
        match self.phase {
            OverlayPhase::Hovering => {
                self.phase = OverlayPhase::Lasso {
                    anchor: point,
                    points: vec![point],
                    moved: false,
                    was_hovering: true,
                };
            }
            OverlayPhase::Selected { .. } if self.active_tool.is_none() => {
                self.phase = OverlayPhase::Lasso {
                    anchor: point,
                    points: vec![point],
                    moved: false,
                    was_hovering: false,
                };
            }
            _ => {}
        }
    }

    pub fn right_up<F>(&mut self, point: Point, resolve_snap: F) -> Option<OverlayOutcome>
    where
        F: FnOnce(&[Point], Rect) -> Vec<Rect>,
    {
        self.mouse_move(point);
        if matches!(self.phase, OverlayPhase::Lasso { .. }) {
            if let OverlayPhase::Lasso { points, moved, was_hovering, .. } =
                std::mem::replace(&mut self.phase, OverlayPhase::Hovering)
            {
                if !moved {
                    if was_hovering {
                        return Some(OverlayOutcome::Cancelled);
                    }
                    self.active_tool = None;
                    self.annotations.clear();
                    self.redo_stack.clear();
                    self.snap_candidates.clear();
                    return None;
                }
                if let Some(aabb) =
                    capture_core::points_bounds(&points).and_then(|r| r.intersect(self.bounds))
                {
                    let mut candidates = resolve_snap(&points, aabb)
                        .into_iter()
                        .filter_map(|r| r.intersect(self.bounds))
                        .collect::<Vec<_>>();
                    if !candidates.contains(&aabb) {
                        candidates.push(aabb);
                    }
                    let chosen = candidates[0];
                    self.annotations.clear();
                    self.redo_stack.clear();
                    self.active_tool = None;
                    self.snap_candidates = candidates;
                    self.snap_index = 0;
                    self.phase = OverlayPhase::Selected { rect: chosen };
                }
            }
            return None;
        }
        self.cancel()
    }

    pub fn mouse_move(&mut self, point: Point) {
        self.magnetic_active = false;
        self.magnetic_guides = (None, None);
        self.cursor = point;
        match &mut self.phase {
            OverlayPhase::DraggingNew { anchor_x, anchor_y, current_x, current_y, moved } => {
                (*current_x, *current_y) = point;
                *moved |= anchor_x.abs_diff(point.0).max(anchor_y.abs_diff(point.1)) >= 4;
            }
            OverlayPhase::Drawing { selection, tool, current, points, .. } => {
                let clamped = clamp_point(point, *selection);
                *current = clamped;
                if matches!(*tool, AnnotationTool::Brush | AnnotationTool::Highlighter)
                    && points.last() != Some(&clamped)
                {
                    points.push(clamped);
                }
            }
            OverlayPhase::Lasso { anchor, points, moved, .. } => {
                *moved |= anchor.0.abs_diff(point.0).max(anchor.1.abs_diff(point.1)) >= 4;
                if points.last().is_none_or(|p| p.0.abs_diff(point.0).max(p.1.abs_diff(point.1)) >= 2)
                {
                    points.push(point);
                }
            }
            _ => {}
        }
    }

    /// Moves the pointer with optional magnetic edge snapping (e.g. when Shift is held)
    /// during `DraggingNew` or `Resizing`. `snap_x(target_x, y_min, y_max)` and
    /// `snap_y(target_y, x_min, x_max)` return the nearest visual/window edge coordinate.
    pub fn mouse_move_magnetic<FX, FY>(
        &mut self,
        point: Point,
        magnetic: bool,
        snap_x: FX,
        snap_y: FY,
    ) where
        FX: Fn(i32, i32, i32) -> Option<i32>,
        FY: Fn(i32, i32, i32) -> Option<i32>,
    {
        if !magnetic {
            self.mouse_move(point);
            return;
        }
        match self.phase {
            OverlayPhase::DraggingNew { anchor_x, anchor_y, .. } => {
                let y_min = anchor_y.min(point.1).saturating_sub(32);
                let y_max = anchor_y.max(point.1).saturating_add(32);
                let x_min = anchor_x.min(point.0).saturating_sub(32);
                let x_max = anchor_x.max(point.0).saturating_add(32);
                let sx = snap_x(point.0, y_min, y_max);
                let sy = snap_y(point.1, x_min, x_max);
                let snapped_pt = (sx.unwrap_or(point.0), sy.unwrap_or(point.1));
                self.mouse_move(snapped_pt);
                self.magnetic_active = true;
                self.magnetic_guides = (sx, sy);
            }
            OverlayPhase::Resizing { handle, origin_rect, anchor_x, anchor_y } => {
                use ResizeHandle::*;
                let (dx, dy) = delta(point, (anchor_x, anchor_y));
                let mut adj = point;
                let mut gx = None;
                let mut gy = None;

                let y0 = origin_rect.y;
                let y1 = (origin_rect.bottom() - 1) as i32;
                let x0 = origin_rect.x;
                let x1 = (origin_rect.right() - 1) as i32;

                if matches!(handle, NorthWest | West | SouthWest) {
                    let target_x = (i64::from(origin_rect.x) + dx) as i32;
                    if let Some(sx) = snap_x(target_x, y0, y1) {
                        adj.0 = anchor_x + (sx - origin_rect.x);
                        gx = Some(sx);
                    }
                } else if matches!(handle, NorthEast | East | SouthEast) {
                    let target_x = (origin_rect.right() + dx) as i32;
                    if let Some(sx) = snap_x(target_x, y0, y1) {
                        adj.0 = anchor_x + (sx - origin_rect.right() as i32);
                        gx = Some(sx);
                    }
                }

                if matches!(handle, NorthWest | North | NorthEast) {
                    let target_y = (i64::from(origin_rect.y) + dy) as i32;
                    if let Some(sy) = snap_y(target_y, x0, x1) {
                        adj.1 = anchor_y + (sy - origin_rect.y);
                        gy = Some(sy);
                    }
                } else if matches!(handle, SouthWest | South | SouthEast) {
                    let target_y = (origin_rect.bottom() + dy) as i32;
                    if let Some(sy) = snap_y(target_y, x0, x1) {
                        adj.1 = anchor_y + (sy - origin_rect.bottom() as i32);
                        gy = Some(sy);
                    }
                }

                self.cursor = adj;
                self.magnetic_active = true;
                self.magnetic_guides = (gx, gy);
            }
            _ => self.mouse_move(point),
        }
    }

    pub fn left_up(&mut self, point: Point) {
        let final_pt = if self.magnetic_active { self.cursor } else { point };
        self.mouse_move(final_pt);
        if matches!(self.phase, OverlayPhase::Drawing { .. }) {
            if let OverlayPhase::Drawing { selection, tool, anchor, current, points } =
                std::mem::replace(&mut self.phase, OverlayPhase::Hovering)
            {
                if let Some(annotation) =
                    self.build_drawing_annotation(tool, anchor, current, &points)
                {
                    self.annotations.push(annotation);
                    self.redo_stack.clear();
                }
                self.phase = OverlayPhase::Selected { rect: selection };
            }
            return;
        }
        if self.is_dragging() {
            self.phase = self
                .selection()
                .map_or(OverlayPhase::Hovering, |rect| OverlayPhase::Selected { rect });
            self.anchor_snap = None;
        }
    }

    pub fn is_dragging(&self) -> bool {
        matches!(
            self.phase,
            OverlayPhase::DraggingNew { .. }
                | OverlayPhase::Moving { .. }
                | OverlayPhase::Resizing { .. }
                | OverlayPhase::Drawing { .. }
                | OverlayPhase::Lasso { .. }
        )
    }

    pub fn push_char(&mut self, ch: char) -> bool {
        if let OverlayPhase::EditingText { text, .. } = &mut self.phase {
            if !ch.is_control() {
                text.push(ch);
                return true;
            }
        }
        false
    }

    pub fn cancel(&mut self) -> Option<OverlayOutcome> {
        match &self.phase {
            OverlayPhase::Hovering => return Some(OverlayOutcome::Cancelled),
            OverlayPhase::EditingText { selection, .. } => {
                self.phase = OverlayPhase::Selected { rect: *selection };
                return None;
            }
            OverlayPhase::Drawing { selection, .. } => {
                self.phase = OverlayPhase::Selected { rect: *selection };
                return None;
            }
            OverlayPhase::Selected { .. } if self.active_tool.is_some() => {
                self.active_tool = None;
                return None;
            }
            _ => {}
        }
        self.phase = OverlayPhase::Hovering;
        self.active_tool = None;
        self.annotations.clear();
        self.redo_stack.clear();
        self.snap_candidates.clear();
        self.anchor_snap = None;
        self.magnetic_active = false;
        self.magnetic_guides = (None, None);
        None
    }

    pub fn key(&mut self, key: Key, shift: bool) -> Option<OverlayOutcome> {
        if matches!(key, Key::Escape) {
            return self.cancel();
        }
        if let OverlayPhase::EditingText { text, .. } = &mut self.phase {
            match key {
                Key::Backspace => {
                    text.pop();
                }
                Key::Enter if shift => {
                    text.push('\n');
                }
                Key::Enter => {
                    self.commit_text();
                }
                _ => {}
            }
            return None;
        }

        let OverlayPhase::Selected { rect } = self.phase else { return None };
        match key {
            Key::Enter | Key::Copy => Some(self.confirm(rect, OverlayAction::CopyToClipboard)),
            Key::Save => Some(self.confirm(rect, OverlayAction::SaveAndCopy)),
            Key::Pin => Some(self.confirm(rect, OverlayAction::PinToScreen)),
            Key::Ocr => Some(self.confirm(rect, OverlayAction::OcrText)),
            Key::Record => Some(self.confirm(rect, OverlayAction::RecordScreen)),
            Key::Tutorial => Some(self.confirm(rect, OverlayAction::RecordTutorial)),
            Key::Long => Some(self.confirm(rect, OverlayAction::LongScreenshot)),
            Key::Undo => {
                self.undo();
                None
            }
            Key::Redo => {
                self.redo();
                None
            }
            Key::Tool(tool) => {
                self.toggle_tool(tool);
                None
            }
            Key::Arrow(x, y) if self.active_tool.is_none() => {
                let step = if shift { 10 } else { 1 };
                self.phase = OverlayPhase::Selected {
                    rect: translate(rect, self.bounds, (i64::from(x) * step, i64::from(y) * step)),
                };
                None
            }
            Key::Arrow(_, _) | Key::Backspace => None,
            Key::Escape => unreachable!(),
        }
    }
}

fn clamp_point(point: Point, rect: Rect) -> Point {
    (
        i64::from(point.0).clamp(i64::from(rect.x), (rect.right() - 1).max(i64::from(rect.x))) as i32,
        i64::from(point.1).clamp(i64::from(rect.y), (rect.bottom() - 1).max(i64::from(rect.y))) as i32,
    )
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
    let (mut left, mut top, mut right, mut bottom) =
        (i64::from(rect.x), i64::from(rect.y), rect.right(), rect.bottom());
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
    Rect {
        x: left as i32,
        y: top as i32,
        width: (right - left) as u32,
        height: (bottom - top) as u32,
    }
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

    fn confirm(region: Rect, action: OverlayAction) -> OverlayOutcome {
        OverlayOutcome::Confirmed { region, action, annotations: Vec::new() }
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
        state.left_down((-400, 200), false);
        state.left_up((-360, 200));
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
        assert_eq!(state.key(Key::Pin, false), Some(confirm(expected, OverlayAction::PinToScreen)));
        assert_eq!(state.key(Key::Ocr, false), Some(confirm(expected, OverlayAction::OcrText)));
        assert_eq!(state.key(Key::Record, false), Some(confirm(expected, OverlayAction::RecordScreen)));
        assert_eq!(state.key(Key::Tutorial, false), Some(confirm(expected, OverlayAction::RecordTutorial)));
        assert_eq!(state.key(Key::Long, false), Some(confirm(expected, OverlayAction::LongScreenshot)));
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
    fn toolbar_flips_clamps_and_dispatches_action_buttons() {
        let selection = rect(360, 340, 500, 400);
        let mut state = selected(selection);
        let toolbar = state.toolbar().unwrap();
        assert!(toolbar.rect.bottom() < i64::from(selection.y));
        assert_eq!(toolbar.rect.right(), BOUNDS.right());
        for (button, area) in toolbar.buttons() {
            let expected = match button {
                ToolbarButton::Ocr => Some(confirm(selection, OverlayAction::OcrText)),
                ToolbarButton::Pin => Some(confirm(selection, OverlayAction::PinToScreen)),
                ToolbarButton::Record => Some(confirm(selection, OverlayAction::RecordScreen)),
                ToolbarButton::Tutorial => Some(confirm(selection, OverlayAction::RecordTutorial)),
                ToolbarButton::Long => Some(confirm(selection, OverlayAction::LongScreenshot)),
                ToolbarButton::Copy => Some(confirm(selection, OverlayAction::CopyToClipboard)),
                ToolbarButton::Save => Some(confirm(selection, OverlayAction::SaveAndCopy)),
                ToolbarButton::Cancel => Some(OverlayOutcome::Cancelled),
                _ => continue,
            };
            state.mouse_move((area.x, area.y));
            assert_eq!(state.toolbar_hit(), Some(button));
            assert_eq!(state.left_down((area.x, area.y), false), expected);
        }
    }

    #[test]
    fn annotation_drawing_undo_redo_and_text_commit() {
        let selection = rect(0, 0, 200, 150);
        let mut state = selected(selection);

        // Draw a rectangle annotation
        state.key(Key::Tool(AnnotationTool::Rect), false);
        assert_eq!(state.active_tool, Some(AnnotationTool::Rect));
        state.left_down((10, 10), false);
        state.left_up((60, 50));
        assert_eq!(state.annotations.len(), 1);

        // Undo & Redo
        state.key(Key::Undo, false);
        assert_eq!(state.annotations.len(), 0);
        assert!(state.can_redo());
        state.key(Key::Redo, false);
        assert_eq!(state.annotations.len(), 1);

        // Text annotation with typing, backspace, and commit on Enter
        state.key(Key::Tool(AnnotationTool::Text), false);
        state.left_down((20, 20), false);
        assert!(state.is_editing_text());
        assert!(state.push_char('H'));
        assert!(state.push_char('i'));
        assert!(state.push_char('!'));
        state.key(Key::Backspace, false);
        state.key(Key::Enter, false);
        assert!(!state.is_editing_text());
        assert_eq!(state.annotations.len(), 2);
        assert!(matches!(
            &state.annotations[1],
            Annotation::Text { text, .. } if text == "Hi"
        ));

        // Confirm returns all annotations
        let outcome = state.key(Key::Copy, false).unwrap();
        match outcome {
            OverlayOutcome::Confirmed { annotations, action, .. } => {
                assert_eq!(action, OverlayAction::CopyToClipboard);
                assert_eq!(annotations.len(), 2);
            }
            _ => panic!("expected confirmed"),
        }
    }

    #[test]
    fn right_drag_lasso_snaps_and_wheel_cycles_while_right_click_cancels() {
        let mut state = State::new(BOUNDS, &[BOUNDS], &[], (0, 0));
        // Short right-click in Hovering cancels immediately.
        state.right_down((10, 10));
        assert_eq!(state.right_up((11, 11), |_, _| Vec::new()), Some(OverlayOutcome::Cancelled));

        // Right-drag >= 4px enters lasso and snaps to resolver candidates.
        let mut state = State::new(BOUNDS, &[BOUNDS], &[], (0, 0));
        let card_union = rect(20, 20, 160, 120);
        let parent_box = rect(10, 10, 180, 140);
        state.right_down((25, 25));
        state.mouse_move((150, 30));
        state.mouse_move((155, 115));
        assert_eq!(
            state.right_up((25, 115), |_, _| vec![card_union, parent_box]),
            None
        );
        assert_eq!(state.phase, OverlayPhase::Selected { rect: card_union });
        assert!(state.has_snap_cycle());
        assert_eq!(state.snap_cycle_status(), Some((1, 3)));

        // Mouse wheel cycles between candidate snap levels.
        assert!(state.wheel(-1));
        assert_eq!(state.phase, OverlayPhase::Selected { rect: parent_box });
        assert_eq!(state.snap_cycle_status(), Some((2, 3)));

        // When an annotation tool is active, wheel adjusts stroke/font size instead.
        state.key(Key::Tool(AnnotationTool::Brush), false);
        assert_eq!(state.size, StrokeSize::Medium);
        assert!(state.wheel(1));
        assert_eq!(state.size, StrokeSize::Large);
        assert!(state.wheel(-1));
        assert_eq!(state.size, StrokeSize::Medium);
        assert!(state.wheel(-1));
        assert_eq!(state.size, StrokeSize::Small);
        state.key(Key::Tool(AnnotationTool::Brush), false);

        // Short right-click in Selected clears selection back to Hovering.
        state.right_down((50, 50));
        assert_eq!(state.right_up((50, 50), |_, _| Vec::new()), None);
        assert_eq!(state.phase, OverlayPhase::Hovering);
    }

    #[test]
    fn toolbar_and_style_bar_scale_with_monitor_dpi() {
        let mon_4k = Rect { x: 0, y: 0, width: 3840, height: 2160 };
        let monitors = [mon_4k];
        let selection = Rect { x: 400, y: 400, width: 600, height: 400 };
        let mut state = State::new(mon_4k, &monitors, &[], (500, 500)).with_scales(vec![1.75]);
        state.phase = OverlayPhase::Selected { rect: selection };
        state.key(Key::Tool(AnnotationTool::Rect), false);
        let toolbar = state.toolbar().unwrap();
        let style_bar = state.style_bar().unwrap();
        assert_eq!(toolbar.rect.height, 70);
        assert_eq!(style_bar.rect.height, 63);
        assert!(toolbar.rect.width > 1000);
    }
}
