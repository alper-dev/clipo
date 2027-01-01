//! The frozen-screen area selector.
//!
//! One borderless window per monitor, each showing its own captured frame,
//! darkened. Dragging cuts a bright hole in the dim layer. Everything is drawn
//! with GDI from pre-captured bitmaps, so the whole thing appears instantly and
//! the desktop never repaints underneath.

mod editor;
mod gdi;

use std::cell::RefCell;

use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::{
    DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{BeginPaint, EndPaint, HDC, InvalidateRect, PAINTSTRUCT};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, PCWSTR, w};

use crate::capture::{self, Frame};
use crate::monitor::{self, Monitor, RectI};
use crate::{i18n, panel, state};

const CLASS: PCWSTR = w!("clipo.overlay");

/// What the area selector hands back to the capture flow.
pub enum AreaOutput {
    /// Normal capture: copy and/or save the screenshot.
    Deliver(Frame),
    /// The quick editor's upload button was pressed.
    Upload(Frame),
}

/// Timer that advances the quick editor's toolbar hover fades.
const TIMER_HOVER: usize = 1;

/// Neutral light-grey outline for the captured area (between white and grey).
const AREA_BORDER: u32 = 0x00CCCCCC;

fn bar_colors() -> crate::theme::BarPalette {
    panel::palette().bar()
}

struct OverlayWin {
    hwnd: HWND,
    origin: (i32, i32),
    size: (i32, i32),
    dim: gdi::Surface,
    bright: gdi::Surface,
    /// Offscreen frame: everything is drawn here, then blitted in one go.
    back: gdi::Surface,
}

struct Session {
    windows: Vec<OverlayWin>,
    monitors: Vec<Monitor>,
    frames: Vec<Frame>,
    /// Pointer state in virtual-desktop coordinates.
    anchor: Option<(i32, i32)>,
    cursor: (i32, i32),
    dragging: bool,
    done: bool,
    result: Option<RectI>,
    upload: bool,
    /// Top-level window rectangles, sampled before the overlays appeared.
    window_rects: Vec<RectI>,
    hint_monitor: usize,
    /// Monitor scale for the hint bar.
    hint_scale: f32,
    hint_font: gdi::Text,
    hint_key: gdi::Text,
    hint_icon: gdi::Text,
    hint_icon_arrow: gdi::Text,
    pill_font: gdi::Text,
    /// Present once an area is chosen: the annotation canvas and tools.
    editor: Option<editor::Editor>,
}

thread_local! {
    static SESSION: RefCell<Option<Session>> = const { RefCell::new(None) };
}

impl Session {
    fn selection(&self) -> Option<RectI> {
        let (ax, ay) = self.anchor?;
        let (cx, cy) = self.cursor;
        let x = ax.min(cx);
        let y = ay.min(cy);
        Some(RectI::new(x, y, (ax - cx).abs(), (ay - cy).abs()))
    }
}

/// Show the selector and return the chosen pixels.
pub fn select_area() -> Option<AreaOutput> {
    let monitors = monitor::enumerate();
    if monitors.is_empty() {
        return None;
    }
    let include_cursor = state::with(|s| s.settings.include_cursor);

    // Capture every monitor before any overlay exists.
    let mut frames = Vec::with_capacity(monitors.len());
    for m in &monitors {
        frames.push(capture::capture_monitor(m, include_cursor).ok()?);
    }

    let window_rects = top_level_rects();

    let hinstance = unsafe { GetModuleHandleW(None).ok()? };
    register_class(hinstance);

    let mut windows = Vec::with_capacity(monitors.len());
    for (i, m) in monitors.iter().enumerate() {
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
                CLASS,
                w!("clipo"),
                WS_POPUP,
                m.rect.x,
                m.rect.y,
                m.rect.w,
                m.rect.h,
                None,
                None,
                Some(hinstance.into()),
                None,
            )
            .ok()?
        };
        let dim = gdi::Surface::from_frame(&frames[i], Some(0.45))?;
        let bright = gdi::Surface::from_frame(&frames[i], None)?;
        let back = gdi::Surface::blank(m.rect.w, m.rect.h)?;
        windows.push(OverlayWin {
            hwnd,
            origin: (m.rect.x, m.rect.y),
            size: (m.rect.w, m.rect.h),
            dim,
            bright,
            back,
        });
    }

    let (cx, cy) = cursor_pos();
    let hint_monitor = monitors
        .iter()
        .position(|m| m.rect.contains(cx, cy))
        .unwrap_or(0);
    // The hint bar follows the monitor scale, so it stays readable at 125%.
    let hint_scale = monitors
        .get(hint_monitor)
        .map(|m| (m.dpi as f32 / 96.0).clamp(1.0, 3.0))
        .unwrap_or(1.0);
    let px = |value: f32| (value * hint_scale).round() as i32;

    SESSION.with(|cell| {
        *cell.borrow_mut() = Some(Session {
            windows,
            monitors: monitors.clone(),
            frames,
            anchor: None,
            cursor: (cx, cy),
            dragging: false,
            done: false,
            result: None,
            upload: false,
            window_rects,
            hint_monitor,
            hint_scale,
            editor: None,
            hint_font: gdi::Text::new(px(13.0), false).unwrap(),
            hint_key: gdi::Text::new(px(12.0), true).unwrap(),
            hint_icon: gdi::Text::with_family(px(16.0), false, crate::icons::FAMILY).unwrap(),
            hint_icon_arrow: gdi::Text::with_family(px(22.0), false, crate::icons::FAMILY)
                .unwrap(),
            pill_font: gdi::Text::new(px(13.0), true).unwrap(),
        });
    });

    // Show everything, then run a nested loop until a choice is made.
    let handles: Vec<HWND> = SESSION.with(|cell| {
        cell.borrow()
            .as_ref()
            .map(|s| s.windows.iter().map(|w| w.hwnd).collect())
            .unwrap_or_default()
    });

    for hwnd in &handles {
        unsafe {
            let _ = ShowWindow(*hwnd, SW_SHOWNOACTIVATE);
            let _ = SetWindowPos(
                *hwnd,
                Some(HWND_TOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
            let _ = InvalidateRect(Some(*hwnd), None, false);
        }
    }

    if let Some(hwnd) = handles.get(hint_monitor).or(handles.first()) {
        unsafe {
            let _ = SetForegroundWindow(*hwnd);
        }
    }

    let mut msg = MSG::default();
    loop {
        let alive = unsafe { GetMessageW(&mut msg, None, 0, 0) };
        if !alive.as_bool() {
            break;
        }
        let done = SESSION.with(|cell| {
            cell.borrow().as_ref().is_none_or(|s| s.done)
        });
        if done {
            break;
        }
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    // Tear down windows first, then release the bitmaps.
    let session = SESSION.with(|cell| cell.borrow_mut().take());
    for hwnd in &handles {
        unsafe {
            let _ = DestroyWindow(*hwnd);
        }
    }

    let session = session?;
    // An annotation canvas already holds exactly the pixels to hand back, with
    // the drawing baked in.
    if let Some(editor) = session.editor {
        if session.result.is_some() {
            let frame = editor.to_frame();
            return Some(if session.upload {
                AreaOutput::Upload(frame)
            } else {
                AreaOutput::Deliver(frame)
            });
        }
        return None;
    }
    let rect = session.result?;
    let frame = capture::stitch(&rect, &session.monitors, &session.frames)?;
    Some(AreaOutput::Deliver(frame))
}

fn register_class(hinstance: HMODULE) {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| unsafe {
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wndproc),
            hInstance: hinstance.into(),
            hCursor: LoadCursorW(None, IDC_CROSS).unwrap_or_default(),
            lpszClassName: CLASS,
            ..Default::default()
        };
        RegisterClassW(&wc);
    });
}

fn cursor_pos() -> (i32, i32) {
    let mut pt = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut pt);
    }
    (pt.x, pt.y)
}

fn invalidate_all() {
    SESSION.with(|cell| {
        if let Some(session) = cell.borrow().as_ref() {
            for win in &session.windows {
                unsafe {
                    let _ = InvalidateRect(Some(win.hwnd), None, false);
                }
            }
        }
    });
}

/// Repaint only `rect` (in virtual-desktop pixels) on every monitor window it
/// touches. Moving and resizing then cost one small blit per step instead of
/// the whole screen.
fn invalidate_region(rect: RectI) {
    if rect.w <= 0 || rect.h <= 0 {
        return;
    }
    SESSION.with(|cell| {
        if let Some(session) = cell.borrow().as_ref() {
            for win in &session.windows {
                let left = rect.x.max(win.origin.0) - win.origin.0;
                let top = rect.y.max(win.origin.1) - win.origin.1;
                let right = rect.right().min(win.origin.0 + win.size.0) - win.origin.0;
                let bottom = rect.bottom().min(win.origin.1 + win.size.1) - win.origin.1;
                if right > left && bottom > top {
                    let r = RECT {
                        left,
                        top,
                        right,
                        bottom,
                    };
                    unsafe {
                        let _ = InvalidateRect(Some(win.hwnd), Some(&r), false);
                    }
                }
            }
        }
    });
}

fn union_rect(a: RectI, b: RectI) -> RectI {
    let x = a.x.min(b.x);
    let y = a.y.min(b.y);
    let right = a.right().max(b.right());
    let bottom = a.bottom().max(b.bottom());
    RectI {
        x,
        y,
        w: right - x,
        h: bottom - y,
    }
}

fn grow_rect(r: RectI, by: i32) -> RectI {
    RectI {
        x: r.x - by,
        y: r.y - by,
        w: r.w + by * 2,
        h: r.h + by * 2,
    }
}

fn finish(rect: Option<RectI>) {
    finish_with(rect, false);
}

fn finish_with(rect: Option<RectI>, upload: bool) {
    SESSION.with(|cell| {
        if let Some(session) = cell.borrow_mut().as_mut() {
            session.result = rect;
            session.upload = upload;
            session.done = true;
            // Wake the modal loop: it only re-checks `done` when a message
            // arrives, and the last thing the user did may be the last one.
            for win in &session.windows {
                unsafe {
                    let _ = PostMessageW(Some(win.hwnd), WM_APP + 42, WPARAM(0), LPARAM(0));
                }
            }
        }
    });
}

/// Rough box around a shape being drawn, in virtual-desktop pixels, with room
/// for the stroke and an arrow head.
fn shape_bbox(shape: &editor::Shape, scale: f32) -> Option<RectI> {
    let first = shape.points.first()?;
    let (mut min_x, mut min_y, mut max_x, mut max_y) = (first.0, first.1, first.0, first.1);
    for (x, y) in &shape.points {
        min_x = min_x.min(*x);
        min_y = min_y.min(*y);
        max_x = max_x.max(*x);
        max_y = max_y.max(*y);
    }
    let pad = (22.0 * scale).round() as i32;
    Some(RectI {
        x: min_x - pad,
        y: min_y - pad,
        w: max_x - min_x + pad * 2,
        h: max_y - min_y + pad * 2,
    })
}

/// Hover label for the confirm tick, matching what clicking it will do.
fn confirm_tooltip() -> String {
    let (copy, save) = state::with(|s| {
        (s.settings.copy_to_clipboard, s.settings.save_to_file)
    });
    match (copy, save) {
        (true, true) => i18n::t("editor.tool.save_copy"),
        (true, false) => i18n::t("editor.tool.copy"),
        (false, true) => i18n::t("editor.tool.save"),
        (false, false) => i18n::t("editor.tool.done"),
    }
}

/// Accept the annotated area and hand it back.
fn confirm_edit() {
    let rect = SESSION.with(|cell| {
        cell.borrow()
            .as_ref()
            .and_then(|s| s.editor.as_ref())
            .map(|ed| ed.rect())
    });
    if let Some(rect) = rect {
        finish_with(Some(rect), false);
    }
}

fn upload_edit() {
    let rect = SESSION.with(|cell| {
        cell.borrow()
            .as_ref()
            .and_then(|s| s.editor.as_ref())
            .map(|ed| ed.rect())
    });
    if let Some(rect) = rect {
        finish_with(Some(rect), true);
    }
}

fn virtual_point(win_hwnd: HWND, lparam: LPARAM) -> (i32, i32) {
    let local_x = (lparam.0 & 0xFFFF) as u16 as i16 as i32;
    let local_y = ((lparam.0 >> 16) & 0xFFFF) as u16 as i16 as i32;
    let origin = SESSION.with(|cell| {
        cell.borrow()
            .as_ref()
            .and_then(|s| s.windows.iter().find(|w| w.hwnd == win_hwnd))
            .map(|w| w.origin)
            .unwrap_or((0, 0))
    });
    (origin.0 + local_x, origin.1 + local_y)
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_ERASEBKGND => LRESULT(1),
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let dc = BeginPaint(hwnd, &mut ps);
                paint(hwnd, dc, ps.rcPaint);
                let _ = EndPaint(hwnd, &ps);
                LRESULT(0)
            }
            WM_TIMER if wparam.0 == TIMER_HOVER => {
                let (dirty, done) = SESSION.with(|cell| {
                    let mut guard = cell.borrow_mut();
                    let Some(session) = guard.as_mut() else {
                        return (None, true);
                    };
                    let now = std::time::Instant::now();
                    let Session { editor, monitors, .. } = session;
                    let Some(ed) = editor.as_mut() else {
                        return (None, true);
                    };
                    let dt = (now - ed.hover_tick).as_secs_f32().clamp(0.001, 0.05);
                    ed.hover_tick = now;
                    let moving = ed.step_hover(dt);
                    let monitor = editor::monitor_for(
                        monitors,
                        ed.origin.0 + ed.size.0 / 2,
                        ed.origin.1 + ed.size.1 / 2,
                    );
                    let layout = editor::layout(ed.rect(), ed.scale, monitor);
                    let bar = RectI::new(
                        layout.bar.left,
                        layout.bar.top,
                        layout.bar.right - layout.bar.left,
                        layout.bar.bottom - layout.bar.top,
                    );
                    (Some(grow_rect(bar, 4)), !moving)
                });
                if let Some(rect) = dirty {
                    invalidate_region(rect);
                }
                if done {
                    let _ = KillTimer(Some(hwnd), TIMER_HOVER);
                }
                LRESULT(0)
            }
            WM_MOUSEMOVE => {
                let (x, y) = virtual_point(hwnd, lparam);
                let mut redraw_all = false;
                let mut dirty: Option<RectI> = None;
                let mut arm_hover = false;
                SESSION.with(|cell| {
                    let mut guard = cell.borrow_mut();
                    let Some(session) = guard.as_mut() else {
                        return;
                    };
                    let moved = session.cursor != (x, y);
                    session.cursor = (x, y);

                    let Session {
                        editor, monitors, ..
                    } = session;
                    if let Some(ed) = editor.as_mut() {
                        let monitor = editor::monitor_for(
                            monitors,
                            ed.origin.0 + ed.size.0 / 2,
                            ed.origin.1 + ed.size.1 / 2,
                        );
                        let layout = editor::layout(ed.rect(), ed.scale, monitor);
                        let bar = RectI::new(
                            layout.bar.left,
                            layout.bar.top,
                            layout.bar.right - layout.bar.left,
                            layout.bar.bottom - layout.bar.top,
                        );

                        // Hover fade target for the toolbar; only while the
                        // pointer is free (not drawing or dragging).
                        let hover_now = if ed.current.is_none() && ed.grab.is_none() {
                            editor::item_at(&layout, x, y)
                        } else {
                            None
                        };
                        let had_tip = ed.hover_target.is_some_and(editor::has_tooltip);
                        if ed.set_hover(hover_now) {
                            arm_hover = true;
                            // Hover labels sit outside the bar, so cover room
                            // for both the old label (to clear it) and the new.
                            let pad = if had_tip || hover_now.is_some_and(editor::has_tooltip) {
                                (58.0 * ed.scale).round() as i32
                            } else {
                                4
                            };
                            dirty = Some(grow_rect(bar, pad));
                        }

                        if ed.current.is_some() {
                            ed.drag(x, y);
                            // Only the shape being drawn changed: repaint its
                            // box, with room for the stroke and the arrow head.
                            if let Some(shape) = ed.current.as_ref() {
                                if let Some(bbox) = shape_bbox(shape, ed.scale) {
                                    dirty = Some(match dirty {
                                        Some(old) => union_rect(old, bbox),
                                        None => bbox,
                                    });
                                } else {
                                    redraw_all = true;
                                }
                            }
                            return;
                        }
                        if ed.grab.is_some() {
                            let before = ed.rect();
                            let drew = ed.update_grab(x, y);
                            if drew {
                                let after = ed.rect();
                                // The toolbar travels with the area, so cover
                                // both positions plus a margin for it.
                                let margin = (90.0 * ed.scale).round() as i32;
                                let moved_area = grow_rect(union_rect(before, after), margin);
                                dirty = Some(match dirty {
                                    Some(old) => union_rect(old, moved_area),
                                    None => moved_area,
                                });
                            }
                            return;
                        }
                        return;
                    }
                    if moved {
                        redraw_all = true;
                    }
                });
                if arm_hover {
                    SetTimer(Some(hwnd), TIMER_HOVER, 16, None);
                }
                if redraw_all {
                    invalidate_all();
                } else if let Some(rect) = dirty {
                    invalidate_region(rect);
                }
                LRESULT(0)
            }
            WM_LBUTTONDOWN => {
                let (x, y) = virtual_point(hwnd, lparam);
                let mut redraw_all = false;
                let mut dirty: Option<RectI> = None;
                SESSION.with(|cell| {
                    let mut guard = cell.borrow_mut();
                    let Some(session) = guard.as_mut() else {
                        return;
                    };
                    session.cursor = (x, y);

                    if let Some(ed) = session.editor.as_mut() {
                        let monitor = editor::monitor_for(
                            &session.monitors,
                            ed.origin.0 + ed.size.0 / 2,
                            ed.origin.1 + ed.size.1 / 2,
                        );
                        let layout = editor::layout(ed.rect(), ed.scale, monitor);
                        let over_bar = editor::pointer_over(&layout, x, y);
                        let hit = editor::hit_test(&layout, x, y);
                        // Pressing the toolbar while a text box is active
                        // finishes that text first, so it is kept.
                        if hit.is_some() && ed.typing() {
                            ed.commit();
                        }
                        match hit {
                            Some(editor::ToolbarHit::Tool(tool)) => {
                                ed.tool = tool;
                                ed.confirm_armed = false;
                                ed.upload_armed = false;
                                ed.cancel_armed = false;
                            }
                            Some(editor::ToolbarHit::Color(color)) => {
                                ed.color = color;
                                ed.confirm_armed = false;
                                ed.upload_armed = false;
                                ed.cancel_armed = false;
                            }
                            // Accept on release: closing the overlay while the
                            // button is still down would hand the release to
                            // whatever is behind it.
                            Some(editor::ToolbarHit::Upload) => {
                                ed.upload_armed = true;
                                ed.confirm_armed = false;
                                ed.cancel_armed = false;
                            }
                            Some(editor::ToolbarHit::Confirm) => {
                                ed.confirm_armed = true;
                                ed.upload_armed = false;
                                ed.cancel_armed = false;
                            }
                            Some(editor::ToolbarHit::Cancel) => {
                                ed.cancel_armed = true;
                                ed.upload_armed = false;
                                ed.confirm_armed = false;
                            }
                            None => {
                                // Clicks on the bar's own padding do nothing
                                // rather than start a shape under it.
                                if !over_bar {
                                    if ed.space {
                                        // Space turns the area into a move handle.
                                        if ed.inside_or_near(x, y) {
                                            ed.start_move(x, y);
                                        }
                                    } else if let Some(handle) = ed.resize_hit(x, y) {
                                        ed.start_resize(handle, x, y);
                                    } else if ed.contains(x, y) {
                                        if ed.tool == editor::Tool::Text {
                                            // Finish any text already typed,
                                            // then start a new box here.
                                            ed.commit();
                                            ed.begin_text(x, y);
                                        } else {
                                            ed.begin(x, y);
                                        }
                                    }
                                }
                            }
                        }
                        if over_bar {
                            let bar = RectI::new(
                                layout.bar.left,
                                layout.bar.top,
                                layout.bar.right - layout.bar.left,
                                layout.bar.bottom - layout.bar.top,
                            );
                            dirty = Some(grow_rect(bar, 4));
                        }
                        return;
                    }

                    session.anchor = Some((x, y));
                    session.dragging = true;
                    redraw_all = true;
                });
                if redraw_all {
                    invalidate_all();
                } else if let Some(rect) = dirty {
                    invalidate_region(rect);
                }
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                let (x, y) = virtual_point(hwnd, lparam);
                let mut start: Option<RectI> = None;
                let mut redraw = false;
                let mut confirm = false;
                let mut upload = false;
                let mut cancel = false;
                SESSION.with(|cell| {
                    let mut guard = cell.borrow_mut();
                    let Some(session) = guard.as_mut() else {
                        return;
                    };
                    session.cursor = (x, y);
                    session.dragging = false;

                    // Editing: a released tick accepts, a released handle ends
                    // the drag, and anything else finishes the shape drawn.
                    if let Some(ed) = session.editor.as_mut() {
                        if ed.confirm_armed {
                            ed.confirm_armed = false;
                            let monitor = editor::monitor_for(
                                &session.monitors,
                                ed.origin.0 + ed.size.0 / 2,
                                ed.origin.1 + ed.size.1 / 2,
                            );
                            let layout = editor::layout(ed.rect(), ed.scale, monitor);
                            // Only when the release is still on the tick; a
                            // press dragged off cancels like any button.
                            confirm = editor::item_at(&layout, x, y)
                                == Some(editor::CONFIRM_ITEM);
                            redraw = true;
                            return;
                        }
                        if ed.upload_armed {
                            ed.upload_armed = false;
                            let monitor = editor::monitor_for(
                                &session.monitors,
                                ed.origin.0 + ed.size.0 / 2,
                                ed.origin.1 + ed.size.1 / 2,
                            );
                            let layout = editor::layout(ed.rect(), ed.scale, monitor);
                            upload = editor::item_at(&layout, x, y)
                                == Some(editor::UPLOAD_ITEM);
                            redraw = true;
                            return;
                        }
                        if ed.cancel_armed {
                            ed.cancel_armed = false;
                            let monitor = editor::monitor_for(
                                &session.monitors,
                                ed.origin.0 + ed.size.0 / 2,
                                ed.origin.1 + ed.size.1 / 2,
                            );
                            let layout = editor::layout(ed.rect(), ed.scale, monitor);
                            cancel = editor::item_at(&layout, x, y)
                                == Some(editor::CANCEL_ITEM);
                            redraw = true;
                            return;
                        }
                        if ed.grab.is_some() {
                            ed.end_grab();
                        } else if ed.typing() {
                            // A click that started a text box leaves it open
                            // for typing; the release must not commit it yet.
                        } else {
                            ed.commit();
                        }
                        redraw = true;
                        return;
                    }

                    let selection = session.selection();
                    start = selection.filter(|r| r.w >= 8 && r.h >= 8).or_else(|| {
                        // A click picks the window under the pointer.
                        session
                            .window_rects
                            .iter()
                            .find(|r| r.contains(x, y))
                            .map(|r| clip_to_monitors(r, &session.monitors, x, y))
                            .filter(|r| r.w >= 8 && r.h >= 8)
                    });
                });

                if confirm {
                    confirm_edit();
                } else if upload {
                    upload_edit();
                } else if cancel {
                    finish(None);
                } else if let Some(rect) = start {
                    let mut deliver: Option<RectI> = None;
                    SESSION.with(|cell| {
                        if let Some(session) = cell.borrow_mut().as_mut() {
                            let cx = rect.x + rect.w / 2;
                            let cy = rect.y + rect.h / 2;
                            let monitor = editor::monitor_for(&session.monitors, cx, cy);
                            let scale = editor::scale_at(&session.monitors, cx, cy);
                            let layout = editor::layout(rect, scale, monitor);
                            if layout.collapsed {
                                // No room for the toolbar on any side: no
                                // editor, the crop is taken as it is.
                                deliver = Some(rect);
                            } else {
                                session.editor =
                                    editor::Editor::new(rect, &session.monitors, &session.frames);
                            }
                        }
                    });
                    if let Some(rect) = deliver {
                        finish(Some(rect));
                    } else {
                        invalidate_all();
                    }
                } else if redraw {
                    invalidate_all();
                }
                LRESULT(0)
            }            WM_RBUTTONUP => {
                let (x, y) = virtual_point(hwnd, lparam);
                let mut undone = false;
                let rect = SESSION.with(|cell| {
                    let mut guard = cell.borrow_mut();
                    let Some(session) = guard.as_mut() else {
                        return None;
                    };
                    // While editing, the right button takes back the last shape.
                    if let Some(ed) = session.editor.as_mut() {
                        ed.undo();
                        undone = true;
                        return None;
                    }
                    session
                        .monitors
                        .iter()
                        .find(|m| m.rect.contains(x, y))
                        .map(|m| m.rect)
                });
                if undone {
                    invalidate_all();
                } else {
                    finish(rect);
                }
                LRESULT(0)
            }
            WM_KEYDOWN => {
                let mut redraw = true;
                match wparam.0 as u32 {
                    0x1B => {
                        // Escape throws away the text being typed first; a
                        // second Escape leaves the editor without a shot.
                        let typing = SESSION.with(|cell| {
                            let mut guard = cell.borrow_mut();
                            let Some(ed) = guard.as_mut().and_then(|s| s.editor.as_mut()) else {
                                return false;
                            };
                            if ed.typing() {
                                ed.discard_text();
                                true
                            } else {
                                false
                            }
                        });
                        if !typing {
                            finish(None);
                        }
                    }
                    0x0D => {
                        // Enter finishes the text box; otherwise it accepts.
                        let typing = SESSION.with(|cell| {
                            let mut guard = cell.borrow_mut();
                            let Some(ed) = guard.as_mut().and_then(|s| s.editor.as_mut()) else {
                                return false;
                            };
                            if ed.typing() {
                                ed.commit();
                                true
                            } else {
                                false
                            }
                        });
                        if typing {
                            invalidate_all();
                        } else {
                            confirm_edit();
                        }
                        redraw = false;
                    }
                    0x08 => {
                        // Backspace edits the text box.
                        SESSION.with(|cell| {
                            if let Some(ed) = cell
                                .borrow_mut()
                                .as_mut()
                                .and_then(|s| s.editor.as_mut())
                            {
                                ed.text_backspace();
                            }
                        });
                    }
                    49..=53 => {
                        let tool = match wparam.0 as u32 {
                            49 => editor::Tool::Pen,
                            50 => editor::Tool::Arrow,
                            51 => editor::Tool::Rect,
                            52 => editor::Tool::Text,
                            _ => editor::Tool::Blur,
                        };
                        SESSION.with(|cell| {
                            if let Some(ed) = cell
                                .borrow_mut()
                                .as_mut()
                                .and_then(|s| s.editor.as_mut())
                            {
                                // Typing digits belongs in the text box.
                                if !ed.typing() {
                                    ed.tool = tool;
                                }
                            }
                        });
                    }
                    0x20 => {
                        // Space turns the pointer into a move handle, unless
                        // it is a space character going into a text box.
                        SESSION.with(|cell| {
                            if let Some(ed) = cell
                                .borrow_mut()
                                .as_mut()
                                .and_then(|s| s.editor.as_mut())
                            {
                                if !ed.typing() {
                                    ed.space = true;
                                }
                            }
                        });
                        refresh_cursor();
                    }
                    _ => {
                        redraw = false;
                    }
                }
                if redraw {
                    invalidate_all();
                }
                LRESULT(0)
            }
            WM_CHAR => {
                // Typed characters go into the text box being edited.
                let code = wparam.0 as u32;
                let mut changed = false;
                if let Some(ch) = char::from_u32(code) {
                    if !ch.is_control() {
                        SESSION.with(|cell| {
                            if let Some(ed) = cell
                                .borrow_mut()
                                .as_mut()
                                .and_then(|s| s.editor.as_mut())
                            {
                                if ed.typing() {
                                    ed.text_char(ch);
                                    changed = true;
                                }
                            }
                        });
                    }
                }
                if changed {
                    invalidate_all();
                }
                LRESULT(0)
            }            WM_KEYUP => {
                if wparam.0 == 0x20 {
                    SESSION.with(|cell| {
                        if let Some(ed) = cell
                            .borrow_mut()
                            .as_mut()
                            .and_then(|s| s.editor.as_mut())
                        {
                            ed.space = false;
                        }
                    });
                    refresh_cursor();
                }
                LRESULT(0)
            }
            WM_SETCURSOR => {
                refresh_cursor();
                LRESULT(1)
            }            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}

/// Pick the cursor for what is under the pointer right now and set it. Called
/// for cursor messages and for Space down/up, so the shape changes without
/// needing a mouse move first.
fn refresh_cursor() {
    // Ask Windows where the pointer really is: the shape must be right even
    // before the first motion message arrives.
    let (cx, cy) = cursor_pos();
    // 0 cross, 1 hand, 2 pen, 3 move-all, 4 vertical, 5 horizontal,
    // 6 diag NW-SE, 7 diag NE-SW, 8 disabled (outside the crop).
    let code = SESSION.with(|cell| {
        let guard = cell.borrow();
        let Some(session) = guard.as_ref() else {
            return 0;
        };
        let Some(ed) = session.editor.as_ref() else {
            return 0;
        };
        let monitor = editor::monitor_for(
            &session.monitors,
            ed.origin.0 + ed.size.0 / 2,
            ed.origin.1 + ed.size.1 / 2,
        );
        let layout = editor::layout(ed.rect(), ed.scale, monitor);
        if editor::pointer_over(&layout, cx, cy) || editor::hit_test(&layout, cx, cy).is_some() {
            return 1;
        }
        if ed.space && ed.inside_or_near(cx, cy) {
            return 3;
        }
        if let Some(handle) = ed.resize_hit(cx, cy) {
            return match handle {
                editor::Handle::N | editor::Handle::S => 4,
                editor::Handle::E | editor::Handle::W => 5,
                editor::Handle::NW | editor::Handle::SE => 6,
                editor::Handle::NE | editor::Handle::SW => 7,
            };
        }
        if ed.contains(cx, cy) {
            return match ed.tool {
                editor::Tool::Pen => 2,
                editor::Tool::Text => 9,
                _ => 0,
            };
        }
        // Outside the crop the editor ignores the pointer, so show the
        // "not allowed" cursor rather than a crosshair.
        8
    });
    unsafe {
        match code {
            1 => {
                if let Ok(cursor) = LoadCursorW(None, IDC_HAND) {
                    let _ = SetCursor(Some(cursor));
                }
            }
            2 => {
                if let Some(cursor) = gdi::pen_cursor() {
                    let _ = SetCursor(Some(cursor));
                }
            }
            3..=7 => {
                let id = match code {
                    3 => IDC_SIZEALL,
                    4 => IDC_SIZENS,
                    5 => IDC_SIZEWE,
                    6 => IDC_SIZENWSE,
                    _ => IDC_SIZENESW,
                };
                if let Ok(cursor) = LoadCursorW(None, id) {
                    let _ = SetCursor(Some(cursor));
                }
            }
            8 => {
                if let Ok(cursor) = LoadCursorW(None, IDC_NO) {
                    let _ = SetCursor(Some(cursor));
                }
            }
            9 => {
                if let Ok(cursor) = LoadCursorW(None, IDC_IBEAM) {
                    let _ = SetCursor(Some(cursor));
                }
            }
            _ => {
                if let Ok(cursor) = LoadCursorW(None, IDC_CROSS) {
                    let _ = SetCursor(Some(cursor));
                }
            }
        }
    }
}

/// Keep a picked window inside the monitor the pointer is on.
fn clip_to_monitors(rect: &RectI, monitors: &[Monitor], x: i32, y: i32) -> RectI {
    let host = monitors
        .iter()
        .find(|m| m.rect.contains(x, y))
        .map(|m| m.rect)
        .unwrap_or(*rect);
    let left = rect.x.max(host.x).max(0);
    let top = rect.y.max(host.y).max(0);
    let right = rect.right().min(host.right());
    let bottom = rect.bottom().min(host.bottom());
    RectI::new(left, top, (right - left).max(1), (bottom - top).max(1))
}

fn paint(hwnd: HWND, ps_dc: HDC, dirty: RECT) {
    SESSION.with(|cell| {
        let guard = cell.borrow();
        let Some(session) = guard.as_ref() else {
            return;
        };
        let Some(win) = session.windows.iter().find(|w| w.hwnd == hwnd) else {
            return;
        };

        let (w, h) = win.size;
        let full = RECT {
            left: 0,
            top: 0,
            right: w,
            bottom: h,
        };
        // Only touch the part Windows asked for. An empty rect means the whole
        // window, which is also what a fresh paint asks for.
        let dirty = if dirty.right <= dirty.left || dirty.bottom <= dirty.top {
            full
        } else {
            RECT {
                left: dirty.left.max(0),
                top: dirty.top.max(0),
                right: dirty.right.min(w),
                bottom: dirty.bottom.min(h),
            }
        };
        if dirty.right <= dirty.left || dirty.bottom <= dirty.top {
            return;
        }
        let (dw, dh) = (dirty.right - dirty.left, dirty.bottom - dirty.top);

        // Draw into the back buffer, then present it with a single blit.
        let dc = win.back.hdc;

        // Frozen, darkened desktop.
        gdi::blit(dc, &win.dim, dirty, dirty.left, dirty.top, dw, dh);

        // Once an area is chosen, the canvas replaces the live cut-out and the
        // toolbar takes over from the hint bar.
        if let Some(ed) = session.editor.as_ref() {
            paint_editor(session, win, dc, ed, dirty);
            gdi::blit(ps_dc, &win.back, dirty, dirty.left, dirty.top, dw, dh);
            return;
        }

        // The bright cut-out plus its frame.
        let local = |r: &RectI| RectI {
            x: r.x - win.origin.0,
            y: r.y - win.origin.1,
            w: r.w,
            h: r.h,
        };

        if let Some(selection) = session.selection().filter(|r| r.w > 0 && r.h > 0) {
            let lr = local(&selection);
            let ix = lr.x.max(0);
            let iy = lr.y.max(0);
            let iw = (lr.right().min(w) - ix).max(0);
            let ih = (lr.bottom().min(h) - iy).max(0);
            if iw > 0 && ih > 0 {
                let src = RECT {
                    left: ix,
                    top: iy,
                    right: ix + iw,
                    bottom: iy + ih,
                };
                gdi::blit(dc, &win.bright, src, ix, iy, iw, ih);
            }
            // Edges.
            let border = 1;
            gdi::fill(dc, RECT { left: lr.x, top: lr.y, right: lr.right(), bottom: lr.y + border }, AREA_BORDER);
            gdi::fill(dc, RECT { left: lr.x, top: lr.bottom() - border, right: lr.right(), bottom: lr.bottom() }, AREA_BORDER);
            gdi::fill(dc, RECT { left: lr.x, top: lr.y, right: lr.x + border, bottom: lr.bottom() }, AREA_BORDER);
            gdi::fill(dc, RECT { left: lr.right() - border, top: lr.y, right: lr.right(), bottom: lr.bottom() }, AREA_BORDER);

            // Size pill above the selection, or inside when there is no room.
            let label = format!("{} × {}", selection.w, selection.h);
            let pill_w = 12 + label.len() as i32 * 8;
            let pill_h = 26;
            let pill_x = lr.x.max(4);
            let pill_y = if lr.y >= pill_h + 8 {
                lr.y - pill_h - 8
            } else {
                lr.y + 8
            };
            if pill_y >= 0 && pill_x + pill_w <= w {
                let pill = RECT {
                    left: pill_x,
                    top: pill_y,
                    right: pill_x + pill_w,
                    bottom: pill_y + pill_h,
                };
                let palette = panel::palette();
                win.back
                    .fill_round_aa(pill, palette.accent.to_gdi(), pill_h as f32 / 2.0);
                session.pill_font.draw(
                    dc,
                    &label,
                    RECT { left: pill_x, top: pill_y, ..pill },
                    palette.on_accent.to_gdi(),
                    true,
                );
            }
        }

        // Window hover preview when not dragging.
        if !session.dragging && session.anchor.is_none() {
            if let Some(rect) = session
                .window_rects
                .iter()
                .find(|r| r.contains(session.cursor.0, session.cursor.1))
            {
                let lr = local(rect);
                gdi::frame_rect(
                    dc,
                    RECT {
                        left: lr.x,
                        top: lr.y,
                        right: lr.right(),
                        bottom: lr.bottom(),
                    },
                    0x00FF_FFFF,
                    1,
                );
            }
        }

        // Instructions, once, on the monitor under the pointer. They step out of
        // the way the moment a drag starts: by then the user is looking at what
        // they are cropping, and the size pill takes over the job of telling
        // them what they have.
        if session.anchor.is_none()
            && session.windows.get(session.hint_monitor).map(|w| w.hwnd) == Some(hwnd)
        {
            draw_hints(session, win, dc, w);
        }

        // One blit to the window: no partial frames, no flicker.
        gdi::blit(ps_dc, &win.back, dirty, dirty.left, dirty.top, dw, dh);
    });
}

/// A one-off hint pill inside the bottom of the crop telling the user how to
/// move, resize, undo, save and cancel. Wraps into as many lines as it needs
/// and gives up on crops too small to hold it.
fn draw_editor_hint(session: &Session, win: &OverlayWin, dc: HDC, ed: &editor::Editor) {
    let colors = bar_colors();
    let label = colors.muted.mix(colors.text, 0.35).to_gdi();
    let border_ink = colors.border.to_gdi();
    let bg = colors.bg.to_gdi();
    let s = ed.scale;
    let px = |v: f32| (v * s).round() as i32;
    let (cw, ch) = ed.size;
    let x0 = ed.origin.0 - win.origin.0;
    let y0 = ed.origin.1 - win.origin.1;
    let pad_h = px(16.0);
    let pad_v = px(10.0);
    let max_w = cw - pad_h * 2 - px(4.0);
    if max_w < px(80.0) {
        return;
    }
    let phrases = [
        i18n::t("editor.hint.move"),
        i18n::t("editor.hint.resize"),
        i18n::t("editor.hint.undo"),
        i18n::t("editor.hint.save"),
        i18n::t("editor.hint.cancel"),
    ];
    let sep = "  ·  ";
    let mut lines: Vec<String> = Vec::new();
    let mut cur = String::new();
    for phrase in phrases {
        if phrase.is_empty() {
            continue;
        }
        let cand = if cur.is_empty() {
            phrase.clone()
        } else {
            format!("{cur}{sep}{phrase}")
        };
        let (line_w, _) = session.hint_font.measure(dc, &cand);
        if line_w <= max_w {
            cur = cand;
        } else {
            if !cur.is_empty() {
                lines.push(std::mem::take(&mut cur));
            }
            let (phrase_w, _) = session.hint_font.measure(dc, &phrase);
            if phrase_w > max_w {
                return;
            }
            cur = phrase;
        }
    }
    if !cur.is_empty() {
        lines.push(cur);
    }
    if lines.is_empty() {
        return;
    }
    let mut max_line = 0;
    for line in &lines {
        let (lw, _) = session.hint_font.measure(dc, line);
        max_line = max_line.max(lw);
    }
    let (_, lh) = session.hint_font.measure(dc, &lines[0]);
    let line_gap = px(4.0);
    let line_h = lh + line_gap;
    let pill_w = max_line + pad_h * 2;
    let pill_h = lines.len() as i32 * line_h - line_gap + pad_v * 2;
    let left = x0 + (cw - pill_w) / 2;
    let bottom = y0 + ch - px(12.0);
    let top = bottom - pill_h;
    if top < y0 + px(10.0) {
        return;
    }
    let pill = RECT {
        left,
        top,
        right: left + pill_w,
        bottom,
    };
    let ring = RECT {
        left: left - 1,
        top: top - 1,
        right: left + pill_w + 1,
        bottom: bottom + 1,
    };
    win.back.fill_round_aa(ring, border_ink, pill_h as f32 / 2.0 + 1.0);
    win.back.fill_round_aa(pill, bg, pill_h as f32 / 2.0);
    let mut ty = top + pad_v;
    for line in &lines {
        let (lw, _) = session.hint_font.measure(dc, line);
        session.hint_font.draw(
            dc,
            line,
            RECT {
                left: x0 + (cw - lw) / 2,
                top: ty,
                right: x0 + (cw + lw) / 2,
                bottom: ty + lh,
            },
            label,
            false,
        );
        ty += line_h;
    }
}

/// Paint the annotation canvas, the shape being drawn, and the toolbar.
fn paint_editor(
    session: &Session,
    win: &OverlayWin,
    dc: HDC,
    ed: &editor::Editor,
    dirty: RECT,
) {
    let (w, h) = win.size;
    let x = ed.origin.0 - win.origin.0;
    let y = ed.origin.1 - win.origin.1;
    let (cw, ch) = ed.size;

    // The area itself, with everything baked into it so far. Only the part
    // that overlaps the dirty rectangle is copied.
    let lx = x.max(dirty.left);
    let ly = y.max(dirty.top);
    let rx = (x + cw).min(dirty.right);
    let by = (y + ch).min(dirty.bottom);
    if rx > lx && by > ly {
        let (cox, coy) = ed.canvas_origin();
        let sx = lx + win.origin.0 - cox;
        let sy = ly + win.origin.1 - coy;
        gdi::blit(
            dc,
            &ed.canvas,
            RECT {
                left: sx,
                top: sy,
                right: sx + (rx - lx),
                bottom: sy + (by - ly),
            },
            lx,
            ly,
            rx - lx,
            by - ly,
        );
    }

    // Edges, so the area stays readable against the dimmed desktop.
    let dash = ((6.0 * ed.scale).round() as i32).max(4);
    let gap = ((4.0 * ed.scale).round() as i32).max(3);
    draw_dashed_edge(dc, true, x, x + cw, y, dash, gap, AREA_BORDER);
    draw_dashed_edge(dc, true, x, x + cw, y + ch - 1, dash, gap, AREA_BORDER);
    draw_dashed_edge(dc, false, y, y + ch, x, dash, gap, AREA_BORDER);
    draw_dashed_edge(dc, false, y, y + ch, x + cw - 1, dash, gap, AREA_BORDER);

    // Resize handles: smaller dots on the four corners and the four edge
    // midpoints, so the border reads as something you can grab.
    let hs = ((3.0 * ed.scale).round() as i32).max(2);
    let mid_x = x + cw / 2;
    let mid_y = y + ch / 2;
    for (hx, hy) in [
        (x, y),
        (mid_x, y),
        (x + cw, y),
        (x, mid_y),
        (x + cw, mid_y),
        (x, y + ch),
        (mid_x, y + ch),
        (x + cw, y + ch),
    ] {
        let dot = RECT {
            left: hx - hs,
            top: hy - hs,
            right: hx + hs,
            bottom: hy + hs,
        };
        let rim = RECT {
            left: hx - hs - 1,
            top: hy - hs - 1,
            right: hx + hs + 1,
            bottom: hy + hs + 1,
        };
        win.back.fill_round_aa(rim, 0x00_10_10_14, hs as f32 + 1.0);
        win.back.fill_round_aa(dot, 0x00_FF_FF_FF, hs as f32);
    }

    // The shape under the pointer, drawn but not yet baked in. Points are in
    // virtual-desktop pixels, so shift them straight into window pixels.
    if let Some(shape) = ed.current.as_ref() {
        let shifted = editor::Shape {
            tool: shape.tool,
            color: shape.color,
            points: shape
                .points
                .iter()
                .map(|(px, py)| (px - win.origin.0, py - win.origin.1))
                .collect(),
            text: shape.text.clone(),
            blur: shape.blur,
            blur_density: shape.blur_density,
        };
        editor::draw_shape(&win.back, &shifted, ed.stroke_width());
        if shape.tool == editor::Tool::Text {
            // A caret after the typed text, so the box reads as active.
            let tx = shape.points[0].0 - win.origin.0;
            let ty = shape.points[0].1 - win.origin.1;
            let font_px = (18.0 * ed.scale).round() as i32;
            let width_px = editor::with_text_font(ed.stroke_width(), |font| {
                font.measure(dc, &shape.text).0
            })
            .unwrap_or(0);
            let caret_x = tx + width_px + 1;
            gdi::fill(
                dc,
                RECT {
                    left: caret_x,
                    top: ty + 2,
                    right: caret_x + (2.0 * ed.scale).max(1.5) as i32,
                    bottom: ty + font_px + 2,
                },
                shape.color,
            );
        }
    }

    // First-time controls hint, inside the bottom of the crop, until the
    // first shape is drawn (remembered in settings).
    if ed.hint_visible && ed.current.is_none() && ed.shapes.is_empty() {
        draw_editor_hint(session, win, dc, ed);
    }

    // The toolbar is drawn once, on whichever monitor holds it.
    let monitor = editor::monitor_for(
        &session.monitors,
        ed.origin.0 + cw / 2,
        ed.origin.1 + ch / 2,
    );
    let layout = editor::layout(ed.rect(), ed.scale, monitor);
    // The toolbar in window coordinates. Every window it touches draws its
    // part, so a bar sitting across two monitors is not lost.
    let dx = -win.origin.0;
    let dy = -win.origin.1;
    let shifted = editor::Layout {
        bar: shift_rect(layout.bar, dx, dy),
        tools: layout
            .tools
            .map(|(tool, r)| (tool, shift_rect(r, dx, dy))),
        colors: layout.colors.map(|r| shift_rect(r, dx, dy)),
        upload: shift_rect(layout.upload, dx, dy),
        confirm: shift_rect(layout.confirm, dx, dy),
        cancel: shift_rect(layout.cancel, dx, dy),
        collapsed: layout.collapsed,
    };
    let overlaps = shifted.bar.right > 0
        && shifted.bar.bottom > 0
        && shifted.bar.left < w
        && shifted.bar.top < h;
    if overlaps {
        editor::draw_toolbar(
            &win.back,
            dc,
            &shifted,
            ed.tool,
            ed.color,
            &ed.hover,
            &session.hint_icon,
            &session.hint_icon_arrow,
        );
    }
    // Hover label on a tool: its name and the number key that picks it.
    if let Some(index) = ed.hover_target {
        if let Some(tool) = editor::TOOL_ORDER.get(index) {
            let name = match tool {
                editor::Tool::Pen => i18n::t("editor.tool.pen"),
                editor::Tool::Arrow => i18n::t("editor.tool.arrow"),
                editor::Tool::Rect => i18n::t("editor.tool.rect"),
                editor::Tool::Text => i18n::t("editor.tool.text"),
                editor::Tool::Blur => i18n::t("editor.tool.blur"),
            };
            let text = format!("{} ({})", name, index + 1);
            draw_tool_tip(session, win, dc, &shifted, index, &text);
        } else if index == editor::UPLOAD_ITEM {
            let text = i18n::t("editor.tool.upload");
            draw_tool_tip(session, win, dc, &shifted, index, &text);
        } else if index == editor::CONFIRM_ITEM {
            let text = confirm_tooltip();
            draw_tool_tip(session, win, dc, &shifted, index, &text);
        } else if index == editor::CANCEL_ITEM {
            let text = i18n::t("editor.tool.cancel");
            draw_tool_tip(session, win, dc, &shifted, index, &text);
        }
    }
}

/// One pixel-wide dashed edge along a horizontal or vertical line.
fn draw_dashed_edge(
    dc: HDC,
    horizontal: bool,
    start: i32,
    end: i32,
    fixed: i32,
    dash: i32,
    gap: i32,
    color: u32,
) {
    let mut pos = start;
    while pos < end {
        let stop = (pos + dash).min(end);
        let rect = if horizontal {
            RECT {
                left: pos,
                top: fixed,
                right: stop,
                bottom: fixed + 1,
            }
        } else {
            RECT {
                left: fixed,
                top: pos,
                right: fixed + 1,
                bottom: stop,
            }
        };
        gdi::fill(dc, rect, color);
        pos += dash + gap;
    }
}

/// Small label above the toolbar naming the hovered tool.
fn draw_tool_tip(
    session: &Session,
    win: &OverlayWin,
    dc: HDC,
    layout: &editor::Layout,
    index: usize,
    text: &str,
) {
    let colors = bar_colors();
    let label = colors.text.to_gdi();
    let border_ink = colors.border.to_gdi();
    let bg = colors.bg.to_gdi();
    let s = session.hint_scale;
    let px = |v: f32| (v * s).round() as i32;
    let (tw, th) = session.hint_font.measure(dc, text);
    let pad_h = px(10.0);
    let pad_v = px(5.0);
    let pill_w = tw + pad_h * 2;
    let pill_h = th + pad_v * 2;
    let gap = px(8.0);
    let bar = layout.bar;
    let center = |rect: RECT| (rect.left + rect.right) / 2;
    let anchor = match index {
        editor::UPLOAD_ITEM => center(layout.upload),
        editor::CONFIRM_ITEM => center(layout.confirm),
        editor::CANCEL_ITEM => center(layout.cancel),
        _ => layout
            .tools
            .get(index)
            .map(|(_, r)| center(*r))
            .unwrap_or(center(bar)),
    };
    let (w, h) = win.size;
    let left = (anchor - pill_w / 2).clamp(4, (w - pill_w - 4).max(4));
    let top = if bar.top - gap - pill_h >= 4 {
        bar.top - gap - pill_h
    } else {
        (bar.bottom + gap).min(h - pill_h - 4)
    };
    let pill = RECT {
        left,
        top,
        right: left + pill_w,
        bottom: top + pill_h,
    };
    let ring = RECT {
        left: left - 1,
        top: top - 1,
        right: left + pill_w + 1,
        bottom: top + pill_h + 1,
    };
    win.back.fill_round_aa(ring, border_ink, pill_h as f32 / 2.0 + 1.0);
    win.back.fill_round_aa(pill, bg, pill_h as f32 / 2.0);
    session.hint_font.draw(
        dc,
        text,
        RECT {
            left: pill.left + pad_h,
            top: pill.top + pad_v,
            right: pill.right - pad_h,
            bottom: pill.bottom - pad_v,
        },
        label,
        false,
    );
}


fn shift_rect(rect: RECT, dx: i32, dy: i32) -> RECT {
    RECT {
        left: rect.left + dx,
        top: rect.top + dy,
        right: rect.right + dx,
        bottom: rect.bottom + dy,
    }
}

/// The hint bar: short icon + label pairs, one per action, with the key you
/// would press shown as a chip. Everything is measured so the bar fits the
/// longest translation.
fn draw_hints(session: &Session, win: &OverlayWin, dc: HDC, width: i32) {
    let colors = bar_colors();
    let label = colors.muted.mix(colors.text, 0.35).to_gdi();
    let key_ink = colors.muted.to_gdi();
    let border_ink = colors.border.to_gdi();
    let bg = colors.bg.to_gdi();
    let chip_ink = colors.border_soft.to_gdi();
    let divider = colors.border_soft.to_gdi();
    let icon_ink = colors.text.to_gdi();

    let s = session.hint_scale;
    let px = |v: f32| (v * s).round() as i32;

    struct Item {
        icon: Option<char>,
        label: String,
        key: Option<String>,
    }

    let items = [
        Item {
            icon: crate::icons::glyph("mouse-pointer-2"),
            label: i18n::t("overlay.hint.drag"),
            key: None,
        },
        Item {
            icon: crate::icons::glyph("app-window"),
            label: i18n::t("overlay.hint.window"),
            key: None,
        },
        Item {
            icon: crate::icons::glyph("monitor"),
            label: i18n::t("overlay.hint.fullscreen"),
            key: None,
        },
        Item {
            icon: None,
            label: i18n::t("overlay.hint.cancel"),
            key: Some("Esc".to_string()),
        },
    ];

    let icon_gap = px(9.0);
    let key_gap = px(8.0);
    let divider_gap = px(15.0);
    let pad = px(18.0);
    let chip_h = px(24.0);
    let chip_pad = px(8.0);

    let mut widths = Vec::with_capacity(items.len());
    for item in &items {
        let mut item_w = 0;
        if let Some(icon) = item.icon {
            let (iw, _) = session.hint_icon.measure(dc, &icon.to_string());
            item_w += iw + icon_gap;
        }
        if let Some(key) = &item.key {
            let (kw, _) = session.hint_key.measure(dc, key);
            item_w += kw + chip_pad * 2 + key_gap;
        }
        let (lw, _) = session.hint_font.measure(dc, &item.label);
        widths.push(item_w + lw);
    }

    let dividers = items.len() as i32 - 1;
    let total = (widths.iter().sum::<i32>() + dividers * (divider_gap * 2 + 1) + pad * 2)
        .min(width - px(24.0));
    let bar_h = px(46.0);

    let top = px(34.0);
    let bar = RECT {
        left: (width - total) / 2,
        top,
        right: (width + total) / 2,
        bottom: top + bar_h,
    };
    let ring = RECT {
        left: bar.left - 1,
        top: bar.top - 1,
        right: bar.right + 1,
        bottom: bar.bottom + 1,
    };
    win.back.fill_round_aa(ring, border_ink, 14.0 * s + 1.0);
    win.back.fill_round_aa(bar, bg, 14.0 * s);

    let mid = (bar.top + bar.bottom) / 2;
    let mut x = bar.left + pad;
    for (index, item) in items.iter().enumerate() {
        if let Some(icon) = item.icon {
            let text = icon.to_string();
            let (iw, ih) = session.hint_icon.measure(dc, &text);
            let icon_top = mid - ih / 2;
            session.hint_icon.draw(
                dc,
                &text,
                RECT {
                    left: x,
                    top: icon_top,
                    right: x + iw,
                    bottom: icon_top + ih,
                },
                icon_ink,
                false,
            );
            x += iw + icon_gap;
        }

        if let Some(key) = &item.key {
            let (kw, _) = session.hint_key.measure(dc, key);
            let chip_top = mid - chip_h / 2;
            let chip = RECT {
                left: x,
                top: chip_top,
                right: x + kw + chip_pad * 2,
                bottom: chip_top + chip_h,
            };
            let chip_rim = RECT {
                left: chip.left - 1,
                top: chip.top - 1,
                right: chip.right + 1,
                bottom: chip.bottom + 1,
            };
            win.back.fill_round_aa(chip_rim, chip_ink, 7.0 * s + 1.0);
            win.back.fill_round_aa(chip, bg, 7.0 * s);
            session.hint_key.draw(dc, key, chip, key_ink, true);
            x = chip.right + key_gap;
        }

        let (lw, lh) = session.hint_font.measure(dc, &item.label);
        let label_top = mid - lh / 2;
        session.hint_font.draw(
            dc,
            &item.label,
            RECT {
                left: x,
                top: label_top,
                right: x + lw,
                bottom: label_top + lh,
            },
            label,
            false,
        );
        x += lw;

        if index + 1 < items.len() {
            let divider_x = x + divider_gap;
            gdi::fill(
                dc,
                RECT {
                    left: divider_x,
                    top: mid - px(9.0),
                    right: divider_x + 1,
                    bottom: mid + px(9.0),
                },
                divider,
            );
            x = divider_x + 1 + divider_gap;
        }
    }
}

fn top_level_rects() -> Vec<RectI> {
    let mut list: Vec<RectI> = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(enum_window), LPARAM(&mut list as *mut _ as isize));
    }
    list
}

unsafe extern "system" fn enum_window(hwnd: HWND, lparam: LPARAM) -> BOOL {
    unsafe {
        let list = &mut *(lparam.0 as *mut Vec<RectI>);
        if !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
            return TRUE;
        }
        let mut cloaked = 0u32;
        let _ = DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            &mut cloaked as *mut _ as *mut core::ffi::c_void,
            std::mem::size_of::<u32>() as u32,
        );
        if cloaked != 0 {
            return TRUE;
        }
        let mut rect = RECT::default();
        let visible = DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            &mut rect as *mut _ as *mut core::ffi::c_void,
            std::mem::size_of::<RECT>() as u32,
        )
        .is_ok()
            && rect.right > rect.left
            && rect.bottom > rect.top;
        if !visible && GetWindowRect(hwnd, &mut rect).is_err() {
            return TRUE;
        }
        let r = RectI::from_win32(rect);
        if r.w > 2 && r.h > 2 {
            list.push(r);
        }
        TRUE
    }
}