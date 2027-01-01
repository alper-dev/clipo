//! The quick editor: annotation shapes drawn over a chosen area, plus the small
//! toolbar that picks the tool and the colour.
//!
//! Shapes are kept in canvas-local pixels, and the canvas holds the area itself,
//! so the annotated result is just the canvas when the user confirms.

use std::time::Instant;

use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Gdi::HDC;

use super::gdi::{self, Surface};
use crate::capture::{self, Frame};
use crate::monitor::{Monitor, RectI};
use crate::storage::BlurStyle;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tool {
    Pen,
    Arrow,
    Rect,
    Text,
    /// Mosaic: blocks of averaged pixels, hiding whatever is under them.
    Blur,
}

/// Red first, and the default.
pub const DEFAULT_COLOR: u32 = 0x00_4D_4D_FF;

/// The colours offered, as 0x00BBGGRR in GDI order.
pub const PALETTE: [u32; 6] = [
    0x00_4D_4D_FF, // red
    0x00_4D_C2_FF, // amber
    0x00_4D_D9_4D, // green
    0x00_FF_A3_4D, // blue
    0x00_FF_FF_FF, // white
    0x00_00_00_00, // black
];

/// Toolbar item indices: 5 tools, then the colour swatches.
pub const UPLOAD_ITEM: usize = 5 + PALETTE.len();
pub const CONFIRM_ITEM: usize = UPLOAD_ITEM + 1;
pub const CANCEL_ITEM: usize = CONFIRM_ITEM + 1;
pub const ITEM_COUNT: usize = CANCEL_ITEM + 1;

pub struct Shape {
    pub tool: Tool,
    pub color: u32,
    /// Points in virtual-desktop pixels, so moving or resizing the area keeps
    /// the drawing where it was put.
    pub points: Vec<(i32, i32)>,
    /// The typed string for `Tool::Text`, empty for every other tool.
    pub text: String,
    /// How `Tool::Blur` hides its area; ignored by the other tools.
    pub blur: BlurStyle,
    /// Gaussian blur strength remembered when the shape was started.
    pub blur_density: u8,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Handle {
    N,
    S,
    E,
    W,
    NE,
    NW,
    SE,
    SW,
}

impl Handle {
    fn west(self) -> bool {
        matches!(self, Handle::W | Handle::NW | Handle::SW)
    }
    fn east(self) -> bool {
        matches!(self, Handle::E | Handle::NE | Handle::SE)
    }
    fn north(self) -> bool {
        matches!(self, Handle::N | Handle::NE | Handle::NW)
    }
    fn south(self) -> bool {
        matches!(self, Handle::S | Handle::SE | Handle::SW)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Grab {
    Resize(Handle),
    Move,
}

pub struct Editor {
    /// The whole desktop as captured, so undo can start fresh anywhere.
    desktop: Frame,
    /// The whole desktop, painted with every committed shape. The crop never
    /// copies pixels: it just shows a window into this canvas, so moving or
    /// resizing is free and shapes stay pinned to the screen content they
    /// were drawn on (a shape outside the crop is simply out of view, and
    /// comes back when the crop returns to it).
    pub canvas: Surface,
    /// Top-left of the area in virtual-desktop coordinates.
    pub origin: (i32, i32),
    pub size: (i32, i32),
    pub shapes: Vec<Shape>,
    pub tool: Tool,
    pub color: u32,
    /// Blur style for new shapes, taken from Settings.
    pub blur_style: BlurStyle,
    /// Gaussian blur density for new shapes, taken from Settings.
    pub blur_density: u8,
    /// Show the controls hint inside the crop until the first shape is drawn.
    pub hint_visible: bool,
    /// The shape being dragged, not yet baked into the canvas.
    pub current: Option<Shape>,
    pub scale: f32,
    /// The whole virtual desktop: the area can never leave it.
    bounds: RectI,
    pub grab: Option<Grab>,
    grab_rect: RectI,
    grab_start: (i32, i32),
    /// True while Space is held: dragging inside moves the area.
    pub space: bool,
    /// The tick was pressed: accept on release, like a normal button.
    pub confirm_armed: bool,
    /// The upload button was pressed: upload on release, like the tick.
    pub upload_armed: bool,
    /// The cancel button was pressed: close the overlay on release.
    pub cancel_armed: bool,
    /// Hover fade per toolbar item.
    pub hover: [f32; ITEM_COUNT],
    pub hover_target: Option<usize>,
    pub hover_tick: Instant,
}

fn desktop_bounds(monitors: &[Monitor], fallback: RectI) -> RectI {
    let mut bounds = fallback;
    for m in monitors {
        let x = bounds.x.min(m.rect.x);
        let y = bounds.y.min(m.rect.y);
        let right = bounds.right().max(m.rect.right());
        let bottom = bounds.bottom().max(m.rect.bottom());
        bounds = RectI {
            x,
            y,
            w: right - x,
            h: bottom - y,
        };
    }
    bounds
}

impl Editor {
    pub fn new(rect: RectI, monitors: &[Monitor], frames: &[Frame]) -> Option<Self> {
        let bounds = desktop_bounds(monitors, rect);
        // One copy of the whole desktop, plus a canvas that is never resized:
        // moving or resizing the crop then costs a row copy, not a new bitmap.
        let desktop = capture::stitch(&bounds, monitors, frames)?;
        let canvas = Surface::blank(bounds.w, bounds.h)?;
        let scale = monitors
            .iter()
            .find(|m| m.rect.contains(rect.x, rect.y))
            .map(|m| (m.dpi as f32 / 96.0).clamp(1.0, 3.0))
            .unwrap_or(1.0);
        let mut editor = Self {
            desktop,
            canvas,
            origin: (rect.x, rect.y),
            size: (rect.w, rect.h),
            shapes: Vec::new(),
            tool: Tool::Pen,
            color: DEFAULT_COLOR,
            blur_style: crate::state::with(|s| s.settings.blur_style),
            blur_density: crate::state::with(|s| s.settings.gaussian_density).clamp(1, 100),
            hint_visible: !crate::state::with(|s| s.settings.editor_hint_seen),
            current: None,
            scale,
            bounds,
            grab: None,
            grab_rect: rect,
            grab_start: (0, 0),
            space: false,
            confirm_armed: false,
            upload_armed: false,
            cancel_armed: false,
            hover: [0.0; ITEM_COUNT],
            hover_target: None,
            hover_tick: Instant::now(),
        };
        editor.restore();
        Some(editor)
    }

    pub fn rect(&self) -> RectI {
        RectI {
            x: self.origin.0,
            y: self.origin.1,
            w: self.size.0,
            h: self.size.1,
        }
    }

    pub fn stroke_width(&self) -> f32 {
        3.0 * self.scale
    }

    /// How close to the border the pointer counts as a resize handle.
    pub fn band(&self) -> i32 {
        (7.0 * self.scale).round().max(5.0) as i32
    }

    pub fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.origin.0
            && y >= self.origin.1
            && x < self.origin.0 + self.size.0
            && y < self.origin.1 + self.size.1
    }

    /// Inside the area or on its border, where Space-drag can pick it up.
    pub fn inside_or_near(&self, x: i32, y: i32) -> bool {
        let b = self.band();
        x >= self.origin.0 - b
            && y >= self.origin.1 - b
            && x <= self.origin.0 + self.size.0 + b
            && y <= self.origin.1 + self.size.1 + b
    }

    /// Which resize handle the pointer is on, if any.
    pub fn resize_hit(&self, x: i32, y: i32) -> Option<Handle> {
        if !self.inside_or_near(x, y) {
            return None;
        }
        let r = self.rect();
        let b = self.band();
        let near_l = (x - r.x).abs() <= b;
        let near_r = (x - r.right()).abs() <= b;
        let near_t = (y - r.y).abs() <= b;
        let near_b = (y - r.bottom()).abs() <= b;
        match (near_l, near_r, near_t, near_b) {
            (true, _, true, _) => Some(Handle::NW),
            (_, true, true, _) => Some(Handle::NE),
            (true, _, _, true) => Some(Handle::SW),
            (_, true, _, true) => Some(Handle::SE),
            (true, _, _, _) => Some(Handle::W),
            (_, true, _, _) => Some(Handle::E),
            (_, _, true, _) => Some(Handle::N),
            (_, _, _, true) => Some(Handle::S),
            _ => None,
        }
    }

    pub fn start_resize(&mut self, handle: Handle, x: i32, y: i32) {
        self.grab = Some(Grab::Resize(handle));
        self.grab_rect = self.rect();
        self.grab_start = (x, y);
    }

    pub fn start_move(&mut self, x: i32, y: i32) {
        self.grab = Some(Grab::Move);
        self.grab_rect = self.rect();
        self.grab_start = (x, y);
    }

    pub fn end_grab(&mut self) {
        self.grab = None;
    }

    /// Point the hover fade at a toolbar item, or at nothing. Returns true
    /// when the target changed, which is the signal to run the hover timer.
    pub fn set_hover(&mut self, target: Option<usize>) -> bool {
        if self.hover_target == target {
            return false;
        }
        self.hover_target = target;
        self.hover_tick = Instant::now();
        true
    }

    /// Advance the hover fades. True while anything is still moving.
    pub fn step_hover(&mut self, dt: f32) -> bool {
        let speed = (dt * 18.0).clamp(0.0, 1.0);
        let mut moving = false;
        for (i, value) in self.hover.iter_mut().enumerate() {
            let goal = if self.hover_target == Some(i) { 1.0 } else { 0.0 };
            let delta = goal - *value;
            if delta.abs() > 0.004 {
                *value += delta * speed;
                moving = true;
            } else {
                *value = goal;
            }
        }
        moving
    }

    /// Follow the pointer while moving or resizing, then rebuild the canvas.
    pub fn update_grab(&mut self, x: i32, y: i32) -> bool {
        let Some(grab) = self.grab else {
            return false;
        };
        let dx = x - self.grab_start.0;
        let dy = y - self.grab_start.1;
        let mut r = self.grab_rect;

        match grab {
            Grab::Move => {
                r.x = (r.x + dx).clamp(self.bounds.x, (self.bounds.right() - r.w).max(self.bounds.x));
                r.y = (r.y + dy).clamp(self.bounds.y, (self.bounds.bottom() - r.h).max(self.bounds.y));
            }
            Grab::Resize(handle) => {
                let min = (24.0 * self.scale).round() as i32;
                if handle.west() {
                    let nx = (r.x + dx).clamp(self.bounds.x, r.right() - min);
                    r.w = r.right() - nx;
                    r.x = nx;
                }
                if handle.east() {
                    let nr = (r.right() + dx)
                        .min(self.bounds.right())
                        .max(r.x + min);
                    r.w = nr - r.x;
                }
                if handle.north() {
                    let ny = (r.y + dy).clamp(self.bounds.y, r.bottom() - min);
                    r.h = r.bottom() - ny;
                    r.y = ny;
                }
                if handle.south() {
                    let nb = (r.bottom() + dy)
                        .min(self.bounds.bottom())
                        .max(r.y + min);
                    r.h = nb - r.y;
                }
            }
        }

        if r == self.rect() {
            return false;
        }
        // The canvas already holds the whole annotated desktop, so moving or
        // resizing just changes which part of it is shown.
        self.rebuild(r)
    }

    /// Set the area to a new rectangle. The canvas already holds the whole
    /// annotated desktop, so there is nothing to repaint.
    pub fn rebuild(&mut self, rect: RectI) -> bool {
        if rect.w < 1 || rect.h < 1 {
            return false;
        }
        self.origin = (rect.x, rect.y);
        self.size = (rect.w, rect.h);
        true
    }

    /// Virtual-desktop position of the canvas's (0, 0) pixel.
    pub fn canvas_origin(&self) -> (i32, i32) {
        (self.bounds.x, self.bounds.y)
    }

    /// Start a shape at a virtual-desktop point.
    pub fn begin(&mut self, x: i32, y: i32) {
        let point = self.clamp_point(x, y);
        self.current = Some(Shape {
            tool: self.tool,
            color: self.color,
            points: vec![point],
            text: String::new(),
            blur: self.blur_style,
            blur_density: self.blur_density,
        });
    }

    /// Start a text box at a virtual-desktop point. Typed characters go into
    /// `current` until committed with Enter or a click elsewhere.
    pub fn begin_text(&mut self, x: i32, y: i32) {
        let point = self.clamp_point(x, y);
        self.current = Some(Shape {
            tool: Tool::Text,
            color: self.color,
            points: vec![point],
            text: String::new(),
            blur: self.blur_style,
            blur_density: self.blur_density,
        });
    }

    /// True while a text box is being typed into.
    pub fn typing(&self) -> bool {
        self.current
            .as_ref()
            .is_some_and(|shape| shape.tool == Tool::Text)
    }

    pub fn text_char(&mut self, c: char) {
        if let Some(shape) = self.current.as_mut() {
            if shape.tool == Tool::Text {
                shape.text.push(c);
            }
        }
    }

    pub fn text_backspace(&mut self) {
        if let Some(shape) = self.current.as_mut() {
            if shape.tool == Tool::Text {
                shape.text.pop();
            }
        }
    }

    /// Throw away the text box being typed without leaving the editor.
    pub fn discard_text(&mut self) {
        if self.typing() {
            self.current = None;
        }
    }

    /// Extend the shape being dragged.
    pub fn drag(&mut self, x: i32, y: i32) {
        let point = self.clamp_point(x, y);
        if let Some(shape) = self.current.as_mut() {
            match shape.tool {
                // Freehand keeps every point.
                Tool::Pen => shape.points.push(point),
                _ => {
                    if shape.points.len() < 2 {
                        shape.points.push(point);
                    } else {
                        shape.points[1] = point;
                    }
                }
            }
        }
    }

    fn clamp_point(&self, x: i32, y: i32) -> (i32, i32) {
        (
            x.clamp(self.origin.0, self.origin.0 + self.size.0),
            y.clamp(self.origin.1, self.origin.1 + self.size.1),
        )
    }

    /// The same shape in canvas pixels, for drawing. The canvas covers the
    /// whole desktop, so points shift by the desktop's top-left, not the crop's.
    fn local_shape(&self, shape: &Shape) -> Shape {
        Shape {
            tool: shape.tool,
            color: shape.color,
            points: shape
                .points
                .iter()
                .map(|(x, y)| (x - self.bounds.x, y - self.bounds.y))
                .collect(),
            text: shape.text.clone(),
            blur: shape.blur,
            blur_density: shape.blur_density,
        }
    }

    fn redraw(&self) {
        let width = self.stroke_width();
        for shape in &self.shapes {
            draw_shape(&self.canvas, &self.local_shape(shape), width);
        }
    }

    /// Bake the shape being dragged into the canvas.
    pub fn commit(&mut self) {
        let Some(shape) = self.current.take() else {
            return;
        };
        let real = match shape.tool {
            Tool::Pen => shape.points.len() > 1,
            Tool::Text => !shape.text.is_empty(),
            _ => shape.points.len() == 2,
        };
        if !real {
            return;
        }
        draw_shape(&self.canvas, &self.local_shape(&shape), self.stroke_width());
        self.shapes.push(shape);
        if self.hint_visible {
            self.hint_visible = false;
            let changed = crate::state::with(|s| {
                let was = !s.settings.editor_hint_seen;
                s.settings.editor_hint_seen = true;
                was
            });
            if changed {
                let settings = crate::state::with(|s| s.settings.clone());
                crate::storage::save_settings(&settings);
            }
        }
    }

    /// Forget the newest shape: start again from the untouched desktop and
    /// draw the shapes that are left.
    pub fn undo(&mut self) {
        if self.shapes.pop().is_none() {
            return;
        }
        self.restore();
    }

    /// Copy the whole desktop back into the canvas and redraw every shape.
    fn restore(&mut self) {
        if self.canvas.bgra.is_null() {
            return;
        }
        let len = self
            .desktop
            .bgra
            .len()
            .min(self.bounds.w as usize * self.bounds.h as usize * 4);
        unsafe {
            std::ptr::copy_nonoverlapping(
                self.desktop.bgra.as_ptr(),
                self.canvas.bgra,
                len,
            );
        }
        self.redraw();
    }

    /// The annotated area, ready to copy and save.
    pub fn to_frame(&self) -> Frame {
        let (w, h) = (self.size.0.max(0) as usize, self.size.1.max(0) as usize);
        let stride = self.bounds.w as usize * 4;
        let ox = (self.origin.0 - self.bounds.x).clamp(0, self.bounds.w) as usize;
        let oy = (self.origin.1 - self.bounds.y).clamp(0, self.bounds.h) as usize;
        let mut bgra = vec![0u8; w * h * 4];
        if !self.canvas.bgra.is_null() {
            for row in 0..h {
                let sy = oy + row;
                if sy >= self.bounds.h as usize || ox + w > self.bounds.w as usize {
                    continue;
                }
                unsafe {
                    std::ptr::copy_nonoverlapping(
                        self.canvas.bgra.add(sy * stride + ox * 4),
                        bgra.as_mut_ptr().add(row * w * 4),
                        w * 4,
                    );
                }
            }
        }
        // GDI leaves alpha at zero; a screenshot is opaque.
        for px in bgra.chunks_exact_mut(4) {
            px[3] = 255;
        }
        Frame {
            width: w as u32,
            height: h as u32,
            bgra,
        }
    }
}
/// Draw one shape into a surface, in canvas-local coordinates.
pub fn draw_shape(surface: &Surface, shape: &Shape, width: f32) {
    if shape.points.is_empty() {
        return;
    }

    match shape.tool {
        Tool::Text => {
            if shape.text.is_empty() {
                return;
            }
            let (x, y) = shape.points[0];
            with_text_font(width, |font| {
                let px = text_px(width);
                font.draw(
                    surface.hdc,
                    &shape.text,
                    RECT {
                        left: x,
                        top: y,
                        right: surface.width,
                        bottom: y + (px as f32 * 1.6) as i32,
                    },
                    shape.color,
                    false,
                );
            });
        }
        Tool::Blur => {
            if shape.points.len() < 2 {
                return;
            }
            let (x0, y0) = shape.points[0];
            let (x1, y1) = shape.points[1];
            let (l, t, r, b) = (x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1));
            match shape.blur {
                BlurStyle::Pixelate => {
                    let block = ((width * 3.4).round() as i32).max(4);
                    pixelate(surface, l, t, r, b, block);
                }
                BlurStyle::Gaussian => {
                    let radius = gaussian_radius(width, shape.blur_density);
                    blur_region(surface, l, t, r, b, radius);
                }
            }
        }
        _ => {
            if shape.points.len() < 2 {
                return;
            }
            let points: Vec<(f32, f32)> = shape
                .points
                .iter()
                .map(|(x, y)| (*x as f32, *y as f32))
                .collect();

            match shape.tool {
                Tool::Pen => surface.stroke(&points, width, shape.color),
                Tool::Arrow => {
                    let (x0, y0) = points[0];
                    let (x1, y1) = points[1];
                    let (dx, dy) = (x1 - x0, y1 - y0);
                    let length = (dx * dx + dy * dy).sqrt().max(1.0);
                    let (ux, uy) = (dx / length, dy / length);
                    let (px, py) = (-uy, ux);

                    // An open head: two equal barbs meeting at the tip. The
                    // shaft stops a hair short so the point is one clean corner.
                    let head = (width * 5.0).max(16.0).min(length * 0.8);
                    let (sin, cos) = 38.0_f32.to_radians().sin_cos();
                    let shaft_end = (x1 - ux * width * 0.4, y1 - uy * width * 0.4);
                    surface.stroke(&[(x0, y0), shaft_end], width, shape.color);
                    for side in [1.0_f32, -1.0] {
                        let bx = x1 - ux * head * cos + px * head * sin * side;
                        let by = y1 - uy * head * cos + py * head * sin * side;
                        surface.stroke(&[(x1, y1), (bx, by)], width, shape.color);
                    }
                }
                Tool::Rect => {
                    let (x0, y0) = points[0];
                    let (x1, y1) = points[1];
                    let (left, top) = (x0.min(x1), y0.min(y1));
                    let (right, bottom) = (x0.max(x1), y0.max(y1));
                    surface.stroke(
                        &[
                            (left, top),
                            (right, top),
                            (right, bottom),
                            (left, bottom),
                            (left, top),
                        ],
                        width,
                        shape.color,
                    );
                }
                Tool::Text | Tool::Blur => {}
            }
        }
    }
}

/// Text size in pixels for a stroke width (width is 3 x scale).
fn text_px(width: f32) -> i32 {
    ((width / 3.0) * 18.0).round().max(10.0) as i32
}

thread_local! {
    /// One GDI font for text shapes, rebuilt when the size changes.
    static TEXT_FONT: std::cell::RefCell<Option<(i32, gdi::Text)>> =
        const { std::cell::RefCell::new(None) };
}

/// Run `f` with a font sized for the current scale.
pub fn with_text_font<R>(width: f32, f: impl FnOnce(&gdi::Text) -> R) -> Option<R> {
    let px = text_px(width);
    TEXT_FONT.with(|cell| {
        let mut slot = cell.borrow_mut();
        let needs_new = !matches!(slot.as_ref(), Some((size, _)) if *size == px);
        if needs_new {
            *slot = gdi::Text::new(px, false).map(|font| (px, font));
        }
        slot.as_ref().map(|(_, font)| f(font))
    })
}

/// Radius of the Gaussian blur: width * 2.8 at the default density 50.
fn gaussian_radius(width: f32, density: u8) -> i32 {
    let factor = (density.clamp(1, 100) as f32 / 50.0) * 2.8;
    ((width * factor).round() as i32).max(1)
}

/// Smooth blur over an area: three box-blur passes (~Gaussian) done on a copy
/// of the region, sampled with clamped edges so the border does not darken.
fn blur_region(
    surface: &Surface,
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
    radius: i32,
) {
    if surface.bgra.is_null() || radius < 1 {
        return;
    }
    let l = left.max(0);
    let t = top.max(0);
    let r = right.min(surface.width);
    let b = bottom.min(surface.height);
    if r <= l || b <= t {
        return;
    }
    let w = (r - l) as usize;
    let h = (b - t) as usize;
    let stride = surface.width as usize * 4;
    let mut src = vec![0u8; w * h * 4];
    for y in 0..h {
        let off = (t as usize + y) * stride + l as usize * 4;
        unsafe {
            std::ptr::copy_nonoverlapping(
                surface.bgra.add(off),
                src.as_mut_ptr().add(y * w * 4),
                w * 4,
            );
        }
    }
    let mut tmp = vec![0u8; w * h * 4];
    let rad = radius as usize;
    let count = (2 * rad + 1) as i32;
    for _ in 0..3 {
        box_horizontal(&src, &mut tmp, w, h, rad, count);
        box_vertical(&tmp, &mut src, w, h, rad, count);
    }
    for y in 0..h {
        let off = (t as usize + y) * stride + l as usize * 4;
        unsafe {
            std::ptr::copy_nonoverlapping(
                src.as_ptr().add(y * w * 4),
                surface.bgra.add(off),
                w * 4,
            );
        }
    }
}

/// One horizontal box-blur pass with clamped edge sampling.
fn box_horizontal(src: &[u8], dst: &mut [u8], w: usize, h: usize, rad: usize, count: i32) {
    let span = w - 1;
    for y in 0..h {
        let row = &src[y * w * 4..(y + 1) * w * 4];
        let out = &mut dst[y * w * 4..(y + 1) * w * 4];
        let mut sum = [0i32; 4];
        for k in 0..=(2 * rad) {
            let i = (k as isize - rad as isize).clamp(0, span as isize) as usize;
            for c in 0..4 {
                sum[c] += row[i * 4 + c] as i32;
            }
        }
        for x in 0..w {
            for c in 0..4 {
                out[x * 4 + c] = (sum[c] / count) as u8;
            }
            let remove = (x as isize - rad as isize).clamp(0, span as isize) as usize;
            let add = (x as isize + rad as isize + 1).clamp(0, span as isize) as usize;
            for c in 0..4 {
                sum[c] += row[add * 4 + c] as i32 - row[remove * 4 + c] as i32;
            }
        }
    }
}

/// One vertical box-blur pass with clamped edge sampling.
fn box_vertical(src: &[u8], dst: &mut [u8], w: usize, h: usize, rad: usize, count: i32) {
    let span = h - 1;
    for x in 0..w {
        let mut sum = [0i32; 4];
        for k in 0..=(2 * rad) {
            let i = (k as isize - rad as isize).clamp(0, span as isize) as usize;
            let off = (i * w + x) * 4;
            for c in 0..4 {
                sum[c] += src[off + c] as i32;
            }
        }
        for y in 0..h {
            let out = (y * w + x) * 4;
            for c in 0..4 {
                dst[out + c] = (sum[c] / count) as u8;
            }
            let remove = (y as isize - rad as isize).clamp(0, span as isize) as usize;
            let add = (y as isize + rad as isize + 1).clamp(0, span as isize) as usize;
            let ro = (remove * w + x) * 4;
            let ao = (add * w + x) * 4;
            for c in 0..4 {
                sum[c] += src[ao + c] as i32 - src[ro + c] as i32;
            }
        }
    }
}

/// Replace an area with blocks of its average colour, so what is under it
/// cannot be read. Blocks are aligned to the area's own top-left corner.
fn pixelate(surface: &Surface, left: i32, top: i32, right: i32, bottom: i32, block: i32) {
    if surface.bgra.is_null() || block < 1 {
        return;
    }
    let stride = surface.width as usize * 4;
    let l = left.max(0);
    let t = top.max(0);
    let r = right.min(surface.width);
    let b = bottom.min(surface.height);
    if r <= l || b <= t {
        return;
    }
    let mut y = t;
    while y < b {
        let ye = (y + block).min(b);
        let mut x = l;
        while x < r {
            let xe = (x + block).min(r);
            let mut sb = 0u64;
            let mut sg = 0u64;
            let mut sr = 0u64;
            let mut count = 0u64;
            for yy in y..ye {
                for xx in x..xe {
                    let offset = yy as usize * stride + xx as usize * 4;
                    unsafe {
                        let p = surface.bgra.add(offset);
                        sb += *p as u64;
                        sg += *p.add(1) as u64;
                        sr += *p.add(2) as u64;
                    }
                    count += 1;
                }
            }
            if count > 0 {
                let (ab, ag, ar) = ((sb / count) as u8, (sg / count) as u8, (sr / count) as u8);
                for yy in y..ye {
                    for xx in x..xe {
                        let offset = yy as usize * stride + xx as usize * 4;
                        unsafe {
                            let p = surface.bgra.add(offset);
                            *p = ab;
                            *p.add(1) = ag;
                            *p.add(2) = ar;
                        }
                    }
                }
            }
            x = xe;
        }
        y = ye;
    }
}
/// Toolbar order, left to right or top to bottom.
pub const TOOL_ORDER: [Tool; 5] = [Tool::Pen, Tool::Arrow, Tool::Rect, Tool::Text, Tool::Blur];

/// Where the toolbar sits and what is inside it.
pub struct Layout {
    pub bar: RECT,
    pub tools: [(Tool, RECT); 5],
    pub colors: [RECT; 6],
    pub upload: RECT,
    pub confirm: RECT,
    pub cancel: RECT,
    /// No side of the selection has room for the bar. The editor is skipped
    /// in that case, so nothing is drawn over the image.
    pub collapsed: bool,
}

/// True when the toolbar item shows a hover label.
pub fn has_tooltip(index: usize) -> bool {
    index < TOOL_ORDER.len() || matches!(index, UPLOAD_ITEM | CONFIRM_ITEM | CANCEL_ITEM)
}

pub fn layout(selection: RectI, scale: f32, monitor: RectI) -> Layout {
    let px = |v: f32| (v * scale).round() as i32;
    let button = px(28.0);
    let gap = px(4.0);
    let pad = px(7.0);
    let dot = px(16.0);
    let dot_gap = px(7.0);
    let section = px(10.0);
    let spacing = px(10.0);
    let colors = PALETTE.len() as i32;

    // Horizontal bar: tools, colours, upload, confirm, cancel in one row.
    let h_width =
        pad * 2 + button * 8 + gap * 6 + section * 2 + dot * colors + dot_gap * (colors - 1);
    let h_height = pad * 2 + button;
    // Vertical bar: one column, used beside the selection.
    let v_width = pad * 2 + button;
    let v_height =
        pad * 2 + button * 8 + gap * 6 + section * 2 + dot * colors + dot_gap * (colors - 1);

    let centered_left = |width: i32| {
        let low = monitor.x + px(4.0);
        let high = (monitor.right() - width - px(4.0)).max(low);
        (selection.x + (selection.w - width) / 2).clamp(low, high)
    };
    let centered_top = |height: i32| {
        let low = monitor.y + px(4.0);
        let high = (monitor.y + monitor.h - height - px(4.0)).max(low);
        (selection.y + (selection.h - height) / 2).clamp(low, high)
    };

    // Prefer the space outside the selection: above it, then below it (row),
    // then either side (column). Nothing is placed over the image: when no side
    // fits, `collapsed` is set and the caller skips the editor.
    let above = selection.y - h_height - spacing;
    let below = selection.y + selection.h + spacing;
    let left_side = selection.x - v_width - spacing;
    let right_side = selection.x + selection.w + spacing;

    let collapsed;
    let vertical;
    let (left, top, width, height);
    if above >= monitor.y + px(4.0) {
        width = h_width;
        height = h_height;
        vertical = false;
        collapsed = false;
        left = centered_left(width);
        top = above;
    } else if below + h_height <= monitor.y + monitor.h - px(4.0) {
        width = h_width;
        height = h_height;
        vertical = false;
        collapsed = false;
        left = centered_left(width);
        top = below;
    } else if left_side >= monitor.x + px(4.0) {
        width = v_width;
        height = v_height;
        vertical = true;
        collapsed = false;
        left = left_side;
        top = centered_top(height);
    } else if right_side + v_width <= monitor.x + monitor.w - px(4.0) {
        width = v_width;
        height = v_height;
        vertical = true;
        collapsed = false;
        left = right_side;
        top = centered_top(height);
    } else {
        width = h_width;
        height = h_height;
        vertical = false;
        collapsed = true;
        left = centered_left(width);
        top = selection.y + px(8.0);
    }

    let bar = RECT {
        left,
        top,
        right: left + width,
        bottom: top + height,
    };

    let mut tools = [(Tool::Pen, RECT::default()); 5];
    let mut colors = [RECT::default(); PALETTE.len()];
    let upload;
    let confirm;
    let cancel;

    if vertical {
        let mut y = top + pad;
        for (slot, tool) in tools.iter_mut().zip(TOOL_ORDER) {
            *slot = (
                tool,
                RECT {
                    left: left + pad,
                    top: y,
                    right: left + pad + button,
                    bottom: y + button,
                },
            );
            y += button + gap;
        }

        y += section - gap;
        let dot_left = left + pad + (button - dot) / 2;
        for rect in colors.iter_mut() {
            *rect = RECT {
                left: dot_left,
                top: y,
                right: dot_left + dot,
                bottom: y + dot,
            };
            y += dot + dot_gap;
        }

        y += section - dot_gap;
        upload = RECT {
            left: left + pad,
            top: y,
            right: left + pad + button,
            bottom: y + button,
        };
        y += button + gap;
        confirm = RECT {
            left: left + pad,
            top: y,
            right: left + pad + button,
            bottom: y + button,
        };
        y += button + gap;
        cancel = RECT {
            left: left + pad,
            top: y,
            right: left + pad + button,
            bottom: y + button,
        };
    } else {
        let row = top + pad;
        let mut x = left + pad;
        for (slot, tool) in tools.iter_mut().zip(TOOL_ORDER) {
            *slot = (
                tool,
                RECT {
                    left: x,
                    top: row,
                    right: x + button,
                    bottom: row + button,
                },
            );
            x += button + gap;
        }

        x += section - gap;
        let dot_top = row + (button - dot) / 2;
        for rect in colors.iter_mut() {
            *rect = RECT {
                left: x,
                top: dot_top,
                right: x + dot,
                bottom: dot_top + dot,
            };
            x += dot + dot_gap;
        }

        x += section - dot_gap;
        upload = RECT {
            left: x,
            top: row,
            right: x + button,
            bottom: row + button,
        };
        x += button + gap;
        confirm = RECT {
            left: x,
            top: row,
            right: x + button,
            bottom: row + button,
        };
        x += button + gap;
        cancel = RECT {
            left: x,
            top: row,
            right: x + button,
            bottom: row + button,
        };
    }

    Layout {
        bar,
        tools,
        colors,
        upload,
        confirm,
        cancel,
        collapsed,
    }
}

pub enum ToolbarHit {
    Tool(Tool),
    Color(u32),
    Upload,
    Confirm,
    Cancel,
}

pub fn hit_test(layout: &Layout, x: i32, y: i32) -> Option<ToolbarHit> {
    let inside = |r: &RECT| x >= r.left && x < r.right && y >= r.top && y < r.bottom;
    for (tool, rect) in &layout.tools {
        if inside(rect) {
            return Some(ToolbarHit::Tool(*tool));
        }
    }
    for (rect, swatch) in layout.colors.iter().zip(PALETTE) {
        if inside(rect) {
            return Some(ToolbarHit::Color(swatch));
        }
    }
    if inside(&layout.upload) {
        return Some(ToolbarHit::Upload);
    }
    if inside(&layout.confirm) {
        return Some(ToolbarHit::Confirm);
    }
    if inside(&layout.cancel) {
        return Some(ToolbarHit::Cancel);
    }
    None
}

/// True while the pointer is on the toolbar.
pub fn pointer_over(layout: &Layout, x: i32, y: i32) -> bool {
    let inside = |r: &RECT| x >= r.left && x < r.right && y >= r.top && y < r.bottom;
    inside(&layout.bar)
}

/// Toolbar item under the pointer: 5 tools, then colours, upload, confirm, cancel.
pub fn item_at(layout: &Layout, x: i32, y: i32) -> Option<usize> {
    let inside = |r: &RECT| x >= r.left && x < r.right && y >= r.top && y < r.bottom;
    for (i, (_, rect)) in layout.tools.iter().enumerate() {
        if inside(rect) {
            return Some(i);
        }
    }
    for (i, rect) in layout.colors.iter().enumerate() {
        if inside(rect) {
            return Some(5 + i);
        }
    }
    if inside(&layout.upload) {
        return Some(UPLOAD_ITEM);
    }
    if inside(&layout.confirm) {
        return Some(CONFIRM_ITEM);
    }
    if inside(&layout.cancel) {
        return Some(CANCEL_ITEM);
    }
    None
}

/// Blend two 0x00BBGGRR colours.
fn mix(a: u32, b: u32, t: f32) -> u32 {
    let t = t.clamp(0.0, 1.0);
    let channel = |shift: u32| -> u32 {
        let av = ((a >> shift) & 0xFF) as f32;
        let bv = ((b >> shift) & 0xFF) as f32;
        (av + (bv - av) * t).round().clamp(0.0, 255.0) as u32
    };
    channel(0) | (channel(8) << 8) | (channel(16) << 16)
}

/// Paint the toolbar into an overlay's back buffer.
pub fn draw_toolbar(
    surface: &Surface,
    dc: HDC,
    layout: &Layout,
    tool: Tool,
    color: u32,
    hover: &[f32; ITEM_COUNT],
    icon: &gdi::Text,
    arrow_icon: &gdi::Text,
) {
    let p = crate::panel::palette().bar();
    let bar = p.bg.to_gdi();
    let edge = p.border.to_gdi();
    let active_bg = p.active.mix(p.accent, 0.16).to_gdi();
    let hover_bg = p.hover.to_gdi();
    let hover_active = p.active.mix(p.accent, 0.26).to_gdi();
    let icon_ink = p.text.to_gdi();
    let icon_dim = p.muted.to_gdi();
    let active_icon = p.accent.to_gdi();
    let active_icon_hover = p.accent_hover.to_gdi();
    let swatch_halo = p.hover.to_gdi();
    let selected_ring = p.text.to_gdi();
    let confirm_icon = p.accent.to_gdi();
    let confirm_icon_hover = p.accent_hover.to_gdi();

    let name = |tool: Tool| match tool {
        Tool::Pen => "pencil",
        Tool::Arrow => "arrow-up-right",
        Tool::Rect => "square",
        Tool::Text => "type",
        Tool::Blur => "opacity",
    };

    // A full pill: radius is half the shorter side, whichever way the bar runs.
    let bar_w = layout.bar.right - layout.bar.left;
    let bar_h = layout.bar.bottom - layout.bar.top;
    let radius = bar_w.min(bar_h) as f32 / 2.0;
    let rim = RECT {
        left: layout.bar.left - 1,
        top: layout.bar.top - 1,
        right: layout.bar.right + 1,
        bottom: layout.bar.bottom + 1,
    };
    surface.fill_round_aa(rim, edge, radius + 1.0);
    surface.fill_round_aa(layout.bar, bar, radius);

    for (i, (slot, rect)) in layout.tools.iter().enumerate() {
        let active = *slot == tool;
        let h = hover[i];
        let r = (rect.right - rect.left) as f32 / 2.0;
        if active || h > 0.01 {
            let base = if active { active_bg } else { bar };
            let lit = mix(base, if active { hover_active } else { hover_bg }, h);
            surface.fill_round_aa(*rect, lit, r);
        }
        if let Some(glyph) = crate::icons::glyph(name(*slot)) {
            let text = glyph.to_string();
            let font = if *slot == Tool::Arrow {
                arrow_icon
            } else {
                icon
            };
            let (w, hgt) = font.measure(dc, &text);
            let x = rect.left + ((rect.right - rect.left) - w) / 2;
            let y = rect.top + ((rect.bottom - rect.top) - hgt) / 2;
            let ink = if active {
                mix(active_icon, active_icon_hover, h)
            } else {
                mix(icon_dim, icon_ink, h)
            };
            font.draw(
                dc,
                &text,
                RECT {
                    left: x,
                    top: y,
                    right: x + w,
                    bottom: y + hgt,
                },
                ink,
                false,
            );
        }
    }

    for (i, (rect, swatch)) in layout.colors.iter().zip(PALETTE).enumerate() {
        let h = hover[5 + i];
        let cycle = (rect.right - rect.left) as f32;
        if h > 0.01 {
            // A soft halo that fades in around the swatch.
            let grow = (1.0 + 3.0 * h).round() as i32;
            let halo = RECT {
                left: rect.left - grow,
                top: rect.top - grow,
                right: rect.right + grow,
                bottom: rect.bottom + grow,
            };
            surface.fill_round_aa(halo, mix(bar, swatch_halo, h), (cycle + grow as f32 * 2.0) / 2.0);
        }
        if swatch == color {
            let ring = RECT {
                left: rect.left - 3,
                top: rect.top - 3,
                right: rect.right + 3,
                bottom: rect.bottom + 3,
            };
            surface.fill_round_aa(ring, selected_ring, (ring.right - ring.left) as f32 / 2.0);
        }
        if swatch == 0x00_00_00_00 {
            // A subtle outline keeps the black swatch visible on the dark bar.
            let outline = RECT {
                left: rect.left - 1,
                top: rect.top - 1,
                right: rect.right + 1,
                bottom: rect.bottom + 1,
            };
            surface.fill_round_aa(outline, p.faint.to_gdi(), (cycle + 2.0) / 2.0);
        }
        surface.fill_round_aa(*rect, swatch, cycle / 2.0);
    }

    let upload_hover = hover[UPLOAD_ITEM];
    if upload_hover > 0.01 {
        let r = (layout.upload.right - layout.upload.left) as f32 / 2.0;
        surface.fill_round_aa(layout.upload, mix(bar, hover_bg, upload_hover), r);
    }
    if let Some(glyph) = crate::icons::glyph("upload") {
        let text = glyph.to_string();
        let (w, h) = icon.measure(dc, &text);
        let x = layout.upload.left + ((layout.upload.right - layout.upload.left) - w) / 2;
        let y = layout.upload.top + ((layout.upload.bottom - layout.upload.top) - h) / 2;
        let ink = mix(confirm_icon, confirm_icon_hover, upload_hover);
        icon.draw(
            dc,
            &text,
            RECT {
                left: x,
                top: y,
                right: x + w,
                bottom: y + h,
            },
            ink,
            false,
        );
    }

    let confirm_hover = hover[CONFIRM_ITEM];
    if confirm_hover > 0.01 {
        let r = (layout.confirm.right - layout.confirm.left) as f32 / 2.0;
        surface.fill_round_aa(
            layout.confirm,
            mix(bar, hover_bg, confirm_hover),
            r,
        );
    }
    if let Some(glyph) = crate::icons::glyph("check") {
        let text = glyph.to_string();
        let (w, h) = icon.measure(dc, &text);
        let x = layout.confirm.left + ((layout.confirm.right - layout.confirm.left) - w) / 2;
        let y = layout.confirm.top + ((layout.confirm.bottom - layout.confirm.top) - h) / 2;
        let ink = mix(confirm_icon, confirm_icon_hover, confirm_hover);
        icon.draw(
            dc,
            &text,
            RECT {
                left: x,
                top: y,
                right: x + w,
                bottom: y + h,
            },
            ink,
            false,
        );
    }

    let cancel_hover = hover[CANCEL_ITEM];
    if cancel_hover > 0.01 {
        let r = (layout.cancel.right - layout.cancel.left) as f32 / 2.0;
        surface.fill_round_aa(layout.cancel, mix(bar, hover_bg, cancel_hover), r);
    }
    if let Some(glyph) = crate::icons::glyph("x") {
        let text = glyph.to_string();
        let (w, h) = icon.measure(dc, &text);
        let x = layout.cancel.left + ((layout.cancel.right - layout.cancel.left) - w) / 2;
        let y = layout.cancel.top + ((layout.cancel.bottom - layout.cancel.top) - h) / 2;
        let ink = mix(icon_dim, icon_ink, cancel_hover);
        icon.draw(
            dc,
            &text,
            RECT {
                left: x,
                top: y,
                right: x + w,
                bottom: y + h,
            },
            ink,
            false,
        );
    }
}
/// The monitor a point is on; falls back to the first one so a layout never
/// runs on an empty rectangle.
pub fn monitor_for(monitors: &[Monitor], x: i32, y: i32) -> RectI {
    monitors
        .iter()
        .find(|m| m.rect.contains(x, y))
        .or_else(|| monitors.first())
        .map(|m| m.rect)
        .unwrap_or(RectI {
            x: 0,
            y: 0,
            w: 0,
            h: 0,
        })
}

/// Effective scale of the monitor a point is on.
pub fn scale_at(monitors: &[Monitor], x: i32, y: i32) -> f32 {
    monitors
        .iter()
        .find(|m| m.rect.contains(x, y))
        .map(|m| (m.dpi as f32 / 96.0).clamp(1.0, 3.0))
        .unwrap_or(1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gaussian_density_scales_radius() {
        assert_eq!(gaussian_radius(3.0, 50), 8);
        assert!(gaussian_radius(3.0, 100) > gaussian_radius(3.0, 50));
        assert!(gaussian_radius(3.0, 10) < gaussian_radius(3.0, 50));
        assert_eq!(gaussian_radius(0.1, 1), 1);
    }

    #[test]
    fn box_blur_spreads_a_bright_pixel_and_keeps_edges() {
        let mut src = vec![0u8; 5 * 4];
        for c in 0..4 {
            src[2 * 4 + c] = 255;
        }
        let mut dst = vec![0u8; src.len()];
        box_horizontal(&src, &mut dst, 5, 1, 1, 3);
        let reds: Vec<u8> = dst.chunks_exact(4).map(|p| p[2]).collect();
        assert_eq!(reds, vec![0, 85, 85, 85, 0]);
    }

    #[test]
    fn toolbar_items_map_to_hit_regions() {
        let monitor = RectI::new(0, 0, 1920, 1080);
        let selection = RectI::new(400, 300, 600, 400);
        let l = layout(selection, 1.0, monitor);
        let center = |r: RECT| ((r.left + r.right) / 2, (r.top + r.bottom) / 2);

        let (x, y) = center(l.upload);
        assert_eq!(item_at(&l, x, y), Some(UPLOAD_ITEM));
        assert!(matches!(hit_test(&l, x, y), Some(ToolbarHit::Upload)));

        let (x, y) = center(l.confirm);
        assert_eq!(item_at(&l, x, y), Some(CONFIRM_ITEM));
        assert!(matches!(hit_test(&l, x, y), Some(ToolbarHit::Confirm)));

        let (x, y) = center(l.cancel);
        assert_eq!(item_at(&l, x, y), Some(CANCEL_ITEM));
        assert!(matches!(hit_test(&l, x, y), Some(ToolbarHit::Cancel)));

        let (x, y) = center(l.colors[PALETTE.len() - 1]);
        assert_eq!(item_at(&l, x, y), Some(5 + PALETTE.len() - 1));
        assert!(matches!(
            hit_test(&l, x, y),
            Some(ToolbarHit::Color(c)) if c == PALETTE[PALETTE.len() - 1]
        ));
        assert_eq!(PALETTE[PALETTE.len() - 1], 0x00_00_00_00);
    }

    #[test]
    fn vertical_blur_matches_the_horizontal_one() {
        let mut src = vec![0u8; 5 * 4];
        for c in 0..4 {
            src[2 * 4 + c] = 255;
        }
        let mut dst = vec![0u8; src.len()];
        box_vertical(&src, &mut dst, 1, 5, 1, 3);
        let reds: Vec<u8> = dst.chunks_exact(4).map(|p| p[2]).collect();
        assert_eq!(reds, vec![0, 85, 85, 85, 0]);
    }
}
