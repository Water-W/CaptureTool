use std::error::Error;
use std::fs::{self, File};
use std::io::Write;
use std::path::PathBuf;
use std::time::Instant;

use capture_core::PngEncodeMode;
use capture_overlay::i18n::Lang;
use capture_overlay::{
    LongOutcome, OverlayAction, OverlayOutcome, OverlayRequest, RecordOutcome, TutorialOutcome,
};
use capture_platform::{crop_virtual_region, ScreenCapturer};
use windows::core::PCWSTR;
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::UI::WindowsAndMessaging::{
    MessageBoxW, MB_ICONINFORMATION, MB_ICONWARNING, MB_OK,
};

pub(super) fn run(capturer: &mut ScreenCapturer, blocking_pin: bool) -> Result<(), Box<dyn Error>> {
    let start = Instant::now();
    let captures = capturer.capture_all_monitors()?;
    let capture_ms = milliseconds(start);
    let windows = capture_platform::enumerate_windows()?;
    let request = OverlayRequest { captures: &captures, windows: &windows };
    let OverlayOutcome::Confirmed { region, action, annotations } =
        capture_overlay::run_overlay(&request)?
    else {
        println!("Capture cancelled.");
        return Ok(());
    };

    if action == OverlayAction::RecordScreen {
        drop(captures);
        let output_path = recording_path()?;
        let run_rec = move || match capture_overlay::run_screen_recorder(region, output_path, 30) {
            Ok(RecordOutcome::Saved { path, frames, duration_ms }) => {
                if let Err(err) = capture_platform::copy_file_to_clipboard(&path) {
                    eprintln!("capturetool record clipboard: {err}");
                }
                println!(
                    "Saved recording {} ({} frames, {:.1}s) and copied file to clipboard",
                    path.display(),
                    frames,
                    duration_ms as f64 / 1000.0,
                );
            }
            Ok(RecordOutcome::Cancelled) => {
                println!("Recording cancelled.");
            }
            Err(error) => {
                eprintln!("capturetool record: {error}");
            }
        };
        if blocking_pin {
            run_rec();
        } else {
            std::thread::spawn(run_rec);
        }
        return Ok(());
    }

    if action == OverlayAction::RecordTutorial {
        drop(captures);
        let folder = screenshots_folder()?;
        let run_tut = move || match capture_overlay::run_tutorial_recorder(region, folder) {
            Ok(TutorialOutcome::SavedVideo { path, steps, duration_ms }) => {
                if let Err(err) = capture_platform::copy_file_to_clipboard(&path) {
                    eprintln!("capturetool tutorial video clipboard: {err}");
                }
                println!(
                    "Saved tutorial video {} ({} steps, {:.1}s) and copied file to clipboard",
                    path.display(),
                    steps,
                    duration_ms as f64 / 1000.0,
                );
            }
            Ok(TutorialOutcome::SavedComic { png_path, html_path, image, steps }) => {
                let png_res = fs::read(&png_path).or_else(|_| {
                    image.encode_png(PngEncodeMode::Fast).map_err(std::io::Error::other)
                });
                match png_res {
                    Ok(png) => {
                        if let Err(err) = capture_platform::copy_image_to_clipboard(&image, &png) {
                            eprintln!("capturetool tutorial comic clipboard: {err}");
                        }
                    }
                    Err(err) => eprintln!("capturetool tutorial comic png: {err}"),
                }
                println!(
                    "Saved tutorial comic {} & {} ({} steps) and copied image to clipboard",
                    png_path.display(),
                    html_path.display(),
                    steps,
                );
            }
            Ok(TutorialOutcome::Cancelled) => {
                println!("Tutorial recording cancelled.");
            }
            Err(error) => {
                eprintln!("capturetool tutorial: {error}");
            }
        };
        if blocking_pin {
            run_tut();
        } else {
            std::thread::spawn(run_tut);
        }
        return Ok(());
    }

    if action == OverlayAction::LongScreenshot {
        drop(captures);
        let run_long = move || match capture_overlay::run_long_screenshot(region) {
            Ok(LongOutcome::Completed { image, frames }) => {
                match image.encode_png(PngEncodeMode::Fast) {
                    Ok(png) => {
                        if let Err(err) = capture_platform::copy_image_to_clipboard(&image, &png) {
                            eprintln!("capturetool long clipboard: {err}");
                        }
                        match save_prefixed("LongCapture", &png) {
                            Ok(path) => println!(
                                "Saved long screenshot {} ({}x{}, {} frames, {} bytes) and copied to clipboard",
                                path.display(),
                                image.width,
                                image.height,
                                frames,
                                png.len(),
                            ),
                            Err(err) => eprintln!("capturetool long save: {err}"),
                        }
                    }
                    Err(err) => eprintln!("capturetool long encode: {err}"),
                }
            }
            Ok(LongOutcome::Cancelled) => {
                println!("Long screenshot cancelled.");
            }
            Err(error) => {
                eprintln!("capturetool long: {error}");
            }
        };
        if blocking_pin {
            run_long();
        } else {
            std::thread::spawn(run_long);
        }
        return Ok(());
    }

    let start = Instant::now();
    let image = crop_virtual_region(&captures, region)?;
    let crop_ms = milliseconds(start);
    drop(captures);

    let start = Instant::now();
    let mut rgba = image.to_rgba8_sdr()?;

    if action == OverlayAction::OcrText {
        let lang = Lang::detect();
        match capture_platform::recognize_text(&rgba) {
            Ok(text) if !text.trim().is_empty() => {
                capture_platform::copy_text_to_clipboard(&text)?;
                println!("OCR copied {} chars to clipboard:\n{text}", text.chars().count());
                let preview = truncate_chars(&text, 1400);
                let title = match lang {
                    Lang::Zh => "CaptureTool OCR 识字（已复制到剪贴板）",
                    Lang::En => "CaptureTool OCR (Copied to Clipboard)",
                }
                .to_string();
                if blocking_pin {
                    show_ocr_dialog(&title, &preview, false);
                } else {
                    std::thread::spawn(move || show_ocr_dialog(&title, &preview, false));
                }
            }
            Ok(_) => {
                let (title, body) = match lang {
                    Lang::Zh => ("CaptureTool OCR 识字", "选区内未识别到文字。"),
                    Lang::En => ("CaptureTool OCR", "No text was detected in the selected region."),
                };
                if blocking_pin {
                    show_ocr_dialog(title, body, true);
                } else {
                    let title = title.to_string();
                    let body = body.to_string();
                    std::thread::spawn(move || show_ocr_dialog(&title, &body, true));
                }
            }
            Err(err) => {
                let (title, body) = match lang {
                    Lang::Zh => ("CaptureTool OCR 失败", format!("OCR 识别出错：{err}")),
                    Lang::En => ("CaptureTool OCR Failed", format!("OCR failed: {err}")),
                };
                if blocking_pin {
                    show_ocr_dialog(title, &body, true);
                } else {
                    let title = title.to_string();
                    std::thread::spawn(move || show_ocr_dialog(&title, &body, true));
                }
            }
        }
        return Ok(());
    }

    capture_overlay::bake_annotations(&mut rgba, region, &annotations)?;

    if action == OverlayAction::PinToScreen {
        let save_dir = screenshots_folder().ok();
        let origin = (region.x, region.y);
        if blocking_pin {
            capture_overlay::run_pin_window(rgba, origin, save_dir)?;
        } else {
            std::thread::spawn(move || {
                if let Err(error) = capture_overlay::run_pin_window(rgba, origin, save_dir) {
                    eprintln!("capturetool pin: {error}");
                }
            });
        }
        return Ok(());
    }

    let png = rgba.encode_png(PngEncodeMode::Fast)?;
    let encode_ms = milliseconds(start);

    let start = Instant::now();
    capture_platform::copy_image_to_clipboard(&rgba, &png)?;
    let clipboard_ms = milliseconds(start);
    println!(
        "capture_ms={capture_ms:.3} crop_ms={crop_ms:.3} encode_ms={encode_ms:.3} clipboard_ms={clipboard_ms:.3} dimensions={}x{} annotations={} icc_bytes={} png_bytes={}",
        rgba.width,
        rgba.height,
        annotations.len(),
        rgba.icc_profile.as_ref().map_or(0, Vec::len),
        png.len(),
    );

    if action == OverlayAction::SaveAndCopy {
        let path = save(&png)?;
        println!("Saved {}", path.display());
    }
    Ok(())
}

fn milliseconds(start: Instant) -> f64 {
    start.elapsed().as_secs_f64() * 1000.0
}

pub(super) fn screenshots_folder() -> Result<PathBuf, Box<dyn Error>> {
    let profile = std::env::var_os("USERPROFILE").ok_or("USERPROFILE is unavailable")?;
    let path = PathBuf::from(profile).join("Pictures").join("CaptureTool");
    fs::create_dir_all(&path)?;
    Ok(path)
}

fn recording_path() -> Result<PathBuf, Box<dyn Error>> {
    let folder = screenshots_folder()?;
    let time = unsafe { GetLocalTime() };
    Ok(folder.join(format!(
        "Record_{:04}{:02}{:02}_{:02}{:02}{:02}.mp4",
        time.wYear,
        time.wMonth,
        time.wDay,
        time.wHour,
        time.wMinute,
        time.wSecond,
    )))
}

fn save(png: &[u8]) -> Result<PathBuf, Box<dyn Error>> {
    save_prefixed("Capture", png)
}

fn save_prefixed(prefix: &str, png: &[u8]) -> Result<PathBuf, Box<dyn Error>> {
    let folder = screenshots_folder()?;
    let time = unsafe { GetLocalTime() };
    let path = folder.join(format!(
        "{prefix}_{:04}{:02}{:02}_{:02}{:02}{:02}_{:03}.png",
        time.wYear,
        time.wMonth,
        time.wDay,
        time.wHour,
        time.wMinute,
        time.wSecond,
        time.wMilliseconds,
    ));
    let mut file = File::create_new(&path)?;
    if let Err(error) = file.write_all(png) {
        drop(file);
        let _ = fs::remove_file(&path);
        return Err(error.into());
    }
    Ok(path)
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    let mut out = String::new();
    for (idx, ch) in text.chars().enumerate() {
        if idx >= max_chars {
            out.push_str("\n...\n(全文已复制到剪贴板 / Full text copied to clipboard)");
            break;
        }
        out.push(ch);
    }
    out
}

fn show_ocr_dialog(title: &str, body: &str, warning: bool) {
    let title_w: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
    let body_w: Vec<u16> = body.encode_utf16().chain(std::iter::once(0)).collect();
    let flags = if warning {
        MB_OK | MB_ICONWARNING
    } else {
        MB_OK | MB_ICONINFORMATION
    };
    unsafe {
        let _ = MessageBoxW(
            None,
            PCWSTR(body_w.as_ptr()),
            PCWSTR(title_w.as_ptr()),
            flags,
        );
    }
}
