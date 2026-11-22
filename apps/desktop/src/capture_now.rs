use std::error::Error;
use std::fs::{self, File};
use std::io::Write;
use std::path::PathBuf;
use std::time::Instant;

use capture_core::PngEncodeMode;
use capture_overlay::{OverlayAction, OverlayOutcome, OverlayRequest};
use capture_platform::{crop_virtual_region, ScreenCapturer};
use windows::Win32::System::SystemInformation::GetLocalTime;

pub(super) fn run(capturer: &mut ScreenCapturer) -> Result<(), Box<dyn Error>> {
    let start = Instant::now();
    let captures = capturer.capture_all_monitors()?;
    let capture_ms = milliseconds(start);
    let windows = capture_platform::enumerate_windows()?;
    let request = OverlayRequest { captures: &captures, windows: &windows };
    let OverlayOutcome::Confirmed { region, action } = capture_overlay::run_overlay(&request)? else {
        println!("Capture cancelled.");
        return Ok(());
    };

    let start = Instant::now();
    let image = crop_virtual_region(&captures, region)?;
    let crop_ms = milliseconds(start);
    drop(captures);

    let start = Instant::now();
    let rgba = image.to_rgba8_sdr()?;
    let png = rgba.encode_png(PngEncodeMode::Fast)?;
    let encode_ms = milliseconds(start);

    let start = Instant::now();
    capture_platform::copy_image_to_clipboard(&rgba, &png)?;
    let clipboard_ms = milliseconds(start);
    println!(
        "capture_ms={capture_ms:.3} crop_ms={crop_ms:.3} encode_ms={encode_ms:.3} clipboard_ms={clipboard_ms:.3} dimensions={}x{} icc_bytes={} png_bytes={}",
        rgba.width, rgba.height, rgba.icc_profile.as_ref().map_or(0, Vec::len), png.len(),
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

fn save(png: &[u8]) -> Result<PathBuf, Box<dyn Error>> {
    let folder = screenshots_folder()?;
    let time = unsafe { GetLocalTime() };
    let path = folder.join(format!(
        "Capture_{:04}{:02}{:02}_{:02}{:02}{:02}_{:03}.png",
        time.wYear, time.wMonth, time.wDay, time.wHour, time.wMinute, time.wSecond,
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
