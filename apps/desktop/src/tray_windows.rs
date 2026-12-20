use std::cell::Cell;
use std::error::Error;
use std::os::windows::ffi::OsStrExt;

use capture_overlay::i18n::Lang;
use capture_platform::ScreenCapturer;
use windows::core::{w, Error as WinError, PCWSTR};
use windows::Win32::Foundation::{BOOL, HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateBitmap, CreateDIBSection, DeleteObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
    DIB_RGB_COLORS, HBITMAP,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, UnregisterHotKey, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, VK_F9,
};
use windows::Win32::UI::Shell::{
    ShellExecuteW, Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE,
    NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::{capture_now, updater_windows};

const CLASS: PCWSTR = w!("CaptureToolTray");
const TRAY_NOTIFY: u32 = WM_APP + 10;
const TRAY_ACTION: u32 = WM_APP + 11;
const HOTKEY_ID: i32 = 1;
const MENU_CAPTURE: usize = 1;
const MENU_FOLDER: usize = 2;
const MENU_UPDATE: usize = 3;
const MENU_QUIT: usize = 4;

pub(super) fn run(mut capturer: ScreenCapturer) -> Result<(), Box<dyn Error>> {
    let capturing = Cell::new(false);
    let class = WindowClass::register()?;
    let window = Window::new(&class, &capturing)?;
    let hotkey = Hotkey::register(window.0)?;
    let _icon = TrayIcon::add(window.0, hotkey.name)?;
    updater_windows::spawn_background_updater(window.0);
    println!("CaptureTool is running. Global hotkey is {}.", hotkey.name);

    let mut msg = MSG::default();
    loop {
        match unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 {
            -1 => return Err(WinError::from_win32().into()),
            0 => return Ok(()),
            _ => {}
        }
        match (msg.hwnd == window.0, msg.message, msg.wParam.0) {
            (true, WM_HOTKEY, id) if id == HOTKEY_ID as usize => {
                capture(&mut capturer, &capturing);
            }
            (true, TRAY_ACTION, _) => match msg.lParam.0 as u32 {
                WM_LBUTTONUP | WM_LBUTTONDBLCLK => capture(&mut capturer, &capturing),
                WM_RBUTTONUP => match menu(window.0, hotkey.name) {
                    Ok(MENU_CAPTURE) => capture(&mut capturer, &capturing),
                    Ok(MENU_FOLDER) => {
                        if let Err(error) = open_folder(window.0) {
                            eprintln!("capturetool: {error}");
                        }
                    }
                    Ok(MENU_UPDATE) => updater_windows::spawn_manual_check(window.0),
                    Ok(MENU_QUIT) => return Ok(()),
                    Ok(_) => {}
                    Err(error) => eprintln!("capturetool: {error}"),
                },
                _ => {}
            },
            _ => unsafe {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            },
        }
    }
}

fn capture(capturer: &mut ScreenCapturer, capturing: &Cell<bool>) {
    if capturing.replace(true) {
        return;
    }
    let result = capture_now::run(capturer, false);
    capturing.set(false);
    if let Err(error) = result {
        eprintln!("capturetool: {error}");
    }
}

fn menu(hwnd: HWND, hotkey: &str) -> windows::core::Result<usize> {
    let lang = Lang::detect();
    let menu = Menu(unsafe { CreatePopupMenu()? });
    let ver = updater_windows::CURRENT_VERSION;
    let (capture_text, folder_text, update_text, quit_text) = match lang {
        Lang::Zh => (
            format!("截图 ({hotkey})"),
            "打开截图文件夹",
            format!("检查更新 (v{ver})"),
            "退出 CaptureTool",
        ),
        Lang::En => (
            format!("Capture Screen ({hotkey})"),
            "Open Screenshots Folder",
            format!("Check for Updates (v{ver})"),
            "Quit CaptureTool",
        ),
    };
    let label = capture_text.encode_utf16().chain(Some(0)).collect::<Vec<_>>();
    let folder = folder_text.encode_utf16().chain(Some(0)).collect::<Vec<_>>();
    let update = update_text.encode_utf16().chain(Some(0)).collect::<Vec<_>>();
    let quit = quit_text.encode_utf16().chain(Some(0)).collect::<Vec<_>>();
    let mut cursor = POINT::default();
    unsafe {
        AppendMenuW(menu.0, MF_STRING, MENU_CAPTURE, PCWSTR(label.as_ptr()))?;
        AppendMenuW(menu.0, MF_STRING, MENU_FOLDER, PCWSTR(folder.as_ptr()))?;
        AppendMenuW(menu.0, MF_STRING, MENU_UPDATE, PCWSTR(update.as_ptr()))?;
        AppendMenuW(menu.0, MF_SEPARATOR, 0, PCWSTR::null())?;
        AppendMenuW(menu.0, MF_STRING, MENU_QUIT, PCWSTR(quit.as_ptr()))?;
        GetCursorPos(&mut cursor)?;
        let _ = SetForegroundWindow(hwnd);
        let command = TrackPopupMenu(
            menu.0, TPM_RIGHTBUTTON | TPM_RETURNCMD | TPM_NONOTIFY,
            cursor.x, cursor.y, 0, hwnd, None,
        );
        // A posted message lets the shell dismiss and reopen the menu normally.
        let _ = PostMessageW(hwnd, WM_NULL, WPARAM(0), LPARAM(0));
        Ok(command.0 as usize)
    }
}

fn open_folder(hwnd: HWND) -> Result<(), Box<dyn Error>> {
    let path = capture_now::screenshots_folder()?;
    let wide = path.as_os_str().encode_wide().chain(Some(0)).collect::<Vec<_>>();
    let result = unsafe {
        ShellExecuteW(hwnd, w!("open"), PCWSTR(wide.as_ptr()), PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL)
    };
    let code = result.0 as isize;
    if code <= 32 {
        return Err(format!("could not open {} (ShellExecuteW error {code})", path.display()).into());
    }
    Ok(())
}

unsafe extern "system" fn window_proc(hwnd: HWND, message: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match message {
        TRAY_NOTIFY => {
            let capturing = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const Cell<bool>;
            // The resident loop owns this cell and destroys the window before dropping it.
            if capturing.as_ref().is_some_and(|active| !active.get()) {
                let _ = PostMessageW(hwnd, TRAY_ACTION, wp, lp);
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, message, wp, lp),
    }
}

struct WindowClass(HINSTANCE);

impl WindowClass {
    fn register() -> windows::core::Result<Self> {
        let instance = HINSTANCE(unsafe { GetModuleHandleW(None)? }.0);
        let class = WNDCLASSW {
            lpfnWndProc: Some(window_proc), hInstance: instance, lpszClassName: CLASS,
            ..Default::default()
        };
        if unsafe { RegisterClassW(&class) } == 0 {
            return Err(WinError::from_win32());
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
    fn new(class: &WindowClass, capturing: &Cell<bool>) -> windows::core::Result<Self> {
        unsafe {
            let hwnd = CreateWindowExW(
                WS_EX_TOOLWINDOW, CLASS, w!("CaptureTool"), WS_POPUP,
                0, 0, 0, 0, None, None, class.0, None,
            )?;
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, (capturing as *const Cell<bool>) as isize);
            Ok(Self(hwnd))
        }
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        unsafe { let _ = DestroyWindow(self.0); }
    }
}

struct Menu(HMENU);

impl Drop for Menu {
    fn drop(&mut self) {
        unsafe { let _ = DestroyMenu(self.0); }
    }
}

struct Hotkey {
    hwnd: HWND,
    name: &'static str,
}

impl Hotkey {
    fn register(hwnd: HWND) -> Result<Self, Box<dyn Error>> {
        let candidates = [
            ("Ctrl + Shift + A", MOD_CONTROL | MOD_SHIFT, u32::from(b'A')),
            ("Alt + Shift + A", MOD_ALT | MOD_SHIFT, u32::from(b'A')),
            ("F9", MOD_NOREPEAT, u32::from(VK_F9.0)),
        ];
        let mut last_error = None;
        for (name, modifiers, vk) in candidates {
            match unsafe { RegisterHotKey(hwnd, HOTKEY_ID, modifiers | MOD_NOREPEAT, vk) } {
                Ok(()) => return Ok(Self { hwnd, name }),
                Err(error) => last_error = Some(error),
            }
        }
        Err(format!(
            "could not register Ctrl + Shift + A, Alt + Shift + A, or F9 ({})",
            last_error.expect("at least one hotkey was attempted"),
        ).into())
    }
}

impl Drop for Hotkey {
    fn drop(&mut self) {
        unsafe { let _ = UnregisterHotKey(self.hwnd, HOTKEY_ID); }
    }
}

struct TrayIcon {
    data: NOTIFYICONDATAW,
    _icon: Icon,
}

impl TrayIcon {
    fn add(hwnd: HWND, hotkey: &str) -> Result<Self, Box<dyn Error>> {
        let icon = Icon::new()?;
        let mut data = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: 1,
            uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
            uCallbackMessage: TRAY_NOTIFY,
            hIcon: icon.0,
            ..Default::default()
        };
        let tip = match Lang::detect() {
            Lang::Zh => format!("CaptureTool 截图工具 ({hotkey})"),
            Lang::En => format!("CaptureTool ({hotkey})"),
        };
        for (target, value) in data.szTip.iter_mut().zip(tip.encode_utf16()) {
            *target = value;
        }
        if !unsafe { Shell_NotifyIconW(NIM_ADD, &data) }.as_bool() {
            return Err("could not add the CaptureTool notification icon".into());
        }
        Ok(Self { data, _icon: icon })
    }
}

impl Drop for TrayIcon {
    fn drop(&mut self) {
        unsafe { let _ = Shell_NotifyIconW(NIM_DELETE, &self.data); }
    }
}

struct Icon(HICON);

impl Icon {
    fn new() -> windows::core::Result<Self> {
        const SIZE: i32 = 32;
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: SIZE, biHeight: -SIZE, biPlanes: 1, biBitCount: 32, biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut();
        unsafe {
            let color = Bitmap(CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0)?);
            if bits.is_null() {
                return Err(WinError::from_win32());
            }
            for y in 0..SIZE {
                for x in 0..SIZE {
                    bits.cast::<u32>().add((y * SIZE + x) as usize).write(icon_pixel(x, y));
                }
            }
            let mask_bits = [0u16; 64];
            let mask = Bitmap(CreateBitmap(SIZE, SIZE, 1, 1, Some(mask_bits.as_ptr().cast())));
            if mask.0.is_invalid() {
                return Err(WinError::from_win32());
            }
            let icon = CreateIconIndirect(&ICONINFO {
                fIcon: BOOL(1), hbmMask: mask.0, hbmColor: color.0,
                ..Default::default()
            })?;
            Ok(Self(icon))
        }
    }
}

impl Drop for Icon {
    fn drop(&mut self) {
        unsafe { let _ = DestroyIcon(self.0); }
    }
}

struct Bitmap(HBITMAP);

impl Drop for Bitmap {
    fn drop(&mut self) {
        unsafe { let _ = DeleteObject(self.0); }
    }
}

fn icon_pixel(x: i32, y: i32) -> u32 {
    let mut channels = [0u32; 4];
    for dy in 0..4 {
        for dx in 0..4 {
            let x = (x as f32 + (dx as f32 + 0.5) / 4.0 - 16.0).abs();
            let y = (y as f32 + (dy as f32 + 0.5) / 4.0 - 16.0).abs();
            let rounded = (x - 8.0).max(0.0).powi(2) + (y - 8.0).max(0.0).powi(2);
            let radius = x * x + y * y;
            let corner = |a: f32, b: f32| (8.5..=10.5).contains(&a) && (4.5..=10.5).contains(&b);
            let color = if rounded > 36.0 {
                [0, 0, 0, 0]
            } else if corner(x, y) || corner(y, x) {
                [0, 184, 255, 255]
            } else if (16.0..=36.0).contains(&radius) {
                [242, 248, 255, 255]
            } else {
                [24, 24, 27, 255]
            };
            for (sum, channel) in channels.iter_mut().zip(color) {
                *sum += channel;
            }
        }
    }
    let [red, green, blue, alpha] = channels.map(|channel| (channel + 8) / 16);
    (alpha << 24) | (red << 16) | (green << 8) | blue
}
