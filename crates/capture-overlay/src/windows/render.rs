use std::borrow::Cow;

use ::windows::core::{Interface, PCWSTR};
use ::windows::Win32::Foundation::{HMODULE, HWND};
use ::windows::Win32::Graphics::Direct2D::Common::*;
use ::windows::Win32::Graphics::Direct2D::*;
use ::windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use ::windows::Win32::Graphics::Direct3D11::*;
use ::windows::Win32::Graphics::DirectWrite::*;
use ::windows::Win32::Graphics::Dxgi::Common::*;
use ::windows::Win32::Graphics::Dxgi::*;
use capture_core::{arrow_geometry, Annotation, CapturedImage, Color, PixelFormat, Rect};
use capture_platform::MonitorCapture;

use crate::i18n::Lang;

use crate::state::{
    handles, AnnotationTool, OverlayPhase, Point, State, StrokeSize, StyleBar, StyleButton,
    Toolbar, ToolbarButton,
};
use crate::OverlayError;

const CYAN: D2D1_COLOR_F = color(0x00B8FF, 1.0);
const WHITE: D2D1_COLOR_F = color(0xFFFFFF, 1.0);
const MUTED: D2D1_COLOR_F = color(0xA1A1AA, 0.55);
const PANEL: D2D1_COLOR_F = color(0x18181B, 235.0 / 255.0);
const DIM: D2D1_COLOR_F = color(0x000000, 0.48);
const BLACK: D2D1_COLOR_F = color(0x000000, 1.0);

pub(super) struct Graphics {
    lang: Lang,
    d3d: ID3D11Device,
    d2d_factory: ID2D1Factory1,
    d2d: ID2D1Device,
    factory: IDXGIFactory2,
    write: IDWriteFactory,
    round_stroke: ID2D1StrokeStyle1,
}

impl Graphics {
    pub fn new() -> Result<Self, OverlayError> {
        let lang = Lang::detect();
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
            let factory = dxgi.GetAdapter()?.GetParent::<IDXGIFactory2>()?;
            let d2d_factory: ID2D1Factory1 =
                D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let d2d = d2d_factory.CreateDevice(&dxgi)?;
            let write: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let stroke_props = D2D1_STROKE_STYLE_PROPERTIES1 {
                startCap: D2D1_CAP_STYLE_ROUND,
                endCap: D2D1_CAP_STYLE_ROUND,
                lineJoin: D2D1_LINE_JOIN_ROUND,
                ..Default::default()
            };
            let round_stroke = d2d_factory.CreateStrokeStyle(&stroke_props, None)?;
            Ok(Self { lang, d3d, d2d_factory, d2d, factory, write, round_stroke })
        }
    }

    pub fn view<'a>(&self, hwnd: HWND, capture: &'a MonitorCapture) -> Result<View<'a>, OverlayError> {
        let bounds = capture.monitor.rect;
        let scale = if capture.monitor.scale_factor.is_finite() {
            capture.monitor.scale_factor.clamp(1.0, 3.0)
        } else {
            1.0
        };
        let (pixels, stride) = bgra_pixels(&capture.image)?;
        let pitch = u32::try_from(stride)
            .map_err(|_| OverlayError::InvalidCapture("capture row is too wide"))?;
        unsafe {
            let desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: bounds.width,
                Height: bounds.height,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 2,
                Scaling: DXGI_SCALING_STRETCH,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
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
                &surface,
                Some(&bitmap_properties(
                    D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
                )),
            )?;
            context.SetTarget(&target);
            let bitmap = context.CreateBitmap(
                D2D_SIZE_U { width: bounds.width, height: bounds.height },
                Some(pixels.as_ptr().cast()),
                pitch,
                &bitmap_properties(D2D1_BITMAP_OPTIONS_NONE),
            )?;
            let brush = context.cast::<ID2D1RenderTarget>()?.CreateSolidColorBrush(&WHITE, None)?;
            let label = text_format(&self.write, 13.5 * scale, self.lang)?;
            let loupe_label = text_format(&self.write, 11.5 * scale, self.lang)?;
            Ok(View {
                lang: self.lang,
                scale,
                bounds,
                d2d_factory: self.d2d_factory.clone(),
                write: self.write.clone(),
                context,
                bitmap,
                swap_chain,
                brush,
                round_stroke: self.round_stroke.clone(),
                pixels,
                stride,
                label,
                loupe_label,
            })
        }
    }
}

pub(super) fn bgra_pixels(image: &CapturedImage) -> Result<(Cow<'_, [u8]>, usize), OverlayError> {
    if image.format == PixelFormat::Bgra8
        && (image.width as usize).checked_mul(4).is_some_and(|row| row <= image.stride)
        && image
            .stride
            .checked_mul(image.height as usize)
            .is_some_and(|len| len <= image.pixels.len())
    {
        return Ok((Cow::Borrowed(&image.pixels), image.stride));
    }

    let mut rgba = image.to_rgba8_sdr()?;
    for pixel in rgba.pixels.chunks_exact_mut(4) {
        pixel.swap(0, 2);
    }
    Ok((Cow::Owned(rgba.pixels), rgba.stride))
}

fn bitmap_properties(options: D2D1_BITMAP_OPTIONS) -> D2D1_BITMAP_PROPERTIES1 {
    D2D1_BITMAP_PROPERTIES1 {
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_IGNORE,
        },
        dpiX: 96.0,
        dpiY: 96.0,
        bitmapOptions: options,
        ..Default::default()
    }
}

unsafe fn text_format(
    factory: &IDWriteFactory,
    size: f32,
    lang: Lang,
) -> ::windows::core::Result<IDWriteTextFormat> {
    let font: Vec<u16> = lang.ui_font().encode_utf16().chain(Some(0)).collect();
    let locale: Vec<u16> = lang.locale().encode_utf16().chain(Some(0)).collect();
    let format = factory.CreateTextFormat(
        PCWSTR(font.as_ptr()),
        None,
        DWRITE_FONT_WEIGHT_NORMAL,
        DWRITE_FONT_STYLE_NORMAL,
        DWRITE_FONT_STRETCH_NORMAL,
        size,
        PCWSTR(locale.as_ptr()),
    )?;
    format.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)?;
    format.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
    format.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
    Ok(format)
}

unsafe fn bold_text_format(
    factory: &IDWriteFactory,
    size: f32,
    lang: Lang,
) -> ::windows::core::Result<IDWriteTextFormat> {
    let font: Vec<u16> = lang.ui_font().encode_utf16().chain(Some(0)).collect();
    let locale: Vec<u16> = lang.locale().encode_utf16().chain(Some(0)).collect();
    let format = factory.CreateTextFormat(
        PCWSTR(font.as_ptr()),
        None,
        DWRITE_FONT_WEIGHT_BOLD,
        DWRITE_FONT_STYLE_NORMAL,
        DWRITE_FONT_STRETCH_NORMAL,
        size,
        PCWSTR(locale.as_ptr()),
    )?;
    format.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)?;
    format.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
    format.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
    Ok(format)
}

unsafe fn annotation_text_format(
    factory: &IDWriteFactory,
    size: f32,
    lang: Lang,
) -> ::windows::core::Result<IDWriteTextFormat> {
    let font: Vec<u16> = lang.ui_font().encode_utf16().chain(Some(0)).collect();
    let locale: Vec<u16> = lang.locale().encode_utf16().chain(Some(0)).collect();
    let format = factory.CreateTextFormat(
        PCWSTR(font.as_ptr()),
        None,
        DWRITE_FONT_WEIGHT_SEMI_BOLD,
        DWRITE_FONT_STYLE_NORMAL,
        DWRITE_FONT_STRETCH_NORMAL,
        size,
        PCWSTR(locale.as_ptr()),
    )?;
    format.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING)?;
    format.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_NEAR)?;
    format.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
    Ok(format)
}

pub(super) struct View<'a> {
    lang: Lang,
    scale: f32,
    bounds: Rect,
    d2d_factory: ID2D1Factory1,
    write: IDWriteFactory,
    context: ID2D1DeviceContext,
    bitmap: ID2D1Bitmap1,
    swap_chain: IDXGISwapChain1,
    brush: ID2D1SolidColorBrush,
    round_stroke: ID2D1StrokeStyle1,
    pixels: Cow<'a, [u8]>,
    stride: usize,
    label: IDWriteTextFormat,
    loupe_label: IDWriteTextFormat,
}

impl View<'_> {
    pub fn scale(&self) -> f32 {
        self.scale
    }

    pub fn contains_point(&self, point: Point) -> bool {
        self.bounds.contains(point.0, point.1)
    }

    pub fn snap_edge_x(&self, target_x: i32, y_min: i32, y_max: i32, radius: i32) -> Option<i32> {
        capture_core::snap_edge_x_bgra(
            &self.pixels,
            self.bounds.width,
            self.bounds.height,
            self.stride,
            (self.bounds.x, self.bounds.y),
            target_x,
            y_min,
            y_max,
            radius,
        )
    }

    pub fn snap_edge_y(&self, target_y: i32, x_min: i32, x_max: i32, radius: i32) -> Option<i32> {
        capture_core::snap_edge_y_bgra(
            &self.pixels,
            self.bounds.width,
            self.bounds.height,
            self.stride,
            (self.bounds.x, self.bounds.y),
            target_y,
            x_min,
            x_max,
            radius,
        )
    }

    pub fn snap_lasso_candidates(&self, points: &[Point]) -> Vec<Rect> {
        capture_core::snap_lasso_candidates_bgra(
            &self.pixels,
            self.bounds.width,
            self.bounds.height,
            self.stride,
            (self.bounds.x, self.bounds.y),
            points,
        )
    }

    pub fn pixel_hex(&self, point: Point) -> Option<String> {
        if !self.contains_point(point) {
            return None;
        }
        let (cx, cy) = self.local_point(point);
        let offset = (cy as usize) * self.stride + (cx as usize) * 4;
        if offset + 4 > self.pixels.len() {
            return None;
        }
        let bgra = &self.pixels[offset..offset + 4];
        Some(format!("#{:02X}{:02X}{:02X}", bgra[2], bgra[1], bgra[0]))
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &self,
        views: &[Self],
        state: &State<'_>,
        selection: Option<Rect>,
        active_annotation: Option<&Annotation>,
        toolbar: Option<&Toolbar>,
        style_bar: Option<&StyleBar>,
        hovered: Option<ToolbarButton>,
        hovered_style: Option<StyleButton>,
    ) -> Result<(), OverlayError> {
        unsafe {
            self.context.BeginDraw();
            self.target().DrawBitmap(
                &self.bitmap,
                None,
                1.0,
                D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
                None,
            );

            if let Some(sel) = selection {
                if !state.annotations.is_empty() || active_annotation.is_some() {
                    if let Some(clip) = self.bounds.intersect(sel) {
                        let clip_rect = self.local(clip);
                        self.target()
                            .PushAxisAlignedClip(&clip_rect, D2D1_ANTIALIAS_MODE_ALIASED);
                        for ann in &state.annotations {
                            self.draw_annotation(views, ann, false);
                        }
                        if let Some(ann) = active_annotation {
                            self.draw_annotation(views, ann, state.is_editing_text());
                        }
                        self.target().PopAxisAlignedClip();
                    }
                }
            }

            let show_handles =
                matches!(state.phase, OverlayPhase::Selected { .. }) && state.active_tool.is_none();
            self.draw_selection(views, state, selection, show_handles);

            if let OverlayPhase::Lasso { points, moved: true, .. } = &state.phase {
                self.draw_lasso(points);
            }

            if let Some(toolbar) = toolbar.filter(|bar| self.bounds.intersect(bar.rect).is_some()) {
                self.draw_toolbar(toolbar, state, hovered);
            }
            if let Some(bar) = style_bar.filter(|bar| self.bounds.intersect(bar.rect).is_some()) {
                self.draw_style_bar(bar, state, hovered_style);
            }
            if self.bounds.contains(state.cursor.0, state.cursor.1)
                && matches!(
                    state.phase,
                    OverlayPhase::Hovering
                        | OverlayPhase::DraggingNew { .. }
                        | OverlayPhase::Resizing { .. }
                )
            {
                self.draw_loupe(views, state.cursor, state.copied_hex.as_deref());
            }
            self.context.EndDraw(None, None)?;
            self.swap_chain.Present(0, DXGI_PRESENT(0)).ok()?;
        }
        Ok(())
    }

    fn target(&self) -> &ID2D1RenderTarget {
        &self.context
    }

    fn draw_annotation(&self, views: &[Self], annotation: &Annotation, editing: bool) {
        match annotation {
            Annotation::Rect { rect, color, stroke } => {
                if rect.is_empty() {
                    return;
                }
                let r = self.local(*rect);
                let s = (*stroke).max(1) as f32;
                let c = to_d2d_color(*color);
                if s * 2.0 >= r.right - r.left || s * 2.0 >= r.bottom - r.top {
                    self.fill(r, c);
                } else {
                    self.fill(edges(r.left, r.top, r.right, r.top + s), c);
                    self.fill(edges(r.left, r.bottom - s, r.right, r.bottom), c);
                    self.fill(edges(r.left, r.top + s, r.left + s, r.bottom - s), c);
                    self.fill(edges(r.right - s, r.top + s, r.right, r.bottom - s), c);
                }
            }
            Annotation::Ellipse { rect, color, stroke } => {
                if rect.is_empty() {
                    return;
                }
                let r = self.local(*rect);
                let s = (*stroke).max(1) as f32;
                let c = to_d2d_color(*color);
                let ellipse = D2D1_ELLIPSE {
                    point: pt((r.left + r.right) * 0.5, (r.top + r.bottom) * 0.5),
                    radiusX: (r.right - r.left) * 0.5,
                    radiusY: (r.bottom - r.top) * 0.5,
                };
                unsafe {
                    self.brush.SetColor(&c);
                    self.target().DrawEllipse(&ellipse, &self.brush, s, &self.round_stroke);
                }
            }
            Annotation::Arrow { start, end, color, stroke } => {
                let a = self.local_point(*start);
                let b = self.local_point(*end);
                let s = (*stroke).max(1) as f32;
                let Some((shaft_end, [tip, left, right])) = arrow_geometry(a, b, s) else {
                    return;
                };
                let c = to_d2d_color(*color);
                unsafe {
                    self.brush.SetColor(&c);
                    self.target().DrawLine(
                        pt(a.0, a.1),
                        pt(shaft_end.0, shaft_end.1),
                        &self.brush,
                        s,
                        &self.round_stroke,
                    );
                    if let Ok(path) = self.d2d_factory.CreatePathGeometry() {
                        if let Ok(sink) = path.Open() {
                            sink.BeginFigure(pt(tip.0, tip.1), D2D1_FIGURE_BEGIN_FILLED);
                            sink.AddLine(pt(left.0, left.1));
                            sink.AddLine(pt(right.0, right.1));
                            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
                            if sink.Close().is_ok() {
                                self.target().FillGeometry(&path, &self.brush, None);
                            }
                        }
                    }
                }
            }
            Annotation::Brush { points, color, stroke } => {
                if points.is_empty() {
                    return;
                }
                let s = (*stroke).max(1) as f32;
                let c = to_d2d_color(*color);
                unsafe {
                    self.brush.SetColor(&c);
                    if points.len() == 1 {
                        let (x, y) = self.local_point(points[0]);
                        let ellipse = D2D1_ELLIPSE {
                            point: pt(x, y),
                            radiusX: s * 0.5,
                            radiusY: s * 0.5,
                        };
                        self.target().FillEllipse(&ellipse, &self.brush);
                    } else {
                        for pair in points.windows(2) {
                            let a = self.local_point(pair[0]);
                            let b = self.local_point(pair[1]);
                            self.target().DrawLine(
                                pt(a.0, a.1),
                                pt(b.0, b.1),
                                &self.brush,
                                s,
                                &self.round_stroke,
                            );
                        }
                    }
                }
            }
            Annotation::Highlighter { points, color: hi_color, stroke } => {
                if points.is_empty() {
                    return;
                }
                let s = (*stroke).max(4) as f32;
                let mut c = to_d2d_color(*hi_color);
                c.a = 96.0 / 255.0;
                unsafe {
                    self.brush.SetColor(&c);
                    if points.len() == 1 {
                        let (x, y) = self.local_point(points[0]);
                        let ellipse = D2D1_ELLIPSE {
                            point: pt(x, y),
                            radiusX: s * 0.5,
                            radiusY: s * 0.5,
                        };
                        self.target().FillEllipse(&ellipse, &self.brush);
                    } else if let Ok(path) = self.d2d_factory.CreatePathGeometry() {
                        if let Ok(sink) = path.Open() {
                            let first = self.local_point(points[0]);
                            sink.BeginFigure(pt(first.0, first.1), D2D1_FIGURE_BEGIN_HOLLOW);
                            for &p in &points[1..] {
                                let lp = self.local_point(p);
                                sink.AddLine(pt(lp.0, lp.1));
                            }
                            sink.EndFigure(D2D1_FIGURE_END_OPEN);
                            if sink.Close().is_ok() {
                                self.target().DrawGeometry(&path, &self.brush, s, &self.round_stroke);
                            }
                        }
                    }
                }
            }
            Annotation::Step { center, number, color: step_color, radius } => {
                let (cx, cy) = self.local_point(*center);
                let r = (*radius).max(10) as f32;
                let ellipse = D2D1_ELLIPSE {
                    point: pt(cx, cy),
                    radiusX: r,
                    radiusY: r,
                };
                unsafe {
                    self.brush.SetColor(&to_d2d_color(*step_color));
                    self.target().FillEllipse(&ellipse, &self.brush);
                    self.brush.SetColor(&WHITE);
                    self.target().DrawEllipse(&ellipse, &self.brush, 2.0, None);
                    if let Ok(fmt) = bold_text_format(&self.write, (r * 1.15).max(12.0), self.lang) {
                        let num_str = number.to_string();
                        self.text(
                            &num_str,
                            edges(cx - r * 1.4, cy - r, cx + r * 1.4, cy + r),
                            &fmt,
                            WHITE,
                        );
                    }
                }
            }
            Annotation::Mosaic { rect, block_size } => {
                let Some(clip) = rect.intersect(self.bounds) else {
                    return;
                };
                let block = (*block_size).max(2) as i32;
                let mut by = clip.y;
                while i64::from(by) < clip.bottom() {
                    let bh = (i64::from(by) + i64::from(block)).min(clip.bottom()) as i32;
                    let mut bx = clip.x;
                    while i64::from(bx) < clip.right() {
                        let bw = (i64::from(bx) + i64::from(block)).min(clip.right()) as i32;
                        if let Some(avg) = sample_block_average(views, bx, by, bw, bh) {
                            let (lx, ly) = self.local_point((bx, by));
                            let (rx, ry) = self.local_point((bw, bh));
                            self.fill(edges(lx, ly, rx, ry), avg);
                        }
                        bx = bw;
                    }
                    by = bh;
                }
            }
            Annotation::Text { origin, text, color: text_color, font_size } => {
                let (x, y) = self.local_point(*origin);
                let display = if editing {
                    format!("{text}|")
                } else {
                    text.clone()
                };
                let wide = display.encode_utf16().collect::<Vec<_>>();
                let c = to_d2d_color(*text_color);
                unsafe {
                    let Ok(fmt) = annotation_text_format(&self.write, *font_size as f32, self.lang) else {
                        return;
                    };
                    let max_w = (self.bounds.width as f32 - x).max(16.0);
                    let max_h = (self.bounds.height as f32 - y).max(*font_size as f32 * 1.4);
                    if editing {
                        let box_w =
                            ((display.chars().count().max(2) as f32) * (*font_size as f32 * 0.65) + 16.0)
                                .min(max_w);
                        let lines = display.lines().count().max(1) as f32;
                        let box_h = (lines * (*font_size as f32 * 1.35) + 8.0).min(max_h);
                        let box_rect = edges(x - 4.0, y - 2.0, x + box_w, y + box_h);
                        self.fill(box_rect, color(0x000000, 0.35));
                        self.outline(box_rect, CYAN);
                    }
                    let text_rect = edges(x, y, x + max_w, y + max_h);
                    self.brush.SetColor(&c);
                    self.target().DrawText(
                        &wide,
                        &fmt,
                        &text_rect,
                        &self.brush,
                        D2D1_DRAW_TEXT_OPTIONS_CLIP,
                        DWRITE_MEASURING_MODE_NATURAL,
                    );
                }
            }
        }
    }

    fn draw_lasso(&self, points: &[Point]) {
        if points.len() < 2 {
            return;
        }
        let glow = color(0x00B8FF, 0.28);
        unsafe {
            self.brush.SetColor(&glow);
            for pair in points.windows(2) {
                let a = self.local_point(pair[0]);
                let b = self.local_point(pair[1]);
                self.target().DrawLine(pt(a.0, a.1), pt(b.0, b.1), &self.brush, 8.0, &self.round_stroke);
            }
            self.brush.SetColor(&CYAN);
            for pair in points.windows(2) {
                let a = self.local_point(pair[0]);
                let b = self.local_point(pair[1]);
                self.target().DrawLine(pt(a.0, a.1), pt(b.0, b.1), &self.brush, 2.5, &self.round_stroke);
            }
        }
        if let Some(&last) = points.last() {
            if self.bounds.contains(last.0, last.1) {
                let hint = self.lang.lasso_hint();
                let w = self.bounds.width as f32;
                let h = self.bounds.height as f32;
                let pill_w = estimate_text_width(hint, 12.5).min(w);
                let pill_h = 28.0_f32.min(h);
                let (cx, cy) = self.local_point(last);
                let x = (cx + 16.0).clamp(6.0, (w - pill_w - 6.0).max(0.0));
                let y = (cy - pill_h - 12.0).clamp(6.0, (h - pill_h - 6.0).max(0.0));
                let pill = edges(x, y, x + pill_w, y + pill_h);
                self.round(pill, 8.0, PANEL);
                self.text(hint, pill, &self.label, CYAN);
            }
        }
    }

    fn draw_selection(&self, views: &[Self], state: &State<'_>, selection: Option<Rect>, show_handles: bool) {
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

        let s = self.scale;
        let border = self.local(selection);
        self.outline(border, CYAN);

        // Draw magnetic edge-snap guide lines when Shift edge snapping locks onto an edge.
        if state.magnetic_active {
            let guide_color = color(0x00E5FF, 0.72);
            let guide_w = (1.5 * s).max(1.0);
            if let Some(gx) = state.magnetic_guides.0 {
                if gx >= self.bounds.x && i64::from(gx) < self.bounds.right() {
                    let lx = (i64::from(gx) - i64::from(self.bounds.x)) as f32;
                    self.fill(edges(lx, 0.0, lx + guide_w, h), guide_color);
                }
            }
            if let Some(gy) = state.magnetic_guides.1 {
                if gy >= self.bounds.y && i64::from(gy) < self.bounds.bottom() {
                    let ly = (i64::from(gy) - i64::from(self.bounds.y)) as f32;
                    self.fill(edges(0.0, ly, w, ly + guide_w), guide_color);
                }
            }
        }

        if show_handles {
            let half = (4.0 * s).round();
            for (_, point) in handles(selection) {
                let (x, y) = self.local_point(point);
                let square = edges(x - half, y - half, x + half + 1.0, y + half + 1.0);
                self.fill(square, WHITE);
                self.outline(square, CYAN);
            }
        }

        let anchor = views
            .iter()
            .position(|view| view.bounds.contains(selection.x, selection.y))
            .or_else(|| views.iter().position(|view| view.bounds.intersect(selection).is_some()));
        if anchor.is_some_and(|index| std::ptr::eq(self, &views[index])) {
            let text = if let Some((index, total)) = state.snap_cycle_status() {
                format!(
                    "{} \u{00D7} {}  ·  {} ({}/{})",
                    selection.width,
                    selection.height,
                    self.lang.cycle_hint(),
                    index,
                    total,
                )
            } else if matches!(
                state.phase,
                OverlayPhase::DraggingNew { moved: true, .. } | OverlayPhase::Resizing { .. }
            ) {
                let hint = if state.magnetic_active {
                    self.lang.shift_snapping()
                } else {
                    self.lang.shift_snap_hint()
                };
                format!("{} \u{00D7} {}  ·  {}", selection.width, selection.height, hint)
            } else {
                format!("{} \u{00D7} {}", selection.width, selection.height)
            };
            let width = (estimate_text_width(&text, 13.5 * s) + 12.0 * s).min(w);
            let height = (28.0 * s).min(h);
            let margin = 6.0 * s;
            let x = border.left.clamp(0.0, w - width);
            let y = if border.top >= height + margin {
                border.top - height - margin
            } else {
                border.top + margin
            };
            let y = y.clamp(0.0, h - height);
            let pill = edges(x, y, x + width, y + height);
            self.round(pill, 8.0 * s, PANEL);
            self.text(&text, pill, &self.label, WHITE);
        }
    }

    fn draw_toolbar(&self, toolbar: &Toolbar, state: &State<'_>, hovered: Option<ToolbarButton>) {
        let s = self.scale;
        self.round(self.local(toolbar.rect), 9.0 * s, PANEL);
        for (button, bounds) in toolbar.buttons() {
            let area = self.local(bounds);
            if area.right - area.left < 10.0 || area.bottom - area.top < 10.0 {
                continue;
            }
            let is_active = matches!(
                button,
                ToolbarButton::Tool(tool) if state.active_tool == Some(tool)
            );
            let is_disabled = matches!(button, ToolbarButton::Undo if !state.can_undo())
                || matches!(button, ToolbarButton::Redo if !state.can_redo());

            let pad_x = 3.0 * s;
            let pad_y = 4.0 * s;
            if is_active {
                self.round(
                    edges(area.left + pad_x, area.top + pad_y, area.right - pad_x, area.bottom - pad_y),
                    6.0 * s,
                    color(0x00B8FF, 0.38),
                );
            } else if hovered == Some(button) && !is_disabled {
                self.round(
                    edges(area.left + pad_x, area.top + pad_y, area.right - pad_x, area.bottom - pad_y),
                    6.0 * s,
                    color(0x00B8FF, 0.22),
                );
            }

            let text = match button {
                ToolbarButton::Tool(AnnotationTool::Rect) => self.lang.tool_rect(),
                ToolbarButton::Tool(AnnotationTool::Ellipse) => self.lang.tool_ellipse(),
                ToolbarButton::Tool(AnnotationTool::Arrow) => self.lang.tool_arrow(),
                ToolbarButton::Tool(AnnotationTool::Brush) => self.lang.tool_brush(),
                ToolbarButton::Tool(AnnotationTool::Highlighter) => self.lang.tool_highlighter(),
                ToolbarButton::Tool(AnnotationTool::Step) => self.lang.tool_step(),
                ToolbarButton::Tool(AnnotationTool::Mosaic) => self.lang.tool_mosaic(),
                ToolbarButton::Tool(AnnotationTool::Text) => self.lang.tool_text(),
                ToolbarButton::Undo => self.lang.undo(),
                ToolbarButton::Redo => self.lang.redo(),
                ToolbarButton::Ocr => self.lang.ocr(),
                ToolbarButton::Pin => self.lang.pin(),
                ToolbarButton::Record => self.lang.record(),
                ToolbarButton::Tutorial => self.lang.tutorial(),
                ToolbarButton::Long => self.lang.long_capture(),
                ToolbarButton::Copy => self.lang.copy(),
                ToolbarButton::Save => self.lang.save(),
                ToolbarButton::Cancel => self.lang.cancel(),
            };
            let fg = if is_disabled {
                MUTED
            } else if is_active {
                CYAN
            } else if button == ToolbarButton::Record {
                color(0xFF5A5F, 1.0)
            } else if button == ToolbarButton::Tutorial {
                color(0xFFB340, 1.0)
            } else if button == ToolbarButton::Ocr {
                color(0x6EE7B7, 1.0)
            } else if button == ToolbarButton::Long {
                color(0x4DD0FF, 1.0)
            } else {
                WHITE
            };
            self.text(text, area, &self.label, fg);
        }
    }

    fn draw_style_bar(&self, bar: &StyleBar, state: &State<'_>, hovered: Option<StyleButton>) {
        let s = self.scale;
        self.round(self.local(bar.rect), 8.0 * s, PANEL);
        for (item, bounds) in bar.items() {
            let area = self.local(bounds);
            let cx = (area.left + area.right) * 0.5;
            let cy = (area.top + area.bottom) * 0.5;
            if hovered == Some(item) {
                self.round(
                    edges(
                        area.left + 2.0 * s,
                        area.top + 3.0 * s,
                        area.right - 2.0 * s,
                        area.bottom - 3.0 * s,
                    ),
                    5.0 * s,
                    color(0xFFFFFF, 0.14),
                );
            }
            match item {
                StyleButton::Size(size) => {
                    let radius = match size {
                        StrokeSize::Small => 3.0 * s,
                        StrokeSize::Medium => 5.0 * s,
                        StrokeSize::Large => 7.0 * s,
                    };
                    let active = state.size == size;
                    let fill = if active { CYAN } else { WHITE };
                    self.circle(cx, cy, radius, fill);
                }
                StyleButton::Color(index) => {
                    let swatch = to_d2d_color(Color::PALETTE[index]);
                    if state.color_index == index {
                        self.circle(cx, cy, 9.5 * s, WHITE);
                    }
                    self.circle(cx, cy, 7.0 * s, swatch);
                }
            }
        }
    }

    fn draw_loupe(&self, views: &[Self], cursor: Point, copied_hex: Option<&str>) {
        let s = self.scale;
        let zoom_px = (12.0 * s).round();
        let size = 11.0 * zoom_px;
        let info = (24.0 * s).round();

        let (w, h) = (self.bounds.width as f32, self.bounds.height as f32);
        if w < size || h < size + info {
            return;
        }
        let (cx, cy) = self.local_point(cursor);
        let x = flip(cx, w, size);
        let y = flip(cy, h, size + info);
        let zoom = edges(x, y, x + size, y + size);
        self.fill(zoom, BLACK);

        let sample = Rect {
            x: cursor.0.saturating_sub(5),
            y: cursor.1.saturating_sub(5),
            width: 11,
            height: 11,
        };
        for view in views {
            if let Some(clip) = view.bounds.intersect(sample) {
                let src = view.local(clip);
                let left = x + clip.x.abs_diff(sample.x) as f32 * zoom_px;
                let top = y + clip.y.abs_diff(sample.y) as f32 * zoom_px;
                let dest = edges(
                    left,
                    top,
                    left + clip.width as f32 * zoom_px,
                    top + clip.height as f32 * zoom_px,
                );
                unsafe {
                    self.target().DrawBitmap(
                        &view.bitmap,
                        Some(&dest),
                        1.0,
                        D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
                        Some(&src),
                    );
                }
            }
        }

        for i in 1..11 {
            let offset = i as f32 * zoom_px;
            let grid = color(0x000000, 0.24);
            self.fill(edges(x + offset, y, x + offset + 1.0, y + size), grid);
            self.fill(edges(x, y + offset, x + size, y + offset + 1.0), grid);
        }
        let (left, top) = (x + 5.0 * zoom_px, y + 5.0 * zoom_px);
        self.outline(edges(left, top, left + zoom_px, top + zoom_px), CYAN);
        let mid = (zoom_px * 0.5).floor();
        let arm = (zoom_px * 0.25).max(2.0).floor();
        self.fill(edges(left + arm, top + mid, left + zoom_px - arm, top + mid + 1.0), WHITE);
        self.fill(edges(left + mid, top + arm, left + mid + 1.0, top + zoom_px - arm), WHITE);
        self.outline(zoom, CYAN);

        let offset = cy as usize * self.stride + cx as usize * 4;
        let bgra = &self.pixels[offset..offset + 4];
        let strip = edges(x, y + size, x + size, y + size + info);
        self.fill(strip, PANEL);
        let hex = format!("#{:02X}{:02X}{:02X}", bgra[2], bgra[1], bgra[0]);
        let footer = if copied_hex == Some(hex.as_str()) {
            format!("{hex} {}", self.lang.color_copied())
        } else {
            format!("({}, {}) {hex} [C]", cursor.0, cursor.1)
        };
        self.text(&footer, strip, &self.loupe_label, WHITE);
    }

    fn local(&self, rect: Rect) -> D2D_RECT_F {
        let (x, y) = self.local_point((rect.x, rect.y));
        edges(x, y, x + rect.width as f32, y + rect.height as f32)
    }

    fn local_point(&self, (x, y): Point) -> (f32, f32) {
        (
            (i64::from(x) - i64::from(self.bounds.x)) as f32,
            (i64::from(y) - i64::from(self.bounds.y)) as f32,
        )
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

    fn circle(&self, cx: f32, cy: f32, radius: f32, color: D2D1_COLOR_F) {
        let ellipse = D2D1_ELLIPSE {
            point: pt(cx, cy),
            radiusX: radius,
            radiusY: radius,
        };
        unsafe {
            self.brush.SetColor(&color);
            self.target().FillEllipse(&ellipse, &self.brush);
        }
    }

    fn text(&self, text: &str, rect: D2D_RECT_F, format: &IDWriteTextFormat, color: D2D1_COLOR_F) {
        let wide = text.encode_utf16().collect::<Vec<_>>();
        unsafe {
            self.brush.SetColor(&color);
            self.target().DrawText(
                &wide,
                format,
                &rect,
                &self.brush,
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
                DWRITE_MEASURING_MODE_NATURAL,
            );
        }
    }
}

fn sample_block_average(
    views: &[View<'_>],
    x0: i32,
    y0: i32,
    x1: i32,
    y1: i32,
) -> Option<D2D1_COLOR_F> {
    let mid_x = (i64::from(x0) + i64::from(x1)) / 2;
    let mid_y = (i64::from(y0) + i64::from(y1)) / 2;
    let view = views.iter().find(|v| v.bounds.contains(mid_x as i32, mid_y as i32))?;
    let lx0 = (i64::from(x0) - i64::from(view.bounds.x)).max(0) as usize;
    let ly0 = (i64::from(y0) - i64::from(view.bounds.y)).max(0) as usize;
    let lx1 = (i64::from(x1) - i64::from(view.bounds.x)).min(view.bounds.width as i64) as usize;
    let ly1 = (i64::from(y1) - i64::from(view.bounds.y)).min(view.bounds.height as i64) as usize;
    if lx0 >= lx1 || ly0 >= ly1 {
        return None;
    }
    let mut sum = [0u64; 3];
    let mut count = 0u64;
    for y in ly0..ly1 {
        let row = y * view.stride;
        for x in lx0..lx1 {
            let off = row + x * 4;
            sum[0] += u64::from(view.pixels[off + 2]);
            sum[1] += u64::from(view.pixels[off + 1]);
            sum[2] += u64::from(view.pixels[off]);
            count += 1;
        }
    }
    if count == 0 {
        return None;
    }
    Some(D2D1_COLOR_F {
        r: (sum[0] as f32 / count as f32) / 255.0,
        g: (sum[1] as f32 / count as f32) / 255.0,
        b: (sum[2] as f32 / count as f32) / 255.0,
        a: 1.0,
    })
}

/// Bakes all annotations in exact Z-order onto an RGBA8 image.
/// Non-text shapes use `capture-core`; text uses Direct2D + DirectWrite offscreen rendering
/// so typography matches the live overlay pixel-for-pixel (including CJK/Unicode).
pub(super) fn bake_annotations(
    image: &mut CapturedImage,
    region: Rect,
    annotations: &[Annotation],
) -> Result<(), OverlayError> {
    let mut text_renderer: Option<OffscreenTextRenderer> = None;
    for annotation in annotations {
        if capture_core::apply_annotation(image, region, annotation)? {
            continue;
        }
        match annotation {
            Annotation::Text { origin, text, color, font_size } if !text.is_empty() => {
                let renderer = match text_renderer.as_mut() {
                    Some(r) => r,
                    None => {
                        text_renderer = Some(OffscreenTextRenderer::new(image.width, image.height)?);
                        text_renderer.as_mut().unwrap()
                    }
                };
                renderer.blend_text(image, region, *origin, text, *color, *font_size)?;
            }
            Annotation::Step { center, number, color, radius } => {
                let renderer = match text_renderer.as_mut() {
                    Some(r) => r,
                    None => {
                        text_renderer = Some(OffscreenTextRenderer::new(image.width, image.height)?);
                        text_renderer.as_mut().unwrap()
                    }
                };
                renderer.blend_step(image, region, *center, *number, *color, *radius)?;
            }
            _ => {}
        }
    }
    Ok(())
}

struct OffscreenTextRenderer {
    context: ID2D1DeviceContext,
    write: IDWriteFactory,
    target: ID2D1Bitmap1,
    staging: ID2D1Bitmap1,
    brush: ID2D1SolidColorBrush,
    width: u32,
    height: u32,
}

impl OffscreenTextRenderer {
    fn new(width: u32, height: u32) -> Result<Self, OverlayError> {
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
            context.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);

            let premul_props = |options: D2D1_BITMAP_OPTIONS| D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.0,
                dpiY: 96.0,
                bitmapOptions: options,
                ..Default::default()
            };
            let size = D2D_SIZE_U { width, height };
            let target = context.CreateBitmap(
                size,
                None,
                0,
                &premul_props(D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW),
            )?;
            let staging = context.CreateBitmap(
                size,
                None,
                0,
                &premul_props(D2D1_BITMAP_OPTIONS_CPU_READ | D2D1_BITMAP_OPTIONS_CANNOT_DRAW),
            )?;
            context.SetTarget(&target);
            let brush = context.cast::<ID2D1RenderTarget>()?.CreateSolidColorBrush(&WHITE, None)?;
            let write: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            Ok(Self { context, write, target, staging, brush, width, height })
        }
    }

    fn blend_text(
        &self,
        image: &mut CapturedImage,
        region: Rect,
        origin: Point,
        text: &str,
        color: Color,
        font_size: u32,
    ) -> Result<(), OverlayError> {
        let x = (i64::from(origin.0) - i64::from(region.x)) as f32;
        let y = (i64::from(origin.1) - i64::from(region.y)) as f32;
        let wide = text.encode_utf16().collect::<Vec<_>>();
        let d2d_color = to_d2d_color(color);
        let lang = Lang::detect();

        unsafe {
            let fmt = annotation_text_format(&self.write, font_size as f32, lang)?;
            self.context.BeginDraw();
            let clear = D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a: 0.0 };
            self.context.Clear(Some(&clear));
            self.brush.SetColor(&d2d_color);
            let rect = edges(x, y, self.width as f32, self.height as f32);
            self.context.DrawText(
                &wide,
                &fmt,
                &rect,
                &self.brush,
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
                DWRITE_MEASURING_MODE_NATURAL,
            );
            self.context.EndDraw(None, None)?;

            self.readback_alpha_blend(image)
        }
    }

    fn blend_step(
        &self,
        image: &mut CapturedImage,
        region: Rect,
        center: Point,
        number: u32,
        step_color: Color,
        radius: u32,
    ) -> Result<(), OverlayError> {
        let cx = (i64::from(center.0) - i64::from(region.x)) as f32;
        let cy = (i64::from(center.1) - i64::from(region.y)) as f32;
        let r = radius.max(10) as f32;
        let lang = Lang::detect();
        let num_wide = number.to_string().encode_utf16().collect::<Vec<_>>();
        unsafe {
            let fmt = bold_text_format(&self.write, (r * 1.15).max(12.0), lang)?;
            self.context.BeginDraw();
            self.context.Clear(Some(&D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a: 0.0 }));
            let ellipse = D2D1_ELLIPSE {
                point: pt(cx, cy),
                radiusX: r,
                radiusY: r,
            };
            self.brush.SetColor(&to_d2d_color(step_color));
            self.context.FillEllipse(&ellipse, &self.brush);
            self.brush.SetColor(&WHITE);
            self.context.DrawEllipse(&ellipse, &self.brush, 2.0, None);
            let box_rect = edges(cx - r * 1.4, cy - r, cx + r * 1.4, cy + r);
            self.context.DrawText(
                &num_wide,
                &fmt,
                &box_rect,
                &self.brush,
                D2D1_DRAW_TEXT_OPTIONS_NONE,
                DWRITE_MEASURING_MODE_NATURAL,
            );
            self.context.EndDraw(None, None)?;
            self.readback_alpha_blend(image)
        }
    }

    unsafe fn readback_alpha_blend(&self, image: &mut CapturedImage) -> Result<(), OverlayError> {
        self.staging.CopyFromBitmap(None, &self.target, None)?;
        let mapped = self.staging.Map(D2D1_MAP_OPTIONS_READ)?;
        let src_pitch = mapped.pitch as usize;
        let src_base = mapped.bits;
        for row in 0..self.height as usize {
            let src_row = std::slice::from_raw_parts(src_base.add(row * src_pitch), self.width as usize * 4);
            let dst_row = &mut image.pixels[row * image.stride..row * image.stride + self.width as usize * 4];
            for (src, dst) in src_row.chunks_exact(4).zip(dst_row.chunks_exact_mut(4)) {
                let a = u32::from(src[3]);
                if a == 0 {
                    continue;
                }
                if a == 255 {
                    dst[0] = src[2];
                    dst[1] = src[1];
                    dst[2] = src[0];
                    dst[3] = 255;
                } else {
                    let inv = 255 - a;
                    dst[0] = (u32::from(src[2]) + (u32::from(dst[0]) * inv + 127) / 255).min(255) as u8;
                    dst[1] = (u32::from(src[1]) + (u32::from(dst[1]) * inv + 127) / 255).min(255) as u8;
                    dst[2] = (u32::from(src[0]) + (u32::from(dst[2]) * inv + 127) / 255).min(255) as u8;
                    dst[3] = 255;
                }
            }
        }
        self.staging.Unmap()?;
        Ok(())
    }
}

fn estimate_text_width(text: &str, size: f32) -> f32 {
    let units: f32 = text
        .chars()
        .map(|c| if c.is_ascii() { 0.62 } else { 1.1 })
        .sum();
    units * size + 22.0
}

fn flip(cursor: f32, extent: f32, size: f32) -> f32 {
    let after = cursor + 18.0;
    let origin = if after + size <= extent { after } else { cursor - 18.0 - size };
    origin.clamp(0.0, extent - size)
}

fn pt(x: f32, y: f32) -> D2D_POINT_2F {
    D2D_POINT_2F { x, y }
}

fn edges(left: f32, top: f32, right: f32, bottom: f32) -> D2D_RECT_F {
    D2D_RECT_F { left, top, right, bottom }
}

fn to_d2d_color(c: Color) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: f32::from(c.r) / 255.0,
        g: f32::from(c.g) / 255.0,
        b: f32::from(c.b) / 255.0,
        a: f32::from(c.a) / 255.0,
    }
}

const fn color(rgb: u32, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: ((rgb >> 16) & 255) as f32 / 255.0,
        g: ((rgb >> 8) & 255) as f32 / 255.0,
        b: (rgb & 255) as f32 / 255.0,
        a,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use capture_core::ColorSpace;

    #[test]
    fn directwrite_text_baking_draws_non_zero_glyph_pixels() {
        let region = Rect { x: 10, y: 20, width: 120, height: 48 };
        let mut image = CapturedImage {
            width: 120,
            height: 48,
            stride: 120 * 4,
            format: PixelFormat::Rgba8,
            color_space: ColorSpace::Srgb,
            icc_profile: None,
            sdr_white_level_nits: None,
            pixels: vec![0, 0, 0, 255].repeat(120 * 48),
        };
        let annotations = [Annotation::Text {
            origin: (16, 24),
            text: "Capture".to_owned(),
            color: Color::RED,
            font_size: 24,
        }];
        bake_annotations(&mut image, region, &annotations).unwrap();
        let lit = image
            .pixels
            .chunks_exact(4)
            .filter(|px| px[0] > 40)
            .count();
        assert!(lit > 20, "expected DirectWrite text to paint red glyph pixels, got {lit}");

        let step = [Annotation::Step {
            center: (90, 36),
            number: 1,
            color: Color::rgb(24, 160, 251),
            radius: 14,
        }];
        bake_annotations(&mut image, region, &step).unwrap();
        let blue_lit = image
            .pixels
            .chunks_exact(4)
            .filter(|px| px[2] > 100)
            .count();
        assert!(blue_lit > 100, "expected DirectWrite step badge to paint blue/white pixels, got {blue_lit}");
    }
}
