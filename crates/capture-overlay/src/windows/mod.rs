mod pin;
mod record;
mod render;
mod scroll;
mod tutorial;
mod uia;

use std::cell::Cell;
use std::path::PathBuf;

use ::windows::core::{w, Error, PCWSTR};
use ::windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM};
use ::windows::Win32::Graphics::Gdi::ValidateRect;
use ::windows::Win32::System::LibraryLoader::GetModuleHandleW;
use ::windows::Win32::UI::HiDpi::{
    SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use ::windows::Win32::UI::Input::KeyboardAndMouse::{
    GetCapture, GetKeyState, ReleaseCapture, SetCapture, SetFocus, VK_BACK, VK_CONTROL, VK_DOWN,
    VK_ESCAPE, VK_LEFT, VK_RETURN, VK_RIGHT, VK_SHIFT, VK_UP,
};
use ::windows::Win32::UI::WindowsAndMessaging::*;
use capture_core::{Annotation, CapturedImage, Rect};

use crate::state::{hit_handle, AnnotationTool, Key, OverlayPhase, Point, ResizeHandle, State};
use crate::{OverlayError, OverlayOutcome, OverlayRequest};
use render::{Graphics, View};

const CLASS: PCWSTR = w!("CaptureToolOverlay");
const CLOSE_OVERLAY: u32 = WM_APP + 1;
const CAPTURE_LOST: u32 = WM_APP + 2;

pub(super) fn bake_annotations(
    image: &mut CapturedImage,
    region: Rect,
    annotations: &[Annotation],
) -> Result<(), OverlayError> {
    render::bake_annotations(image, region, annotations)
}

pub(super) fn run_pin_window(
    image: CapturedImage,
    origin: (i32, i32),
    save_dir: Option<PathBuf>,
) -> Result<(), OverlayError> {
    pin::run(image, origin, save_dir)
}

pub(super) fn run_screen_recorder(
    region: Rect,
    output_path: PathBuf,
    fps: u32,
) -> Result<crate::RecordOutcome, OverlayError> {
    record::run(region, output_path, fps)
}

pub(super) fn run_long_screenshot(region: Rect) -> Result<crate::LongOutcome, OverlayError> {
    scroll::run(region)
}

pub(super) fn run_tutorial_recorder(
    region: Rect,
    output_dir: PathBuf,
) -> Result<crate::TutorialOutcome, OverlayError> {
    tutorial::run(region, output_dir)
}

pub(super) fn run(request: &OverlayRequest<'_>) -> Result<OverlayOutcome, OverlayError> {
    if request.captures.is_empty() {
        return Err(OverlayError::InvalidCapture("no active monitors"));
    }
    let monitors = request.captures.iter().map(|capture| capture.monitor.rect).collect::<Vec<_>>();
    if request.captures.iter().any(|capture| {
        let rect = capture.monitor.rect;
        rect.is_empty()
            || rect.width > i32::MAX as u32
            || rect.height > i32::MAX as u32
            || (rect.width, rect.height) != (capture.image.width, capture.image.height)
    }) {
        return Err(OverlayError::InvalidCapture("capture dimensions do not match monitor geometry"));
    }
    let bounds = desktop_bounds(&monitors)?;
    let _dpi = ThreadDpi::per_monitor()?;
    let mut cursor = POINT::default();
    unsafe { GetCursorPos(&mut cursor)? };
    let scales = request
        .captures
        .iter()
        .map(|capture| capture.monitor.scale_factor)
        .collect::<Vec<_>>();
    let mut state = State::new(bounds, &monitors, request.windows, (cursor.x, cursor.y))
        .with_scales(scales);

    let class = WindowClass::register()?;
    let cursor_shape = Cell::new(IDC_CROSS);
    let graphics = Graphics::new()?;
    let mut windows = Vec::with_capacity(monitors.len());
    let mut views = Vec::with_capacity(monitors.len());
    for capture in request.captures {
        let window = Window::create(&class, capture.monitor.rect, &cursor_shape)?;
        views.push(graphics.view(window.0, capture)?);
        windows.push(window);
    }
    let focused = monitors
        .iter()
        .position(|monitor| monitor.contains(cursor.x, cursor.y))
        .unwrap_or_else(|| {
            request
                .captures
                .iter()
                .position(|capture| capture.monitor.is_primary)
                .unwrap_or(0)
        });
    unsafe {
        for window in &windows {
            let _ = ShowWindow(window.0, SW_SHOWNOACTIVATE);
        }
        let hwnd = windows[focused].0;
        let _ = SetForegroundWindow(hwnd);
        let _ = SetFocus(hwnd);
    }
    redraw(&views, &state)?;
    update_cursor(&state, &cursor_shape);
    let result = message_loop(&windows, &views, request.windows, bounds, &mut state, &cursor_shape);
    if state.is_dragging() {
        unsafe { let _ = ReleaseCapture(); }
    }
    result
}

fn desktop_bounds(monitors: &[Rect]) -> Result<Rect, OverlayError> {
    let left = monitors.iter().map(|rect| rect.x).min().unwrap();
    let top = monitors.iter().map(|rect| rect.y).min().unwrap();
    let right = monitors.iter().map(|rect| rect.right()).max().unwrap();
    let bottom = monitors.iter().map(|rect| rect.bottom()).max().unwrap();
    let right = i32::try_from(right).map_err(|_| OverlayError::InvalidCapture("desktop is too wide"))?;
    let bottom = i32::try_from(bottom).map_err(|_| OverlayError::InvalidCapture("desktop is too tall"))?;
    Ok(Rect::from_points((left, top), (right, bottom)))
}

fn redraw(views: &[View<'_>], state: &State<'_>) -> Result<(), OverlayError> {
    let selection = state.selection();
    let toolbar = state.toolbar();
    let style_bar = state.style_bar();
    let toolbar_hit = state.toolbar_hit();
    let style_hit = state.style_hit();
    let active_ann = state.active_annotation();
    for view in views {
        view.draw(
            views,
            state,
            selection,
            active_ann.as_ref(),
            toolbar.as_ref(),
            style_bar.as_ref(),
            toolbar_hit,
            style_hit,
        )?;
    }
    Ok(())
}

fn message_loop(
    windows: &[Window],
    views: &[View<'_>],
    desktop_windows: &[capture_platform::WindowInfo],
    desktop_bounds: Rect,
    state: &mut State<'_>,
    cursor_shape: &Cell<PCWSTR>,
) -> Result<OverlayOutcome, OverlayError> {
    let mut msg = MSG::default();
    let mut high_surrogate: Option<u16> = None;
    loop {
        match unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 {
            -1 => return Err(Error::from_win32().into()),
            0 => {
                // Preserve a quit message intended for an outer message loop.
                unsafe { PostQuitMessage(msg.wParam.0 as i32) };
                return Ok(OverlayOutcome::Cancelled);
            }
            _ => {}
        }
        if !windows.iter().any(|window| window.0 == msg.hwnd) {
            dispatch(&msg);
            continue;
        }
        let point = (msg.pt.x, msg.pt.y);
        let outcome = match msg.message {
            WM_MOUSEMOVE => {
                let shift = pressed(VK_SHIFT.0 as i32);
                if !shift && !state.magnetic_active && point == state.cursor {
                    continue;
                }
                state.mouse_move_magnetic(
                    point,
                    shift,
                    |tx, y0, y1| snap_magnetic_x(views, desktop_windows, tx, y0, y1),
                    |ty, x0, x1| snap_magnetic_y(views, desktop_windows, ty, x0, x1),
                );
                None
            }
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
                high_surrogate = None;
                let outcome = state.left_down(point, msg.message == WM_LBUTTONDBLCLK);
                if outcome.is_none() && state.is_dragging() {
                    unsafe { SetCapture(msg.hwnd) };
                }
                outcome
            }
            WM_LBUTTONUP => {
                let was_dragging = state.is_dragging();
                state.left_up(point);
                if was_dragging {
                    unsafe { let _ = ReleaseCapture(); }
                }
                None
            }
            WM_RBUTTONDOWN => {
                high_surrogate = None;
                state.right_down(point);
                if state.is_dragging() {
                    unsafe { SetCapture(msg.hwnd) };
                }
                None
            }
            WM_RBUTTONUP => {
                high_surrogate = None;
                let was_dragging = state.is_dragging();
                if was_dragging {
                    unsafe { let _ = ReleaseCapture(); }
                }
                state.right_up(point, |pts, aabb| {
                    resolve_lasso_snap(pts, aabb, desktop_windows, views, desktop_bounds)
                })
            }
            WM_MOUSEWHEEL => {
                let delta = ((msg.wParam.0 >> 16) as i16) as i32;
                if !state.wheel(if delta > 0 { 1 } else { -1 }) {
                    continue;
                }
                None
            }
            WM_KEYDOWN => {
                let editing = state.is_editing_text();
                let vk = msg.wParam.0 as i32;
                // Pressing bare `C` (without Ctrl) copies the pixel #RRGGBB under the cursor.
                if !editing && vk == 0x43 && !pressed(VK_CONTROL.0 as i32) {
                    if let Some(hex) = views.iter().find_map(|v| v.pixel_hex(state.cursor)) {
                        let _ = capture_platform::copy_text_to_clipboard(&hex);
                        state.copied_hex = Some(hex);
                        redraw(views, state)?;
                    }
                    continue;
                }
                if let Some(key) = key_for(vk, editing) {
                    if matches!(key, Key::Escape) {
                        // Holding Escape is one press for multi-step cancellation.
                        if msg.lParam.0 & (1 << 30) != 0 {
                            continue;
                        }
                        high_surrogate = None;
                        cancel(state)
                    } else {
                        state.key(key, pressed(VK_SHIFT.0 as i32))
                    }
                } else {
                    dispatch(&msg);
                    continue;
                }
            }
            WM_CHAR if state.is_editing_text() => {
                let unit = msg.wParam.0 as u16;
                if (0xD800..=0xDBFF).contains(&unit) {
                    high_surrogate = Some(unit);
                    continue;
                }
                let ch = if let Some(high) = high_surrogate.take() {
                    if (0xDC00..=0xDFFF).contains(&unit) {
                        char::decode_utf16([high, unit]).next().and_then(Result::ok)
                    } else {
                        char::from_u32(u32::from(unit))
                    }
                } else {
                    char::from_u32(u32::from(unit))
                };
                if !ch.is_some_and(|c| state.push_char(c)) {
                    continue;
                }
                None
            }
            CAPTURE_LOST if state.is_dragging() && unsafe { GetCapture().is_invalid() } => {
                state.cancel()
            }
            WM_CLOSE | CLOSE_OVERLAY => return Ok(OverlayOutcome::Cancelled),
            WM_PAINT => {
                dispatch(&msg);
                None
            }
            _ => {
                dispatch(&msg);
                continue;
            }
        };
        if let Some(outcome) = outcome {
            return Ok(outcome);
        }
        update_cursor(state, cursor_shape);
        redraw(views, state)?;
    }
}

fn snap_magnetic_x(
    views: &[View<'_>],
    windows: &[capture_platform::WindowInfo],
    target_x: i32,
    y_min: i32,
    y_max: i32,
) -> Option<i32> {
    let mid_y = ((i64::from(y_min) + i64::from(y_max)) / 2) as i32;
    let view = views
        .iter()
        .find(|v| v.contains_point((target_x, mid_y)))
        .or_else(|| views.first())?;
    let radius = (18.0 * view.scale()).round() as i32;
    let win_tol = (10.0 * view.scale()).round() as i32;
    let mut best_win: Option<(i32, i32)> = None;
    for w in windows {
        if i64::from(w.rect.y) > i64::from(y_max) || w.rect.bottom() < i64::from(y_min) {
            continue;
        }
        for edge in [w.rect.x, w.rect.right() as i32] {
            let d = (edge - target_x).abs();
            if d <= win_tol && best_win.is_none_or(|(bd, _)| d < bd) {
                best_win = Some((d, edge));
            }
        }
    }
    if let Some((_, edge)) = best_win {
        return Some(edge);
    }
    view.snap_edge_x(target_x, y_min, y_max, radius)
}

fn snap_magnetic_y(
    views: &[View<'_>],
    windows: &[capture_platform::WindowInfo],
    target_y: i32,
    x_min: i32,
    x_max: i32,
) -> Option<i32> {
    let mid_x = ((i64::from(x_min) + i64::from(x_max)) / 2) as i32;
    let view = views
        .iter()
        .find(|v| v.contains_point((mid_x, target_y)))
        .or_else(|| views.first())?;
    let radius = (18.0 * view.scale()).round() as i32;
    let win_tol = (10.0 * view.scale()).round() as i32;
    let mut best_win: Option<(i32, i32)> = None;
    for w in windows {
        if i64::from(w.rect.x) > i64::from(x_max) || w.rect.right() < i64::from(x_min) {
            continue;
        }
        for edge in [w.rect.y, w.rect.bottom() as i32] {
            let d = (edge - target_y).abs();
            if d <= win_tol && best_win.is_none_or(|(bd, _)| d < bd) {
                best_win = Some((d, edge));
            }
        }
    }
    if let Some((_, edge)) = best_win {
        return Some(edge);
    }
    view.snap_edge_y(target_y, x_min, x_max, radius)
}

fn resolve_lasso_snap(
    points: &[Point],
    aabb: Rect,
    windows: &[capture_platform::WindowInfo],
    views: &[View<'_>],
    desktop_bounds: Rect,
) -> Vec<Rect> {
    let mut candidates = Vec::new();
    let uia_rects = uia::snap_candidates_uia(aabb, windows, desktop_bounds);

    let center = (
        aabb.x + (aabb.width / 2) as i32,
        aabb.y + (aabb.height / 2) as i32,
    );
    let pixel_snaps = views
        .iter()
        .find(|v| v.contains_point(center))
        .map(|v| v.snap_lasso_candidates(points))
        .unwrap_or_default();

    // Merge multi-cue computer-vision candidates with UIA semantic candidates,
    // preferring the tighter match at the top so outer containers don't shadow exact bounds.
    match (uia_rects.first().copied(), pixel_snaps.first().copied()) {
        (Some(first_uia), Some(px)) => {
            let uia_area = u64::from(first_uia.width) * u64::from(first_uia.height);
            let px_area = u64::from(px.width) * u64::from(px.height);
            if px_area > 0 && uia_area > px_area.saturating_mul(13) / 10 {
                candidates.push(px);
                candidates.push(first_uia);
            } else {
                candidates.push(first_uia);
                candidates.push(px);
            }
        }
        (Some(first_uia), None) => candidates.push(first_uia),
        (None, Some(px)) => candidates.push(px),
        (None, None) => {}
    }
    for rect in pixel_snaps.into_iter().skip(1) {
        candidates.push(rect);
    }
    for rect in uia_rects.into_iter().skip(1) {
        candidates.push(rect);
    }
    let mut deduped: Vec<Rect> = Vec::with_capacity(candidates.len());
    for rect in candidates {
        if !deduped.iter().any(|existing| rects_nearly_same(*existing, rect)) {
            deduped.push(rect);
        }
    }
    deduped
}

fn rects_nearly_same(a: Rect, b: Rect) -> bool {
    let edges_close = a.x.abs_diff(b.x) <= 4
        && a.y.abs_diff(b.y) <= 4
        && a.right().abs_diff(b.right()) <= 4
        && a.bottom().abs_diff(b.bottom()) <= 4;
    if edges_close {
        return true;
    }
    let Some(inter) = a.intersect(b) else {
        return false;
    };
    let inter_area = u64::from(inter.width) * u64::from(inter.height);
    let area_a = u64::from(a.width) * u64::from(a.height);
    let area_b = u64::from(b.width) * u64::from(b.height);
    let union = area_a + area_b - inter_area;
    union > 0 && inter_area.saturating_mul(100) >= union.saturating_mul(96)
}

fn cancel(state: &mut State<'_>) -> Option<OverlayOutcome> {
    let was_dragging = state.is_dragging();
    let outcome = state.cancel();
    if was_dragging {
        unsafe { let _ = ReleaseCapture(); }
    }
    outcome
}

fn dispatch(msg: &MSG) {
    unsafe {
        let _ = TranslateMessage(msg);
        DispatchMessageW(msg);
    }
}

fn pressed(vk: i32) -> bool {
    (unsafe { GetKeyState(vk) }) < 0
}

fn key_for(vk: i32, editing_text: bool) -> Option<Key> {
    let ctrl = pressed(VK_CONTROL.0 as i32);
    let shift = pressed(VK_SHIFT.0 as i32);
    let vk = vk as u16;
    if editing_text {
        return match vk {
            v if v == VK_ESCAPE.0 => Some(Key::Escape),
            v if v == VK_RETURN.0 => Some(Key::Enter),
            v if v == VK_BACK.0 => Some(Key::Backspace),
            _ => None,
        };
    }
    let key = match vk {
        v if v == VK_ESCAPE.0 => Key::Escape,
        v if v == VK_RETURN.0 => Key::Enter,
        v if v == VK_BACK.0 => Key::Backspace,
        v if v == VK_LEFT.0 => Key::Arrow(-1, 0),
        v if v == VK_RIGHT.0 => Key::Arrow(1, 0),
        v if v == VK_UP.0 => Key::Arrow(0, -1),
        v if v == VK_DOWN.0 => Key::Arrow(0, 1),
        0x43 if ctrl => Key::Copy,
        0x53 if ctrl => Key::Save,
        0x50 => Key::Pin,
        0x4F => Key::Ocr,
        0x56 => Key::Record,
        0x47 => Key::Tutorial,
        0x4C => Key::Long,
        0x5A if ctrl && shift => Key::Redo,
        0x5A if ctrl => Key::Undo,
        0x59 if ctrl => Key::Redo,
        0x31 | 0x52 if !ctrl => Key::Tool(AnnotationTool::Rect),
        0x45 if !ctrl => Key::Tool(AnnotationTool::Ellipse),
        0x32 | 0x41 if !ctrl => Key::Tool(AnnotationTool::Arrow),
        0x33 | 0x42 if !ctrl => Key::Tool(AnnotationTool::Brush),
        0x48 if !ctrl => Key::Tool(AnnotationTool::Highlighter),
        0x36 | 0x4E if !ctrl => Key::Tool(AnnotationTool::Step),
        0x34 | 0x4D if !ctrl => Key::Tool(AnnotationTool::Mosaic),
        0x35 | 0x54 if !ctrl => Key::Tool(AnnotationTool::Text),
        _ => return None,
    };
    Some(key)
}

fn update_cursor(state: &State<'_>, cursor_shape: &Cell<PCWSTR>) {
    let shape = match &state.phase {
        OverlayPhase::Resizing { handle, .. } => resize_cursor(*handle),
        OverlayPhase::Moving { .. } => IDC_SIZEALL,
        OverlayPhase::Drawing { .. } => IDC_CROSS,
        OverlayPhase::EditingText { selection, .. } => {
            if state.toolbar_hit().is_some() || state.style_hit().is_some() {
                IDC_HAND
            } else if selection.contains(state.cursor.0, state.cursor.1) {
                IDC_IBEAM
            } else {
                IDC_ARROW
            }
        }
        OverlayPhase::Selected { rect } => selected_cursor(state, *rect, state.cursor),
        _ => IDC_CROSS,
    };
    cursor_shape.set(shape);
    set_cursor(shape);
}

fn selected_cursor(state: &State<'_>, rect: Rect, point: Point) -> PCWSTR {
    if state.toolbar_hit().is_some() || state.style_hit().is_some() {
        IDC_HAND
    } else if let Some(tool) = state.active_tool {
        if rect.contains(point.0, point.1) {
            if tool == AnnotationTool::Text {
                IDC_IBEAM
            } else {
                IDC_CROSS
            }
        } else {
            IDC_ARROW
        }
    } else if let Some(handle) = hit_handle(rect, point, state.scale_for(rect)) {
        resize_cursor(handle)
    } else if rect.contains(point.0, point.1) {
        IDC_SIZEALL
    } else {
        IDC_CROSS
    }
}

fn resize_cursor(handle: ResizeHandle) -> PCWSTR {
    use ResizeHandle::*;
    match handle {
        NorthWest | SouthEast => IDC_SIZENWSE,
        NorthEast | SouthWest => IDC_SIZENESW,
        North | South => IDC_SIZENS,
        East | West => IDC_SIZEWE,
    }
}

fn set_cursor(shape: PCWSTR) {
    unsafe {
        if let Ok(cursor) = LoadCursorW(None, shape) {
            SetCursor(cursor);
        }
    }
}

unsafe extern "system" fn window_proc(hwnd: HWND, message: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match message {
        WM_SETCURSOR if lp.0 as u16 == HTCLIENT as u16 => {
            let shape = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const Cell<PCWSTR>;
            // All HWNDs are destroyed before the shared cursor cell leaves scope.
            set_cursor(shape.as_ref().map_or(IDC_CROSS, Cell::get));
            LRESULT(1)
        }
        WM_PAINT => {
            let _ = ValidateRect(hwnd, None);
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_CLOSE => {
            let _ = PostMessageW(hwnd, CLOSE_OVERLAY, WPARAM(0), LPARAM(0));
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            let _ = PostMessageW(hwnd, CAPTURE_LOST, WPARAM(0), LPARAM(0));
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, message, wp, lp),
    }
}

pub(super) struct ThreadDpi(DPI_AWARENESS_CONTEXT);

impl ThreadDpi {
    pub(super) fn per_monitor() -> Result<Self, OverlayError> {
        let previous = unsafe {
            SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)
        };
        if previous.0.is_null() {
            return Err(Error::from_win32().into());
        }
        Ok(Self(previous))
    }
}

impl Drop for ThreadDpi {
    fn drop(&mut self) {
        unsafe { SetThreadDpiAwarenessContext(self.0); }
    }
}

struct WindowClass(HINSTANCE);

impl WindowClass {
    fn register() -> Result<Self, OverlayError> {
        let instance = HINSTANCE(unsafe { GetModuleHandleW(None)? }.0);
        let class = WNDCLASSW {
            style: CS_DBLCLKS,
            lpfnWndProc: Some(window_proc),
            hInstance: instance,
            lpszClassName: CLASS,
            ..Default::default()
        };
        if unsafe { RegisterClassW(&class) } == 0 {
            return Err(Error::from_win32().into());
        }
        Ok(Self(instance))
    }
}

impl Drop for WindowClass {
    fn drop(&mut self) {
        unsafe { let _ = UnregisterClassW(CLASS, self.0); }
    }
}

struct Window(HWND);

impl Window {
    fn create(class: &WindowClass, bounds: Rect, cursor: &Cell<PCWSTR>) -> Result<Self, OverlayError> {
        unsafe {
            let hwnd = CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
                CLASS,
                w!("CaptureTool Selection"),
                WS_POPUP,
                bounds.x,
                bounds.y,
                bounds.width as i32,
                bounds.height as i32,
                None,
                None,
                class.0,
                None,
            )?;
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, (cursor as *const Cell<PCWSTR>) as isize);
            Ok(Self(hwnd))
        }
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        unsafe { let _ = DestroyWindow(self.0); }
    }
}
