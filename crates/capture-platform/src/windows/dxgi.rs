use std::collections::HashMap;
use std::slice;

use ::windows::core::{Interface, HRESULT};
use ::windows::Win32::Foundation::{E_ACCESSDENIED, HMODULE};
use ::windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use ::windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D, D3D11_CPU_ACCESS_READ,
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ, D3D11_SDK_VERSION,
    D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
};
use ::windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R16G16B16A16_FLOAT, DXGI_MODE_ROTATION,
    DXGI_MODE_ROTATION_IDENTITY, DXGI_MODE_ROTATION_ROTATE180, DXGI_MODE_ROTATION_ROTATE270,
    DXGI_MODE_ROTATION_ROTATE90, DXGI_MODE_ROTATION_UNSPECIFIED,
};
use ::windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIAdapter1, IDXGIFactory1, IDXGIOutput, IDXGIOutput1, IDXGIOutput5,
    IDXGIOutputDuplication, DXGI_ERROR_ACCESS_LOST, DXGI_ERROR_DEVICE_REMOVED,
    DXGI_ERROR_DEVICE_RESET, DXGI_ERROR_NOT_CURRENTLY_AVAILABLE, DXGI_ERROR_NOT_FOUND,
    DXGI_ERROR_SESSION_DISCONNECTED, DXGI_ERROR_UNSUPPORTED, DXGI_ERROR_WAIT_TIMEOUT,
    DXGI_OUTDUPL_FRAME_INFO,
};
use capture_core::{CapturedImage, PixelFormat};

use super::{captured_image, wide_string};
use crate::{CaptureBackendKind, Error, MonitorInfo, Result};

type Frame = (CapturedImage, CaptureBackendKind);

pub(super) fn prewarm() -> Result<HashMap<String, Output>> {
    let mut outputs = HashMap::new();
    let factory = match unsafe { CreateDXGIFactory1::<IDXGIFactory1>() } {
        Ok(factory) => factory,
        Err(error) if unavailable(error.code()) => return Ok(outputs),
        Err(error) => return Err(error.into()),
    };

    for index in 0.. {
        let adapter = match unsafe { factory.EnumAdapters1(index) } {
            Ok(adapter) => adapter,
            Err(error) if error.code() == DXGI_ERROR_NOT_FOUND || unavailable(error.code()) => break,
            Err(error) => return Err(error.into()),
        };
        let entries = desktop_outputs(&adapter)?;
        if entries.is_empty() {
            continue;
        }
        // The adapter must own the output. A default device only covers one GPU.
        let Ok((device, context)) = d3d_device(&adapter) else {
            continue;
        };
        for (name, output) in entries {
            let session = Session::new(&output, &device).ok();
            outputs.insert(
                name,
                Output {
                    output,
                    device: device.clone(),
                    context: context.clone(),
                    session,
                },
            );
        }
    }
    Ok(outputs)
}

fn desktop_outputs(adapter: &IDXGIAdapter1) -> Result<Vec<(String, IDXGIOutput)>> {
    let mut attached = Vec::new();
    for index in 0.. {
        let output = match unsafe { adapter.EnumOutputs(index) } {
            Ok(output) => output,
            Err(error) if error.code() == DXGI_ERROR_NOT_FOUND || unavailable(error.code()) => break,
            Err(error) => return Err(error.into()),
        };
        let desc = match unsafe { output.GetDesc() } {
            Ok(desc) => desc,
            Err(error) if unavailable(error.code()) => continue,
            Err(error) => return Err(error.into()),
        };
        if desc.AttachedToDesktop.as_bool() {
            attached.push((wide_string(&desc.DeviceName), output));
        }
    }
    Ok(attached)
}

fn d3d_device(adapter: &IDXGIAdapter1) -> Result<(ID3D11Device, ID3D11DeviceContext)> {
    let (mut device, mut context) = (None, None);
    unsafe {
        D3D11CreateDevice(
            adapter,
            D3D_DRIVER_TYPE_UNKNOWN,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )?;
    }
    match (device, context) {
        (Some(device), Some(context)) => Ok((device, context)),
        _ => Err(Error::Capture("D3D11 returned no device or immediate context")),
    }
}

fn unavailable(code: HRESULT) -> bool {
    matches!(
        code,
        E_ACCESSDENIED
            | DXGI_ERROR_ACCESS_LOST
            | DXGI_ERROR_DEVICE_REMOVED
            | DXGI_ERROR_DEVICE_RESET
            | DXGI_ERROR_NOT_CURRENTLY_AVAILABLE
            | DXGI_ERROR_SESSION_DISCONNECTED
            | DXGI_ERROR_UNSUPPORTED
    )
}

pub(super) struct Output {
    output: IDXGIOutput,
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    session: Option<Session>,
}

impl Output {
    pub(super) fn capture(&mut self, monitor: &MonitorInfo) -> Result<Option<Frame>> {
        for attempt in 0..2 {
            if self.session.is_none() {
                self.session = Session::new(&self.output, &self.device).ok();
            }
            let Some(session) = self.session.as_mut() else {
                return Ok(None);
            };
            match session.capture(&self.device, &self.context, monitor) {
                Ok(Some(frame)) => return Ok(Some(frame)),
                Ok(None) => return Ok(None),
                Err(Error::Windows(error))
                    if error.code() == DXGI_ERROR_ACCESS_LOST && attempt == 0 =>
                {
                    self.session = None;
                }
                Err(Error::Windows(error)) if unavailable(error.code()) => {
                    self.session = None;
                    return Ok(None);
                }
                Err(error) => return Err(error),
            }
        }
        Err(Error::Capture("DXGI duplication recovery failed"))
    }
}

struct Session {
    duplication: IDXGIOutputDuplication,
    rotation: Rotation,
    staging: Option<Staging>,
    last_frame: Option<Frame>,
}

impl Session {
    fn new(output: &IDXGIOutput, device: &ID3D11Device) -> Result<Self> {
        let duplication = unsafe {
            let formats = [DXGI_FORMAT_R16G16B16A16_FLOAT, DXGI_FORMAT_B8G8R8A8_UNORM];
            output
                .cast::<IDXGIOutput5>()
                .and_then(|output| output.DuplicateOutput1(device, 0, &formats))
                .or_else(|error| {
                    if matches!(error.code(), E_ACCESSDENIED | DXGI_ERROR_NOT_CURRENTLY_AVAILABLE) {
                        return Err(error);
                    }
                    output.cast::<IDXGIOutput1>()?.DuplicateOutput(device)
                })?
        };
        let rotation = Rotation::from_dxgi(unsafe { duplication.GetDesc() }.Rotation)?;
        Ok(Self {
            duplication,
            rotation,
            staging: None,
            last_frame: None,
        })
    }

    fn capture(
        &mut self,
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        monitor: &MonitorInfo,
    ) -> Result<Option<Frame>> {
        if self.last_frame.is_some() {
            let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
            let mut resource = None;
            let acquired = unsafe {
                self.duplication.AcquireNextFrame(0, &mut info, &mut resource)
            };
            if acquired.as_ref().is_err_and(|error| error.code() == DXGI_ERROR_WAIT_TIMEOUT) {
                return Ok(self.last_frame.clone());
            }
            acquired?;
            let lease = AcquiredFrame(Some(&self.duplication));
            if info.LastPresentTime == 0 && info.AccumulatedFrames == 0 {
                // Pointer-only update carries no new desktop pixels.
                lease.release()?;
                return Ok(self.last_frame.clone());
            }
            let resource = resource.ok_or(Error::Capture("DXGI returned no desktop resource"))?;
            let texture = resource.cast::<ID3D11Texture2D>()?;
            let image = read_texture(&mut self.staging, device, context, &texture, self.rotation, monitor)?;
            let backend = match image.format {
                PixelFormat::Rgba16Float => CaptureBackendKind::DxgiDdaHdr,
                _ => CaptureBackendKind::DxgiDdaSdr,
            };
            lease.release()?;
            self.last_frame = Some((image.clone(), backend));
            return Ok(Some((image, backend)));
        }

        // Fresh DXGI duplication sessions often emit an initial metadata/pointer-only
        // event (LastPresentTime == 0, AccumulatedFrames == 0) whose surface is still
        // uninitialized black. Discard those and wait briefly for a real desktop present;
        // if the desktop is completely static, return None so the caller falls back to GDI.
        for _ in 0..8 {
            let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
            let mut resource = None;
            let acquired = unsafe {
                self.duplication.AcquireNextFrame(35, &mut info, &mut resource)
            };
            if acquired.as_ref().is_err_and(|error| error.code() == DXGI_ERROR_WAIT_TIMEOUT) {
                continue;
            }
            acquired?;
            let lease = AcquiredFrame(Some(&self.duplication));
            if info.LastPresentTime == 0 && info.AccumulatedFrames == 0 {
                lease.release()?;
                continue;
            }
            let resource = resource.ok_or(Error::Capture("DXGI returned no desktop resource"))?;
            let texture = resource.cast::<ID3D11Texture2D>()?;
            let image = read_texture(&mut self.staging, device, context, &texture, self.rotation, monitor)?;
            let backend = match image.format {
                PixelFormat::Rgba16Float => CaptureBackendKind::DxgiDdaHdr,
                _ => CaptureBackendKind::DxgiDdaSdr,
            };
            lease.release()?;
            self.last_frame = Some((image.clone(), backend));
            return Ok(Some((image, backend)));
        }
        Ok(None)
    }
}

struct AcquiredFrame<'a>(Option<&'a IDXGIOutputDuplication>);

impl AcquiredFrame<'_> {
    fn release(mut self) -> ::windows::core::Result<()> {
        let duplication = self.0.take().expect("frame is acquired");
        unsafe { duplication.ReleaseFrame() }
    }
}

impl Drop for AcquiredFrame<'_> {
    fn drop(&mut self) {
        if let Some(duplication) = self.0 {
            let _ = unsafe { duplication.ReleaseFrame() };
        }
    }
}

struct Staging {
    texture: ID3D11Texture2D,
    desc: D3D11_TEXTURE2D_DESC,
}

fn read_texture(
    staging: &mut Option<Staging>,
    device: &ID3D11Device,
    context: &ID3D11DeviceContext,
    input: &ID3D11Texture2D,
    rotation: Rotation,
    monitor: &MonitorInfo,
) -> Result<CapturedImage> {
    let mut desc = D3D11_TEXTURE2D_DESC::default();
    unsafe { input.GetDesc(&mut desc) };
    let format = match desc.Format {
        DXGI_FORMAT_R16G16B16A16_FLOAT => PixelFormat::Rgba16Float,
        DXGI_FORMAT_B8G8R8A8_UNORM => PixelFormat::Bgra8,
        _ => return Err(Error::Capture("DXGI returned an unexpected pixel format")),
    };
    let matching = staging.as_ref().is_some_and(|staging| {
        staging.desc.Width == desc.Width
            && staging.desc.Height == desc.Height
            && staging.desc.Format == desc.Format
    });
    if !matching {
        desc.Usage = D3D11_USAGE_STAGING;
        desc.BindFlags = 0;
        desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
        desc.MiscFlags = 0;
        let mut texture = None;
        unsafe { device.CreateTexture2D(&desc, None, Some(&mut texture))? };
        let texture = texture.ok_or(Error::Capture("D3D11 returned no staging texture"))?;
        *staging = Some(Staging { texture, desc });
    }
    let output = &staging.as_ref().expect("staging texture is initialized").texture;

    let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
    unsafe {
        context.CopyResource(output, input);
        context.Map(output, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
    }
    let _mapping = TextureMapping { context, texture: output };
    let width = desc.Width as usize;
    let height = desc.Height as usize;
    let bytes_per_pixel = format.bytes_per_pixel();
    let row_bytes = width * bytes_per_pixel;
    let row_pitch = mapped.RowPitch as usize;
    if mapped.pData.is_null() || row_pitch < row_bytes || width == 0 || height == 0 {
        return Err(Error::Capture("invalid DXGI staging surface"));
    }
    let length = row_pitch
        .checked_mul(height - 1)
        .and_then(|size| size.checked_add(row_bytes))
        .filter(|&size| size <= isize::MAX as usize)
        .ok_or(Error::Capture("DXGI staging surface is too large"))?;
    // The mapping remains live until this function returns and the guard unmaps it.
    let source = unsafe { slice::from_raw_parts(mapped.pData.cast::<u8>(), length) };
    let (width, height, pixels) = rotation.pack(source, width, height, row_pitch, bytes_per_pixel);
    Ok(captured_image(monitor, width as u32, height as u32, format, pixels))
}

struct TextureMapping<'a> {
    context: &'a ID3D11DeviceContext,
    texture: &'a ID3D11Texture2D,
}

impl Drop for TextureMapping<'_> {
    fn drop(&mut self) {
        unsafe { self.context.Unmap(self.texture, 0) };
    }
}

#[derive(Clone, Copy)]
enum Rotation {
    Identity,
    Clockwise90,
    Clockwise180,
    Clockwise270,
}

impl Rotation {
    fn from_dxgi(rotation: DXGI_MODE_ROTATION) -> Result<Self> {
        match rotation {
            DXGI_MODE_ROTATION_IDENTITY | DXGI_MODE_ROTATION_UNSPECIFIED => Ok(Self::Identity),
            DXGI_MODE_ROTATION_ROTATE90 => Ok(Self::Clockwise90),
            DXGI_MODE_ROTATION_ROTATE180 => Ok(Self::Clockwise180),
            DXGI_MODE_ROTATION_ROTATE270 => Ok(Self::Clockwise270),
            _ => Err(Error::Capture("unrecognized DXGI output rotation")),
        }
    }

    fn pack(
        self,
        source: &[u8],
        width: usize,
        height: usize,
        row_pitch: usize,
        bpp: usize,
    ) -> (usize, usize, Vec<u8>) {
        let row_bytes = width * bpp;
        if matches!(self, Self::Identity) {
            let mut pixels = Vec::with_capacity(row_bytes * height);
            for row in source.chunks(row_pitch) {
                pixels.extend_from_slice(&row[..row_bytes]);
            }
            return (width, height, pixels);
        }
        let (output_width, output_height) = if matches!(self, Self::Clockwise180) {
            (width, height)
        } else {
            (height, width)
        };
        let mut pixels = vec![0; row_bytes * height];
        for (y, row) in source.chunks(row_pitch).enumerate() {
            for (x, pixel) in row[..row_bytes].chunks_exact(bpp).enumerate() {
                let (dx, dy) = match self {
                    Self::Clockwise90 => (height - 1 - y, x),
                    Self::Clockwise180 => (width - 1 - x, height - 1 - y),
                    Self::Clockwise270 => (y, width - 1 - x),
                    Self::Identity => unreachable!(),
                };
                let offset = (dy * output_width + dx) * bpp;
                pixels[offset..offset + bpp].copy_from_slice(pixel);
            }
        }
        (output_width, output_height, pixels)
    }
}

#[cfg(test)]
mod tests {
    use super::Rotation;

    #[test]
    fn portrait_rotation_keeps_pixels_and_ignores_row_padding() {
        let source = [1, 2, 3, 0, 4, 5, 6];
        let (width, height, pixels) = Rotation::Clockwise90.pack(&source, 3, 2, 4, 1);
        assert_eq!((width, height), (2, 3));
        assert_eq!(pixels, [4, 1, 5, 2, 6, 3]);
        let (_, _, pixels) = Rotation::Clockwise270.pack(&source, 3, 2, 4, 1);
        assert_eq!(pixels, [3, 6, 2, 5, 1, 4]);
    }
}
