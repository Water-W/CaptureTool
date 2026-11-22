use std::borrow::Cow;

use ::windows::core::{w, Interface};
use ::windows::Win32::Foundation::{HMODULE, HWND};
use ::windows::Win32::Graphics::Direct2D::Common::*;
use ::windows::Win32::Graphics::Direct2D::*;
use ::windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use ::windows::Win32::Graphics::Direct3D11::*;
use ::windows::Win32::Graphics::DirectWrite::*;
use ::windows::Win32::Graphics::Dxgi::Common::*;
use ::windows::Win32::Graphics::Dxgi::*;
use capture_core::{CapturedImage, PixelFormat, Rect};
use capture_platform::MonitorCapture;

use crate::state::{handles, ActionButton, OverlayPhase, Point, State, Toolbar};
use crate::OverlayError;

const CYAN: D2D1_COLOR_F = color(0x00B8FF, 1.0);
const WHITE: D2D1_COLOR_F = color(0xFFFFFF, 1.0);
const PANEL: D2D1_COLOR_F = color(0x18181B, 230.0 / 255.0);
const DIM: D2D1_COLOR_F = color(0x000000, 0.48);
const BLACK: D2D1_COLOR_F = color(0x000000, 1.0);

pub(super) struct Graphics {
    d3d: ID3D11Device,
    d2d: ID2D1Device,
    factory: IDXGIFactory2,
    label: IDWriteTextFormat,
    loupe_label: IDWriteTextFormat,
}

impl Graphics {
    pub fn new() -> Result<Self, OverlayError> {
        unsafe {
            let mut d3d = None;
            D3D11CreateDevice(
                None, D3D_DRIVER_TYPE_HARDWARE, HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT, None, D3D11_SDK_VERSION,
                Some(&mut d3d), None, None,
            )?;
            let d3d: ID3D11Device = d3d.ok_or(OverlayError::InvalidCapture("D3D11 returned no device"))?;
            let dxgi: IDXGIDevice = d3d.cast()?;
            let factory = dxgi.GetAdapter()?.GetParent::<IDXGIFactory2>()?;
            let d2d_factory: ID2D1Factory1 = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let d2d = d2d_factory.CreateDevice(&dxgi)?;
            let write: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let label = text_format(&write, 14.0)?;
            let loupe_label = text_format(&write, 11.0)?;
            Ok(Self { d3d, d2d, factory, label, loupe_label })
        }
    }

    pub fn view<'a>(&self, hwnd: HWND, capture: &'a MonitorCapture) -> Result<View<'a>, OverlayError> {
        let bounds = capture.monitor.rect;
        let (pixels, stride) = bgra_pixels(&capture.image)?;
        let pitch = u32::try_from(stride)
            .map_err(|_| OverlayError::InvalidCapture("capture row is too wide"))?;
        unsafe {
            let desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: bounds.width, Height: bounds.height, Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT, BufferCount: 2,
                Scaling: DXGI_SCALING_STRETCH, SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
                AlphaMode: DXGI_ALPHA_MODE_IGNORE,
                ..Default::default()
            };
            let swap_chain = self.factory.CreateSwapChainForHwnd(&self.d3d, hwnd, &desc, None, None)?;
            self.factory.MakeWindowAssociation(hwnd, DXGI_MWA_NO_ALT_ENTER)?;
            let context = self.d2d.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?;
            context.SetDpi(96.0, 96.0);
            context.SetUnitMode(D2D1_UNIT_MODE_PIXELS);
            let surface = swap_chain.GetBuffer::<IDXGISurface>(0)?;
            let target = context.CreateBitmapFromDxgiSurface(
                &surface, Some(&bitmap_properties(D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW)),
            )?;
            context.SetTarget(&target);
            let bitmap = context.CreateBitmap(
                D2D_SIZE_U { width: bounds.width, height: bounds.height },
                Some(pixels.as_ptr().cast()), pitch, &bitmap_properties(D2D1_BITMAP_OPTIONS_NONE),
            )?;
            let brush = context.cast::<ID2D1RenderTarget>()?.CreateSolidColorBrush(&WHITE, None)?;
            Ok(View {
                bounds, context, bitmap, swap_chain, brush, pixels, stride,
                label: self.label.clone(), loupe_label: self.loupe_label.clone(),
            })
        }
    }
}

fn bgra_pixels(image: &CapturedImage) -> Result<(Cow<'_, [u8]>, usize), OverlayError> {
    // Borrow complete BGRA rows for the upload. The conversion path validates
    // captures with an unusual stride and packs the rows before handing them to D2D.
    if image.format == PixelFormat::Bgra8
        && (image.width as usize).checked_mul(4).is_some_and(|row| row <= image.stride)
        && image.stride.checked_mul(image.height as usize)
            .is_some_and(|len| len <= image.pixels.len())
    {
        return Ok((Cow::Borrowed(&image.pixels), image.stride));
    }

    let mut rgba = image.to_rgba8_sdr()?;
    // The D2D bitmap ignores alpha, so only the red and blue channels need swapping.
    for pixel in rgba.pixels.chunks_exact_mut(4) {
        pixel.swap(0, 2);
    }
    Ok((Cow::Owned(rgba.pixels), rgba.stride))
}

fn bitmap_properties(options: D2D1_BITMAP_OPTIONS) -> D2D1_BITMAP_PROPERTIES1 {
    D2D1_BITMAP_PROPERTIES1 {
        pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_IGNORE },
        dpiX: 96.0, dpiY: 96.0, bitmapOptions: options,
        ..Default::default()
    }
}

unsafe fn text_format(factory: &IDWriteFactory, size: f32) -> ::windows::core::Result<IDWriteTextFormat> {
    let format = factory.CreateTextFormat(
        w!("Segoe UI"), None, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_STYLE_NORMAL,
        DWRITE_FONT_STRETCH_NORMAL, size, w!("en-us"),
    )?;
    format.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)?;
    format.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
    format.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
    Ok(format)
}

pub(super) struct View<'a> {
    bounds: Rect,
    context: ID2D1DeviceContext,
    bitmap: ID2D1Bitmap1,
    swap_chain: IDXGISwapChain1,
    brush: ID2D1SolidColorBrush,
    pixels: Cow<'a, [u8]>,
    stride: usize,
    label: IDWriteTextFormat,
    loupe_label: IDWriteTextFormat,
}

impl View<'_> {
    pub fn draw(
        &self, views: &[Self], state: &State<'_>, selection: Option<Rect>,
        toolbar: Option<&Toolbar>, hovered: Option<ActionButton>,
    ) -> Result<(), OverlayError> {
        unsafe {
            self.context.BeginDraw();
            self.target().DrawBitmap(&self.bitmap, None, 1.0,
                D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR, None);
            let show_handles = matches!(state.phase, OverlayPhase::Selected { .. });
            self.draw_selection(views, selection, show_handles);
            if let Some(toolbar) = toolbar.filter(|bar| self.bounds.intersect(bar.rect).is_some()) {
                self.draw_toolbar(toolbar, hovered);
            }
            if self.bounds.contains(state.cursor.0, state.cursor.1)
                && matches!(state.phase, OverlayPhase::Hovering | OverlayPhase::DraggingNew { .. } | OverlayPhase::Resizing { .. })
            {
                self.draw_loupe(views, state.cursor);
            }
            self.context.EndDraw(None, None)?;
            self.swap_chain.Present(0, DXGI_PRESENT(0)).ok()?;
        }
        Ok(())
    }

    fn target(&self) -> &ID2D1RenderTarget {
        &self.context
    }

    fn draw_selection(&self, views: &[Self], selection: Option<Rect>, show_handles: bool) {
        let w = self.bounds.width as f32;
        let h = self.bounds.height as f32;
        let Some(selection) = selection else {
            self.fill(edges(0.0, 0.0, w, h), DIM);
            return;
        };

        if let Some(clip) = self.bounds.intersect(selection) {
            let clear = self.local(clip);
            for strip in [
                edges(0.0, 0.0, w, clear.top),
                edges(0.0, clear.bottom, w, h),
                edges(0.0, clear.top, clear.left, clear.bottom),
                edges(clear.right, clear.top, w, clear.bottom),
            ] {
                self.fill(strip, DIM);
            }
        } else {
            self.fill(edges(0.0, 0.0, w, h), DIM);
        }

        let border = self.local(selection);
        self.outline(border, CYAN);
        if show_handles {
            for (_, point) in handles(selection) {
                let (x, y) = self.local_point(point);
                let square = edges(x - 4.0, y - 4.0, x + 5.0, y + 5.0);
                self.fill(square, WHITE);
                self.outline(square, CYAN);
            }
        }

        let anchor = views.iter()
            .position(|view| view.bounds.contains(selection.x, selection.y))
            .or_else(|| views.iter().position(|view| view.bounds.intersect(selection).is_some()));
        if anchor.is_some_and(|index| std::ptr::eq(self, &views[index])) {
            let text = format!("{} \u{00D7} {}", selection.width, selection.height);
            let width = (text.chars().count() as f32 * 8.0 + 20.0).min(w);
            let height = 26.0_f32.min(h);
            let x = border.left.clamp(0.0, w - width);
            let y = if border.top >= height + 6.0 { border.top - height - 6.0 } else { border.top + 6.0 };
            let y = y.clamp(0.0, h - height);
            let pill = edges(x, y, x + width, y + height);
            self.round(pill, 8.0, PANEL);
            self.text(&text, pill, &self.label);
        }
    }

    fn draw_toolbar(&self, toolbar: &Toolbar, hovered: Option<ActionButton>) {
        self.round(self.local(toolbar.rect), 9.0, PANEL);
        for (button, bounds) in toolbar.buttons() {
            let area = self.local(bounds);
            if area.right - area.left < 10.0 || area.bottom - area.top < 10.0 {
                continue;
            }
            if hovered == Some(button) {
                self.round(
                    edges(area.left + 3.0, area.top + 3.0, area.right - 3.0, area.bottom - 3.0),
                    6.0, color(0x00B8FF, 0.24),
                );
            }
            let text = match button {
                ActionButton::Copy => "Copy [Enter]",
                ActionButton::Save => "Save [Ctrl+S]",
                ActionButton::Cancel => "Cancel [Esc]",
            };
            self.text(text, area, &self.label);
        }
    }

    fn draw_loupe(&self, views: &[Self], cursor: Point) {
        const ZOOM: f32 = 12.0;
        const SIZE: f32 = 11.0 * ZOOM;
        const INFO: f32 = 22.0;

        let (w, h) = (self.bounds.width as f32, self.bounds.height as f32);
        if w < SIZE || h < SIZE + INFO {
            return;
        }
        let (cx, cy) = self.local_point(cursor);
        let x = flip(cx, w, SIZE);
        let y = flip(cy, h, SIZE + INFO);
        let zoom = edges(x, y, x + SIZE, y + SIZE);
        self.fill(zoom, BLACK);

        let sample = Rect {
            x: cursor.0.saturating_sub(5), y: cursor.1.saturating_sub(5), width: 11, height: 11,
        };
        for view in views {
            if let Some(clip) = view.bounds.intersect(sample) {
                let src = view.local(clip);
                let left = x + clip.x.abs_diff(sample.x) as f32 * ZOOM;
                let top = y + clip.y.abs_diff(sample.y) as f32 * ZOOM;
                let dest = edges(left, top, left + clip.width as f32 * ZOOM, top + clip.height as f32 * ZOOM);
                unsafe {
                    self.target().DrawBitmap(&view.bitmap, Some(&dest), 1.0,
                        D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR, Some(&src));
                }
            }
        }

        for i in 1..11 {
            let offset = i as f32 * ZOOM;
            let grid = color(0x000000, 0.24);
            self.fill(edges(x + offset, y, x + offset + 1.0, y + SIZE), grid);
            self.fill(edges(x, y + offset, x + SIZE, y + offset + 1.0), grid);
        }
        let (left, top) = (x + 5.0 * ZOOM, y + 5.0 * ZOOM);
        self.outline(edges(left, top, left + ZOOM, top + ZOOM), CYAN);
        self.fill(edges(left + 3.0, top + 6.0, left + 9.0, top + 7.0), WHITE);
        self.fill(edges(left + 6.0, top + 3.0, left + 7.0, top + 9.0), WHITE);
        self.outline(zoom, CYAN);

        let offset = cy as usize * self.stride + cx as usize * 4;
        let bgra = &self.pixels[offset..offset + 4];
        let strip = edges(x, y + SIZE, x + SIZE, y + SIZE + INFO);
        self.fill(strip, PANEL);
        self.text(&format!("({}, {}) #{:02X}{:02X}{:02X}", cursor.0, cursor.1, bgra[2], bgra[1], bgra[0]),
            strip, &self.loupe_label);
    }

    fn local(&self, rect: Rect) -> D2D_RECT_F {
        let (x, y) = self.local_point((rect.x, rect.y));
        edges(x, y, x + rect.width as f32, y + rect.height as f32)
    }

    fn local_point(&self, (x, y): Point) -> (f32, f32) {
        ((i64::from(x) - i64::from(self.bounds.x)) as f32,
         (i64::from(y) - i64::from(self.bounds.y)) as f32)
    }

    fn outline(&self, rect: D2D_RECT_F, color: D2D1_COLOR_F) {
        self.fill(edges(rect.left, rect.top, rect.right, rect.top + 1.0), color);
        self.fill(edges(rect.left, rect.bottom - 1.0, rect.right, rect.bottom), color);
        self.fill(edges(rect.left, rect.top, rect.left + 1.0, rect.bottom), color);
        self.fill(edges(rect.right - 1.0, rect.top, rect.right, rect.bottom), color);
    }

    fn fill(&self, rect: D2D_RECT_F, color: D2D1_COLOR_F) {
        if rect.left < rect.right && rect.top < rect.bottom {
            unsafe {
                self.brush.SetColor(&color);
                self.target().FillRectangle(&rect, &self.brush);
            }
        }
    }

    fn round(&self, rect: D2D_RECT_F, radius: f32, color: D2D1_COLOR_F) {
        let round = D2D1_ROUNDED_RECT { rect, radiusX: radius, radiusY: radius };
        unsafe {
            self.brush.SetColor(&color);
            self.target().FillRoundedRectangle(&round, &self.brush);
        }
    }

    fn text(&self, text: &str, rect: D2D_RECT_F, format: &IDWriteTextFormat) {
        let wide = text.encode_utf16().collect::<Vec<_>>();
        unsafe {
            self.brush.SetColor(&WHITE);
            self.target().DrawText(&wide, format, &rect, &self.brush,
                D2D1_DRAW_TEXT_OPTIONS_CLIP, DWRITE_MEASURING_MODE_NATURAL);
        }
    }
}

fn flip(cursor: f32, extent: f32, size: f32) -> f32 {
    let after = cursor + 18.0;
    let origin = if after + size <= extent { after } else { cursor - 18.0 - size };
    origin.clamp(0.0, extent - size)
}

fn edges(left: f32, top: f32, right: f32, bottom: f32) -> D2D_RECT_F {
    D2D_RECT_F { left, top, right, bottom }
}

const fn color(rgb: u32, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: ((rgb >> 16) & 255) as f32 / 255.0,
        g: ((rgb >> 8) & 255) as f32 / 255.0,
        b: (rgb & 255) as f32 / 255.0,
        a,
    }
}
