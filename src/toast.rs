//! Custom notification: a rounded pill at the bottom centre of the screen.
//!
//! Reuses the panel's Direct2D renderer, so it gets the same look: per-pixel
//! alpha (smooth corners), the same palette and the same text stack. The
//! window never activates, so it cannot steal focus from whatever you are
//! doing when the screenshot lands.

use std::cell::RefCell;
use std::time::Instant;

use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::InvalidateRect;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, PCWSTR, w};

use crate::panel::render::{Font, Rect, Renderer};
use crate::panel::ui::TEXT_FAMILY;
use crate::panel::palette;
use crate::theme::{Palette, Rgba};
use crate::{monitor, state};

const CLASS: PCWSTR = w!("clipo.toast");
const TIMER: usize = 9;

const HEIGHT: f32 = 56.0;
const PADDING: f32 = 16.0;
const ICON: f32 = 26.0;
const GAP: f32 = 12.0;
const RADIUS: f32 = 18.0;

/// The card itself is half transparent; text and icons stay solid so they
/// remain readable.
// Mostly opaque so text stays readable over bright windows, with a little
// of the desktop still showing through.
const SURFACE_ALPHA: f32 = 0.62;
const FADE_IN: f32 = 0.14;
const HOLD: f32 = 2.2;
const FADE_OUT: f32 = 0.20;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Success,
    Error,
    Info,
}

struct Toast {
    hwnd: HWND,
    renderer: Renderer,
    kind: Kind,
    title: String,
    detail: String,
    width: f32,
    started: Instant,
    visible: bool,
}

thread_local! {
    static TOAST: RefCell<Option<Toast>> = const { RefCell::new(None) };
}

/// Show a notification. Silently does nothing when notifications are off.
pub fn show(kind: Kind, title: &str, detail: Option<&str>) {
    if !state::with(|s| s.settings.show_toast) {
        return;
    }

    if TOAST.with(|cell| cell.borrow().is_none()) && !create() {
        return;
    }

    let width = TOAST.with(|cell| {
        let mut guard = cell.borrow_mut();
        let Some(toast) = guard.as_mut() else {
            return None;
        };
        toast.kind = kind;
        toast.title = title.to_string();
        toast.detail = detail.unwrap_or_default().to_string();
        toast.started = Instant::now();
        toast.visible = true;

        let palette = palette();
        let title_font = Font::new(TEXT_FAMILY, 13.0).bold();
        let detail_font = Font::new(TEXT_FAMILY, 11.0);
        let (title_w, _) = toast.renderer.measure(&toast.title, &title_font, 600.0);
        let (detail_w, _) = if toast.detail.is_empty() {
            (0.0, 0.0)
        } else {
            toast.renderer.measure(&toast.detail, &detail_font, 600.0)
        };
        let text_right = PADDING + ICON + GAP + title_w.max(detail_w).min(360.0) + PADDING;
        let width = text_right.max(200.0).min(PADDING + ICON + GAP + 360.0 + PADDING);
        toast.width = width;
        let _ = palette;
        Some(width)
    });

    let Some(width) = width else {
        return;
    };

    // Geometry and showing happen outside the borrow: those calls can dispatch
    // a paint straight back into this module.
    let hwnd = TOAST.with(|cell| cell.borrow().as_ref().map(|t| t.hwnd));
    let Some(hwnd) = hwnd else {
        return;
    };

    let scale = crate::monitor::primary().map(|m| m.scale()).unwrap_or(1.0);
    let px_w = (width * scale).round() as i32;
    let px_h = (HEIGHT * scale).round() as i32;
    let work = crate::monitor::primary()
        .map(|m| m.work)
        .unwrap_or(monitor::RectI::new(0, 0, 1920, 1080));
    let x = work.x + (work.w - px_w) / 2;
    let y = work.y + work.h - px_h - (40.0 * scale) as i32;

    TOAST.with(|cell| {
        if let Some(toast) = cell.borrow_mut().as_mut() {
            toast.renderer.resize(px_w as u32, px_h as u32);
        }
    });

    unsafe {
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            x,
            y,
            px_w,
            px_h,
            SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        SetTimer(Some(hwnd), TIMER, 15, None);
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
}

fn create() -> bool {
    unsafe {
        let Ok(hinstance) = GetModuleHandleW(None) else {
            return false;
        };

        static REGISTERED: std::sync::Once = std::sync::Once::new();
        REGISTERED.call_once(|| {
            let wc = WNDCLASSW {
                lpfnWndProc: Some(wndproc),
                hInstance: hinstance.into(),
                lpszClassName: CLASS,
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                ..Default::default()
            };
            RegisterClassW(&wc);
        });

        let scale = crate::monitor::primary().map(|m| m.scale()).unwrap_or(1.0);
        let px_w = (320.0 * scale).round() as i32;
        let px_h = (HEIGHT * scale).round() as i32;

        let created = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_LAYERED | WS_EX_NOACTIVATE,
            CLASS,
            &HSTRING::from("clipo"),
            WS_POPUP,
            0,
            0,
            px_w,
            px_h,
            None,
            None,
            Some(hinstance.into()),
            None,
        );
        let Ok(hwnd) = created else {
            crate::controller::trace("toast: CreateWindowExW failed");
            return false;
        };

        let Ok(mut renderer) = Renderer::new(hwnd) else {
            crate::controller::trace("toast: renderer failed");
            let _ = DestroyWindow(hwnd);
            return false;
        };
        renderer.set_dpi(scale * 96.0);
        renderer.resize(px_w as u32, px_h as u32);

        TOAST.with(|cell| {
            *cell.borrow_mut() = Some(Toast {
                hwnd,
                renderer,
                kind: Kind::Info,
                title: String::new(),
                detail: String::new(),
                width: 320.0,
                started: Instant::now(),
                visible: false,
            });
        });
        true
    }
}

fn kind_color(kind: Kind, palette: &Palette) -> Rgba {
    match kind {
        Kind::Success => Rgba::rgb(0x3FB950),
        Kind::Error => palette.danger,
        Kind::Info => palette.info,
    }
}

fn kind_glyph(kind: Kind) -> &'static str {
    match kind {
        Kind::Success => "check",
        Kind::Error => "alert-circle",
        Kind::Info => "info",
    }
}

fn paint(hwnd: HWND) {
    TOAST.with(|cell| {
        let mut guard = cell.borrow_mut();
        let Some(toast) = guard.as_mut() else {
            return;
        };
        if toast.hwnd != hwnd {
            return;
        }

        let palette = palette();
        let accent = kind_color(toast.kind, &palette);
        let width = toast.width;
        let root = Rect::new(0.0, 0.0, width, HEIGHT);
        let title = toast.title.clone();
        let detail = toast.detail.clone();

        let renderer = &mut toast.renderer;
        renderer.begin();
        renderer.clear(Rgba::transparent());
        renderer.fill_round(root, RADIUS, palette.surface.alpha(SURFACE_ALPHA));
        renderer.stroke_round(
            root.inset(0.5),
            (RADIUS - 0.5).max(0.0),
            1.0,
            palette.border.alpha(0.22),
        );

        let disc = Rect::new(PADDING, (HEIGHT - ICON) / 2.0, ICON, ICON);
        renderer.fill_round(disc, ICON / 2.0, accent.alpha(0.16));
        renderer.icon(kind_glyph(toast.kind), disc, 14.0, accent);

        let text_x = PADDING + ICON + GAP;
        let text_w = (width - text_x - PADDING).max(20.0);
        if detail.is_empty() {
            renderer.text(
                &title,
                Font::new(TEXT_FAMILY, 13.0).bold(),
                Rect::new(text_x, (HEIGHT - 18.0) / 2.0, text_w, 18.0),
                palette.text,
            );
        } else {
            renderer.text(
                &title,
                Font::new(TEXT_FAMILY, 13.0).bold(),
                Rect::new(text_x, 9.0, text_w, 18.0),
                palette.text,
            );
            renderer.text(
                &detail,
                Font::new(TEXT_FAMILY, 11.0),
                Rect::new(text_x, 28.0, text_w, 16.0),
                palette.text.alpha(0.82),
            );
        }

        renderer.end();
    });
}

fn tick(hwnd: HWND) {
    let mut done = false;
    TOAST.with(|cell| {
        let mut guard = cell.borrow_mut();
        let Some(toast) = guard.as_mut() else {
            return;
        };
        let elapsed = toast.started.elapsed().as_secs_f32();
        let total = FADE_IN + HOLD + FADE_OUT;
        let alpha = if elapsed < FADE_IN {
            elapsed / FADE_IN
        } else if elapsed < FADE_IN + HOLD {
            1.0
        } else {
            1.0 - (elapsed - FADE_IN - HOLD) / FADE_OUT
        }
        .clamp(0.0, 1.0);

        toast.renderer.set_window_alpha((alpha * 255.0) as u8);
        if elapsed >= total {
            done = true;
        }
    });

    let _ = unsafe { InvalidateRect(Some(hwnd), None, false) };

    if done {
        unsafe {
            let _ = KillTimer(Some(hwnd), TIMER);
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
        TOAST.with(|cell| {
            if let Some(toast) = cell.borrow_mut().as_mut() {
                toast.visible = false;
            }
        });
    }
}

fn hide(hwnd: HWND) {
    unsafe {
        let _ = KillTimer(Some(hwnd), TIMER);
        let _ = ShowWindow(hwnd, SW_HIDE);
    }
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_ERASEBKGND => LRESULT(1),
            WM_PAINT => {
                let _ = windows::Win32::Graphics::Gdi::ValidateRect(Some(hwnd), None);
                paint(hwnd);
                LRESULT(0)
            }
            WM_TIMER => {
                tick(hwnd);
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                hide(hwnd);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}
