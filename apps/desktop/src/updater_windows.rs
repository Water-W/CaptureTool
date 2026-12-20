use std::error::Error;
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use capture_overlay::i18n::Lang;
use windows::core::{Error as WinError, PCWSTR, PWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::Networking::WinHttp::{
    WinHttpCloseHandle, WinHttpConnect, WinHttpCrackUrl, WinHttpOpen, WinHttpOpenRequest,
    WinHttpQueryDataAvailable, WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse,
    WinHttpSendRequest, URL_COMPONENTS, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_FLAG_SECURE,
    WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    MessageBoxW, PostMessageW, MB_ICONINFORMATION, MB_ICONWARNING, MB_OK, WM_CLOSE,
};

const REPO_LATEST_API: &str = "https://api.github.com/repos/Water-W/CaptureTool/releases/latest";
pub(super) const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

const INITIAL_DELAY: Duration = Duration::from_secs(15);
const CHECK_INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);
const MAX_API_BYTES: usize = 512 * 1024;
const MAX_INSTALLER_BYTES: usize = 64 * 1024 * 1024;

static CHECK_IN_PROGRESS: AtomicBool = AtomicBool::new(false);

pub(super) fn spawn_background_updater(tray_hwnd: HWND) {
    if is_dev_build_path() {
        return;
    }
    let hwnd_raw = tray_hwnd.0 as isize;
    std::thread::spawn(move || {
        std::thread::sleep(INITIAL_DELAY);
        loop {
            check_and_install(hwnd_raw, false);
            std::thread::sleep(CHECK_INTERVAL);
        }
    });
}

pub(super) fn spawn_manual_check(tray_hwnd: HWND) {
    let hwnd_raw = tray_hwnd.0 as isize;
    std::thread::spawn(move || {
        check_and_install(hwnd_raw, true);
    });
}

fn check_and_install(hwnd_raw: isize, interactive: bool) {
    if CHECK_IN_PROGRESS.swap(true, Ordering::SeqCst) {
        return;
    }
    let result = try_update(hwnd_raw);
    CHECK_IN_PROGRESS.store(false, Ordering::SeqCst);

    let lang = Lang::detect();
    match result {
        Ok(UpdateStatus::UpToDate) => {
            if interactive {
                let (title, body) = match lang {
                    Lang::Zh => (
                        "CaptureTool 更新",
                        format!("当前已是最新版本 (v{CURRENT_VERSION})。"),
                    ),
                    Lang::En => (
                        "CaptureTool Update",
                        format!("You are already running the latest version (v{CURRENT_VERSION})."),
                    ),
                };
                show_message(title, &body, MB_OK | MB_ICONINFORMATION);
            }
        }
        Ok(UpdateStatus::Installing(tag)) => {
            println!("CaptureTool is updating to {tag}...");
        }
        Err(error) => {
            eprintln!("capturetool updater: {error}");
            if interactive {
                let (title, body) = match lang {
                    Lang::Zh => ("CaptureTool 更新失败", format!("检查更新失败：{error}")),
                    Lang::En => ("CaptureTool Update Failed", format!("Update check failed: {error}")),
                };
                show_message(title, &body, MB_OK | MB_ICONWARNING);
            }
        }
    }
}

enum UpdateStatus {
    UpToDate,
    Installing(String),
}

fn try_update(hwnd_raw: isize) -> Result<UpdateStatus, Box<dyn Error>> {
    let json_bytes = http_get_bytes(
        REPO_LATEST_API,
        Some("Accept: application/vnd.github+json\r\n"),
        MAX_API_BYTES,
    )?;
    let json = String::from_utf8(json_bytes)?;
    let Some((tag, download_url)) = extract_release_info(&json) else {
        return Ok(UpdateStatus::UpToDate);
    };
    if !is_newer(&tag, CURRENT_VERSION) {
        return Ok(UpdateStatus::UpToDate);
    }

    let installer_bytes = http_get_bytes(&download_url, None, MAX_INSTALLER_BYTES)?;
    if installer_bytes.len() < 64 || &installer_bytes[0..2] != b"MZ" {
        return Err("downloaded installer is not a valid Windows executable".into());
    }

    let safe_tag: String = tag
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
        .collect();
    let installer_path: PathBuf =
        std::env::temp_dir().join(format!("CaptureTool-Setup-{safe_tag}-x64.exe"));
    fs::write(&installer_path, &installer_bytes)?;

    Command::new(&installer_path)
        .args([
            "/VERYSILENT",
            "/SUPPRESSMSGBOXES",
            "/NORESTART",
            "/CLOSEAPPLICATIONS",
        ])
        .spawn()?;

    // Close the current tray instance cleanly so Inno Setup replaces the binary immediately.
    unsafe {
        let _ = PostMessageW(HWND(hwnd_raw as *mut _), WM_CLOSE, WPARAM(0), LPARAM(0));
    }
    Ok(UpdateStatus::Installing(tag))
}

fn is_dev_build_path() -> bool {
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    let text = exe.to_string_lossy().to_ascii_lowercase();
    text.contains("\\target\\debug\\") || text.contains("\\target\\release\\")
}

fn show_message(title: &str, body: &str, flags: windows::Win32::UI::WindowsAndMessaging::MESSAGEBOX_STYLE) {
    let title_w = wide_nul(title);
    let body_w = wide_nul(body);
    unsafe {
        let _ = MessageBoxW(
            None,
            PCWSTR(body_w.as_ptr()),
            PCWSTR(title_w.as_ptr()),
            flags,
        );
    }
}

fn parse_semver(version: &str) -> Option<(u64, u64, u64)> {
    let trimmed = version.trim().trim_start_matches(['v', 'V']);
    let core = trimmed.split(['-', '+']).next()?;
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    let patch = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    Some((major, minor, patch))
}

fn is_newer(latest: &str, current: &str) -> bool {
    match (parse_semver(latest), parse_semver(current)) {
        (Some(l), Some(c)) => l > c,
        _ => false,
    }
}

fn extract_release_info(json: &str) -> Option<(String, String)> {
    let tag = find_json_string_field(json, "tag_name")?;
    let mut rest = json;
    let mut installer_url = None;
    while let Some(pos) = rest.find("\"browser_download_url\"") {
        rest = &rest[pos + "\"browser_download_url\"".len()..];
        if let Some(url) = parse_json_string_after_colon(rest) {
            let lower = url.to_ascii_lowercase();
            if lower.contains("capturetool-setup") && lower.ends_with(".exe") {
                installer_url = Some(url);
                break;
            }
        }
    }
    Some((tag, installer_url?))
}

fn find_json_string_field(json: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\"");
    let pos = json.find(&needle)?;
    parse_json_string_after_colon(&json[pos + needle.len()..])
}

fn parse_json_string_after_colon(s: &str) -> Option<String> {
    let after_colon = s.trim_start().strip_prefix(':')?.trim_start();
    let mut chars = after_colon.chars();
    if chars.next()? != '"' {
        return None;
    }
    let mut out = String::new();
    let mut escaped = false;
    for ch in chars {
        if escaped {
            match ch {
                '"' => out.push('"'),
                '\\' => out.push('\\'),
                '/' => out.push('/'),
                'n' => out.push('\n'),
                'r' => out.push('\r'),
                't' => out.push('\t'),
                other => out.push(other),
            }
            escaped = false;
        } else if ch == '\\' {
            escaped = true;
        } else if ch == '"' {
            return Some(out);
        } else {
            out.push(ch);
        }
    }
    None
}

fn http_get_bytes(
    url: &str,
    extra_headers: Option<&str>,
    max_bytes: usize,
) -> Result<Vec<u8>, Box<dyn Error>> {
    let url_w = wide_nul(url);
    let mut host_buf = vec![0u16; 256];
    let mut path_buf = vec![0u16; 2048];
    let mut comps = URL_COMPONENTS {
        dwStructSize: std::mem::size_of::<URL_COMPONENTS>() as u32,
        lpszHostName: PWSTR(host_buf.as_mut_ptr()),
        dwHostNameLength: host_buf.len() as u32,
        lpszUrlPath: PWSTR(path_buf.as_mut_ptr()),
        dwUrlPathLength: path_buf.len() as u32,
        ..Default::default()
    };

    unsafe {
        WinHttpCrackUrl(&url_w[..url_w.len() - 1], 0, &mut comps)?;
    }

    let host_len = comps.dwHostNameLength as usize;
    let path_len = comps.dwUrlPathLength as usize;
    let mut host_w = host_buf[..host_len].to_vec();
    host_w.push(0);
    let mut path_w = path_buf[..path_len].to_vec();
    if path_w.is_empty() {
        path_w.push(u16::from(b'/'));
    }
    path_w.push(0);

    let agent_w = wide_nul(&format!("CaptureTool/{CURRENT_VERSION}"));
    let session = HttpHandle::new(unsafe {
        WinHttpOpen(
            PCWSTR(agent_w.as_ptr()),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        )
    })?;

    let connect = HttpHandle::new(unsafe {
        WinHttpConnect(session.0, PCWSTR(host_w.as_ptr()), comps.nPort, 0)
    })?;

    let get_w = wide_nul("GET");
    let flags = if comps.nPort == 443 || url.starts_with("https://") {
        WINHTTP_FLAG_SECURE
    } else {
        Default::default()
    };
    let request = HttpHandle::new(unsafe {
        WinHttpOpenRequest(
            connect.0,
            PCWSTR(get_w.as_ptr()),
            PCWSTR(path_w.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            flags,
        )
    })?;

    let headers_w = extra_headers.map(wide_nul);
    unsafe {
        let headers_slice = headers_w
            .as_ref()
            .map(|w| &w[..w.len() - 1]);
        WinHttpSendRequest(request.0, headers_slice, None, 0, 0, 0)?;
        WinHttpReceiveResponse(request.0, std::ptr::null_mut())?;
    }

    let mut status_code: u32 = 0;
    let mut status_size = std::mem::size_of::<u32>() as u32;
    unsafe {
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some((&mut status_code as *mut u32).cast()),
            &mut status_size,
            std::ptr::null_mut(),
        )?;
    }
    if status_code != 200 {
        return Err(format!("HTTP {status_code} from {url}").into());
    }

    let mut body = Vec::new();
    loop {
        let mut available: u32 = 0;
        unsafe {
            WinHttpQueryDataAvailable(request.0, &mut available)?;
        }
        if available == 0 {
            break;
        }
        let chunk_len = available as usize;
        if body.len().saturating_add(chunk_len) > max_bytes {
            return Err("downloaded payload exceeds safety limit".into());
        }
        let start = body.len();
        body.resize(start + chunk_len, 0);
        let mut read: u32 = 0;
        unsafe {
            WinHttpReadData(
                request.0,
                body[start..].as_mut_ptr().cast(),
                available,
                &mut read,
            )?;
        }
        body.truncate(start + read as usize);
        if read == 0 {
            break;
        }
    }
    Ok(body)
}

struct HttpHandle(*mut std::ffi::c_void);

impl HttpHandle {
    fn new(handle: *mut std::ffi::c_void) -> Result<Self, Box<dyn Error>> {
        if handle.is_null() {
            return Err(WinError::from_win32().into());
        }
        Ok(Self(handle))
    }
}

impl Drop for HttpHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = WinHttpCloseHandle(self.0);
            }
        }
    }
}

fn wide_nul(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_comparison_handles_v_prefix_and_ordering() {
        assert!(is_newer("v0.1.2", "0.1.1"));
        assert!(is_newer("v0.2.0", "0.1.9"));
        assert!(is_newer("v1.0.0", "0.9.9"));
        assert!(!is_newer("v0.1.1", "0.1.1"));
        assert!(!is_newer("v0.1.0", "0.1.1"));
    }

    #[test]
    fn extracts_tag_and_setup_exe_from_github_release_json() {
        let sample = r#"{
            "tag_name": "v0.1.2",
            "assets": [
                {"name": "CaptureTool-Portable-v0.1.2-x64.zip", "browser_download_url": "https://github.com/Water-W/CaptureTool/releases/download/v0.1.2/CaptureTool-Portable-v0.1.2-x64.zip"},
                {"name": "CaptureTool-Setup-v0.1.2-x64.exe", "browser_download_url": "https://github.com/Water-W/CaptureTool/releases/download/v0.1.2/CaptureTool-Setup-v0.1.2-x64.exe"}
            ]
        }"#;
        let (tag, url) = extract_release_info(sample).expect("parse release info");
        assert_eq!(tag, "v0.1.2");
        assert_eq!(
            url,
            "https://github.com/Water-W/CaptureTool/releases/download/v0.1.2/CaptureTool-Setup-v0.1.2-x64.exe"
        );
    }
}
