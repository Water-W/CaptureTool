use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ::windows::core::{w, Error, PCWSTR};
use ::windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use ::windows::Win32::Graphics::Direct2D::Common::*;
use ::windows::Win32::Graphics::Direct2D::*;
use ::windows::Win32::Graphics::DirectWrite::*;
use ::windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use ::windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateSolidBrush, DeleteObject, EndPaint, FillRect, PAINTSTRUCT, ValidateRect,
};
use ::windows::Win32::System::LibraryLoader::GetModuleHandleW;
use ::windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
use ::windows::Win32::UI::WindowsAndMessaging::*;
use capture_core::Rect;
use capture_platform::{Mp4VideoEncoder, ScreenCapturer, VideoConfig};

use crate::i18n::Lang;
use crate::windows::ThreadDpi;
use crate::{OverlayError, RecordOutcome};

const BAR_WIDTH: i32 = 344;
const BAR_HEIGHT: i32 = 42;
const BORDER_THICKNESS: i32 = 3;
const TIMER_ID: usize = 1;
const WORKER_DONE: u32 = WM_APP + 30;
const CHROMA_KEY: u32 = 0x00FF_00FF; // RGB(255, 0, 255)

static NEXT_REC_ID: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BarButton {
    PauseResume,
    Stop,
    Cancel,
}

struct Shared {
    paused: AtomicBool,
    stop: AtomicBool,
    cancel: AtomicBool,
    frames: AtomicU64,
    elapsed_ms: AtomicU64,
    worker_error: Mutex<Option<OverlayError>>,
}

pub(super) fn run(
    region: Rect,
    output_path: PathBuf,
    fps: u32,
) -> Result<RecordOutcome, OverlayError> {
    if region.width < 2 || region.height < 2 {
        return Err(OverlayError::InvalidCapture(
            "recording region must be at least 2x2 pixels",
        ));
    }
    let fps = fps.clamp(5, 60);
    let _dpi = ThreadDpi::per_monitor()?;
    let scale = region_scale(region);
    let win_w = (BAR_WIDTH as f32 * scale).round() as i32;
    let win_h = (BAR_HEIGHT as f32 * scale).round() as i32;

    let id = NEXT_REC_ID.fetch_add(1, Ordering::Relaxed);
    let bar_class_name = wide_nul(&format!("CaptureToolRecBar_{id}"));
    let border_class_name = wide_nul(&format!("CaptureToolRecBorder_{id}"));

    let bar_class = WindowClass::register(bar_class_name, bar_proc)?;
    let border_class = WindowClass::register(border_class_name, border_proc)?;

    let border_window = create_border_window(&border_class, region)?;
    let (mut bar_x, mut bar_y) = initial_bar_origin(region, win_w, win_h);
    let bar_window = create_bar_window(&bar_class, bar_x, bar_y, win_w, win_h)?;
    let bar_hwnd_raw = bar_window.0 .0 as isize;

    let renderer = BarRenderer::new(bar_window.0, Lang::detect(), scale, win_w as u32, win_h as u32)?;
    let shared = Arc::new(Shared {
        paused: AtomicBool::new(false),
        stop: AtomicBool::new(false),
        cancel: AtomicBool::new(false),
        frames: AtomicU64::new(0),
        elapsed_ms: AtomicU64::new(0),
        worker_error: Mutex::new(None),
    });

    let worker_shared = Arc::clone(&shared);
    let worker_path = output_path.clone();
    let worker = std::thread::spawn(move || {
        if let Err(err) = record_loop(region, &worker_path, fps, &worker_shared) {
            if let Ok(mut slot) = worker_shared.worker_error.lock() {
                *slot = Some(err);
            }
            unsafe {
                let _ = PostMessageW(
                    HWND(bar_hwnd_raw as *mut _),
                    WORKER_DONE,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        }
    });

    unsafe {
        let _ = ShowWindow(border_window.0, SW_SHOWNOACTIVATE);
        let _ = ShowWindow(bar_window.0, SW_SHOWNOACTIVATE);
        let _ = SetTimer(bar_window.0, TIMER_ID, 100, None);
    }

    let mut hovered: Option<BarButton> = None;
    let mut dragging: Option<(i32, i32)> = None;
    let mut tick: u64 = 0;

    renderer.draw(0, false, hovered, true)?;

    let mut msg = MSG::default();
    loop {
        match unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 {
            -1 => {
                shared.cancel.store(true, Ordering::SeqCst);
                let _ = worker.join();
                return Err(Error::from_win32().into());
            }
            0 => break,
            _ => {}
        }
        if msg.hwnd != bar_window.0 {
            unsafe {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            continue;
        }

        match msg.message {
            WM_TIMER if msg.wParam.0 == TIMER_ID => {
                tick = tick.wrapping_add(1);
                let ms = shared.elapsed_ms.load(Ordering::Relaxed);
                let paused = shared.paused.load(Ordering::Relaxed);
                let blink = (tick / 5) % 2 == 0;
                renderer.draw(ms, paused, hovered, blink)?;
            }
            WM_MOUSEMOVE => {
                let (lx, ly) = client_coords(msg.lParam);
                if let Some((ox, oy)) = dragging {
                    bar_x = msg.pt.x - ox;
                    bar_y = msg.pt.y - oy;
                    unsafe {
                        let _ = SetWindowPos(
                            bar_window.0,
                            HWND_TOPMOST,
                            bar_x,
                            bar_y,
                            0,
                            0,
                            SWP_NOSIZE | SWP_NOACTIVATE,
                        );
                    }
                } else {
                    let next_hover = hit_button(lx as f32 / scale, ly as f32 / scale);
                    if next_hover != hovered {
                        hovered = next_hover;
                        let ms = shared.elapsed_ms.load(Ordering::Relaxed);
                        let paused = shared.paused.load(Ordering::Relaxed);
                        renderer.draw(ms, paused, hovered, (tick / 5) % 2 == 0)?;
                    }
                }
            }
            WM_LBUTTONDOWN => {
                let (lx, ly) = client_coords(msg.lParam);
                match hit_button(lx as f32 / scale, ly as f32 / scale) {
                    Some(BarButton::PauseResume) => {
                        let prev = shared.paused.load(Ordering::SeqCst);
                        shared.paused.store(!prev, Ordering::SeqCst);
                        let ms = shared.elapsed_ms.load(Ordering::Relaxed);
                        renderer.draw(ms, !prev, hovered, true)?;
                    }
                    Some(BarButton::Stop) => {
                        shared.stop.store(true, Ordering::SeqCst);
                        break;
                    }
                    Some(BarButton::Cancel) => {
                        shared.cancel.store(true, Ordering::SeqCst);
                        break;
                    }
                    None => {
                        dragging = Some((msg.pt.x - bar_x, msg.pt.y - bar_y));
                        unsafe { SetCapture(bar_window.0) };
                    }
                }
            }
            WM_LBUTTONUP => {
                if dragging.take().is_some() {
                    unsafe {
                        let _ = ReleaseCapture();
                    }
                }
            }
            WM_PAINT => {
                unsafe {
                    let _ = ValidateRect(bar_window.0, None);
                }
                let ms = shared.elapsed_ms.load(Ordering::Relaxed);
                let paused = shared.paused.load(Ordering::Relaxed);
                renderer.draw(ms, paused, hovered, (tick / 5) % 2 == 0)?;
            }
            WORKER_DONE | WM_CLOSE => break,
            _ => unsafe {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            },
        }
    }

    unsafe {
        let _ = KillTimer(bar_window.0, TIMER_ID);
    }
    if !shared.cancel.load(Ordering::SeqCst) {
        shared.stop.store(true, Ordering::SeqCst);
    }
    drop(bar_window);
    drop(border_window);

    let _ = worker.join();

    if let Some(err) = shared
        .worker_error
        .lock()
        .ok()
        .and_then(|mut slot| slot.take())
    {
        let _ = std::fs::remove_file(&output_path);
        return Err(err);
    }

    if shared.cancel.load(Ordering::SeqCst) {
        let _ = std::fs::remove_file(&output_path);
        return Ok(RecordOutcome::Cancelled);
    }

    Ok(RecordOutcome::Saved {
        path: output_path,
        frames: shared.frames.load(Ordering::Relaxed),
        duration_ms: shared.elapsed_ms.load(Ordering::Relaxed),
    })
}

fn record_loop(
    region: Rect,
    output_path: &PathBuf,
    fps: u32,
    shared: &Shared,
) -> Result<(), OverlayError> {
    let mut capturer = ScreenCapturer::new()?;
    let config = VideoConfig::recommended(region.width, region.height, fps);
    let mut encoder = Mp4VideoEncoder::new(output_path, config)?;

    let frame_period = Duration::from_secs_f64(1.0 / f64::from(fps));
    let nominal_dur_100ns = (10_000_000i64 / i64::from(fps)).max(1);
    let mut active_ns: u128 = 0;
    let mut last_clock = Instant::now();
    let mut started = false;
    let mut pending: Option<(capture_core::CapturedImage, i64)> = None;

    while !shared.stop.load(Ordering::SeqCst) && !shared.cancel.load(Ordering::SeqCst) {
        if shared.paused.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(30));
            last_clock = Instant::now();
            continue;
        }

        let frame_start = Instant::now();
        if !started {
            started = true;
            last_clock = frame_start;
        } else {
            active_ns = active_ns
                .saturating_add(frame_start.saturating_duration_since(last_clock).as_nanos());
            last_clock = frame_start;
        }

        let mut pts_100ns = (active_ns / 100) as i64;
        if let Some((_, prev_pts)) = pending {
            if pts_100ns <= prev_pts {
                pts_100ns = prev_pts + 1;
            }
        }

        let frame = capturer.capture_region(region)?;
        if let Some((prev_frame, prev_pts)) = pending.replace((frame, pts_100ns)) {
            let dur = (pts_100ns - prev_pts).max(1);
            encoder.write_frame(&prev_frame, prev_pts, dur)?;
            shared.frames.fetch_add(1, Ordering::Relaxed);
        }

        let after_capture = Instant::now();
        active_ns = active_ns
            .saturating_add(after_capture.saturating_duration_since(last_clock).as_nanos());
        last_clock = after_capture;
        shared
            .elapsed_ms
            .store((active_ns / 1_000_000) as u64, Ordering::Relaxed);

        let spent = frame_start.elapsed();
        if spent < frame_period {
            std::thread::sleep(frame_period - spent);
        }
    }

    if shared.cancel.load(Ordering::SeqCst) {
        drop(encoder);
        let _ = std::fs::remove_file(output_path);
        return Ok(());
    }

    if let Some((last_frame, last_pts)) = pending.take() {
        let now = Instant::now();
        if started && !shared.paused.load(Ordering::SeqCst) {
            active_ns = active_ns.saturating_add(now.saturating_duration_since(last_clock).as_nanos());
        }
        let end_pts = (active_ns / 100) as i64;
        let dur = (end_pts - last_pts).max(nominal_dur_100ns);
        encoder.write_frame(&last_frame, last_pts, dur)?;
        shared.frames.fetch_add(1, Ordering::Relaxed);
        shared
            .elapsed_ms
            .store((active_ns / 1_000_000) as u64, Ordering::Relaxed);
    }

    encoder.finish()?;
    Ok(())
}

fn region_scale(region: Rect) -> f32 {
    let cx = region.x + (region.width / 2) as i32;
    let cy = region.y + (region.height / 2) as i32;
    capture_platform::enumerate_monitors()
        .ok()
        .and_then(|mons| {
            mons.into_iter()
                .find(|m| m.rect.contains(cx, cy))
                .map(|m| m.scale_factor)
        })
        .filter(|s| s.is_finite())
        .unwrap_or(1.0)
        .clamp(1.0, 3.0)
}

fn initial_bar_origin(region: Rect, win_w: i32, win_h: i32) -> (i32, i32) {
    let vx = unsafe { GetSystemMetrics(SM_XVIRTUALSCREEN) };
    let vy = unsafe { GetSystemMetrics(SM_YVIRTUALSCREEN) };
    let vw = unsafe { GetSystemMetrics(SM_CXVIRTUALSCREEN) }.max(win_w);
    let vh = unsafe { GetSystemMetrics(SM_CYVIRTUALSCREEN) }.max(win_h);

    let center_x = i64::from(region.x) + (i64::from(region.width) - i64::from(win_w)) / 2;
    let below_y = region.bottom() + 10;
    let above_y = i64::from(region.y) - 10 - i64::from(win_h);
    let y = if below_y + i64::from(win_h) <= i64::from(vy) + i64::from(vh) {
        below_y
    } else if above_y >= i64::from(vy) {
        above_y
    } else {
        i64::from(region.y) + 12
    };
    let x = center_x.clamp(i64::from(vx), i64::from(vx) + i64::from(vw) - i64::from(win_w));
    let y = y.clamp(i64::from(vy), i64::from(vy) + i64::from(vh) - i64::from(win_h));
    (x as i32, y as i32)
}

fn button_rects() -> [(BarButton, (f32, f32, f32, f32)); 3] {
    [
        (BarButton::PauseResume, (148.0, 6.0, 208.0, 36.0)),
        (BarButton::Stop, (214.0, 6.0, 274.0, 36.0)),
        (BarButton::Cancel, (280.0, 6.0, 336.0, 36.0)),
    ]
}

fn hit_button(fx: f32, fy: f32) -> Option<BarButton> {
    button_rects()
        .into_iter()
        .find_map(|(btn, (l, t, r, b))| (fx >= l && fx <= r && fy >= t && fy <= b).then_some(btn))
}

fn client_coords(lp: LPARAM) -> (i32, i32) {
    let x = (lp.0 & 0xFFFF) as i16 as i32;
    let y = ((lp.0 >> 16) & 0xFFFF) as i16 as i32;
    (x, y)
}

fn wide_nul(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

fn create_border_window(class: &WindowClass, region: Rect) -> Result<OwnedWindow, OverlayError> {
    let x = region.x.saturating_sub(BORDER_THICKNESS);
    let y = region.y.saturating_sub(BORDER_THICKNESS);
    let w = (region.width as i32).saturating_add(BORDER_THICKNESS * 2);
    let h = (region.height as i32).saturating_add(BORDER_THICKNESS * 2);
    unsafe {
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST
                | WS_EX_TOOLWINDOW
                | WS_EX_LAYERED
                | WS_EX_TRANSPARENT
                | WS_EX_NOACTIVATE,
            PCWSTR(class.name.as_ptr()),
            w!("CaptureToolRecBorder"),
            WS_POPUP,
            x,
            y,
            w,
            h,
            None,
            None,
            class.instance,
            None,
        )?;
        let _ = SetLayeredWindowAttributes(hwnd, COLORREF(CHROMA_KEY), 0, LWA_COLORKEY);
        let _ = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
        Ok(OwnedWindow(hwnd))
    }
}

fn create_bar_window(
    class: &WindowClass,
    x: i32,
    y: i32,
    win_w: i32,
    win_h: i32,
) -> Result<OwnedWindow, OverlayError> {
    unsafe {
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            PCWSTR(class.name.as_ptr()),
            w!("CaptureToolRecBar"),
            WS_POPUP,
            x,
            y,
            win_w,
            win_h,
            None,
            None,
            class.instance,
            None,
        )?;
        let _ = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
        Ok(OwnedWindow(hwnd))
    }
}

unsafe extern "system" fn bar_proc(
    hwnd: HWND,
    message: u32,
    wp: WPARAM,
    lp: LPARAM,
) -> LRESULT {
    match message {
        WM_ERASEBKGND => LRESULT(1),
        WM_CLOSE => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, message, wp, lp),
    }
}

unsafe extern "system" fn border_proc(
    hwnd: HWND,
    message: u32,
    wp: WPARAM,
    lp: LPARAM,
) -> LRESULT {
    match message {
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            let border_brush = CreateSolidBrush(COLORREF(0x004F_44FF)); // RGB(255, 68, 79)
            let key_brush = CreateSolidBrush(COLORREF(CHROMA_KEY));
            FillRect(hdc, &rc, border_brush);
            let inner = RECT {
                left: rc.left + BORDER_THICKNESS,
                top: rc.top + BORDER_THICKNESS,
                right: (rc.right - BORDER_THICKNESS).max(rc.left),
                bottom: (rc.bottom - BORDER_THICKNESS).max(rc.top),
            };
            FillRect(hdc, &inner, key_brush);
            let _ = DeleteObject(border_brush);
            let _ = DeleteObject(key_brush);
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        _ => DefWindowProcW(hwnd, message, wp, lp),
    }
}

struct WindowClass {
    name: Vec<u16>,
    instance: HINSTANCE,
}

impl WindowClass {
    fn register(
        name: Vec<u16>,
        proc: unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT,
    ) -> Result<Self, OverlayError> {
        let instance = HINSTANCE(unsafe { GetModuleHandleW(None)? }.0);
        let cursor = unsafe { LoadCursorW(None, IDC_ARROW)? };
        let class = WNDCLASSW {
            lpfnWndProc: Some(proc),
            hInstance: instance,
            hCursor: cursor,
            lpszClassName: PCWSTR(name.as_ptr()),
            ..Default::default()
        };
        if unsafe { RegisterClassW(&class) } == 0 {
            return Err(Error::from_win32().into());
        }
        Ok(Self { name, instance })
    }
}

impl Drop for WindowClass {
    fn drop(&mut self) {
        unsafe {
            let _ = UnregisterClassW(PCWSTR(self.name.as_ptr()), self.instance);
        }
    }
}

struct OwnedWindow(HWND);

impl Drop for OwnedWindow {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.0);
        }
    }
}

struct BarRenderer {
    target: ID2D1HwndRenderTarget,
    brush: ID2D1SolidColorBrush,
    label: IDWriteTextFormat,
    timer_font: IDWriteTextFormat,
    lang: Lang,
}

impl BarRenderer {
    fn new(hwnd: HWND, lang: Lang, scale: f32, pixel_w: u32, pixel_h: u32) -> Result<Self, OverlayError> {
        let factory: ID2D1Factory =
            unsafe { D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)? };
        let render_props = D2D1_RENDER_TARGET_PROPERTIES {
            r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_IGNORE,
            },
            dpiX: 96.0 * scale,
            dpiY: 96.0 * scale,
            ..Default::default()
        };
        let hwnd_props = D2D1_HWND_RENDER_TARGET_PROPERTIES {
            hwnd,
            pixelSize: D2D_SIZE_U {
                width: pixel_w,
                height: pixel_h,
            },
            presentOptions: D2D1_PRESENT_OPTIONS_NONE,
        };
        let target = unsafe { factory.CreateHwndRenderTarget(&render_props, &hwnd_props)? };
        let brush = unsafe { target.CreateSolidColorBrush(&rgba(0xFFFFFF, 1.0), None)? };

        let dwrite: IDWriteFactory = unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)? };
        let font_name = wide_nul(lang.ui_font());
        let locale = wide_nul(lang.locale());
        let label = unsafe {
            let fmt = dwrite.CreateTextFormat(
                PCWSTR(font_name.as_ptr()),
                None,
                DWRITE_FONT_WEIGHT_SEMI_BOLD,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                13.0,
                PCWSTR(locale.as_ptr()),
            )?;
            fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)?;
            fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
            fmt
        };
        let timer_font = unsafe {
            let fmt = dwrite.CreateTextFormat(
                w!("Consolas"),
                None,
                DWRITE_FONT_WEIGHT_BOLD,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                14.5,
                PCWSTR(locale.as_ptr()),
            )?;
            fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING)?;
            fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
            fmt
        };
        Ok(Self {
            target,
            brush,
            label,
            timer_font,
            lang,
        })
    }

    fn draw(
        &self,
        elapsed_ms: u64,
        paused: bool,
        hovered: Option<BarButton>,
        blink_on: bool,
    ) -> Result<(), OverlayError> {
        unsafe {
            self.target.BeginDraw();
            self.target.Clear(Some(&rgba(0x16181D, 1.0)));

            // Outer subtle border
            self.brush.SetColor(&rgba(0x3A3F4B, 1.0));
            let frame = D2D_RECT_F {
                left: 0.5,
                top: 0.5,
                right: BAR_WIDTH as f32 - 0.5,
                bottom: BAR_HEIGHT as f32 - 0.5,
            };
            self.target.DrawRectangle(&frame, &self.brush, 1.0, None);

            // Recording status dot
            let dot_color = if paused {
                rgba(0xF5A623, 1.0)
            } else if blink_on {
                rgba(0xFF444F, 1.0)
            } else {
                rgba(0x7A2228, 1.0)
            };
            self.brush.SetColor(&dot_color);
            self.target.FillEllipse(
                &D2D1_ELLIPSE {
                    point: D2D_POINT_2F { x: 20.0, y: 21.0 },
                    radiusX: 5.5,
                    radiusY: 5.5,
                },
                &self.brush,
            );

            // Elapsed timer text (MM:SS)
            let secs = elapsed_ms / 1000;
            let timer_text = format!("{:02}:{:02}", secs / 60, secs % 60);
            let timer_wide: Vec<u16> = timer_text.encode_utf16().collect();
            self.brush.SetColor(&rgba(0xF5F7FA, 1.0));
            let timer_rect = D2D_RECT_F {
                left: 34.0,
                top: 0.0,
                right: 142.0,
                bottom: BAR_HEIGHT as f32,
            };
            self.target.DrawText(
                &timer_wide,
                &self.timer_font,
                &timer_rect,
                &self.brush,
                D2D1_DRAW_TEXT_OPTIONS_NONE,
                DWRITE_MEASURING_MODE_NATURAL,
            );

            // Buttons
            for (btn, (l, t, r, b)) in button_rects() {
                let rect = D2D_RECT_F {
                    left: l,
                    top: t,
                    right: r,
                    bottom: b,
                };
                let rounded = D2D1_ROUNDED_RECT {
                    rect,
                    radiusX: 6.0,
                    radiusY: 6.0,
                };
                let is_hover = hovered == Some(btn);
                let bg = match (btn, is_hover) {
                    (BarButton::Stop, true) => rgba(0xFF5C66, 1.0),
                    (BarButton::Stop, false) => rgba(0xE03A44, 1.0),
                    (_, true) => rgba(0x323846, 1.0),
                    (_, false) => rgba(0x232732, 1.0),
                };
                self.brush.SetColor(&bg);
                self.target.FillRoundedRectangle(&rounded, &self.brush);

                let text = match btn {
                    BarButton::PauseResume if paused => self.lang.rec_resume(),
                    BarButton::PauseResume => self.lang.rec_pause(),
                    BarButton::Stop => self.lang.rec_stop(),
                    BarButton::Cancel => self.lang.rec_cancel(),
                };
                let wide: Vec<u16> = text.encode_utf16().collect();
                self.brush.SetColor(&rgba(0xFFFFFF, 1.0));
                self.target.DrawText(
                    &wide,
                    &self.label,
                    &rect,
                    &self.brush,
                    D2D1_DRAW_TEXT_OPTIONS_NONE,
                    DWRITE_MEASURING_MODE_NATURAL,
                );
            }

            self.target.EndDraw(None, None)?;
        }
        Ok(())
    }
}

fn rgba(hex: u32, alpha: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: ((hex >> 16) & 0xFF) as f32 / 255.0,
        g: ((hex >> 8) & 0xFF) as f32 / 255.0,
        b: (hex & 0xFF) as f32 / 255.0,
        a: alpha,
    }
}
