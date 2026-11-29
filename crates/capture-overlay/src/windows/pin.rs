use std::fs::{self, File};
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use ::windows::core::{w, Error, PCWSTR};
use ::windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM};
use ::windows::Win32::Graphics::Direct2D::Common::*;
use ::windows::Win32::Graphics::Direct2D::*;
use ::windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use ::windows::Win32::Graphics::Gdi::ValidateRect;
use ::windows::Win32::System::LibraryLoader::GetModuleHandleW;
use ::windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, SetFocus, VK_CONTROL, VK_ESCAPE,
};
use ::windows::Win32::UI::WindowsAndMessaging::*;
use capture_core::{CapturedImage, PngEncodeMode};

use crate::i18n::Lang;
use crate::windows::render::bgra_pixels;
use crate::windows::ThreadDpi;
use crate::OverlayError;

const CLOSE_PIN: u32 = WM_APP + 20;
const MENU_COPY: usize = 1;
const MENU_SAVE: usize = 2;
const MENU_RESET_SIZE: usize = 3;
const MENU_RESET_OPACITY: usize = 4;
const MENU_CLOSE: usize = 5;

static NEXT_PIN_ID: AtomicU64 = AtomicU64::new(1);

pub(super) fn run(
    image: CapturedImage,
    origin: (i32, i32),
    save_dir: Option<PathBuf>,
) -> Result<(), OverlayError> {
    if image.width == 0 || image.height == 0 {
        return Err(OverlayError::InvalidCapture("pinned image is empty"));
    }
    let _dpi = ThreadDpi::per_monitor()?;
    let (bgra, stride) = bgra_pixels(&image)?;
    let pitch = u32::try_from(stride)
        .map_err(|_| OverlayError::InvalidCapture("pinned image row is too wide"))?;

    let class_name: Vec<u16> = format!(
        "CaptureToolPin_{}",
        NEXT_PIN_ID.fetch_add(1, Ordering::Relaxed)
    )
    .encode_utf16()
    .chain(Some(0))
    .collect();
    let class = PinClass::register(class_name)?;
    let window = PinWindow::create(&class, origin, image.width as i32, image.height as i32)?;

    let mut renderer = PinRenderer::new(window.0, image.width, image.height, &bgra, pitch)?;
    let mut state = PinState {
        x: origin.0,
        y: origin.1,
        base_w: image.width,
        base_h: image.height,
        scale: 1.0,
        opacity: 1.0,
        dragging: None,
    };

    unsafe {
        let _ = SetLayeredWindowAttributes(window.0, COLORREF(0), 255, LWA_ALPHA);
        let _ = ShowWindow(window.0, SW_SHOW);
        let _ = SetForegroundWindow(window.0);
        let _ = SetFocus(window.0);
    }
    renderer.draw(state.scaled_width(), state.scaled_height(), state.scale)?;

    let mut msg = MSG::default();
    loop {
        match unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 {
            -1 => return Err(Error::from_win32().into()),
            0 => return Ok(()),
            _ => {}
        }
        if msg.hwnd != window.0 {
            unsafe {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            continue;
        }
        match msg.message {
            WM_LBUTTONDOWN => {
                state.dragging = Some((msg.pt.x - state.x, msg.pt.y - state.y));
                unsafe { SetCapture(window.0) };
            }
            WM_MOUSEMOVE => {
                if let Some((ox, oy)) = state.dragging {
                    state.x = msg.pt.x - ox;
                    state.y = msg.pt.y - oy;
                    unsafe {
                        let _ = SetWindowPos(
                            window.0,
                            HWND_TOPMOST,
                            state.x,
                            state.y,
                            0,
                            0,
                            SWP_NOSIZE | SWP_NOACTIVATE,
                        );
                    }
                }
            }
            WM_LBUTTONUP => {
                if state.dragging.take().is_some() {
                    unsafe { let _ = ReleaseCapture(); }
                }
            }
            WM_LBUTTONDBLCLK => {
                if let Err(err) = copy_pinned(&image) {
                    eprintln!("capturetool pin copy: {err}");
                }
            }
            WM_MOUSEWHEEL => {
                let delta = ((msg.wParam.0 >> 16) as i16) as f32 / 120.0;
                let ctrl = unsafe { GetKeyState(VK_CONTROL.0 as i32) } < 0;
                if ctrl {
                    state.opacity = (state.opacity + delta * 0.1).clamp(0.2, 1.0);
                    apply_opacity(window.0, state.opacity);
                } else {
                    let old_w = state.scaled_width() as f32;
                    let old_h = state.scaled_height() as f32;
                    let mut next = (state.scale * (1.0 + delta * 0.1)).clamp(0.2, 5.0);
                    if (next - 1.0).abs() < 0.04 {
                        next = 1.0;
                    }
                    state.scale = next;
                    let new_w = state.scaled_width();
                    let new_h = state.scaled_height();
                    // Keep cursor anchored during zoom.
                    let rel_x = ((msg.pt.x - state.x) as f32 / old_w).clamp(0.0, 1.0);
                    let rel_y = ((msg.pt.y - state.y) as f32 / old_h).clamp(0.0, 1.0);
                    state.x = msg.pt.x - (rel_x * new_w as f32).round() as i32;
                    state.y = msg.pt.y - (rel_y * new_h as f32).round() as i32;
                    resize_window(window.0, &mut renderer, &state)?;
                }
            }
            WM_RBUTTONUP => {
                match context_menu(window.0) {
                    Ok(MENU_COPY) => {
                        if let Err(err) = copy_pinned(&image) {
                            eprintln!("capturetool pin copy: {err}");
                        }
                    }
                    Ok(MENU_SAVE) => {
                        if let Err(err) = save_pinned(&image, save_dir.as_ref()) {
                            eprintln!("capturetool pin save: {err}");
                        }
                    }
                    Ok(MENU_RESET_SIZE) => {
                        state.scale = 1.0;
                        resize_window(window.0, &mut renderer, &state)?;
                    }
                    Ok(MENU_RESET_OPACITY) => {
                        state.opacity = 1.0;
                        apply_opacity(window.0, state.opacity);
                    }
                    Ok(MENU_CLOSE) => return Ok(()),
                    Ok(_) => {}
                    Err(err) => eprintln!("capturetool pin menu: {err}"),
                }
            }
            WM_KEYDOWN => {
                let vk = msg.wParam.0 as u16;
                let ctrl = unsafe { GetKeyState(VK_CONTROL.0 as i32) } < 0;
                if vk == VK_ESCAPE.0 {
                    return Ok(());
                } else if ctrl && vk == 0x43 {
                    if let Err(err) = copy_pinned(&image) {
                        eprintln!("capturetool pin copy: {err}");
                    }
                } else if ctrl && vk == 0x53 {
                    if let Err(err) = save_pinned(&image, save_dir.as_ref()) {
                        eprintln!("capturetool pin save: {err}");
                    }
                }
            }
            WM_PAINT => {
                unsafe {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                renderer.draw(state.scaled_width(), state.scaled_height(), state.scale)?;
            }
            WM_CLOSE | CLOSE_PIN => return Ok(()),
            _ => unsafe {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            },
        }
    }
}

struct PinState {
    x: i32,
    y: i32,
    base_w: u32,
    base_h: u32,
    scale: f32,
    opacity: f32,
    dragging: Option<(i32, i32)>,
}

impl PinState {
    fn scaled_width(&self) -> u32 {
        ((self.base_w as f32 * self.scale).round() as u32).max(24)
    }

    fn scaled_height(&self) -> u32 {
        ((self.base_h as f32 * self.scale).round() as u32).max(24)
    }
}

fn apply_opacity(hwnd: HWND, opacity: f32) {
    let alpha = (opacity.clamp(0.2, 1.0) * 255.0).round() as u8;
    unsafe {
        let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), alpha, LWA_ALPHA);
    }
}

fn resize_window(
    hwnd: HWND,
    renderer: &mut PinRenderer,
    state: &PinState,
) -> Result<(), OverlayError> {
    let w = state.scaled_width();
    let h = state.scaled_height();
    unsafe {
        let _ = SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            state.x,
            state.y,
            w as i32,
            h as i32,
            SWP_NOACTIVATE,
        );
    }
    renderer.resize(w, h)?;
    renderer.draw(w, h, state.scale)
}

fn copy_pinned(image: &CapturedImage) -> Result<(), OverlayError> {
    let png = image.encode_png(PngEncodeMode::Fast)?;
    capture_platform::copy_image_to_clipboard(image, &png)?;
    Ok(())
}

fn save_pinned(image: &CapturedImage, save_dir: Option<&PathBuf>) -> Result<PathBuf, OverlayError> {
    let folder = match save_dir {
        Some(dir) => dir.clone(),
        None => {
            let profile = std::env::var_os("USERPROFILE")
                .ok_or(OverlayError::InvalidCapture("USERPROFILE is unavailable"))?;
            PathBuf::from(profile).join("Pictures").join("CaptureTool")
        }
    };
    fs::create_dir_all(&folder)?;
    let png = image.encode_png(PngEncodeMode::Fast)?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
    let path = folder.join(format!("Pin_{stamp}.png"));
    let mut file = File::create_new(&path)?;
    file.write_all(&png)?;
    Ok(path)
}

fn context_menu(hwnd: HWND) -> ::windows::core::Result<usize> {
    let lang = Lang::detect();
    let wide = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<_>>();
    let copy = wide(lang.pin_copy());
    let save = wide(lang.pin_save());
    let reset_size = wide(lang.pin_reset_size());
    let reset_opacity = wide(lang.pin_reset_opacity());
    let close = wide(lang.pin_close());
    let menu = MenuGuard(unsafe { CreatePopupMenu()? });
    let mut cursor = POINT::default();
    unsafe {
        AppendMenuW(menu.0, MF_STRING, MENU_COPY, PCWSTR(copy.as_ptr()))?;
        AppendMenuW(menu.0, MF_STRING, MENU_SAVE, PCWSTR(save.as_ptr()))?;
        AppendMenuW(menu.0, MF_SEPARATOR, 0, PCWSTR::null())?;
        AppendMenuW(menu.0, MF_STRING, MENU_RESET_SIZE, PCWSTR(reset_size.as_ptr()))?;
        AppendMenuW(menu.0, MF_STRING, MENU_RESET_OPACITY, PCWSTR(reset_opacity.as_ptr()))?;
        AppendMenuW(menu.0, MF_SEPARATOR, 0, PCWSTR::null())?;
        AppendMenuW(menu.0, MF_STRING, MENU_CLOSE, PCWSTR(close.as_ptr()))?;
        GetCursorPos(&mut cursor)?;
        let _ = SetForegroundWindow(hwnd);
        let cmd = TrackPopupMenu(
            menu.0,
            TPM_RIGHTBUTTON | TPM_RETURNCMD | TPM_NONOTIFY,
            cursor.x,
            cursor.y,
            0,
            hwnd,
            None,
        );
        let _ = PostMessageW(hwnd, WM_NULL, WPARAM(0), LPARAM(0));
        Ok(cmd.0 as usize)
    }
}

struct PinRenderer {
    target: ID2D1HwndRenderTarget,
    bitmap: ID2D1Bitmap,
    border_brush: ID2D1SolidColorBrush,
}

impl PinRenderer {
    fn new(
        hwnd: HWND,
        width: u32,
        height: u32,
        bgra: &[u8],
        pitch: u32,
    ) -> Result<Self, OverlayError> {
        unsafe {
            let factory: ID2D1Factory =
                D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let render_props = D2D1_RENDER_TARGET_PROPERTIES {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_IGNORE,
                },
                dpiX: 96.0,
                dpiY: 96.0,
                ..Default::default()
            };
            let hwnd_props = D2D1_HWND_RENDER_TARGET_PROPERTIES {
                hwnd,
                pixelSize: D2D_SIZE_U { width, height },
                presentOptions: D2D1_PRESENT_OPTIONS_NONE,
            };
            let target = factory.CreateHwndRenderTarget(&render_props, &hwnd_props)?;
            let bmp_props = D2D1_BITMAP_PROPERTIES {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_IGNORE,
                },
                dpiX: 96.0,
                dpiY: 96.0,
            };
            let bitmap = target.CreateBitmap(
                D2D_SIZE_U { width, height },
                Some(bgra.as_ptr().cast()),
                pitch,
                &bmp_props,
            )?;
            let border = D2D1_COLOR_F { r: 0.0, g: 184.0 / 255.0, b: 1.0, a: 0.9 };
            let border_brush = target.CreateSolidColorBrush(&border, None)?;
            Ok(Self { target, bitmap, border_brush })
        }
    }

    fn resize(&mut self, width: u32, height: u32) -> Result<(), OverlayError> {
        unsafe {
            self.target.Resize(&D2D_SIZE_U { width, height })?;
        }
        Ok(())
    }

    fn draw(&self, width: u32, height: u32, scale: f32) -> Result<(), OverlayError> {
        let dest = D2D_RECT_F {
            left: 0.0,
            top: 0.0,
            right: width as f32,
            bottom: height as f32,
        };
        let interp = if (scale - 1.0).abs() < 0.001 {
            D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR
        } else {
            D2D1_BITMAP_INTERPOLATION_MODE_LINEAR
        };
        unsafe {
            self.target.BeginDraw();
            self.target.DrawBitmap(&self.bitmap, Some(&dest), 1.0, interp, None);
            let border = D2D_RECT_F {
                left: 0.5,
                top: 0.5,
                right: width as f32 - 0.5,
                bottom: height as f32 - 0.5,
            };
            self.target.DrawRectangle(&border, &self.border_brush, 1.0, None);
            self.target.EndDraw(None, None)?;
        }
        Ok(())
    }
}

unsafe extern "system" fn pin_proc(hwnd: HWND, message: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match message {
        WM_PAINT => {
            let _ = ValidateRect(hwnd, None);
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_SETCURSOR if lp.0 as u16 == HTCLIENT as u16 => {
            if let Ok(cursor) = LoadCursorW(None, IDC_SIZEALL) {
                SetCursor(cursor);
            }
            LRESULT(1)
        }
        WM_CLOSE => {
            let _ = PostMessageW(hwnd, CLOSE_PIN, WPARAM(0), LPARAM(0));
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, message, wp, lp),
    }
}

struct PinClass {
    instance: HINSTANCE,
    name: Vec<u16>,
}

impl PinClass {
    fn register(name: Vec<u16>) -> Result<Self, OverlayError> {
        let instance = HINSTANCE(unsafe { GetModuleHandleW(None)? }.0);
        let class = WNDCLASSW {
            style: CS_DBLCLKS,
            lpfnWndProc: Some(pin_proc),
            hInstance: instance,
            lpszClassName: PCWSTR(name.as_ptr()),
            ..Default::default()
        };
        if unsafe { RegisterClassW(&class) } == 0 {
            return Err(Error::from_win32().into());
        }
        Ok(Self { instance, name })
    }
}

impl Drop for PinClass {
    fn drop(&mut self) {
        unsafe { let _ = UnregisterClassW(PCWSTR(self.name.as_ptr()), self.instance); }
    }
}

struct PinWindow(HWND);

impl PinWindow {
    fn create(class: &PinClass, origin: (i32, i32), w: i32, h: i32) -> Result<Self, OverlayError> {
        unsafe {
            let hwnd = CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_LAYERED,
                PCWSTR(class.name.as_ptr()),
                w!("CaptureTool Pin"),
                WS_POPUP,
                origin.0,
                origin.1,
                w,
                h,
                None,
                None,
                class.instance,
                None,
            )?;
            Ok(Self(hwnd))
        }
    }
}

impl Drop for PinWindow {
    fn drop(&mut self) {
        unsafe { let _ = DestroyWindow(self.0); }
    }
}

struct MenuGuard(HMENU);

impl Drop for MenuGuard {
    fn drop(&mut self) {
        unsafe { let _ = DestroyMenu(self.0); }
    }
}
