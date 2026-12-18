use std::os::windows::ffi::OsStrExt;
use std::path::Path;

use ::windows::core::PCWSTR;
use ::windows::Win32::Media::MediaFoundation::{
    IMFAttributes, IMFSinkWriter, MFCreateAttributes, MFCreateMediaType, MFCreateMemoryBuffer,
    MFCreateSample, MFCreateSinkWriterFromURL, MFShutdown, MFStartup, MFVideoFormat_H264,
    MFVideoFormat_RGB32, MFVideoInterlace_Progressive, MFMediaType_Video,
    MF_MT_AVG_BITRATE, MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE,
    MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE, MF_MT_PIXEL_ASPECT_RATIO, MF_MT_SUBTYPE,
    MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, MF_VERSION, MFSTARTUP_NOSOCKET,
};
use ::windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};
use capture_core::{CapturedImage, PixelFormat};

use crate::{Error, Result, VideoConfig};

pub(crate) struct Mp4Encoder {
    writer: IMFSinkWriter,
    stream_index: u32,
    width: u32,
    height: u32,
    finished: bool,
    _mf: MfGuard,
    _com: ComGuard,
}

impl Mp4Encoder {
    pub(crate) fn new(path: &Path, config: VideoConfig) -> Result<Self> {
        let width = align_even(config.width);
        let height = align_even(config.height);
        let fps = config.fps.clamp(1, 120);
        let bitrate = config.bitrate.max(500_000);

        let com = ComGuard::init()?;
        let mf = MfGuard::init()?;

        let wide_path: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
        let (writer, stream_index) = create_writer(&wide_path, width, height, fps, bitrate, true)
            .or_else(|_| create_writer(&wide_path, width, height, fps, bitrate, false))?;

        Ok(Self {
            writer,
            stream_index,
            width,
            height,
            finished: false,
            _mf: mf,
            _com: com,
        })
    }

    pub(crate) fn dimensions(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    pub(crate) fn write_frame(
        &mut self,
        image: &CapturedImage,
        timestamp_100ns: i64,
        duration_100ns: i64,
    ) -> Result<()> {
        if self.finished {
            return Err(Error::Capture("encoder already finalized"));
        }

        let dst_stride = (self.width as usize) * 4;
        let byte_len = dst_stride * (self.height as usize);
        let buffer = unsafe { MFCreateMemoryBuffer(byte_len as u32)? };

        let mut dst_ptr = std::ptr::null_mut();
        unsafe { buffer.Lock(&mut dst_ptr, None, None)? };
        let copy_result = (|| -> Result<()> {
            let dst = unsafe { std::slice::from_raw_parts_mut(dst_ptr, byte_len) };
            copy_as_bgra32(image, dst, self.width as usize, self.height as usize)
        })();
        unsafe {
            let _ = buffer.Unlock();
        }
        copy_result?;

        unsafe {
            buffer.SetCurrentLength(byte_len as u32)?;
            let sample = MFCreateSample()?;
            sample.AddBuffer(&buffer)?;
            sample.SetSampleTime(timestamp_100ns)?;
            sample.SetSampleDuration(duration_100ns.max(1))?;
            self.writer.WriteSample(self.stream_index, &sample)?;
        }
        Ok(())
    }

    pub(crate) fn finish(mut self) -> Result<()> {
        if !self.finished {
            self.finished = true;
            unsafe { self.writer.Finalize()? };
        }
        Ok(())
    }
}

fn align_even(value: u32) -> u32 {
    let clamped = value.max(2);
    clamped & !1
}

fn pack_u64(high: u32, low: u32) -> u64 {
    ((high as u64) << 32) | (low as u64)
}

fn create_writer(
    wide_path: &[u16],
    width: u32,
    height: u32,
    fps: u32,
    bitrate: u32,
    hardware: bool,
) -> Result<(IMFSinkWriter, u32)> {
    unsafe {
        let attrs: Option<IMFAttributes> = if hardware {
            let mut a = None;
            MFCreateAttributes(&mut a, 1)?;
            if let Some(ref attr) = a {
                let _ = attr.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1);
            }
            a
        } else {
            None
        };

        let writer = MFCreateSinkWriterFromURL(
            PCWSTR(wide_path.as_ptr()),
            None,
            attrs.as_ref(),
        )?;

        let out_type = MFCreateMediaType()?;
        out_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        out_type.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)?;
        out_type.SetUINT32(&MF_MT_AVG_BITRATE, bitrate)?;
        out_type.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        out_type.SetUINT64(&MF_MT_FRAME_SIZE, pack_u64(width, height))?;
        out_type.SetUINT64(&MF_MT_FRAME_RATE, pack_u64(fps, 1))?;
        out_type.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack_u64(1, 1))?;
        let stream_index = writer.AddStream(&out_type)?;

        let in_type = MFCreateMediaType()?;
        in_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        in_type.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)?;
        in_type.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        in_type.SetUINT64(&MF_MT_FRAME_SIZE, pack_u64(width, height))?;
        in_type.SetUINT64(&MF_MT_FRAME_RATE, pack_u64(fps, 1))?;
        in_type.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack_u64(1, 1))?;
        // Positive stride tells Media Foundation the RGB32 buffer is top-down.
        in_type.SetUINT32(&MF_MT_DEFAULT_STRIDE, width * 4)?;
        writer.SetInputMediaType(stream_index, &in_type, None)?;

        writer.BeginWriting()?;
        Ok((writer, stream_index))
    }
}

fn copy_as_bgra32(
    image: &CapturedImage,
    dst: &mut [u8],
    dst_w: usize,
    dst_h: usize,
) -> Result<()> {
    let dst_stride = dst_w * 4;
    let copy_w = dst_w.min(image.width as usize);
    let copy_h = dst_h.min(image.height as usize);

    match image.format {
        PixelFormat::Bgra8 => {
            for y in 0..copy_h {
                let src_row = &image.pixels[y * image.stride..y * image.stride + copy_w * 4];
                let dst_row = &mut dst[y * dst_stride..y * dst_stride + dst_stride];
                dst_row[..copy_w * 4].copy_from_slice(src_row);
                for px in dst_row[..copy_w * 4].chunks_exact_mut(4) {
                    px[3] = 255;
                }
                if copy_w < dst_w {
                    dst_row[copy_w * 4..].fill(0);
                }
            }
        }
        PixelFormat::Rgba8 => {
            for y in 0..copy_h {
                let src_row = &image.pixels[y * image.stride..y * image.stride + copy_w * 4];
                let dst_row = &mut dst[y * dst_stride..y * dst_stride + dst_stride];
                for (src_px, dst_px) in src_row
                    .chunks_exact(4)
                    .zip(dst_row[..copy_w * 4].chunks_exact_mut(4))
                {
                    dst_px[0] = src_px[2];
                    dst_px[1] = src_px[1];
                    dst_px[2] = src_px[0];
                    dst_px[3] = 255;
                }
                if copy_w < dst_w {
                    dst_row[copy_w * 4..].fill(0);
                }
            }
        }
        PixelFormat::Rgba16Float => {
            let sdr = image.to_rgba8_sdr()?;
            return copy_as_bgra32(&sdr, dst, dst_w, dst_h);
        }
    }

    if copy_h < dst_h {
        dst[copy_h * dst_stride..].fill(0);
    }
    Ok(())
}

struct ComGuard(bool);

impl ComGuard {
    fn init() -> Result<Self> {
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if hr.is_ok() {
            Ok(Self(true))
        } else if hr == ::windows::Win32::Foundation::RPC_E_CHANGED_MODE {
            // Thread already initialized COM in STA mode; Media Foundation works fine.
            Ok(Self(false))
        } else {
            Err(Error::Windows(hr.into()))
        }
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() };
        }
    }
}

struct MfGuard;

impl MfGuard {
    fn init() -> Result<Self> {
        unsafe { MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET)? };
        Ok(Self)
    }
}

impl Drop for MfGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = MFShutdown();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use capture_core::ColorSpace;

    #[test]
    fn encodes_synthetic_frames_into_valid_mp4() {
        let temp = std::env::temp_dir().join(format!(
            "capturetool_test_{}.mp4",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&temp);

        let config = VideoConfig::recommended(160, 120, 30);
        let mut encoder = Mp4Encoder::new(&temp, config).expect("create MP4 encoder");
        assert_eq!(encoder.dimensions(), (160, 120));

        let frame_dur = 10_000_000i64 / 30;
        for i in 0..10 {
            let mut pixels = vec![0u8; 160 * 120 * 4];
            for px in pixels.chunks_exact_mut(4) {
                px[0] = (i * 25) as u8;
                px[1] = 120;
                px[2] = 220u8.saturating_sub((i * 20) as u8);
                px[3] = 255;
            }
            let image = CapturedImage {
                width: 160,
                height: 120,
                stride: 160 * 4,
                format: PixelFormat::Rgba8,
                color_space: ColorSpace::Srgb,
                icc_profile: None,
                sdr_white_level_nits: None,
                pixels,
            };
            encoder
                .write_frame(&image, i * frame_dur, frame_dur)
                .expect("write video frame");
        }
        encoder.finish().expect("finalize MP4");

        let bytes = std::fs::read(&temp).expect("read encoded MP4");
        let _ = std::fs::remove_file(&temp);
        assert!(bytes.len() > 256, "MP4 output too small: {} bytes", bytes.len());
        assert_eq!(&bytes[4..8], b"ftyp", "MP4 missing ftyp box");
    }
}
