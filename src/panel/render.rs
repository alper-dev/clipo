//! Thin Direct2D + DirectWrite wrapper.
//!
//! Everything the UI needs: one render target, cached solid brushes, cached text
//! formats, clipping, image loading, and a handful of primitives. Kept
//! deliberately small so the widget code above it reads like drawing code, not
//! COM plumbing.

use windows::Win32::Foundation::{COLORREF, HWND, RECT};
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, ANTIALIASED_QUALITY, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION,
    CreateCompatibleDC, CreateDIBSection, CreateFontIndirectW,
    DIB_RGB_COLORS, DEFAULT_CHARSET, DT_CENTER, DT_SINGLELINE, DT_VCENTER, DrawTextW, GetDC,
    HFONT, IntersectClipRect, LOGFONTW, ReleaseDC, RestoreDC, SaveDC, SelectObject, SetBkMode,
    SetTextColor, TRANSPARENT,
};
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Media::MediaFoundation::{
    IMFAttributes, MFCreateAttributes, MFCreateMediaType, MFCreateSourceReaderFromURL, MFStartup,
    MFMediaType_Video, MFVideoFormat_RGB32, MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_SIZE,
    MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE, MF_SOURCE_READERF_ENDOFSTREAM, MF_SOURCE_READERF_ERROR,
    MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, MF_SOURCE_READER_FIRST_VIDEO_STREAM, MFSTARTUP_LITE,
    MF_VERSION,
};
use windows::core::{HSTRING, Interface, Result};
use std::sync::OnceLock;

use crate::theme::Rgba;

// ---------------------------------------------------------------------------
// Geometry
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

impl Rect {
    pub const fn new(left: f32, top: f32, width: f32, height: f32) -> Self {
        Self {
            left,
            top,
            right: left + width,
            bottom: top + height,
        }
    }

    /// Place a rect of `width`x`height` at an offset from this rect's origin.
    pub fn at(&self, x: f32, y: f32, width: f32, height: f32) -> Self {
        Self::new(self.left + x, self.top + y, width, height)
    }

    pub fn inset(&self, by: f32) -> Self {
        Self {
            left: self.left + by,
            top: self.top + by,
            right: self.right - by,
            bottom: self.bottom - by,
        }
    }

    pub fn width(&self) -> f32 {
        self.right - self.left
    }

    pub fn height(&self) -> f32 {
        self.bottom - self.top
    }

    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.left && x < self.right && y >= self.top && y < self.bottom
    }

    pub fn intersects(&self, other: &Rect) -> bool {
        self.left < other.right
            && self.right > other.left
            && self.top < other.bottom
            && self.bottom > other.top
    }

    pub fn to_d2d(&self) -> D2D_RECT_F {
        D2D_RECT_F {
            left: self.left,
            top: self.top,
            right: self.right,
            bottom: self.bottom,
        }
    }

}

// ---------------------------------------------------------------------------
// Fonts
// ---------------------------------------------------------------------------

#[derive(Clone, PartialEq)]
pub struct Font {
    pub family: &'static str,
    pub size: f32,
    pub bold: bool,
    pub wrap: bool,
}

impl Font {
    pub const fn new(family: &'static str, size: f32) -> Self {
        Self {
            family,
            size,
            bold: false,
            wrap: false,
        }
    }

    pub const fn bold(mut self) -> Self {
        self.bold = true;
        self
    }

    pub const fn wrapped(mut self) -> Self {
        self.wrap = true;
        self
    }

    fn weight(&self) -> DWRITE_FONT_WEIGHT {
        if self.bold {
            DWRITE_FONT_WEIGHT_SEMI_BOLD
        } else {
            DWRITE_FONT_WEIGHT_NORMAL
        }
    }
}

// ---------------------------------------------------------------------------
// Renderer
// ---------------------------------------------------------------------------

fn corner_alpha(x: f32, y: f32, w: f32, h: f32, r: f32) -> f32 {
    if r <= 0.5 {
        return 1.0;
    }
    let cx = if x < r {
        r
    } else if x > w - r {
        w - r
    } else {
        return 1.0;
    };
    let cy = if y < r {
        r
    } else if y > h - r {
        h - r
    } else {
        return 1.0;
    };
    let dx = x - cx;
    let dy = y - cy;
    let d = (dx * dx + dy * dy).sqrt();
    (r - d + 0.5).clamp(0.0, 1.0)
}

fn build_ui_collection(dwrite: &IDWriteFactory) -> Option<IDWriteFontCollection1> {
    unsafe {
        let factory5: windows::Win32::Graphics::DirectWrite::IDWriteFactory5 = dwrite.cast().ok()?;
        let builder = factory5.CreateFontSetBuilder().ok()?;
        for path in crate::fonts::ensure_on_disk() {
            let file = dwrite
                .CreateFontFileReference(&HSTRING::from(path), None)
                .ok()?;
            builder.AddFontFile(&file).ok()?;
        }
        let set = builder.CreateFontSet().ok()?;
        factory5.CreateFontCollectionFromFontSet(&set).ok()
    }
}

pub struct Renderer {
    dwrite: IDWriteFactory,
    /// Outfit as a private collection, so the UI does not depend on the font
    /// being installed. Falls back to the system collection when None.
    collection: Option<IDWriteFontCollection1>,
    target: ID2D1DCRenderTarget,
    hwnd: HWND,
    mem_dc: windows::Win32::Graphics::Gdi::HDC,
    dib: Option<windows::Win32::Graphics::Gdi::HBITMAP>,
    bits: *mut u8,
    dpi: f32,
    icons: Vec<(String, Rect, f32, Rgba, Option<Rect>)>,
    /// Current clip for queued GDI icons (Direct2D clips do not affect them).
    clip: Option<Rect>,
    /// Horizontal slide in DIPs; queued GDI icons add it to their rect because
    /// the Direct2D transform does not move them.
    translate: f32,
    icon_fonts: Vec<(i32, HFONT)>,
    alpha: u8,
    brushes: Vec<(Rgba, ID2D1SolidColorBrush)>,
    round_stroke: Option<ID2D1StrokeStyle>,
    formats: Vec<(Font, IDWriteTextFormat)>,
    /// Text layouts and measurements reused across frames. Scrolling repaints
    /// the same strings many times, and building a DirectWrite layout for
    /// every string every frame was the bulk of the paint cost.
    layouts: std::collections::HashMap<TextKey, IDWriteTextLayout>,
    measures: std::collections::HashMap<TextKey, (f32, f32)>,
    size: (u32, u32),
}

/// Key for the text caches: the string, font, and the box or width it is laid
/// out in. Floats are kept as bits so the key can be hashed.
type TextKey = (String, &'static str, u32, bool, bool, u32, u32);


/// Decode the first video frame of an MP4 into top-down RGBA pixels for the
/// history thumbnail. Uses Media Foundation's source reader so codecs stay
/// the system's own.
pub(crate) fn video_thumbnail_pixels(path: &str) -> Option<(u32, u32, Vec<u8>)> {
    match video_thumbnail_inner(path) {
        Ok(pixels) => pixels,
        Err(error) => {
            crate::controller::trace(&format!("video thumbnail failed for {path}: {error}"));
            None
        }
    }
}

fn video_thumbnail_inner(path: &str) -> std::result::Result<Option<(u32, u32, Vec<u8>)>, String> {
    static MF_READY: OnceLock<bool> = OnceLock::new();
    let ready = *MF_READY.get_or_init(|| unsafe { MFStartup(MF_VERSION, MFSTARTUP_LITE).is_ok() });
    if !ready {
        return Err("MFStartup failed".into());
    }
    unsafe {
        let wide = HSTRING::from(path);
        let mut attributes: Option<IMFAttributes> = None;
        MFCreateAttributes(&mut attributes, 1).map_err(|e| format!("attributes: {e:?}"))?;
        let attributes = attributes.ok_or("no attributes")?;
        attributes
            .SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1)
            .map_err(|e| format!("enable processing: {e:?}"))?;
        let reader = MFCreateSourceReaderFromURL(&wide, &attributes)
            .map_err(|e| format!("source reader: {e:?}"))?;
        let media_type = MFCreateMediaType().map_err(|e| format!("media type: {e:?}"))?;
        media_type
            .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
            .map_err(|e| format!("major: {e:?}"))?;
        media_type
            .SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)
            .map_err(|e| format!("subtype: {e:?}"))?;
        let stream = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
        reader
            .SetCurrentMediaType(stream, None, &media_type)
            .map_err(|e| format!("set output type: {e:?}"))?;

        let mut sample: Option<windows::Win32::Media::MediaFoundation::IMFSample> = None;
        for _ in 0..16 {
            let mut actual = 0u32;
            let mut flags = 0u32;
            let mut timestamp = 0i64;
            sample = None;
            reader
                .ReadSample(
                    stream,
                    0,
                    Some(&mut actual),
                    Some(&mut flags),
                    Some(&mut timestamp),
                    Some(&mut sample),
                )
                .map_err(|e| format!("read sample: {e:?}"))?;
            if sample.is_some() {
                break;
            }
            if flags & ((MF_SOURCE_READERF_ENDOFSTREAM.0 | MF_SOURCE_READERF_ERROR.0) as u32) != 0 {
                break;
            }
        }
        let sample = match sample {
            Some(sample) => sample,
            None => return Ok(None),
        };
        let media = reader
            .GetCurrentMediaType(stream)
            .map_err(|e| format!("current type: {e:?}"))?;
        let frame_size = media
            .GetUINT64(&MF_MT_FRAME_SIZE)
            .map_err(|e| format!("frame size: {e:?}"))?;
        let width = (frame_size >> 32) as u32;
        let height = (frame_size & 0xFFFF_FFFF) as u32;
        if width == 0 || height == 0 || width > 16_384 || height > 16_384 {
            return Err(format!("bad frame size {width}x{height}"));
        }
        let row_bytes = width as usize * 4;
        let stride = media
            .GetUINT32(&MF_MT_DEFAULT_STRIDE)
            .map(|v| v as i32)
            .unwrap_or(-(row_bytes as i32));
        let abs_stride = stride.unsigned_abs() as usize;
        if abs_stride < row_bytes {
            return Err(format!("stride {stride} smaller than row {row_bytes}"));
        }
        let buffer = sample
            .ConvertToContiguousBuffer()
            .map_err(|e| format!("contiguous buffer: {e:?}"))?;
        let mut data: *mut u8 = std::ptr::null_mut();
        let mut length = 0u32;
        buffer
            .Lock(&mut data, None, Some(&mut length))
            .map_err(|e| format!("lock: {e:?}"))?;
        if data.is_null() || (length as usize) < abs_stride * height as usize {
            let _ = buffer.Unlock();
            return Err(format!(
                "buffer too small ({length} bytes, need {})",
                abs_stride * height as usize
            ));
        }
        let mut rgba = vec![0u8; row_bytes * height as usize];
        for y in 0..height as usize {
            let src_y = if stride >= 0 {
                y
            } else {
                height as usize - 1 - y
            };
            let row = std::slice::from_raw_parts(data.add(src_y * abs_stride), row_bytes);
            let dst = &mut rgba[y * row_bytes..(y + 1) * row_bytes];
            for x in 0..width as usize {
                dst[x * 4] = row[x * 4 + 2];
                dst[x * 4 + 1] = row[x * 4 + 1];
                dst[x * 4 + 2] = row[x * 4];
                dst[x * 4 + 3] = 255;
            }
        }
        let _ = buffer.Unlock();
        Ok(Some((width, height, rgba)))
    }
}

impl Renderer {
    pub unsafe fn new(hwnd: HWND) -> Result<Self> {
        let factory: ID2D1Factory =
            unsafe { D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)? };
        let dwrite: IDWriteFactory = unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)? };
        let collection = build_ui_collection(&dwrite);

        let props = D2D1_RENDER_TARGET_PROPERTIES {
            r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 0.0,
            dpiY: 0.0,
            usage: D2D1_RENDER_TARGET_USAGE_NONE,
            minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
        };

        let mut rc = RECT::default();
        unsafe { windows::Win32::UI::WindowsAndMessaging::GetClientRect(hwnd, &mut rc)? };
        let size = ((rc.right - rc.left) as u32, (rc.bottom - rc.top) as u32);

        // A DC target instead of an HWND target: HWND targets block for about
        // 13 ms per frame in EndDraw (a vsync wait), which caps the panel at
        // roughly 30 fps and makes animation feel laggy.
        let target = unsafe { factory.CreateDCRenderTarget(&props as *const _)? };
        let mem_dc = unsafe { CreateCompatibleDC(None) };
        if mem_dc.is_invalid() {
            return Err(windows::core::Error::from_thread());
        }

        let round_stroke = unsafe {
            factory
                .CreateStrokeStyle(
                    &D2D1_STROKE_STYLE_PROPERTIES {
                        startCap: D2D1_CAP_STYLE_ROUND,
                        endCap: D2D1_CAP_STYLE_ROUND,
                        dashCap: D2D1_CAP_STYLE_ROUND,
                        lineJoin: D2D1_LINE_JOIN_ROUND,
                        miterLimit: 10.0,
                        dashStyle: D2D1_DASH_STYLE_SOLID,
                        dashOffset: 0.0,
                    },
                    None,
                )
                .ok()
        };

        let mut renderer = Self {
            dwrite,
            collection,
            target,
            hwnd,
            mem_dc,
            dib: None,
            bits: std::ptr::null_mut(),
            dpi: 96.0,
            icons: Vec::new(),
            clip: None,
            translate: 0.0,
            icon_fonts: Vec::new(),
            alpha: 255,
            brushes: Vec::new(),
            round_stroke,
            formats: Vec::new(),
            layouts: std::collections::HashMap::new(),
            measures: std::collections::HashMap::new(),
            size,
        };
        renderer.allocate();
        Ok(renderer)
    }

    fn allocate(&mut self) {
        let (width, height) = self.size;
        if width == 0 || height == 0 {
            return;
        }
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width as i32,
                biHeight: -(height as i32),
                biPlanes: 1,
                biBitCount: 32,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
        let Ok(dib) = (unsafe {
            CreateDIBSection(Some(self.mem_dc), &info, DIB_RGB_COLORS, &mut bits, None, 0)
        }) else {
            return;
        };
        unsafe {
            SelectObject(self.mem_dc, dib.into());
        }
        self.bits = bits as *mut u8;
        if let Some(old) = self.dib.replace(dib) {
            unsafe {
                let _ = windows::Win32::Graphics::Gdi::DeleteObject(old.into());
            }
        }
    }

    pub fn set_window_alpha(&mut self, alpha: u8) {
        self.alpha = alpha;
    }

    pub fn present(&self) {
        let mut rc = RECT::default();
        if unsafe { windows::Win32::UI::WindowsAndMessaging::GetWindowRect(self.hwnd, &mut rc) }
            .is_err()
        {
            return;
        }
        let dst = windows::Win32::Foundation::POINT {
            x: rc.left,
            y: rc.top,
        };
        let size = windows::Win32::Foundation::SIZE {
            cx: self.size.0 as i32,
            cy: self.size.1 as i32,
        };
        let src = windows::Win32::Foundation::POINT { x: 0, y: 0 };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: self.alpha,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        unsafe {
            let screen = GetDC(None);
            let _ = windows::Win32::UI::WindowsAndMessaging::UpdateLayeredWindow(
                self.hwnd,
                Some(screen),
                Some(&dst),
                Some(&size),
                Some(self.mem_dc),
                Some(&src),
                windows::Win32::Foundation::COLORREF(0),
                Some(&blend),
                windows::Win32::UI::WindowsAndMessaging::ULW_ALPHA,
            );
            let _ = ReleaseDC(None, screen);
        }
    }

    pub fn set_dpi(&mut self, dpi: f32) {
        self.dpi = dpi;
        unsafe {
            let _ = self.target.SetDpi(dpi, dpi);
        }
    }

    pub fn resize(&mut self, width: u32, height: u32) {
        if width == 0 || height == 0 {
            return;
        }
        if self.size == (width, height) {
            return;
        }
        self.size = (width, height);
        self.allocate();
    }

    pub fn begin(&mut self) {
        unsafe {
            let rc = RECT {
                left: 0,
                top: 0,
                right: self.size.0 as i32,
                bottom: self.size.1 as i32,
            };
            let _ = self.target.BindDC(self.mem_dc, &rc);
            self.target.BeginDraw();
        }
    }

    pub fn end(&mut self) {
        self.flush();
        self.present();
    }

    /// End the Direct2D frame and draw the GDI icons, leaving the buffer ready
    /// for raw pixel work. Pair with [`Self::present`].
    pub fn flush(&mut self) {
        unsafe {
            let _ = self.target.EndDraw(None, None);
        }
        self.draw_icons();
    }

    /// Shift everything drawn from here on by `dx` DIPs. Reset with `0.0`.
    /// Used to slide a page in during a transition.
    pub fn set_translate(&mut self, dx: f32) {
        self.translate = dx;
        let transform = if dx.abs() < 0.01 {
            windows::Foundation::Numerics::Matrix3x2::identity()
        } else {
            windows::Foundation::Numerics::Matrix3x2::translation(dx, 0.0)
        };
        unsafe {
            self.target.SetTransform(&transform);
        }
    }

    /// A copy of the framebuffer as it stands, for use with [`Self::end_with`].
    pub fn snapshot(&self) -> Vec<u8> {
        let len = self.size.0 as usize * self.size.1 as usize * 4;
        if self.bits.is_null() || len == 0 {
            return Vec::new();
        }
        unsafe { std::slice::from_raw_parts(self.bits, len).to_vec() }
    }

    /// Put a saved frame back into the buffer, as the base for the next
    /// composite. Anything outside the saved pixels is cleared to transparent.
    pub fn restore(&self, snapshot: &[u8]) {
        let len = self.size.0 as usize * self.size.1 as usize * 4;
        if snapshot.len() < len || self.bits.is_null() {
            return;
        }
        let dst = unsafe { std::slice::from_raw_parts_mut(self.bits, len) };
        dst.copy_from_slice(&snapshot[..len]);
    }

    /// Source-over composite of a snapshot onto the framebuffer. Both are
    /// premultiplied BGRA, so the maths is a straight multiply and add.
    pub fn overlay(&self, snapshot: &[u8], dx: i32, alpha: u8) {
        let (width, height) = (self.size.0 as i32, self.size.1 as i32);
        let len = width as usize * height as usize * 4;
        if alpha == 0 || snapshot.len() < len || self.bits.is_null() {
            return;
        }
        let dst = unsafe { std::slice::from_raw_parts_mut(self.bits, len) };
        let a = alpha as u32;

        for y in 0..height {
            let row = (y * width) as usize * 4;
            for x in 0..width {
                let sx = x - dx;
                if sx < 0 || sx >= width {
                    continue;
                }
                let si = row + sx as usize * 4;
                let sa = snapshot[si + 3] as u32;
                if sa == 0 {
                    continue;
                }
                let di = row + x as usize * 4;
                let fa = sa * a / 255;
                if fa == 0 {
                    continue;
                }
                let inv = 255 - fa;
                for channel in 0..3 {
                    let src = snapshot[si + channel] as u32 * a / 255;
                    let dst_value = dst[di + channel] as u32;
                    dst[di + channel] = (src + dst_value * inv / 255).min(255) as u8;
                }
                dst[di + 3] = (fa + dst[di + 3] as u32 * inv / 255).min(255) as u8;
            }
        }
    }

    pub fn clear(&self, color: Rgba) {
        let c = color.d2d();
        unsafe {
            let _ = self.target.Clear(Some(&c as *const _));
        }
    }

    fn brush(&mut self, color: Rgba) -> ID2D1SolidColorBrush {
        if let Some((_, b)) = self.brushes.iter().find(|(c, _)| *c == color) {
            return b.clone();
        }
        let c = color.d2d();
        let brush = unsafe { self.target.CreateSolidColorBrush(&c as *const _, None) }
            .expect("solid brush");
        self.brushes.push((color, brush.clone()));
        brush
    }

    pub fn fill(&mut self, rect: Rect, color: Rgba) {
        let b = self.brush(color);
        let r = rect.to_d2d();
        unsafe { self.target.FillRectangle(&r as *const _, &b) };
    }

    pub fn fill_round(&mut self, rect: Rect, radius: f32, color: Rgba) {
        let b = self.brush(color);
        let rr = D2D1_ROUNDED_RECT {
            rect: rect.to_d2d(),
            radiusX: radius,
            radiusY: radius,
        };
        unsafe { self.target.FillRoundedRectangle(&rr as *const _, &b) };
    }

    /// Vertical two-stop gradient clipped to a rounded rectangle, used for the
    /// panel's soft darkroom wash.
    pub fn fill_round_vertical(&mut self, rect: Rect, radius: f32, top: Rgba, bottom: Rgba) {
        let stops = [
            D2D1_GRADIENT_STOP {
                position: 0.0,
                color: top.d2d(),
            },
            D2D1_GRADIENT_STOP {
                position: 1.0,
                color: bottom.d2d(),
            },
        ];
        let Ok(collection) = (unsafe {
            self.target.CreateGradientStopCollection(
                &stops,
                D2D1_GAMMA_2_2,
                D2D1_EXTEND_MODE_CLAMP,
            )
        }) else {
            self.fill_round(rect, radius, top.mix(bottom, 0.5));
            return;
        };
        let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
            startPoint: windows::Foundation::Numerics::Vector2 {
                x: rect.left,
                y: rect.top,
            },
            endPoint: windows::Foundation::Numerics::Vector2 {
                x: rect.left,
                y: rect.bottom,
            },
        };
        let Ok(brush) = (unsafe {
            self.target
                .CreateLinearGradientBrush(&props, None, &collection)
        }) else {
            self.fill_round(rect, radius, top.mix(bottom, 0.5));
            return;
        };
        let rr = D2D1_ROUNDED_RECT {
            rect: rect.to_d2d(),
            radiusX: radius,
            radiusY: radius,
        };
        unsafe { self.target.FillRoundedRectangle(&rr as *const _, &brush) };
    }

    pub fn stroke_round(&mut self, rect: Rect, radius: f32, width: f32, color: Rgba) {
        let b = self.brush(color);
        let rr = D2D1_ROUNDED_RECT {
            rect: rect.to_d2d(),
            radiusX: radius,
            radiusY: radius,
        };
        unsafe {
            self.target.DrawRoundedRectangle(
                &rr as *const _,
                &b,
                width,
                None as Option<&ID2D1StrokeStyle>,
            )
        };
    }

    /// A round-capped line, used for the slanted bars in the slider controls.
    pub fn stroke_line_round(
        &mut self,
        from: (f32, f32),
        to: (f32, f32),
        width: f32,
        color: Rgba,
    ) {
        let Some(style) = self.round_stroke.clone() else {
            return;
        };
        let b = self.brush(color);
        unsafe {
            let _ = self.target.DrawLine(
                windows::Foundation::Numerics::Vector2 {
                    x: from.0,
                    y: from.1,
                },
                windows::Foundation::Numerics::Vector2 {
                    x: to.0,
                    y: to.1,
                },
                &b,
                width,
                Some(&style),
            );
        }
    }

    fn format(&mut self, font: &Font) -> IDWriteTextFormat {
        if let Some((_, f)) = self.formats.iter().find(|(k, _)| k == font) {
            return f.clone();
        }
        let format: IDWriteTextFormat = unsafe {
            self.dwrite
                .CreateTextFormat(
                    &HSTRING::from(font.family),
                    None,
                    font.weight(),
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    font.size,
                    &HSTRING::from("en-us"),
                )
                .expect("text format")
        };
        unsafe {
            let _ = format.SetWordWrapping(if font.wrap {
                DWRITE_WORD_WRAPPING_WRAP
            } else {
                DWRITE_WORD_WRAPPING_NO_WRAP
            });
            let _ = format.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_NEAR);
        }
        self.formats.push((font.clone(), format.clone()));
        format
    }

    pub fn text(&mut self, text: &str, font: Font, rect: Rect, color: Rgba) {
        let brush = self.brush(color);
        // DirectWrite only picks up the bundled typeface through a layout, so
        // every string goes through IDWriteTextLayout. Building one is not
        // cheap, so identical draws reuse the layout from the previous frame.
        let width = rect.width().max(1.0);
        let height = rect.height().max(font.size * 1.8);
        let key: TextKey = (
            text.to_string(),
            font.family,
            font.size.to_bits(),
            font.bold,
            font.wrap,
            width.to_bits(),
            height.to_bits(),
        );
        if self.layouts.len() > 600 {
            self.layouts.clear();
        }
        let layout = match self.layouts.get(&key) {
            Some(existing) => existing.clone(),
            None => {
                let format = self.format(&font);
                let utf16: Vec<u16> = text.encode_utf16().collect();
                let Ok(layout) =
                    (unsafe { self.dwrite.CreateTextLayout(&utf16, &format, width, height) })
                else {
                    return;
                };
                if let Some(collection) = &self.collection {
                    unsafe {
                        let _ = layout.SetFontCollection(
                            collection,
                            DWRITE_TEXT_RANGE {
                                startPosition: 0,
                                length: u32::MAX,
                            },
                        );
                    }
                }
                self.layouts.insert(key, layout.clone());
                layout
            }
        };
        unsafe {
            self.target.DrawTextLayout(
                windows::Foundation::Numerics::Vector2 {
                    x: rect.left,
                    y: rect.top,
                },
                &layout,
                &brush,
                D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
            );
        }
    }

    /// Draw a Lucide icon centred in `rect` at `size` points.
    /// Queue a Lucide icon. DirectWrite cannot see fonts registered with
    /// AddFontMemResourceEx, so icons are drawn with GDI into the same surface
    /// after Direct2D has finished the frame.
    pub fn icon(&mut self, name: &str, rect: Rect, size: f32, color: Rgba) {
        if crate::icons::glyph(name).is_some() {
            let dx = self.translate;
            let shifted = Rect {
                left: rect.left + dx,
                right: rect.right + dx,
                ..rect
            };
            let clip = self.clip.map(|c| Rect {
                left: c.left + dx,
                right: c.right + dx,
                ..c
            });
            self.icons
                .push((name.to_string(), shifted, size, color, clip));
        }
    }

    /// Icons are drawn with GDI after the Direct2D frame, so an opaque popup
    /// cannot hide them with a direct fill. Drop queued icons covered by it.
    pub fn drop_icons_in(&mut self, rect: Rect) {
        self.icons
            .retain(|(_, r, _, _, _)| !r.intersects(&rect));
    }

    fn draw_icons(&mut self) {
        if self.icons.is_empty() {
            return;
        }
        let scale = self.dpi / 96.0;
        let queued = std::mem::take(&mut self.icons);
        unsafe {
            SetBkMode(self.mem_dc, TRANSPARENT);
            for (name, rect, size, color, clip) in queued {
                let Some(ch) = crate::icons::glyph(&name) else {
                    continue;
                };
                let pixel_size = (size * scale).round() as i32;
                let font = self.icon_font(pixel_size);
                let old = SelectObject(self.mem_dc, font.into());
                SetTextColor(
                    self.mem_dc,
                    COLORREF(
                        (color.r * 255.0) as u32
                            | ((color.g * 255.0) as u32) << 8
                            | ((color.b * 255.0) as u32) << 16,
                    ),
                );
                let mut wide: Vec<u16> = ch.encode_utf16(&mut [0u16; 2]).to_vec();
                let icon_rect = RECT {
                    left: (rect.left * scale).round() as i32,
                    top: (rect.top * scale).round() as i32,
                    right: (rect.right * scale).round() as i32,
                    bottom: (rect.bottom * scale).round() as i32,
                };
                let before = self.copy_rect(icon_rect);
                let saved_dc = clip.map(|c| {
                    let saved = SaveDC(self.mem_dc);
                    let _ = IntersectClipRect(
                        self.mem_dc,
                        (c.left * scale).floor() as i32,
                        (c.top * scale).floor() as i32,
                        (c.right * scale).ceil() as i32,
                        (c.bottom * scale).ceil() as i32,
                    );
                    saved
                });
                let mut target = icon_rect;
                let _ = DrawTextW(
                    self.mem_dc,
                    &mut wide,
                    &mut target,
                    DT_SINGLELINE | DT_CENTER | DT_VCENTER,
                );
                if let Some(saved) = saved_dc {
                    let _ = RestoreDC(self.mem_dc, saved);
                }
                let _ = SelectObject(self.mem_dc, old);

                // GDI does not write alpha, so any pixel the glyph touched is
                // made opaque again; untouched pixels keep their real alpha,
                // which matters on the translucent toast.
                self.repair_alpha(icon_rect, &before);
            }
        }
    }

    fn icon_font(&mut self, pixel_size: i32) -> HFONT {
        if let Some((_, font)) = self.icon_fonts.iter().find(|(px, _)| *px == pixel_size) {
            return *font;
        }
        let mut lf = LOGFONTW::default();
        lf.lfHeight = -pixel_size;
        lf.lfWeight = 400;
        lf.lfQuality = ANTIALIASED_QUALITY;
        lf.lfCharSet = DEFAULT_CHARSET;
        let name: Vec<u16> = crate::icons::FAMILY.encode_utf16().take(31).collect();
        lf.lfFaceName[..name.len()].copy_from_slice(&name);
        let font = unsafe { CreateFontIndirectW(&lf) };
        self.icon_fonts.push((pixel_size, font));
        font
    }

    fn copy_rect(&self, rect: RECT) -> Vec<u8> {
        let (w, h) = (self.size.0 as i32, self.size.1 as i32);
        let x0 = rect.left.max(0).min(w);
        let x1 = rect.right.max(0).min(w);
        let y0 = rect.top.max(0).min(h);
        let y1 = rect.bottom.max(0).min(h);
        if x1 <= x0 || y1 <= y0 {
            return Vec::new();
        }
        let mut out = Vec::with_capacity(((x1 - x0) * (y1 - y0) * 4) as usize);
        for y in y0..y1 {
            for x in x0..x1 {
                let offset = (y as isize * w as isize + x as isize) * 4;
                unsafe {
                    let p = self.bits.offset(offset);
                    out.extend_from_slice(std::slice::from_raw_parts(p, 4));
                }
            }
        }
        out
    }

    fn repair_alpha(&self, rect: RECT, before: &[u8]) {
        let (w, h) = (self.size.0 as i32, self.size.1 as i32);
        let x0 = rect.left.max(0).min(w);
        let x1 = rect.right.max(0).min(w);
        let y0 = rect.top.max(0).min(h);
        let y1 = rect.bottom.max(0).min(h);
        if x1 <= x0 || y1 <= y0 || before.is_empty() {
            return;
        }
        let mut i = 0usize;
        for y in y0..y1 {
            for x in x0..x1 {
                let offset = (y as isize * w as isize + x as isize) * 4;
                unsafe {
                    let p = self.bits.offset(offset);
                    let changed = *p != before[i]
                        || *p.add(1) != before[i + 1]
                        || *p.add(2) != before[i + 2];
                    if changed {
                        *p.add(3) = 255;
                    }
                }
                i += 4;
            }
        }
    }

    #[allow(dead_code)]
    fn set_alpha_255(&self, rect: RECT) {
        let (w, h) = (self.size.0 as i32, self.size.1 as i32);
        let x0 = rect.left.max(0).min(w);
        let x1 = rect.right.max(0).min(w);
        let y0 = rect.top.max(0).min(h);
        let y1 = rect.bottom.max(0).min(h);
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        for y in y0..y1 {
            for x in x0..x1 {
                let offset = (y as isize * w as isize + x as isize) * 4 + 3;
                unsafe {
                    *self.bits.offset(offset) = 255;
                }
            }
        }
    }

    /// Measure text without drawing, using the same format and measurement
    /// caches. Centred text measures and then draws, so without this every
    /// centred string built two layouts per frame.
    pub fn measure(&mut self, text: &str, font: &Font, max_width: f32) -> (f32, f32) {
        let key: TextKey = (
            text.to_string(),
            font.family,
            font.size.to_bits(),
            font.bold,
            font.wrap,
            max_width.to_bits(),
            0,
        );
        if let Some(&cached) = self.measures.get(&key) {
            return cached;
        }
        if self.measures.len() > 600 {
            self.measures.clear();
        }
        let format = self.format(font);
        let utf16: Vec<u16> = text.encode_utf16().collect();
        let Ok(layout) =
            (unsafe { self.dwrite.CreateTextLayout(&utf16, &format, max_width, f32::MAX) })
        else {
            return (0.0, 0.0);
        };
        if let Some(collection) = &self.collection {
            unsafe {
                let _ = layout.SetFontCollection(
                    collection,
                    DWRITE_TEXT_RANGE {
                        startPosition: 0,
                        length: u32::MAX,
                    },
                );
            }
        }
        let mut metrics = DWRITE_TEXT_METRICS::default();
        unsafe {
            if layout.GetMetrics(&mut metrics).is_err() {
                return (0.0, 0.0);
            }
        }
        let result = (metrics.widthIncludingTrailingWhitespace, metrics.height);
        self.measures.insert(key, result);
        result
    }

    pub fn push_clip(&mut self, rect: Rect) {
        self.clip = Some(rect);
        let r = rect.to_d2d();
        unsafe {
            self.target
                .PushAxisAlignedClip(&r as *const _, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE)
        };
    }

    pub fn pop_clip(&mut self) {
        self.clip = None;
        unsafe { self.target.PopAxisAlignedClip() };
    }

    /// Decode a PNG or the first frame of an MP4, box-filter it down to
    /// thumbnail size and bake rounded corners into the alpha channel, so no
    /// layer is needed to clip it.
    pub fn load_thumb(
        &self,
        path: &str,
        target_w: u32,
        target_h: u32,
        radius: f32,
    ) -> Option<ID2D1Bitmap> {
        let is_mp4 = std::path::Path::new(path)
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("mp4"));
        let (sw, sh, buffer, channels): (u32, u32, Vec<u8>, usize) = if is_mp4 {
            let (w, h, pixels) = video_thumbnail_pixels(path)?;
            (w, h, pixels, 4)
        } else {
            let file = std::fs::File::open(path).ok()?;
            let decoder = png::Decoder::new(std::io::BufReader::new(file));
            let mut reader = decoder.read_info().ok()?;
            let mut buffer = vec![0u8; reader.output_buffer_size()?];
            let info = reader.next_frame(&mut buffer).ok()?;
            let channels = match info.color_type {
                png::ColorType::Rgba => 4usize,
                png::ColorType::Rgb => 3,
                _ => return None,
            };
            buffer.truncate(info.buffer_size());
            (info.width, info.height, buffer, channels)
        };
        if sw == 0 || sh == 0 {
            return None;
        }
        let src = &buffer[..];

        // Cover-fit: the largest centred crop with the target aspect ratio.
        let scale = (target_w as f32 / sw as f32).max(target_h as f32 / sh as f32);
        let crop_w = ((target_w as f32 / scale) as u32).clamp(1, sw);
        let crop_h = ((target_h as f32 / scale) as u32).clamp(1, sh);
        let ox = (sw - crop_w) / 2;
        let oy = (sh - crop_h) / 2;

        let tw = target_w.max(1) as usize;
        let th = target_h.max(1) as usize;
        let mut bgra = vec![0u8; tw * th * 4];

        for ty in 0..th {
            let sy0 = oy + (ty as u32 * crop_h / th as u32);
            let sy1 = (oy + ((ty as u32 + 1) * crop_h / th as u32))
                .max(sy0 + 1)
                .min(sh);
            for tx in 0..tw {
                let sx0 = ox + (tx as u32 * crop_w / tw as u32);
                let sx1 = (ox + ((tx as u32 + 1) * crop_w / tw as u32))
                    .max(sx0 + 1)
                    .min(sw);
                let mut acc = [0u32; 4];
                let mut count = 0u32;
                for y in sy0..sy1 {
                    let row = y as usize * sw as usize * channels;
                    for x in sx0..sx1 {
                        let i = row + x as usize * channels;
                        acc[0] += src[i] as u32;
                        acc[1] += src[i + 1] as u32;
                        acc[2] += src[i + 2] as u32;
                        acc[3] += if channels == 4 {
                            src[i + 3] as u32
                        } else {
                            255
                        };
                        count += 1;
                    }
                }
                let c = count.max(1);
                let (r, g, b, a) = (
                    (acc[0] / c) as u8,
                    (acc[1] / c) as u8,
                    (acc[2] / c) as u8,
                    (acc[3] / c) as u8,
                );
                let alpha = corner_alpha(
                    tx as f32 + 0.5,
                    ty as f32 + 0.5,
                    tw as f32,
                    th as f32,
                    radius,
                );
                let a = (a as f32 * alpha) as u8;
                let i = (ty * tw + tx) * 4;
                // Premultiplied, because that is how the bitmap is created.
                bgra[i] = (b as u32 * a as u32 / 255) as u8;
                bgra[i + 1] = (g as u32 * a as u32 / 255) as u8;
                bgra[i + 2] = (r as u32 * a as u32 / 255) as u8;
                bgra[i + 3] = a;
            }
        }

        let props = D2D1_BITMAP_PROPERTIES {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
        };
        unsafe {
            self.target
                .CreateBitmap(
                    D2D_SIZE_U {
                        width: tw as u32,
                        height: th as u32,
                    },
                    Some(bgra.as_ptr() as *const core::ffi::c_void),
                    tw as u32 * 4,
                    &props as *const _,
                )
                .ok()
        }
    }

    /// Decode an embedded logo, crop it to its visible pixels, scale it to
    /// `target_h` and tint it. Returns the bitmap and its width in pixels.
    pub fn load_logo(
        &self,
        bytes: &[u8],
        target_h: u32,
        color: Rgba,
    ) -> Option<(ID2D1Bitmap, u32)> {
        let decoder = png::Decoder::new(std::io::Cursor::new(bytes));
        let mut reader = decoder.read_info().ok()?;
        let mut buffer = vec![0u8; reader.output_buffer_size()?];
        let info = reader.next_frame(&mut buffer).ok()?;
        let (sw, sh) = (info.width, info.height);
        let channels = match info.color_type {
            png::ColorType::Rgba => 4usize,
            png::ColorType::Rgb => 3,
            _ => return None,
        };
        let src = &buffer[..info.buffer_size()];
        let alpha_at = |x: u32, y: u32| -> u8 {
            if channels == 4 {
                src[(y as usize * sw as usize + x as usize) * channels + 3]
            } else {
                255
            }
        };

        // Trim empty margins so the mark sits flush against the layout.
        let (mut min_x, mut min_y, mut max_x, mut max_y) = (sw, sh, 0u32, 0u32);
        for y in 0..sh {
            for x in 0..sw {
                if alpha_at(x, y) > 8 {
                    min_x = min_x.min(x);
                    min_y = min_y.min(y);
                    max_x = max_x.max(x);
                    max_y = max_y.max(y);
                }
            }
        }
        if max_x <= min_x || max_y <= min_y {
            return None;
        }
        let crop_w = max_x - min_x + 1;
        let crop_h = max_y - min_y + 1;

        let th = target_h.max(1);
        let tw = ((crop_w as f32 * th as f32 / crop_h as f32).round() as u32).max(1);
        let mut bgra = vec![0u8; (tw * th * 4) as usize];

        for ty in 0..th {
            let sy0 = min_y + (ty * crop_h / th);
            let sy1 = (min_y + ((ty + 1) * crop_h / th)).max(sy0 + 1).min(sh);
            for tx in 0..tw {
                let sx0 = min_x + (tx * crop_w / tw);
                let sx1 = (min_x + ((tx + 1) * crop_w / tw)).max(sx0 + 1).min(sw);
                let mut acc = 0u32;
                let mut count = 0u32;
                for y in sy0..sy1 {
                    for x in sx0..sx1 {
                        acc += alpha_at(x, y) as u32;
                        count += 1;
                    }
                }
                let a = if count > 0 { (acc / count) as f32 / 255.0 } else { 0.0 };
                let i = ((ty * tw + tx) * 4) as usize;
                // Premultiplied, so the tint stays clean at the edges.
                bgra[i] = (color.b * color.a * a * 255.0) as u8;
                bgra[i + 1] = (color.g * color.a * a * 255.0) as u8;
                bgra[i + 2] = (color.r * color.a * a * 255.0) as u8;
                bgra[i + 3] = (a * 255.0) as u8;
            }
        }

        let props = D2D1_BITMAP_PROPERTIES {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
        };
        let bitmap = unsafe {
            self.target
                .CreateBitmap(
                    D2D_SIZE_U { width: tw, height: th },
                    Some(bgra.as_ptr() as *const core::ffi::c_void),
                    tw * 4,
                    &props as *const _,
                )
                .ok()?
        };
        Some((bitmap, tw))
    }

    pub fn bitmap(&self, bitmap: &ID2D1Bitmap, dest: Rect) {
        let r = dest.to_d2d();
        let result = unsafe {
            self.target.DrawBitmap(
                bitmap,
                Some(&r as *const _),
                1.0,
                D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                None,
            )
        };
        let _ = result;
    }
}
