mod render;

use std::cell::Cell;

use ::windows::core::{w, Error, PCWSTR};
use ::windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM};
use ::windows::Win32::Graphics::Gdi::ValidateRect;
use ::windows::Win32::System::LibraryLoader::GetModuleHandleW;
use ::windows::Win32::UI::HiDpi::{
    SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use ::windows::Win32::UI::Input::KeyboardAndMouse::{
    GetCapture, GetKeyState, ReleaseCapture, SetCapture, SetFocus, VK_CONTROL, VK_DOWN,
    VK_ESCAPE, VK_LEFT, VK_RETURN, VK_RIGHT, VK_SHIFT, VK_UP,
};
use ::windows::Win32::UI::WindowsAndMessaging::*;
use capture_core::Rect;

use crate::state::{hit_handle, Key, OverlayPhase, Point, ResizeHandle, State};
use crate::{OverlayError, OverlayOutcome, OverlayRequest};
use render::{Graphics, View};

const CLASS: PCWSTR = w!("CaptureToolOverlay");
const CLOSE_OVERLAY: u32 = WM_APP + 1;
const CAPTURE_LOST: u32 = WM_APP + 2;

pub(super) fn run(request: &OverlayRequest<'_>) -> Result<OverlayOutcome, OverlayError> {
    if request.captures.is_empty() {
        return Err(OverlayError::InvalidCapture("no active monitors"));
    }
    let monitors = request.captures.iter().map(|capture| capture.monitor.rect).collect::<Vec<_>>();
    if request.captures.iter().any(|capture| {
        let rect = capture.monitor.rect;
        rect.is_empty() || rect.width > i32::MAX as u32 || rect.height > i32::MAX as u32
            || (rect.width, rect.height) != (capture.image.width, capture.image.height)
    }) {
        return Err(OverlayError::InvalidCapture("capture dimensions do not match monitor geometry"));
    }
    let bounds = desktop_bounds(&monitors)?;
    let _dpi = ThreadDpi::per_monitor()?;
    let mut cursor = POINT::default();
    unsafe { GetCursorPos(&mut cursor)? };
    let mut state = State::new(bounds, &monitors, request.windows, (cursor.x, cursor.y));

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
    let focused = monitors.iter().position(|monitor| monitor.contains(cursor.x, cursor.y))
        .unwrap_or_else(|| request.captures.iter().position(|capture| capture.monitor.is_primary).unwrap_or(0));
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
    let result = message_loop(&windows, &views, &mut state, &cursor_shape);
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
    let toolbar_hit = state.toolbar_hit();
    for view in views {
        view.draw(views, state, selection, toolbar.as_ref(), toolbar_hit)?;
    }
    Ok(())
}

fn message_loop(
    windows: &[Window],
    views: &[View<'_>],
    state: &mut State<'_>,
    cursor_shape: &Cell<PCWSTR>,
) -> Result<OverlayOutcome, OverlayError> {
    let mut msg = MSG::default();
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
                if point == state.cursor {
                    continue;
                }
                state.mouse_move(point);
                None
            }
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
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
            WM_RBUTTONUP => {
                state.mouse_move(point);
                cancel(state)
            }
            WM_KEYDOWN => {
                let Some(key) = key_for(msg.wParam.0 as i32) else {
                    dispatch(&msg);
                    continue;
                };
                if matches!(key, Key::Escape) {
                    // Holding Escape is one press for the two-step cancellation.
                    if msg.lParam.0 & (1 << 30) != 0 {
                        continue;
                    }
                    cancel(state)
                } else {
                    state.key(key, pressed(VK_SHIFT.0 as i32))
                }
            }
            CAPTURE_LOST if state.is_dragging() && unsafe { GetCapture().is_invalid() } => state.cancel(),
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

fn key_for(vk: i32) -> Option<Key> {
    let key = match vk as u16 {
        vk if vk == VK_ESCAPE.0 => Key::Escape,
        vk if vk == VK_RETURN.0 => Key::Enter,
        vk if vk == VK_LEFT.0 => Key::Arrow(-1, 0),
        vk if vk == VK_RIGHT.0 => Key::Arrow(1, 0),
        vk if vk == VK_UP.0 => Key::Arrow(0, -1),
        vk if vk == VK_DOWN.0 => Key::Arrow(0, 1),
        0x43 if pressed(VK_CONTROL.0 as i32) => Key::Copy,
        0x53 if pressed(VK_CONTROL.0 as i32) => Key::Save,
        _ => return None,
    };
    Some(key)
}

fn update_cursor(state: &State<'_>, cursor_shape: &Cell<PCWSTR>) {
    let shape = match state.phase {
        OverlayPhase::Resizing { handle, .. } => resize_cursor(handle),
        OverlayPhase::Moving { .. } => IDC_SIZEALL,
        OverlayPhase::Selected { rect } => selected_cursor(state, rect, state.cursor),
        _ => IDC_CROSS,
    };
    cursor_shape.set(shape);
    set_cursor(shape);
}

fn selected_cursor(state: &State<'_>, rect: Rect, point: Point) -> PCWSTR {
    if state.toolbar_hit().is_some() {
        IDC_HAND
    } else if let Some(handle) = hit_handle(rect, point) {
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

struct ThreadDpi(DPI_AWARENESS_CONTEXT);

impl ThreadDpi {
    fn per_monitor() -> Result<Self, OverlayError> {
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
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW, CLASS, w!("CaptureTool Selection"),
                WS_POPUP, bounds.x, bounds.y, bounds.width as i32, bounds.height as i32,
                None, None, class.0, None,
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
