//! Small GDI surface: a DIB section we can blit and draw text into.

use windows::Win32::Foundation::{COLORREF, RECT, SIZE};
use windows::Win32::Graphics::Gdi::*;

use crate::capture::Frame;

pub struct Surface {
    pub hdc: HDC,
    bitmap: HBITMAP,
    old: HGDIOBJ,
    pub width: i32,
    pub height: i32,
    pub bgra: *mut u8,
}

impl Surface {
    /// Wrap a captured frame. `darken` multiplies RGB by `factor`.
    pub fn from_frame(frame: &Frame, darken: Option<f32>) -> Option<Self> {
        unsafe {
            let hdc = CreateCompatibleDC(None);
            if hdc.is_invalid() {
                return None;
            }

            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: frame.width as i32,
                    biHeight: -(frame.height as i32),
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
            let bitmap = match CreateDIBSection(
                Some(hdc),
                &info,
                DIB_RGB_COLORS,
                &mut bits,
                None,
                0,
            ) {
                Ok(b) => b,
                Err(_) => {
                    let _ = DeleteDC(hdc);
                    return None;
                }
            };

            let old = SelectObject(hdc, bitmap.into());
            let bgra = bits as *mut u8;
            if bgra.is_null() {
                let _ = DeleteObject(bitmap.into());
                let _ = DeleteDC(hdc);
                return None;
            }

            std::ptr::copy_nonoverlapping(frame.bgra.as_ptr(), bgra, frame.bgra.len());

            if let Some(factor) = darken {
                let count = (frame.width * frame.height) as usize;
                for i in 0..count {
                    let p = bgra.add(i * 4);
                    *p = (*p as f32 * factor) as u8;
                    *p.add(1) = (*p.add(1) as f32 * factor) as u8;
                    *p.add(2) = (*p.add(2) as f32 * factor) as u8;
                }
            }

            Some(Self {
                hdc,
                bitmap,
                old,
                width: frame.width as i32,
                height: frame.height as i32,
                bgra,
            })
        }
    }
}

impl Surface {
    /// A blank surface, used as a back buffer so a frame is never shown
    /// half-painted.
    pub fn blank(width: i32, height: i32) -> Option<Self> {
        if width <= 0 || height <= 0 {
            return None;
        }
        unsafe {
            let hdc = CreateCompatibleDC(None);
            if hdc.is_invalid() {
                return None;
            }
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width,
                    biHeight: -height,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
            let Ok(bitmap) = CreateDIBSection(Some(hdc), &info, DIB_RGB_COLORS, &mut bits, None, 0)
            else {
                let _ = DeleteDC(hdc);
                return None;
            };
            let old = SelectObject(hdc, bitmap.into());
            Some(Self {
                hdc,
                bitmap,
                old,
                width,
                height,
                bgra: bits as *mut u8,
            })
        }
    }
}

impl Surface {
    /// A thick antialiased line: every pixel gets one coverage value taken
    /// from its distance to the whole path, then the colour is blended once.
    /// Stamping dots along the line (the old way) blended the same edge pixels
    /// dozens of times, which pushed soft edges to full opacity and left
    /// stair steps.
    pub fn stroke(&self, points: &[(f32, f32)], width: f32, color: u32) {
        if self.bgra.is_null() || points.is_empty() {
            return;
        }
        let radius = (width * 0.5).max(0.6);
        let grow = radius + 1.0;

        let (mut min_x, mut min_y) = (f32::MAX, f32::MAX);
        let (mut max_x, mut max_y) = (f32::MIN, f32::MIN);
        for (x, y) in points {
            min_x = min_x.min(*x);
            min_y = min_y.min(*y);
            max_x = max_x.max(*x);
            max_y = max_y.max(*y);
        }
        let bx0 = ((min_x - grow).floor() as i32).clamp(0, self.width);
        let by0 = ((min_y - grow).floor() as i32).clamp(0, self.height);
        let bx1 = ((max_x + grow).ceil() as i32).clamp(0, self.width);
        let by1 = ((max_y + grow).ceil() as i32).clamp(0, self.height);
        let bw = (bx1 - bx0) as usize;
        let bh = (by1 - by0) as usize;
        if bw == 0 || bh == 0 {
            return;
        }

        // Coverage of the union of all capsules, kept as the maximum so two
        // overlapping stretches do not add up.
        let mut mask = vec![0u8; bw * bh];
        let stamp = |a: (f32, f32), b: (f32, f32), mask: &mut Vec<u8>| {
            let sx0 = ((a.0.min(b.0) - grow).floor() as i32).clamp(bx0, bx1);
            let sy0 = ((a.1.min(b.1) - grow).floor() as i32).clamp(by0, by1);
            let sx1 = ((a.0.max(b.0) + grow).ceil() as i32).clamp(bx0, bx1);
            let sy1 = ((a.1.max(b.1) + grow).ceil() as i32).clamp(by0, by1);
            let (dx, dy) = (b.0 - a.0, b.1 - a.1);
            let len2 = dx * dx + dy * dy;
            for y in sy0..sy1 {
                let py = y as f32 + 0.5;
                for x in sx0..sx1 {
                    let px = x as f32 + 0.5;
                    let t = if len2 > 0.0 {
                        (((px - a.0) * dx + (py - a.1) * dy) / len2).clamp(0.0, 1.0)
                    } else {
                        0.0
                    };
                    let cx = a.0 + dx * t;
                    let cy = a.1 + dy * t;
                    let d = ((px - cx) * (px - cx) + (py - cy) * (py - cy)).sqrt();
                    let cov = (radius + 0.5 - d).clamp(0.0, 1.0);
                    if cov > 0.0 {
                        let i = (y - by0) as usize * bw + (x - bx0) as usize;
                        let v = (cov * 255.0).round() as u8;
                        if v > mask[i] {
                            mask[i] = v;
                        }
                    }
                }
            }
        };

        if points.len() == 1 {
            stamp(points[0], points[0], &mut mask);
        } else {
            for pair in points.windows(2) {
                stamp(pair[0], pair[1], &mut mask);
            }
        }

        let r = (color & 0xFF) as f32;
        let g = ((color >> 8) & 0xFF) as f32;
        let b = ((color >> 16) & 0xFF) as f32;
        for y in 0..bh {
            for x in 0..bw {
                let m = mask[y * bw + x];
                if m == 0 {
                    continue;
                }
                let cov = m as f32 / 255.0;
                let offset = ((by0 as usize + y) * self.width as usize + (bx0 as usize + x)) * 4;
                unsafe {
                    let p = self.bgra.add(offset);
                    *p = blend(*p, b, cov);
                    *p.add(1) = blend(*p.add(1), g, cov);
                    *p.add(2) = blend(*p.add(2), r, cov);
                }
            }
        }
    }
}
/// Coverage of a pixel centre inside a rounded rectangle, 0..1.
fn coverage(x: f32, y: f32, rect: RECT, radius: f32) -> f32 {
    let left = rect.left as f32;
    let top = rect.top as f32;
    let right = rect.right as f32;
    let bottom = rect.bottom as f32;
    let r = radius.min((right - left) * 0.5).min((bottom - top) * 0.5);
    let cx = x.clamp(left + r, right - r);
    let cy = y.clamp(top + r, bottom - r);
    let dx = x - cx;
    let dy = y - cy;
    let d = (dx * dx + dy * dy).sqrt() - r;
    (0.5 - d).clamp(0.0, 1.0)
}

fn blend(dst: u8, src: f32, amount: f32) -> u8 {
    (dst as f32 * (1.0 - amount) + src * amount).clamp(0.0, 255.0) as u8
}

impl Surface {
    /// Antialiased rounded rectangle, written straight into the surface.
    /// The GDI RoundRect primitive has hard, stair-stepped corners.
    pub fn fill_round_aa(&self, rect: RECT, color: u32, radius: f32) {
        if self.bgra.is_null() {
            return;
        }
        // COLORREF is 0x00BBGGRR: the low byte is red.
        let r = (color & 0xFF) as f32;
        let g = ((color >> 8) & 0xFF) as f32;
        let b = ((color >> 16) & 0xFF) as f32;

        let x0 = rect.left.max(0);
        let y0 = rect.top.max(0);
        let x1 = rect.right.min(self.width);
        let y1 = rect.bottom.min(self.height);

        for y in y0..y1 {
            for x in x0..x1 {
                let cov = coverage(x as f32 + 0.5, y as f32 + 0.5, rect, radius);
                if cov <= 0.002 {
                    continue;
                }
                let offset = (y as isize * self.width as isize + x as isize) * 4;
                unsafe {
                    let p = self.bgra.offset(offset);
                    *p = blend(*p, b, cov);
                    *p.add(1) = blend(*p.add(1), g, cov);
                    *p.add(2) = blend(*p.add(2), r, cov);
                }
            }
        }
    }

}

impl Drop for Surface {
    fn drop(&mut self) {
        unsafe {
            let _ = SelectObject(self.hdc, self.old);
            let _ = DeleteObject(self.bitmap.into());
            let _ = DeleteDC(self.hdc);
        }
    }
}

pub fn blit(dst: HDC, src: &Surface, src_rect: RECT, dst_x: i32, dst_y: i32, w: i32, h: i32) {
    if w <= 0 || h <= 0 {
        return;
    }
    unsafe {
        let _ = BitBlt(
            dst,
            dst_x,
            dst_y,
            w,
            h,
            Some(src.hdc),
            src_rect.left,
            src_rect.top,
            SRCCOPY,
        );
    }
}

pub fn fill(dc: HDC, rect: RECT, color: u32) {
    unsafe {
        let brush = CreateSolidBrush(COLORREF(color));
        if brush.is_invalid() {
            return;
        }
        let _ = FillRect(dc, &rect, brush);
        let _ = DeleteObject(brush.into());
    }
}

pub fn frame_rect(dc: HDC, rect: RECT, color: u32, thickness: i32) {
    unsafe {
        let brush = CreateSolidBrush(COLORREF(color));
        if brush.is_invalid() {
            return;
        }
        for i in 0..thickness.max(1) {
            let mut r = rect;
            r.left += i;
            r.top += i;
            r.right -= i;
            r.bottom -= i;
            let _ = FrameRect(dc, &r, brush);
        }
        let _ = DeleteObject(brush.into());
    }
}

pub struct Text {
    font: HFONT,
}

impl Text {
    pub fn new(size_px: i32, bold: bool) -> Option<Self> {
        Self::with_family(size_px, bold, "Segoe UI Variable Text")
    }

    /// The icon font is registered for the process, so GDI can use it by name.
    pub fn with_family(size_px: i32, bold: bool, family: &str) -> Option<Self> {
        unsafe {
            let mut lf = LOGFONTW::default();
            lf.lfHeight = -size_px;
            lf.lfWeight = if bold { 600 } else { 400 };
            lf.lfCharSet = DEFAULT_CHARSET;
            // Grayscale smoothing: ClearType writes colour fringes that show
            // badly over a screenshot.
            lf.lfQuality = ANTIALIASED_QUALITY;
            lf.lfPitchAndFamily = (DEFAULT_PITCH.0 | VARIABLE_PITCH.0) as u8;
            let name: Vec<u16> = family.encode_utf16().take(31).collect();
            lf.lfFaceName[..name.len()].copy_from_slice(&name);

            let font = CreateFontIndirectW(&lf);
            if font.is_invalid() {
                return None;
            }
            Some(Self { font })
        }
    }

    /// Width and height of `text` in pixels, so callers can lay out a row
    /// instead of guessing from the character count.
    pub fn measure(&self, dc: HDC, text: &str) -> (i32, i32) {
        unsafe {
            let old = SelectObject(dc, self.font.into());
            let wide: Vec<u16> = text.encode_utf16().collect();
            let mut size = SIZE::default();
            let _ = GetTextExtentPoint32W(dc, &wide, &mut size);
            let _ = SelectObject(dc, old);
            (size.cx, size.cy)
        }
    }

    pub fn draw(&self, dc: HDC, text: &str, rect: RECT, color: u32, centered: bool) {
        unsafe {
            let old = SelectObject(dc, self.font.into());
            SetBkMode(dc, TRANSPARENT);
            SetTextColor(dc, COLORREF(color));
            let mut wide: Vec<u16> = text.encode_utf16().collect();
            let mut r = rect;
            // Give descenders room: a rect sized to the font's measured height
            // can clip the bottom of letters like g and y by a pixel.
            r.top -= 2;
            r.bottom += 2;
            // DT_NOPREFIX keeps ampersands literal in labels and text shapes.
            let mut flags = DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX;
            if centered {
                flags |= DT_CENTER;
            }
            let _ = DrawTextW(dc, &mut wide, &mut r, flags);
            let _ = SelectObject(dc, old);
        }
    }
}

impl Drop for Text {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteObject(self.font.into());
        }
    }
}

// -- cursor ----------------------------------------------------------------

thread_local! {
    /// The pen cursor, built once. Windows keeps the handle for the life of
    /// the process, so there is no reason to make another.
    static PEN_CURSOR: std::cell::Cell<Option<windows::Win32::UI::WindowsAndMessaging::HCURSOR>> =
        const { std::cell::Cell::new(None) };
}

/// A pencil cursor that matches the toolbar icon: white glyph, dark rim so it
/// reads on both bright and dark pixels, hotspot on the tip.
pub fn pen_cursor() -> Option<windows::Win32::UI::WindowsAndMessaging::HCURSOR> {
    use windows::Win32::UI::WindowsAndMessaging::HCURSOR;
    PEN_CURSOR.with(|slot| {
        if let Some(cursor) = slot.get() {
            return Some(cursor);
        }
        let cursor: HCURSOR = build_pen_cursor()?;
        slot.set(Some(cursor));
        Some(cursor)
    })
}

fn build_pen_cursor() -> Option<windows::Win32::UI::WindowsAndMessaging::HCURSOR> {
    use windows::Win32::UI::WindowsAndMessaging::{CreateIconIndirect, HCURSOR, HICON, ICONINFO};

    const SIZE: i32 = 32;
    const SS: i32 = 4;
    let count = (SIZE * SIZE) as usize;

    // A pencil drawn from one distance function, so every edge is smooth at a
    // size where a font glyph or a scaled bitmap would turn to mush.
    // 32 px grid: the tip sits on pixel (4, 27), the pencil runs up and right.
    let tip = (4.5_f32, 27.5_f32);
    let axis = (0.707_106_77_f32, -0.707_106_77_f32);
    let across = (0.707_106_77_f32, 0.707_106_77_f32);
    let taper = 7.0_f32; // the sharpened part
    let end = 27.0_f32;
    let half = 3.2_f32;

    let pencil = |x: f32, y: f32| -> f32 {
        let dx = x - tip.0;
        let dy = y - tip.1;
        let u = dx * axis.0 + dy * axis.1;
        let v = (dx * across.0 + dy * across.1).abs();

        // Body: a rounded bar from the taper to the flat end.
        let mid = (taper + end) * 0.5;
        let hx = (end - taper) * 0.5;
        let radius = 1.0_f32;
        let qx = (u - mid).abs() - (hx - radius);
        let qy = v - (half - radius);
        let body = qx.max(qy).min(0.0)
            + (qx.max(0.0) * qx.max(0.0) + qy.max(0.0) * qy.max(0.0)).sqrt()
            - radius;

        // Tip: a wedge from the point to the taper, cut off where it meets
        // the body.
        let slope = half / taper;
        let wedge = ((v - slope * u) / (1.0 + slope * slope).sqrt())
            .max(-u)
            .max(u - taper);

        body.min(wedge)
    };

    let mut pixels = vec![0u8; count * 4];
    for y in 0..SIZE {
        for x in 0..SIZE {
            let mut acc_a = 0.0_f32;
            let mut acc_r = 0.0_f32;
            let mut acc_g = 0.0_f32;
            let mut acc_b = 0.0_f32;
            for sy in 0..SS {
                for sx in 0..SS {
                    let px = x as f32 + (sx as f32 + 0.5) / SS as f32;
                    let py = y as f32 + (sy as f32 + 0.5) / SS as f32;
                    let d = pencil(px, py);
                    let (r, g, b, a) = if d <= 0.0 {
                        // A dark band where the sharpened wood meets the body.
                        let dx = px - tip.0;
                        let dy = py - tip.1;
                        let u = dx * axis.0 + dy * axis.1;
                        if (u - taper).abs() < 0.8 {
                            (28.0, 28.0, 32.0, 1.0)
                        } else {
                            (255.0, 255.0, 255.0, 1.0)
                        }
                    } else if d <= 1.0 {
                        (20.0, 20.0, 24.0, 0.92)
                    } else {
                        (0.0, 0.0, 0.0, 0.0)
                    };
                    acc_a += a;
                    acc_r += r * a;
                    acc_g += g * a;
                    acc_b += b * a;
                }
            }
            let total = (SS * SS) as f32;
            let alpha = acc_a / total;
            let i = ((y * SIZE + x) as usize) * 4;
            if alpha > 0.0 {
                // Straight alpha for icon bitmaps; GDI order is BGRA.
                pixels[i] = (acc_b / acc_a).clamp(0.0, 255.0) as u8;
                pixels[i + 1] = (acc_g / acc_a).clamp(0.0, 255.0) as u8;
                pixels[i + 2] = (acc_r / acc_a).clamp(0.0, 255.0) as u8;
                pixels[i + 3] = (alpha * 255.0).clamp(0.0, 255.0) as u8;
            }
        }
    }

    unsafe {
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: SIZE,
                biHeight: -SIZE,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
        let color = CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
        if bits.is_null() {
            let _ = DeleteObject(color.into());
            return None;
        }
        std::ptr::copy_nonoverlapping(pixels.as_ptr(), bits as *mut u8, pixels.len());

        let mask = CreateBitmap(SIZE, SIZE, 1, 1, None);
        let icon = ICONINFO {
            fIcon: false.into(),
            xHotspot: tip.0 as u32,
            yHotspot: tip.1 as u32,
            hbmMask: mask,
            hbmColor: color,
        };
        let created: HICON = CreateIconIndirect(&icon).ok()?;
        let cursor = HCURSOR(created.0);
        let _ = DeleteObject(color.into());
        let _ = DeleteObject(mask.into());
        Some(cursor)
    }
}