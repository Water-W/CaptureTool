use std::collections::VecDeque;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use ::windows::core::{w, Error, Interface, PCWSTR};
use ::windows::Win32::Foundation::{
    COLORREF, HINSTANCE, HMODULE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM,
};
use ::windows::Win32::Graphics::Direct2D::Common::*;
use ::windows::Win32::Graphics::Direct2D::*;
use ::windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use ::windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION,
};
use ::windows::Win32::Graphics::DirectWrite::*;
use ::windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use ::windows::Win32::Graphics::Dxgi::IDXGIDevice;
use ::windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateSolidBrush, DeleteObject, EndPaint, FillRect, PAINTSTRUCT, ValidateRect,
};
use ::windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED,
};
use ::windows::Win32::System::LibraryLoader::GetModuleHandleW;
use ::windows::Win32::UI::Accessibility::{CUIAutomation, IUIAutomation};
use ::windows::Win32::UI::Input::KeyboardAndMouse::{
    GetDoubleClickTime, ReleaseCapture, SetCapture,
};
use ::windows::Win32::UI::WindowsAndMessaging::*;
use capture_core::{CapturedImage, ColorSpace, PixelFormat, PngEncodeMode, Rect};
use capture_platform::{Mp4VideoEncoder, ScreenCapturer, VideoConfig};

use crate::i18n::Lang;
use crate::windows::ThreadDpi;
use crate::{OverlayError, TutorialOutcome};

const BAR_WIDTH: i32 = 420;
const BAR_HEIGHT: i32 = 44;
const BORDER_THICKNESS: i32 = 3;
const TIMER_ID: usize = 1;
const WORKER_DONE: u32 = WM_APP + 35;
const CHROMA_KEY: u32 = 0x00FF_00FF;

static NEXT_TUT_ID: AtomicU64 = AtomicU64::new(1);
static HOOK_SINK: OnceLock<Mutex<Option<Arc<HookShared>>>> = OnceLock::new();

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TutorialMode {
    Comic,
    Video,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ClickKind {
    Left,
    Right,
    Double,
}

impl ClickKind {
    fn badge_rgb(self) -> [u8; 3] {
        match self {
            Self::Left => [255, 68, 79],    // Coral red
            Self::Right => [0, 168, 255],   // Sky blue
            Self::Double => [175, 82, 222], // Vivid purple
        }
    }

    fn action_verb(self, lang: Lang) -> &'static str {
        match (self, lang) {
            (Self::Left, Lang::Zh) => "左键点击",
            (Self::Right, Lang::Zh) => "右键点击",
            (Self::Double, Lang::Zh) => "双击",
            (Self::Left, Lang::En) => "Click",
            (Self::Right, Lang::En) => "Right-click",
            (Self::Double, Lang::En) => "Double-click",
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct ClickEvent {
    pt: (i32, i32),
    kind: ClickKind,
    at: Instant,
}

struct HookShared {
    region: Rect,
    bar_x: AtomicI32,
    bar_y: AtomicI32,
    bar_w: i32,
    bar_h: i32,
    active: AtomicBool,
    dbl_ms: u64,
    last_left: Mutex<Option<((i32, i32), Instant)>>,
    queue: Mutex<VecDeque<ClickEvent>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BarButton {
    ModeComic,
    ModeVideo,
    StartOrFinish,
    Cancel,
}

struct WorkerShared {
    finish: AtomicBool,
    cancel: AtomicBool,
    steps: AtomicU32,
    elapsed_ms: AtomicU64,
    result: Mutex<Option<Result<TutorialOutcome, OverlayError>>>,
}

pub(super) fn run(region: Rect, output_dir: PathBuf) -> Result<TutorialOutcome, OverlayError> {
    if region.width < 16 || region.height < 16 {
        return Err(OverlayError::InvalidCapture(
            "tutorial region must be at least 16x16 pixels",
        ));
    }
    let _dpi = ThreadDpi::per_monitor()?;
    let lang = Lang::detect();
    let scale = region_scale(region);
    let win_w = (BAR_WIDTH as f32 * scale).round() as i32;
    let win_h = (BAR_HEIGHT as f32 * scale).round() as i32;

    let id = NEXT_TUT_ID.fetch_add(1, Ordering::Relaxed);
    let bar_class = WindowClass::register(wide_nul(&format!("CaptureToolTutBar_{id}")), bar_proc)?;
    let border_class =
        WindowClass::register(wide_nul(&format!("CaptureToolTutBorder_{id}")), border_proc)?;

    let border_window = create_border_window(&border_class, region)?;
    let (mut bar_x, mut bar_y) = initial_bar_origin(region, win_w, win_h);
    let bar_window = create_bar_window(&bar_class, bar_x, bar_y, win_w, win_h)?;
    let bar_hwnd_raw = bar_window.0 .0 as isize;

    let renderer = BarRenderer::new(bar_window.0, lang, scale, win_w as u32, win_h as u32)?;

    let dbl_ms = u64::from(unsafe { GetDoubleClickTime() }.clamp(180, 700));
    let hook_shared = Arc::new(HookShared {
        region,
        bar_x: AtomicI32::new(bar_x),
        bar_y: AtomicI32::new(bar_y),
        bar_w: win_w,
        bar_h: win_h,
        active: AtomicBool::new(false),
        dbl_ms,
        last_left: Mutex::new(None),
        queue: Mutex::new(VecDeque::new()),
    });

    let worker_shared = Arc::new(WorkerShared {
        finish: AtomicBool::new(false),
        cancel: AtomicBool::new(false),
        steps: AtomicU32::new(0),
        elapsed_ms: AtomicU64::new(0),
        result: Mutex::new(None),
    });

    let _hook_guard = MouseHookGuard::install(Arc::clone(&hook_shared))?;

    unsafe {
        let _ = ShowWindow(border_window.0, SW_SHOWNOACTIVATE);
        let _ = ShowWindow(bar_window.0, SW_SHOWNOACTIVATE);
        let _ = SetTimer(bar_window.0, TIMER_ID, 100, None);
    }

    let mut mode = TutorialMode::Comic;
    let mut started = false;
    let mut worker: Option<std::thread::JoinHandle<()>> = None;
    let mut hovered: Option<BarButton> = None;
    let mut dragging: Option<(i32, i32)> = None;
    let mut tick: u64 = 0;

    renderer.draw(mode, false, 0, 0, hovered, true)?;

    let mut msg = MSG::default();
    loop {
        match unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 {
            -1 => {
                worker_shared.cancel.store(true, Ordering::SeqCst);
                if let Some(w) = worker.take() {
                    let _ = w.join();
                }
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
                let steps = worker_shared.steps.load(Ordering::Relaxed);
                let ms = worker_shared.elapsed_ms.load(Ordering::Relaxed);
                renderer.draw(mode, started, steps, ms, hovered, (tick / 5) % 2 == 0)?;
            }
            WM_MOUSEMOVE => {
                let (lx, ly) = client_coords(msg.lParam);
                if let Some((ox, oy)) = dragging {
                    bar_x = msg.pt.x - ox;
                    bar_y = msg.pt.y - oy;
                    hook_shared.bar_x.store(bar_x, Ordering::Relaxed);
                    hook_shared.bar_y.store(bar_y, Ordering::Relaxed);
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
                    let next_hover = hit_button(lx as f32 / scale, ly as f32 / scale, started);
                    if next_hover != hovered {
                        hovered = next_hover;
                        let steps = worker_shared.steps.load(Ordering::Relaxed);
                        let ms = worker_shared.elapsed_ms.load(Ordering::Relaxed);
                        renderer.draw(mode, started, steps, ms, hovered, (tick / 5) % 2 == 0)?;
                    }
                }
            }
            WM_LBUTTONDOWN => {
                let (lx, ly) = client_coords(msg.lParam);
                match hit_button(lx as f32 / scale, ly as f32 / scale, started) {
                    Some(BarButton::ModeComic) if !started => {
                        mode = TutorialMode::Comic;
                        renderer.draw(mode, false, 0, 0, hovered, true)?;
                    }
                    Some(BarButton::ModeVideo) if !started => {
                        mode = TutorialMode::Video;
                        renderer.draw(mode, false, 0, 0, hovered, true)?;
                    }
                    Some(BarButton::StartOrFinish) if !started => {
                        started = true;
                        if let Ok(mut q) = hook_shared.queue.lock() {
                            q.clear();
                        }
                        hook_shared.active.store(true, Ordering::SeqCst);
                        let ws = Arc::clone(&worker_shared);
                        let hs = Arc::clone(&hook_shared);
                        let dir = output_dir.clone();
                        let chosen_mode = mode;
                        worker = Some(std::thread::spawn(move || {
                            let res = match chosen_mode {
                                TutorialMode::Video => {
                                    run_video_worker(region, &dir, scale, lang, &hs, &ws)
                                }
                                TutorialMode::Comic => {
                                    run_comic_worker(region, &dir, scale, lang, &hs, &ws)
                                }
                            };
                            if let Ok(mut slot) = ws.result.lock() {
                                *slot = Some(res);
                            }
                            unsafe {
                                let _ = PostMessageW(
                                    HWND(bar_hwnd_raw as *mut _),
                                    WORKER_DONE,
                                    WPARAM(0),
                                    LPARAM(0),
                                );
                            }
                        }));
                        renderer.draw(mode, true, 0, 0, hovered, true)?;
                    }
                    Some(BarButton::StartOrFinish) => {
                        hook_shared.active.store(false, Ordering::SeqCst);
                        worker_shared.finish.store(true, Ordering::SeqCst);
                        break;
                    }
                    Some(BarButton::Cancel) => {
                        hook_shared.active.store(false, Ordering::SeqCst);
                        worker_shared.cancel.store(true, Ordering::SeqCst);
                        break;
                    }
                    _ => {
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
                let steps = worker_shared.steps.load(Ordering::Relaxed);
                let ms = worker_shared.elapsed_ms.load(Ordering::Relaxed);
                renderer.draw(mode, started, steps, ms, hovered, (tick / 5) % 2 == 0)?;
            }
            WORKER_DONE | WM_CLOSE => break,
            _ => unsafe {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            },
        }
    }

    hook_shared.active.store(false, Ordering::SeqCst);
    unsafe {
        let _ = KillTimer(bar_window.0, TIMER_ID);
    }
    if started && !worker_shared.cancel.load(Ordering::SeqCst) {
        worker_shared.finish.store(true, Ordering::SeqCst);
    }
    drop(bar_window);
    drop(border_window);
    drop(_hook_guard);

    if let Some(w) = worker.take() {
        let _ = w.join();
    }

    if !started || worker_shared.cancel.load(Ordering::SeqCst) {
        return Ok(TutorialOutcome::Cancelled);
    }

    match worker_shared.result.lock().ok().and_then(|mut s| s.take()) {
        Some(res) => res,
        None => Ok(TutorialOutcome::Cancelled),
    }
}

struct MouseHookGuard(HHOOK);

impl MouseHookGuard {
    fn install(shared: Arc<HookShared>) -> Result<Self, OverlayError> {
        let cell = HOOK_SINK.get_or_init(|| Mutex::new(None));
        if let Ok(mut guard) = cell.lock() {
            *guard = Some(shared);
        }
        let hook = unsafe { SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_ll_proc), None, 0)? };
        Ok(Self(hook))
    }
}

impl Drop for MouseHookGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = UnhookWindowsHookEx(self.0);
        }
        if let Some(cell) = HOOK_SINK.get() {
            if let Ok(mut guard) = cell.lock() {
                *guard = None;
            }
        }
    }
}

unsafe extern "system" fn mouse_ll_proc(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code >= 0 {
        let msg = wp.0 as u32;
        if matches!(msg, WM_LBUTTONDOWN | WM_RBUTTONDOWN) {
            if let Some(cell) = HOOK_SINK.get() {
                if let Ok(guard) = cell.lock() {
                    if let Some(ref shared) = *guard {
                        if shared.active.load(Ordering::Relaxed) {
                            let info = &*(lp.0 as *const MSLLHOOKSTRUCT);
                            let (px, py) = (info.pt.x, info.pt.y);
                            let bx = shared.bar_x.load(Ordering::Relaxed);
                            let by = shared.bar_y.load(Ordering::Relaxed);
                            let on_bar = px >= bx
                                && px <= bx + shared.bar_w
                                && py >= by
                                && py <= by + shared.bar_h;
                            if !on_bar && shared.region.contains(px, py) {
                                let now = Instant::now();
                                let mut kind = if msg == WM_RBUTTONDOWN {
                                    ClickKind::Right
                                } else {
                                    ClickKind::Left
                                };
                                if kind == ClickKind::Left {
                                    if let Ok(mut prev) = shared.last_left.lock() {
                                        if let Some(((lx, ly), lt)) = *prev {
                                            if now.saturating_duration_since(lt).as_millis() as u64
                                                <= shared.dbl_ms
                                                && px.abs_diff(lx) <= 8
                                                && py.abs_diff(ly) <= 8
                                            {
                                                kind = ClickKind::Double;
                                                *prev = None;
                                            } else {
                                                *prev = Some(((px, py), now));
                                            }
                                        } else {
                                            *prev = Some(((px, py), now));
                                        }
                                    }
                                }
                                if let Ok(mut q) = shared.queue.lock() {
                                    q.push_back(ClickEvent {
                                        pt: (px, py),
                                        kind,
                                        at: now,
                                    });
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    CallNextHookEx(None, code, wp, lp)
}

// ============================================================================
// Mode 1: Video Tutorial Worker (Tracked Cursor Halo + Numbered Step Badges)
// ============================================================================

struct VideoMarker {
    local_x: i32,
    local_y: i32,
    number: u32,
    kind: ClickKind,
    at: Instant,
}

fn run_video_worker(
    region: Rect,
    output_dir: &Path,
    scale: f32,
    _lang: Lang,
    hook: &HookShared,
    shared: &WorkerShared,
) -> Result<TutorialOutcome, OverlayError> {
    fs::create_dir_all(output_dir)?;
    let out_path = timestamped_path(output_dir, "TutorialVideo", "mp4");
    let fps = 30u32;
    let mut capturer = ScreenCapturer::new()?;
    let config = VideoConfig::recommended(region.width, region.height, fps);
    let mut encoder = Mp4VideoEncoder::new(&out_path, config)?;

    let frame_period = Duration::from_secs_f64(1.0 / f64::from(fps));
    let nominal_dur_100ns = (10_000_000i64 / i64::from(fps)).max(1);
    let start_clock = Instant::now();
    let mut markers: Vec<VideoMarker> = Vec::new();
    let mut pending: Option<(CapturedImage, i64)> = None;

    while !shared.finish.load(Ordering::SeqCst) && !shared.cancel.load(Ordering::SeqCst) {
        let frame_start = Instant::now();
        drain_video_clicks(region, hook, &mut markers);
        shared.steps.store(markers.len() as u32, Ordering::Relaxed);

        let elapsed = frame_start.saturating_duration_since(start_clock);
        shared
            .elapsed_ms
            .store(elapsed.as_millis() as u64, Ordering::Relaxed);
        let mut pts_100ns = (elapsed.as_nanos() / 100) as i64;
        if let Some((_, prev_pts)) = pending {
            if pts_100ns <= prev_pts {
                pts_100ns = prev_pts + 1;
            }
        }

        let raw = capturer.capture_region(region)?;
        let mut rgba = raw.to_rgba8_sdr()?;

        // 1. Draw step ripples & numbered badges (1, 2, 3...)
        for m in &markers {
            let age_ms = frame_start.saturating_duration_since(m.at).as_millis() as f32;
            let rgb = m.kind.badge_rgb();
            if age_ms < 650.0 {
                let t = age_ms / 650.0;
                let r = (12.0 + 30.0 * t) * scale;
                let alpha = ((1.0 - t) * 220.0) as u8;
                draw_ring_rgba(&mut rgba, m.local_x, m.local_y, r, 3.0 * scale, rgb, alpha);
            }
            // Offset badge slightly up-right so the clicked button stays unobstructed.
            let bx = (m.local_x + (16.0 * scale) as i32).clamp(14, rgba.width as i32 - 14);
            let by = (m.local_y - (16.0 * scale) as i32).clamp(14, rgba.height as i32 - 14);
            draw_numbered_badge_rgba(&mut rgba, bx, by, m.number, rgb, scale);
        }

        // 2. Draw live cursor spotlight halo + crisp vector pointer arrow
        let mut cur = POINT::default();
        if unsafe { GetCursorPos(&mut cur) }.is_ok() && region.contains(cur.x, cur.y) {
            let cx = cur.x - region.x;
            let cy = cur.y - region.y;
            draw_filled_circle_rgba(&mut rgba, cx, cy, 20.0 * scale, [255, 212, 38], 58);
            draw_cursor_arrow_rgba(&mut rgba, cx, cy, scale);
        }

        if let Some((prev_frame, prev_pts)) = pending.replace((rgba, pts_100ns)) {
            encoder.write_frame(&prev_frame, prev_pts, (pts_100ns - prev_pts).max(1))?;
        }

        let spent = frame_start.elapsed();
        if spent < frame_period {
            std::thread::sleep(frame_period - spent);
        }
    }

    if shared.cancel.load(Ordering::SeqCst) {
        drop(encoder);
        let _ = fs::remove_file(&out_path);
        return Ok(TutorialOutcome::Cancelled);
    }

    if let Some((last_frame, last_pts)) = pending.take() {
        let end_pts = (start_clock.elapsed().as_nanos() / 100) as i64;
        let dur = (end_pts - last_pts).max(nominal_dur_100ns);
        encoder.write_frame(&last_frame, last_pts, dur)?;
    }
    encoder.finish()?;

    Ok(TutorialOutcome::SavedVideo {
        path: out_path,
        steps: markers.len() as u32,
        duration_ms: start_clock.elapsed().as_millis() as u64,
    })
}

fn drain_video_clicks(region: Rect, hook: &HookShared, markers: &mut Vec<VideoMarker>) {
    let Ok(mut q) = hook.queue.lock() else {
        return;
    };
    while let Some(ev) = q.pop_front() {
        let lx = ev.pt.0 - region.x;
        let ly = ev.pt.1 - region.y;
        if ev.kind == ClickKind::Double {
            if let Some(last) = markers.last_mut() {
                if last.local_x.abs_diff(lx) <= 10 && last.local_y.abs_diff(ly) <= 10 {
                    last.kind = ClickKind::Double;
                    last.at = ev.at;
                    continue;
                }
            }
        }
        let num = markers.len() as u32 + 1;
        markers.push(VideoMarker {
            local_x: lx,
            local_y: ly,
            number: num,
            kind: ev.kind,
            at: ev.at,
        });
    }
}

// ============================================================================
// Mode 2: Comic-Strip Step Guide Worker (Scribe / Tango style .png + .html)
// ============================================================================

struct ComicStep {
    number: u32,
    kind: ClickKind,
    local_x: i32,
    local_y: i32,
    target_name: Option<String>,
    raw_frame: CapturedImage,
}

fn run_comic_worker(
    region: Rect,
    output_dir: &Path,
    scale: f32,
    lang: Lang,
    hook: &HookShared,
    shared: &WorkerShared,
) -> Result<TutorialOutcome, OverlayError> {
    let _com = ComApartment::init();
    let uia: Option<IUIAutomation> =
        unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok() };
    let mut capturer = ScreenCapturer::new()?;
    let mut latest_clean = capturer.capture_region(region)?.to_rgba8_sdr()?;
    let mut steps: Vec<ComicStep> = Vec::new();
    let start_clock = Instant::now();

    while !shared.finish.load(Ordering::SeqCst) && !shared.cancel.load(Ordering::SeqCst) {
        shared
            .elapsed_ms
            .store(start_clock.elapsed().as_millis() as u64, Ordering::Relaxed);

        let mut events = Vec::new();
        if let Ok(mut q) = hook.queue.lock() {
            while let Some(ev) = q.pop_front() {
                events.push(ev);
            }
        }

        if events.is_empty() {
            if let Ok(frame) = capturer.capture_region(region).and_then(|f| Ok(f.to_rgba8_sdr()?)) {
                latest_clean = frame;
            }
            std::thread::sleep(Duration::from_millis(75));
            continue;
        }

        for ev in events {
            let lx = ev.pt.0 - region.x;
            let ly = ev.pt.1 - region.y;
            if ev.kind == ClickKind::Double {
                if let Some(last) = steps.last_mut() {
                    if last.local_x.abs_diff(lx) <= 10 && last.local_y.abs_diff(ly) <= 10 {
                        last.kind = ClickKind::Double;
                        continue;
                    }
                }
            }
            let target_name = uia
                .as_ref()
                .and_then(|a| query_uia_element_name(a, ev.pt));
            let frame = latest_clean.clone();
            let num = steps.len() as u32 + 1;
            steps.push(ComicStep {
                number: num,
                kind: ev.kind,
                local_x: lx,
                local_y: ly,
                target_name,
                raw_frame: frame,
            });
            shared.steps.store(steps.len() as u32, Ordering::Relaxed);
            // Refresh clean frame after the click settles slightly.
            std::thread::sleep(Duration::from_millis(90));
            if let Ok(next_f) = capturer.capture_region(region).and_then(|f| Ok(f.to_rgba8_sdr()?)) {
                latest_clean = next_f;
            }
        }
    }

    if shared.cancel.load(Ordering::SeqCst) {
        return Ok(TutorialOutcome::Cancelled);
    }

    if steps.is_empty() {
        steps.push(ComicStep {
            number: 1,
            kind: ClickKind::Left,
            local_x: (region.width / 2) as i32,
            local_y: (region.height / 2) as i32,
            target_name: None,
            raw_frame: latest_clean,
        });
    }

    // Stamp callout ring + cursor + numbered badge onto each step frame.
    let mut stamped_steps: Vec<(String, ClickKind, u32, CapturedImage)> =
        Vec::with_capacity(steps.len());
    for mut step in steps {
        let rgb = step.kind.badge_rgb();
        draw_ring_rgba(
            &mut step.raw_frame,
            step.local_x,
            step.local_y,
            22.0 * scale,
            3.5 * scale,
            rgb,
            245,
        );
        draw_cursor_arrow_rgba(&mut step.raw_frame, step.local_x, step.local_y, scale);
        let bx = (step.local_x + (22.0 * scale) as i32)
            .clamp(16, step.raw_frame.width as i32 - 16);
        let by = (step.local_y - (22.0 * scale) as i32)
            .clamp(16, step.raw_frame.height as i32 - 16);
        draw_numbered_badge_rgba(&mut step.raw_frame, bx, by, step.number, rgb, scale * 1.15);

        let title = format_step_title(step.number, step.kind, step.target_name.as_deref(), lang);
        stamped_steps.push((title, step.kind, step.number, step.raw_frame));
    }

    fs::create_dir_all(output_dir)?;
    let png_path = timestamped_path(output_dir, "Tutorial", "png");
    let html_path = png_path.with_extension("html");

    let comic_image = compose_comic_strip_image(&stamped_steps, scale, lang)?;
    let png_bytes = comic_image.encode_png(PngEncodeMode::Fast)?;
    fs::write(&png_path, &png_bytes)?;
    let _ = write_editable_html(&html_path, &stamped_steps, lang);

    Ok(TutorialOutcome::SavedComic {
        png_path,
        html_path,
        image: comic_image,
        steps: stamped_steps.len() as u32,
    })
}

fn query_uia_element_name(uia: &IUIAutomation, pt: (i32, i32)) -> Option<String> {
    let elem = unsafe { uia.ElementFromPoint(POINT { x: pt.0, y: pt.1 }).ok()? };
    let name = unsafe { elem.CurrentName().ok()?.to_string() };
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed.len() > 60 {
        return None;
    }
    Some(trimmed.replace(['\r', '\n', '\t'], " "))
}

fn format_step_title(num: u32, kind: ClickKind, target: Option<&str>, lang: Lang) -> String {
    let verb = kind.action_verb(lang);
    match (lang, target) {
        (Lang::Zh, Some(name)) => format!("步骤 {num} · {verb}「{name}」"),
        (Lang::Zh, None) => format!("步骤 {num} · {verb}"),
        (Lang::En, Some(name)) => format!("Step {num} · {verb} \"{name}\""),
        (Lang::En, None) => format!("Step {num} · {verb}"),
    }
}

/// Composes a vertical comic-strip tutorial image with DirectWrite typography headers.
fn compose_comic_strip_image(
    steps: &[(String, ClickKind, u32, CapturedImage)],
    scale: f32,
    lang: Lang,
) -> Result<CapturedImage, OverlayError> {
    let s = scale.clamp(1.0, 2.2);
    let pad = (24.0 * s).round() as u32;
    let header_h = (58.0 * s).round() as u32;
    let step_bar_h = (46.0 * s).round() as u32;
    let gap = (20.0 * s).round() as u32;

    let frame_w = steps[0].3.width;
    let frame_h = steps[0].3.height;
    let canvas_w = frame_w + pad * 2;
    let per_step_h = step_bar_h + frame_h;
    let total_h = (pad * 2 + header_h + steps.len() as u32 * per_step_h + (steps.len().saturating_sub(1) as u32) * gap)
        .min(30_000);

    let visible_steps = steps
        .len()
        .min(((total_h - pad * 2 - header_h + gap) / (per_step_h + gap)).max(1) as usize);
    let actual_h = pad * 2
        + header_h
        + visible_steps as u32 * per_step_h
        + (visible_steps.saturating_sub(1) as u32) * gap;

    let stride = (canvas_w as usize) * 4;
    let mut pixels = vec![0u8; stride * actual_h as usize];
    // Dark slate background (#12141A)
    for px in pixels.chunks_exact_mut(4) {
        px.copy_from_slice(&[0x12, 0x14, 0x1A, 255]);
    }

    let mut canvas = CapturedImage {
        width: canvas_w,
        height: actual_h,
        stride,
        format: PixelFormat::Rgba8,
        color_space: ColorSpace::Srgb,
        icc_profile: None,
        sdr_white_level_nits: None,
        pixels,
    };

    // Blit each step card background + screenshot pixels
    let mut labels_to_draw: Vec<(String, u32, u32, bool)> = Vec::with_capacity(visible_steps + 1);
    let main_title = match lang {
        Lang::Zh => format!("操作步骤教程（共 {visible_steps} 步）"),
        Lang::En => format!("Step-by-Step Guide ({visible_steps} Steps)"),
    };
    labels_to_draw.push((main_title, pad, pad, true));

    let mut y_cursor = pad + header_h;
    for (title, kind, number, img) in steps.iter().take(visible_steps) {
        // Step header bar (#1E222D)
        fill_box_rgba(
            &mut canvas,
            pad,
            y_cursor,
            frame_w,
            step_bar_h,
            [0x1E, 0x22, 0x2D, 255],
        );
        let badge_r = s;
        draw_numbered_badge_rgba(
            &mut canvas,
            (pad + (22.0 * s) as u32) as i32,
            (y_cursor + step_bar_h / 2) as i32,
            *number,
            kind.badge_rgb(),
            badge_r,
        );
        labels_to_draw.push((
            title.clone(),
            pad + (44.0 * s) as u32,
            y_cursor,
            false,
        ));

        // Copy step screenshot rows below the step header bar
        let img_y = (y_cursor + step_bar_h) as usize;
        let copy_h = (img.height.min(frame_h) as usize).min(actual_h as usize - img_y);
        let copy_w_bytes = (img.width.min(frame_w) as usize) * 4;
        for row in 0..copy_h {
            let dst_off = (img_y + row) * canvas.stride + (pad as usize) * 4;
            let src_off = row * img.stride;
            canvas.pixels[dst_off..dst_off + copy_w_bytes]
                .copy_from_slice(&img.pixels[src_off..src_off + copy_w_bytes]);
        }

        y_cursor += per_step_h + gap;
    }

    // Render crisp DirectWrite titles onto the composed comic-strip image
    bake_comic_labels(&mut canvas, &labels_to_draw, header_h, step_bar_h, s, lang)?;
    Ok(canvas)
}

fn bake_comic_labels(
    canvas: &mut CapturedImage,
    labels: &[(String, u32, u32, bool)],
    header_h: u32,
    step_bar_h: u32,
    scale: f32,
    lang: Lang,
) -> Result<(), OverlayError> {
    // Render only the narrow header strips via Direct2D offscreen surface so memory stays tiny
    // even on very tall comic strips.
    let strip_h = header_h.max(step_bar_h);
    let strip_w = canvas.width;
    unsafe {
        let mut d3d = None;
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut d3d),
            None,
            None,
        )?;
        let d3d: ID3D11Device =
            d3d.ok_or(OverlayError::InvalidCapture("D3D11 returned no device"))?;
        let dxgi: IDXGIDevice = d3d.cast()?;
        let d2d_factory: ID2D1Factory1 =
            D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
        let d2d = d2d_factory.CreateDevice(&dxgi)?;
        let context = d2d.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?;
        context.SetDpi(96.0, 96.0);
        context.SetUnitMode(D2D1_UNIT_MODE_PIXELS);

        let props = |options: D2D1_BITMAP_OPTIONS| D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
            bitmapOptions: options,
            ..Default::default()
        };
        let size = D2D_SIZE_U {
            width: strip_w,
            height: strip_h,
        };
        let target = context.CreateBitmap(
            size,
            None,
            0,
            &props(D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW),
        )?;
        let staging = context.CreateBitmap(
            size,
            None,
            0,
            &props(D2D1_BITMAP_OPTIONS_CPU_READ | D2D1_BITMAP_OPTIONS_CANNOT_DRAW),
        )?;
        context.SetTarget(&target);
        let brush = context
            .cast::<ID2D1RenderTarget>()?
            .CreateSolidColorBrush(&rgba(0xFFFFFF, 1.0), None)?;

        let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
        let font = wide_nul(lang.ui_font());
        let locale = wide_nul(lang.locale());
        let title_fmt = dwrite.CreateTextFormat(
            PCWSTR(font.as_ptr()),
            None,
            DWRITE_FONT_WEIGHT_BOLD,
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            20.0 * scale,
            PCWSTR(locale.as_ptr()),
        )?;
        title_fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;

        let step_fmt = dwrite.CreateTextFormat(
            PCWSTR(font.as_ptr()),
            None,
            DWRITE_FONT_WEIGHT_SEMI_BOLD,
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            15.5 * scale,
            PCWSTR(locale.as_ptr()),
        )?;
        step_fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;

        for (text, x, y, is_main) in labels {
            let box_h = if *is_main { header_h } else { step_bar_h };
            let wide: Vec<u16> = text.encode_utf16().collect();
            context.BeginDraw();
            context.Clear(Some(&D2D1_COLOR_F {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.0,
            }));
            brush.SetColor(&rgba(0xF5F7FA, 1.0));
            let rect = D2D_RECT_F {
                left: *x as f32,
                top: 0.0,
                right: (strip_w.saturating_sub(16)) as f32,
                bottom: box_h as f32,
            };
            context.DrawText(
                &wide,
                if *is_main { &title_fmt } else { &step_fmt },
                &rect,
                &brush,
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
                DWRITE_MEASURING_MODE_NATURAL,
            );
            context.EndDraw(None, None)?;

            staging.CopyFromBitmap(None, &target, None)?;
            let mapped = staging.Map(D2D1_MAP_OPTIONS_READ)?;
            let src_pitch = mapped.pitch as usize;
            for row in 0..(box_h as usize) {
                let dst_y = (*y as usize) + row;
                if dst_y >= canvas.height as usize {
                    break;
                }
                let src_row = std::slice::from_raw_parts(
                    mapped.bits.add(row * src_pitch),
                    strip_w as usize * 4,
                );
                let dst_row = &mut canvas.pixels
                    [dst_y * canvas.stride..dst_y * canvas.stride + strip_w as usize * 4];
                for (s_px, d_px) in src_row.chunks_exact(4).zip(dst_row.chunks_exact_mut(4)) {
                    let a = u32::from(s_px[3]);
                    if a == 0 {
                        continue;
                    }
                    let inv = 255 - a;
                    d_px[0] = (u32::from(s_px[2]) + (u32::from(d_px[0]) * inv + 127) / 255).min(255) as u8;
                    d_px[1] = (u32::from(s_px[1]) + (u32::from(d_px[1]) * inv + 127) / 255).min(255) as u8;
                    d_px[2] = (u32::from(s_px[0]) + (u32::from(d_px[2]) * inv + 127) / 255).min(255) as u8;
                    d_px[3] = 255;
                }
            }
            let _ = staging.Unmap();
        }
    }
    Ok(())
}

fn write_editable_html(
    html_path: &Path,
    steps: &[(String, ClickKind, u32, CapturedImage)],
    lang: Lang,
) -> Result<(), OverlayError> {
    let heading = match lang {
        Lang::Zh => "操作步骤教程（点击任意标题可直接修改文字）",
        Lang::En => "Step-by-Step Guide (Click any step title to edit)",
    };
    let mut html = format!(
        r#"<!DOCTYPE html>
<html lang="zh-CN">
<head>
<meta charset="utf-8">
<title>{heading}</title>
<style>
  body {{ background:#0f1117; color:#f3f5f8; font-family:"Microsoft YaHei UI","Segoe UI",sans-serif; max-width:960px; margin:32px auto; padding:0 20px; }}
  h1 {{ font-size:24px; margin-bottom:24px; }}
  .step {{ background:#1b1f2a; border:1px solid #2d3343; border-radius:12px; margin-bottom:24px; overflow:hidden; box-shadow:0 8px 24px rgba(0,0,0,.35); }}
  .step-head {{ padding:14px 18px; font-size:16px; font-weight:600; outline:none; border-bottom:1px solid #2a3040; }}
  .step-head:focus {{ background:#242a38; }}
  .step img {{ display:block; width:100%; height:auto; }}
</style>
</head>
<body>
<h1 contenteditable="true">{heading}</h1>
"#
    );
    for (title, _, _, img) in steps {
        if let Ok(png) = img.encode_png(PngEncodeMode::Fast) {
            let b64 = base64_encode(&png);
            let escaped = title
                .replace('&', "&amp;")
                .replace('<', "&lt;")
                .replace('>', "&gt;");
            html.push_str(&format!(
                r#"<div class="step"><div class="step-head" contenteditable="true">{escaped}</div><img src="data:image/png;base64,{b64}" alt="{escaped}"/></div>
"#
            ));
        }
    }
    html.push_str("</body></html>\n");
    fs::write(html_path, html)?;
    Ok(())
}

fn base64_encode(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] =
        b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = if chunk.len() > 1 { u32::from(chunk[1]) } else { 0 };
        let b2 = if chunk.len() > 2 { u32::from(chunk[2]) } else { 0 };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3F) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((n >> 6) & 0x3F) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(n & 0x3F) as usize] as char
        } else {
            '='
        });
    }
    out
}

// ============================================================================
// Fast Software RGBA8 Drawing Primitives (Cursor, Halo, Ripple, Digit Badges)
// ============================================================================

fn fill_box_rgba(img: &mut CapturedImage, x0: u32, y0: u32, w: u32, h: u32, rgba_px: [u8; 4]) {
    let x1 = (x0 + w).min(img.width) as usize;
    let y1 = (y0 + h).min(img.height) as usize;
    for y in (y0 as usize)..y1 {
        let row = y * img.stride;
        for x in (x0 as usize)..x1 {
            let off = row + x * 4;
            img.pixels[off..off + 4].copy_from_slice(&rgba_px);
        }
    }
}

#[inline]
fn blend_px_rgba(img: &mut CapturedImage, x: i32, y: i32, rgb: [u8; 3], alpha: u8) {
    if x < 0 || y < 0 || x as u32 >= img.width || y as u32 >= img.height || alpha == 0 {
        return;
    }
    let off = (y as usize) * img.stride + (x as usize) * 4;
    let a = u32::from(alpha);
    let inv = 255 - a;
    img.pixels[off] = ((u32::from(rgb[0]) * a + u32::from(img.pixels[off]) * inv) / 255) as u8;
    img.pixels[off + 1] =
        ((u32::from(rgb[1]) * a + u32::from(img.pixels[off + 1]) * inv) / 255) as u8;
    img.pixels[off + 2] =
        ((u32::from(rgb[2]) * a + u32::from(img.pixels[off + 2]) * inv) / 255) as u8;
    img.pixels[off + 3] = 255;
}

fn draw_filled_circle_rgba(
    img: &mut CapturedImage,
    cx: i32,
    cy: i32,
    radius: f32,
    rgb: [u8; 3],
    max_alpha: u8,
) {
    let pad = radius.ceil() as i32 + 1;
    for y in (cy - pad)..=(cy + pad) {
        for x in (cx - pad)..=(cx + pad) {
            let d = ((x - cx) as f32).hypot((y - cy) as f32);
            let cov = (radius + 0.5 - d).clamp(0.0, 1.0);
            if cov > 0.0 {
                blend_px_rgba(img, x, y, rgb, (f32::from(max_alpha) * cov) as u8);
            }
        }
    }
}

fn draw_ring_rgba(
    img: &mut CapturedImage,
    cx: i32,
    cy: i32,
    radius: f32,
    thickness: f32,
    rgb: [u8; 3],
    max_alpha: u8,
) {
    let half = thickness * 0.5;
    let pad = (radius + half + 2.0).ceil() as i32;
    for y in (cy - pad)..=(cy + pad) {
        for x in (cx - pad)..=(cx + pad) {
            let d = ((x - cx) as f32).hypot((y - cy) as f32);
            let cov = (half + 0.5 - (d - radius).abs()).clamp(0.0, 1.0);
            if cov > 0.0 {
                blend_px_rgba(img, x, y, rgb, (f32::from(max_alpha) * cov) as u8);
            }
        }
    }
}

fn draw_numbered_badge_rgba(
    img: &mut CapturedImage,
    cx: i32,
    cy: i32,
    number: u32,
    rgb: [u8; 3],
    scale: f32,
) {
    let r = (13.0 * scale).max(11.0);
    draw_filled_circle_rgba(img, cx, cy, r + 1.5, [255, 255, 255], 245);
    draw_filled_circle_rgba(img, cx, cy, r, rgb, 255);

    let text = number.to_string();
    let px_scale = (2.0 * scale).round().max(2.0) as i32;
    let glyph_w = 5 * px_scale;
    let glyph_h = 7 * px_scale;
    let gap = px_scale;
    let total_w = text.len() as i32 * glyph_w + (text.len().saturating_sub(1) as i32) * gap;
    let mut gx = cx - total_w / 2;
    let gy = cy - glyph_h / 2;
    for ch in text.chars() {
        let rows = digit_5x7(ch);
        for (ry, &bits) in rows.iter().enumerate() {
            for rx in 0..5 {
                if (bits >> (4 - rx)) & 1 != 0 {
                    for dy in 0..px_scale {
                        for dx in 0..px_scale {
                            blend_px_rgba(
                                img,
                                gx + rx * px_scale + dx,
                                gy + (ry as i32) * px_scale + dy,
                                [255, 255, 255],
                                255,
                            );
                        }
                    }
                }
            }
        }
        gx += glyph_w + gap;
    }
}

const fn digit_5x7(ch: char) -> [u8; 7] {
    match ch {
        '0' => [0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110],
        '1' => [0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
        '2' => [0b01110, 0b10001, 0b00001, 0b00110, 0b01000, 0b10000, 0b11111],
        '3' => [0b11110, 0b00001, 0b00001, 0b01110, 0b00001, 0b00001, 0b11110],
        '4' => [0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010],
        '5' => [0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110],
        '6' => [0b00110, 0b01000, 0b10000, 0b11110, 0b10001, 0b10001, 0b01110],
        '7' => [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000],
        '8' => [0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110],
        '9' => [0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00010, 0b01100],
        _ => [0; 7],
    }
}

fn draw_cursor_arrow_rgba(img: &mut CapturedImage, tip_x: i32, tip_y: i32, scale: f32) {
    // Classic 12x18 pointer arrow silhouette (1 = dark border, 2 = white fill)
    const CURSOR: [&str; 17] = [
        "1...........",
        "11..........",
        "121.........",
        "1221........",
        "12221.......",
        "122221......",
        "1222221.....",
        "12222221....",
        "122222221...",
        "1222222221..",
        "12222211111.",
        "1221221.....",
        "121.1221....",
        "11..1221....",
        "1....1221...",
        ".....1221...",
        "......11....",
    ];
    let s = scale.round().max(1.0) as i32;
    for (ry, row) in CURSOR.iter().enumerate() {
        for (rx, ch) in row.bytes().enumerate() {
            let rgb = match ch {
                b'1' => [20, 22, 28],
                b'2' => [255, 255, 255],
                _ => continue,
            };
            for dy in 0..s {
                for dx in 0..s {
                    blend_px_rgba(
                        img,
                        tip_x + (rx as i32) * s + dx,
                        tip_y + (ry as i32) * s + dy,
                        rgb,
                        255,
                    );
                }
            }
        }
    }
}

// ============================================================================
// Floating Window & Direct2D Control Bar Renderer
// ============================================================================

fn timestamped_path(dir: &Path, prefix: &str, ext: &str) -> PathBuf {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    dir.join(format!("{prefix}_{secs}.{ext}"))
}

struct ComApartment(bool);

impl ComApartment {
    fn init() -> Self {
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        Self(hr.is_ok())
    }
}

impl Drop for ComApartment {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() };
        }
    }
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
    let x = center_x.clamp(
        i64::from(vx),
        i64::from(vx) + i64::from(vw) - i64::from(win_w),
    );
    let y = y.clamp(
        i64::from(vy),
        i64::from(vy) + i64::from(vh) - i64::from(win_h),
    );
    (x as i32, y as i32)
}

fn button_rects(started: bool) -> Vec<(BarButton, (f32, f32, f32, f32))> {
    if !started {
        vec![
            (BarButton::ModeComic, (148.0, 7.0, 216.0, 37.0)),
            (BarButton::ModeVideo, (222.0, 7.0, 282.0, 37.0)),
            (BarButton::StartOrFinish, (290.0, 7.0, 352.0, 37.0)),
            (BarButton::Cancel, (358.0, 7.0, 412.0, 37.0)),
        ]
    } else {
        vec![
            (BarButton::StartOrFinish, (280.0, 7.0, 350.0, 37.0)),
            (BarButton::Cancel, (356.0, 7.0, 412.0, 37.0)),
        ]
    }
}

fn hit_button(fx: f32, fy: f32, started: bool) -> Option<BarButton> {
    button_rects(started)
        .into_iter()
        .find_map(|(btn, (l, t, r, b))| (fx >= l && fx <= r && fy >= t && fy <= b).then_some(btn))
}

fn client_coords(lp: LPARAM) -> (i32, i32) {
    ((lp.0 & 0xFFFF) as i16 as i32, ((lp.0 >> 16) & 0xFFFF) as i16 as i32)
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
            w!("CaptureToolTutBorder"),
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
            w!("CaptureToolTutBar"),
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

unsafe extern "system" fn bar_proc(hwnd: HWND, message: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match message {
        WM_ERASEBKGND => LRESULT(1),
        WM_CLOSE => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, message, wp, lp),
    }
}

unsafe extern "system" fn border_proc(hwnd: HWND, message: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match message {
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            let border_brush = CreateSolidBrush(COLORREF(0x0040_B3FF)); // Amber gold RGB(255, 179, 64)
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
    info_font: IDWriteTextFormat,
    lang: Lang,
}

impl BarRenderer {
    fn new(
        hwnd: HWND,
        lang: Lang,
        scale: f32,
        pixel_w: u32,
        pixel_h: u32,
    ) -> Result<Self, OverlayError> {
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
        let info_font = unsafe {
            let fmt = dwrite.CreateTextFormat(
                PCWSTR(font_name.as_ptr()),
                None,
                DWRITE_FONT_WEIGHT_SEMI_BOLD,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                12.5,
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
            info_font,
            lang,
        })
    }

    fn draw(
        &self,
        mode: TutorialMode,
        started: bool,
        steps: u32,
        elapsed_ms: u64,
        hovered: Option<BarButton>,
        blink_on: bool,
    ) -> Result<(), OverlayError> {
        unsafe {
            self.target.BeginDraw();
            self.target.Clear(Some(&rgba(0x16181D, 1.0)));

            self.brush.SetColor(&rgba(0x4A3E28, 1.0));
            let frame = D2D_RECT_F {
                left: 0.5,
                top: 0.5,
                right: BAR_WIDTH as f32 - 0.5,
                bottom: BAR_HEIGHT as f32 - 0.5,
            };
            self.target.DrawRectangle(&frame, &self.brush, 1.0, None);

            let dot_color = if !started {
                rgba(0xFFB340, 1.0)
            } else if blink_on {
                rgba(0xFF444F, 1.0)
            } else {
                rgba(0x7A2228, 1.0)
            };
            self.brush.SetColor(&dot_color);
            self.target.FillEllipse(
                &D2D1_ELLIPSE {
                    point: D2D_POINT_2F { x: 16.0, y: 22.0 },
                    radiusX: 5.0,
                    radiusY: 5.0,
                },
                &self.brush,
            );

            let status = match (started, mode, self.lang) {
                (false, _, Lang::Zh) => "步骤教程 · 选模式".to_owned(),
                (false, _, Lang::En) => "Guide · Pick mode".to_owned(),
                (true, TutorialMode::Comic, Lang::Zh) => format!("连环画 · 已记 {steps} 步"),
                (true, TutorialMode::Comic, Lang::En) => format!("Comic · {steps} steps"),
                (true, TutorialMode::Video, Lang::Zh) => {
                    let s = elapsed_ms / 1000;
                    format!("{:02}:{:02} · {steps} 步", s / 60, s % 60)
                }
                (true, TutorialMode::Video, Lang::En) => {
                    let s = elapsed_ms / 1000;
                    format!("{:02}:{:02} · {steps} steps", s / 60, s % 60)
                }
            };
            let status_w: Vec<u16> = status.encode_utf16().collect();
            self.brush.SetColor(&rgba(0xF5F7FA, 1.0));
            let info_rect = D2D_RECT_F {
                left: 28.0,
                top: 0.0,
                right: if started { 274.0 } else { 144.0 },
                bottom: BAR_HEIGHT as f32,
            };
            self.target.DrawText(
                &status_w,
                &self.info_font,
                &info_rect,
                &self.brush,
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
                DWRITE_MEASURING_MODE_NATURAL,
            );

            for (btn, (l, t, r, b)) in button_rects(started) {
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
                let active_mode = (btn == BarButton::ModeComic && mode == TutorialMode::Comic)
                    || (btn == BarButton::ModeVideo && mode == TutorialMode::Video);
                let bg = match (btn, active_mode, is_hover) {
                    (BarButton::StartOrFinish, _, true) => rgba(0xFFC15E, 1.0),
                    (BarButton::StartOrFinish, _, false) => rgba(0xE89B25, 1.0),
                    (_, true, _) => rgba(0x0088CC, 1.0),
                    (_, false, true) => rgba(0x323846, 1.0),
                    (_, false, false) => rgba(0x232732, 1.0),
                };
                self.brush.SetColor(&bg);
                self.target.FillRoundedRectangle(&rounded, &self.brush);

                let text = match btn {
                    BarButton::ModeComic => self.lang.tut_comic(),
                    BarButton::ModeVideo => self.lang.tut_video(),
                    BarButton::StartOrFinish if !started => self.lang.tut_start(),
                    BarButton::StartOrFinish => self.lang.tut_finish(),
                    BarButton::Cancel => self.lang.rec_cancel(),
                };
                let wide: Vec<u16> = text.encode_utf16().collect();
                let fg = if btn == BarButton::StartOrFinish {
                    rgba(0x14161A, 1.0)
                } else {
                    rgba(0xFFFFFF, 1.0)
                };
                self.brush.SetColor(&fg);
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
