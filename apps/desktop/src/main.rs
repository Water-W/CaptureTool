#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use std::env;
use std::error::Error;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Instant;

use capture_core::PngEncodeMode;
use capture_platform::{MonitorCapture, MonitorInfo, ScreenCapturer};

#[cfg(windows)]
mod capture_now;
#[cfg(windows)]
mod tray_windows;
#[cfg(windows)]
mod updater_windows;

const USAGE: &str = "Usage: capturetool [--info | --dump <output.png> [--monitor <index>] | --all <dir> | --copy | --capture-now]";

enum Command {
    Default,
    Help,
    Info,
    Dump { path: PathBuf, monitor: Option<usize> },
    All(PathBuf),
    Copy,
    CaptureNow,
}

fn parse(args: &[OsString]) -> Result<Command, String> {
    match args {
        [] => Ok(Command::Default),
        [flag] if flag == "--help" || flag == "-h" => Ok(Command::Help),
        [flag] if flag == "--info" => Ok(Command::Info),
        [flag] if flag == "--copy" => Ok(Command::Copy),
        [flag] if flag == "--capture-now" => Ok(Command::CaptureNow),
        [flag, path] if flag == "--all" => Ok(Command::All(PathBuf::from(path))),
        [flag, path] if flag == "--dump" => Ok(Command::Dump {
            path: PathBuf::from(path),
            monitor: None,
        }),
        [flag, path, option, index] if flag == "--dump" && option == "--monitor" => {
            let index = index
                .to_str()
                .and_then(|index| index.parse::<usize>().ok())
                .ok_or_else(|| "--monitor expects a zero-based index from --info".to_owned())?;
            Ok(Command::Dump { path: PathBuf::from(path), monitor: Some(index) })
        }
        _ => Err("invalid arguments".to_owned()),
    }
}

fn main() -> ExitCode {
    let args: Vec<_> = env::args_os().skip(1).collect();
    #[cfg(all(windows, not(debug_assertions)))]
    if !args.is_empty() {
        unsafe {
            let _ = windows::Win32::System::Console::AttachConsole(
                windows::Win32::System::Console::ATTACH_PARENT_PROCESS,
            );
        }
    }
    let command = match parse(&args) {
        Ok(command) => command,
        Err(error) => {
            eprintln!("capturetool: {error}\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    match run(command) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("capturetool: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run(command: Command) -> Result<(), Box<dyn Error>> {
    match command {
        Command::Default => return run_resident(),
        Command::CaptureNow => return run_capture_now(),
        Command::Help => {
            println!("{USAGE}");
            return Ok(());
        }
        _ => {}
    }

    capture_platform::enable_high_dpi_awareness()?;
    match command {
        Command::Info => {
            for (index, monitor) in capture_platform::enumerate_monitors()?.iter().enumerate() {
                let white = monitor
                    .sdr_white_level_nits
                    .map_or_else(|| "unavailable".to_owned(), |nits| format!("{nits:.2} nits"));
                println!(
                    "[{index}] {}{} resolution={}x{} origin=({}, {}) scale_factor={:.3} sdr_white={} icc_bytes={}",
                    monitor.name,
                    if monitor.is_primary { " (primary)" } else { "" },
                    monitor.rect.width,
                    monitor.rect.height,
                    monitor.rect.x,
                    monitor.rect.y,
                    monitor.scale_factor,
                    white,
                    icc_bytes(monitor),
                );
            }
            println!("visible_windows={}", capture_platform::enumerate_windows()?.len());
        }
        Command::Dump { path, monitor } => write_capture(&capture_one(monitor)?, &path)?,
        Command::All(directory) => {
            let captures = ScreenCapturer::new()?.capture_all_monitors()?;
            if captures.is_empty() {
                return Err("no active monitors".into());
            }
            fs::create_dir_all(&directory)?;
            for (index, capture) in captures.iter().enumerate() {
                write_capture(capture, &directory.join(format!("monitor-{index}.png")))?;
            }
        }
        Command::Copy => {
            let capture = capture_one(None)?;
            let start = Instant::now();
            let rgba = capture.image.to_rgba8_sdr()?;
            let png = rgba.encode_png(PngEncodeMode::Fast)?;
            let encode_ms = start.elapsed().as_secs_f64() * 1000.0;
            capture_platform::copy_image_to_clipboard(&rgba, &png)?;
            print_capture(&capture, encode_ms, png.len());
            println!("Copied PNG and DIBV5 to the clipboard.");
        }
        Command::Help | Command::Default | Command::CaptureNow => unreachable!(),
    }
    Ok(())
}

fn capture_one(index: Option<usize>) -> Result<MonitorCapture, Box<dyn Error>> {
    let mut capturer = ScreenCapturer::new()?;
    let monitors = capturer.monitors();
    let monitor = match index {
        Some(index) => monitors
            .get(index)
            .ok_or_else(|| format!("monitor index {index} is out of range"))?,
        None => monitors
            .iter()
            .find(|monitor| monitor.is_primary)
            .ok_or("no primary monitor")?,
    };
    let id = monitor.id.clone();
    Ok(capturer.capture_monitor(&id)?)
}

fn encode(capture: &MonitorCapture) -> capture_core::Result<(Vec<u8>, f64)> {
    let start = Instant::now();
    let png = capture.image.encode_png(PngEncodeMode::Fast)?;
    Ok((png, start.elapsed().as_secs_f64() * 1000.0))
}

fn write_capture(capture: &MonitorCapture, path: &Path) -> Result<(), Box<dyn Error>> {
    let (png, encode_ms) = encode(capture)?;
    fs::write(path, &png)?;
    print_capture(capture, encode_ms, png.len());
    println!("{}", path.display());
    Ok(())
}

fn icc_bytes(monitor: &MonitorInfo) -> usize {
    monitor.icc_profile.as_ref().map_or(0, Vec::len)
}

fn print_capture(capture: &MonitorCapture, encode_ms: f64, png_bytes: usize) {
    println!(
        "monitor={} capture_ms={:.3} encode_ms={:.3} backend={:?} format={:?} resolution={}x{} icc_bytes={} png_bytes={}",
        capture.monitor.id,
        capture.capture_duration_us as f64 / 1000.0,
        encode_ms,
        capture.backend,
        capture.image.format,
        capture.image.width,
        capture.image.height,
        capture.image.icc_profile.as_ref().map_or(0, Vec::len),
        png_bytes,
    );
}

#[cfg(windows)]
fn run_resident() -> Result<(), Box<dyn Error>> {
    capture_platform::enable_high_dpi_awareness()?;
    tray_windows::run(ScreenCapturer::new()?)
}

#[cfg(not(windows))]
fn run_resident() -> Result<(), Box<dyn Error>> {
    println!("The CaptureTool tray and global hotkey are available on Windows.");
    println!("{USAGE}");
    Ok(())
}

#[cfg(windows)]
fn run_capture_now() -> Result<(), Box<dyn Error>> {
    capture_platform::enable_high_dpi_awareness()?;
    capture_now::run(&mut ScreenCapturer::new()?, true)
}

#[cfg(not(windows))]
fn run_capture_now() -> Result<(), Box<dyn Error>> {
    Err(capture_overlay::OverlayError::UnsupportedPlatform.into())
}
