//! Tray flyout: borderless Win32 window painted with Direct2D.
//!
//! Two pages share one window: a home view with quick actions and recent
//! captures, and a settings view. Painting is immediate-mode; clicks are
//! resolved afterwards from the hit rectangles recorded while painting.
//!
//! Rule of thumb: never call Win32 from inside a `PANEL.with` borrow. Those
//! calls can dispatch messages straight back into this file, and a re-entrant
//! `borrow_mut` is a panic.

pub(crate) mod render;
pub(crate) mod ui;

use std::cell::RefCell;
use std::time::Instant;

use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::ID2D1Bitmap;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::{BeginPaint, EndPaint, InvalidateRect, PAINTSTRUCT};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::GetKeyState;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, PCWSTR, Result, w};

use crate::app::Command;
use crate::storage::{BlurStyle, ImageFormat, Settings, UploadSite, VideoQuality};
use crate::{autostart, files, hotkeys, i18n, state, storage, theme};
use render::{Font, Rect, Renderer};
use ui::{DISPLAY_FAMILY, TEXT_FAMILY, Ui};

pub const PANEL_W: f32 = 380.0;
pub const PANEL_H: f32 = 600.0;
/// Corner radius of the window outline, in DIPs.
const RADIUS: f32 = 16.0;
/// Height of the wordmark in the header, in DIPs.
const LOGO_HEIGHT: f32 = 21.0;
/// The wordmark itself, baked into the binary.
const LOGO: &[u8] = include_bytes!("../../assets/logo.png");
const HOME_THUMB_W: f32 = 162.0;
const HOME_THUMB_H: f32 = 86.0;
const HOME_GAP: f32 = 8.0;
const HOME_GRID_TOP: f32 = 280.0;
const HOME_SLOTS: usize = 6;

/// Never let the panel take more than the work area minus a margin.
fn panel_height(scale: f32) -> f32 {
    let work = crate::monitor::primary()
        .map(|m| m.work)
        .unwrap_or(crate::monitor::RectI::new(0, 0, 1920, 1080));
    let available = (work.h as f32 - 24.0 * scale) / scale;
    PANEL_H.min(available).max(320.0)
}

const CLASS: PCWSTR = w!("clipo.panel");
const TIMER_ANIM: usize = 1;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Page {
    Home,
    Welcome,
    Settings,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Confirm {
    Settings,
    Hotkeys,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ColorField {
    Accent,
    Background,
}

struct HexEdit {
    field: ColorField,
    buf: String,
    fresh: bool,
}

/// Language select-menu flags (Twemoji Mozilla colour glyphs).
const FLAG_EN: &str = "\u{1F1FA}\u{1F1F8}";
const FLAG_TR: &str = "\u{1F1F9}\u{1F1F7}";

const ACCENT_PRESETS: [&str; 8] = [
    "#F08A5D", // coral
    "#E6A23C", // amber
    "#4CAF7A", // green
    "#2BB6A8", // teal
    "#5B8DEF", // blue
    "#A875E8", // purple
    "#E56B9A", // pink
    "#E0564E", // red (default)
];

const BACKGROUND_PRESETS: [&str; 8] = [
    "#221E18", // graphite
    "#1B1B1F", // charcoal
    "#101827", // midnight
    "#12233A", // navy
    "#14261D", // forest
    "#25182A", // plum (default dark top)
    "#2A141A", // wine
    "#1E242A", // slate
];

#[derive(Clone, Copy, PartialEq, Debug)]
struct CtxMenu {
    index: usize,
    x: f32,
    y: f32,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Select {
    Language,
    Blur,
    Format,
    Filename,
    Quality,
    UploadSite,
}

impl Select {
    const fn index(self) -> usize {
        match self {
            Select::Language => 0,
            Select::Blur => 1,
            Select::Format => 2,
            Select::Filename => 3,
            Select::Quality => 4,
            Select::UploadSite => 5,
        }
    }
}

const SELECT_COUNT: usize = Select::UploadSite.index() + 1;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Bind {
    Area,
    Fullscreen,
    Panel,
    Record,
}

fn bind_value<'a>(hotkeys: &'a storage::HotkeyConfig, bind: Bind) -> &'a str {
    match bind {
        Bind::Area => &hotkeys.capture_area,
        Bind::Fullscreen => &hotkeys.capture_fullscreen,
        Bind::Panel => &hotkeys.open_panel,
        Bind::Record => &hotkeys.record_area,
    }
}

fn bind_slot<'a>(hotkeys: &'a mut storage::HotkeyConfig, bind: Bind) -> &'a mut String {
    match bind {
        Bind::Area => &mut hotkeys.capture_area,
        Bind::Fullscreen => &mut hotkeys.capture_fullscreen,
        Bind::Panel => &mut hotkeys.open_panel,
        Bind::Record => &mut hotkeys.record_area,
    }
}

/// Bind a key combination to one action. If another action already uses the
/// same keys they swap: the other action takes this action's previous keys
/// (which may be empty), so no two actions ever share a combination.
fn assign_binding(bind: Bind, spec: String) {
    update(|s| {
        let previous = bind_value(&s.hotkeys, bind).to_string();
        let conflict = [Bind::Area, Bind::Fullscreen, Bind::Panel, Bind::Record]
            .into_iter()
            .find(|&other| {
                other != bind && hotkeys::same_binding(bind_value(&s.hotkeys, other), &spec)
            });
        if let Some(other) = conflict {
            *bind_slot(&mut s.hotkeys, other) = previous;
        }
        *bind_slot(&mut s.hotkeys, bind) = spec;
    });
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Hit {
    CaptureArea,
    CaptureFullscreen,
    OpenFolder,
    OpenRecordings,
    SelectLanguage,
    SelectBlur,
    SelectFormat,
    SelectFilename,
    SelectQuality,
    SelectUploadSite,
    SelectPanel,
    SiteCatbox,
    SiteZeroXZero,
    SiteImgBB,
    SiteImgur,
    ToggleAutoUpload,
    ImgurClientId,
    Record,
    Settings,
    Help,
    StarGithub,
    Home,
    WelcomeDone,
    LangEn,
    LangTr,
    AccentHex,
    AccentPreset(usize),
    BackgroundHex,
    BackgroundPreset(usize),
    ToggleCopy,
    ToggleSave,
    ToggleCursor,
    BlurPixelate,
    BlurGaussian,
    ToggleSound,
    SoundVolume,
    ToggleToast,
    ToggleAutostart,
    ToggleSnippingTool,
    PatternShort,
    PatternLong,
    PatternPlain,
    FormatPng,
    FormatJpeg,
    QualityLow,
    QualityMedium,
    QualityHigh,
    JpegQuality,
    GaussianDensity,
    Recent(usize),
    RecentReveal(usize),
    CtxOpen(usize),
    CtxCopy(usize),
    CtxCopyLink(usize),
    CtxUpload(usize),
    CtxDelete(usize),
    CtxPanel,
    BindArea,
    BindFullscreen,
    BindPanel,
    BindRecord,
    ClearBindArea,
    ClearBindFullscreen,
    ClearBindPanel,
    ClearBindRecord,
    ResetHotkeys,
    ResetSettings,
    CheckUpdates,
    ConfirmOk,
    ConfirmCancel,
    HistMinus,
    HistPlus,
    ToggleAutoDelete,
    RetMinus,
    RetPlus,
}

pub struct Panel {
    hwnd: HWND,
    renderer: Renderer,
    scale: f32,
    visible: bool,
    page: Page,
    scroll: f32,
    scroll_target: f32,
    max_scroll: f32,
    hits: Vec<(Hit, Rect)>,
    thumbs: std::collections::HashMap<String, Option<ID2D1Bitmap>>,
    logo: Option<ID2D1Bitmap>,
    logo_width: f32,
    hover: Option<Hit>,
    drag: Option<Hit>,
    /// The page being left, kept as a framebuffer copy so it can slide away
    /// while the new page fades up underneath. Freed when the transition ends.
    page_snapshot: Option<Vec<u8>>,
    page_t: f32,
    page_dir: f32,
    anims: ui::Anims,
    mouse: (f32, f32),
    dip_height: f32,
    open: f32,
    last_tick: Instant,
    shown_at: Instant,
    hidden_at: Instant,
    base: (i32, i32),
    /// Last position/size given to SetWindowPos, so idle animation ticks do
    /// not re-place the layered window for nothing.
    placed: (i32, i32, i32, i32),
    /// Cached (images, videos) bytes for the Home footer; cleared on repaint
    /// triggers so changes to the folder, pattern or files show up.
    saved_sizes: Option<(u64, u64)>,
    listening: Option<Bind>,
    /// A confirmation card is open for settings or key bindings reset.
    confirm: Option<Confirm>,
    /// Which settings select menu is open, if any.
    open_select: Option<Select>,
    /// Right-click context menu for a recent capture.
    ctx_menu: Option<CtxMenu>,
    /// Inline hex color editing for the accent field.
    hex_edit: Option<HexEdit>,
    /// Inline Imgur Client-ID editing.
    client_edit: Option<(String, bool)>,
}

thread_local! {
    static PANEL: RefCell<Option<Panel>> = const { RefCell::new(None) };
}

// ---------------------------------------------------------------------------
// Lifecycle
// ---------------------------------------------------------------------------

pub fn toggle() {
    let visible = PANEL.with(|cell| {
        let mut slot = cell.borrow_mut();
        if slot.is_none() {
            *slot = unsafe { Panel::create().ok() };
        }
        slot.as_ref().map(|p| p.visible).unwrap_or(false)
    });
    if visible {
        hide();
    } else {
        // Clicking the tray icon while open first blurs (and hides) the panel,
        // then delivers the click. Ignore that echoed toggle.
        let just_hidden = PANEL.with(|cell| {
            cell.borrow()
                .as_ref()
                .map(|p| p.hidden_at.elapsed().as_millis() < 250)
                .unwrap_or(false)
        });
        if !just_hidden {
            show();
        }
    }
}

pub fn show() {
    let history_changed = crate::retention::prune_missing_history();
    let Some((hwnd, width, height, base)) = PANEL.with(|cell| {
        cell.borrow().as_ref().map(|p| {
            let width = (PANEL_W * p.scale).round() as i32;
            let height = (p.dip_height * p.scale).round() as i32;
            (p.hwnd, width, height, anchor_position(width, height))
        })
    }) else {
        return;
    };

    unsafe {
        // Start fully transparent so the flyout fades in instead of popping.
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            base.0,
            base.1 + 14,
            width,
            height,
            SWP_SHOWWINDOW | SWP_NOACTIVATE,
        );
        let _ = SetForegroundWindow(hwnd);
    }

    PANEL.with(|cell| {
        if let Some(panel) = cell.borrow_mut().as_mut() {
            panel.visible = true;
            panel.open = 0.0;
            panel.shown_at = Instant::now();
            panel.base = base;
            panel.listening = None;
            panel.last_tick = Instant::now();
            panel.anims = ui::Anims::new();
            panel.confirm = None;
            panel.open_select = None;
            panel.ctx_menu = None;
            panel.hex_edit = None;
            panel.client_edit = None;
            panel.saved_sizes = None;
            if history_changed {
                panel.thumbs.clear();
            }
        }
    });

    fine_timer(true);
    unsafe {
        SetTimer(Some(hwnd), TIMER_ANIM, 15, None);
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
}

pub fn open_settings() {
    let missing = PANEL.with(|cell| cell.borrow().is_none());
    if missing {
        PANEL.with(|cell| {
            let mut slot = cell.borrow_mut();
            if slot.is_none() {
                *slot = unsafe { Panel::create().ok() };
            }
        });
    }
    PANEL.with(|cell| {
        if let Some(panel) = cell.borrow_mut().as_mut() {
            panel.page = Page::Settings;
            panel.scroll = 0.0;
            panel.scroll_target = 0.0;
            panel.confirm = None;
            panel.hex_edit = None;
            panel.client_edit = None;
        }
    });
    show();
}

pub fn open_welcome() {
    let missing = PANEL.with(|cell| cell.borrow().is_none());
    if missing {
        PANEL.with(|cell| {
            let mut slot = cell.borrow_mut();
            if slot.is_none() {
                *slot = unsafe { Panel::create().ok() };
            }
        });
    }
    PANEL.with(|cell| {
        if let Some(panel) = cell.borrow_mut().as_mut() {
            panel.page = Page::Welcome;
            panel.scroll = 0.0;
            panel.scroll_target = 0.0;
            panel.confirm = None;
        }
    });
    show();
}

pub fn hide() {
    let Some(hwnd) = PANEL.with(|cell| cell.borrow().as_ref().map(|p| p.hwnd)) else {
        return;
    };
    unsafe {
        let _ = ShowWindow(hwnd, SW_HIDE);
        let _ = KillTimer(Some(hwnd), TIMER_ANIM);
    }
    fine_timer(false);
    PANEL.with(|cell| {
        if let Some(panel) = cell.borrow_mut().as_mut() {
            panel.visible = false;
            panel.hover = None;
            if panel.listening.take().is_some() {
                // Leaving mid-record must not leave global hotkeys disabled.
                Command::EnableHotkeys.post(state::with(|s| s.controller));
            }
            panel.hidden_at = Instant::now();
            // A transition cannot finish while the window is hidden, and its
            // copy would otherwise stay in memory until the next page change.
            panel.page_t = 1.0;
            panel.page_snapshot = None;
            if panel.hex_edit.is_some() {
                commit_hex_edit(panel);
            }
            if panel.client_edit.is_some() {
                commit_client_edit(panel);
            }
            panel.confirm = None;
            panel.open_select = None;
            panel.ctx_menu = None;
            panel.hex_edit = None;
            panel.client_edit = None;
        }
    });
}

impl Panel {
    unsafe fn create() -> Result<Self> {
        let hinstance = unsafe { GetModuleHandleW(None)? };

        static REGISTERED: std::sync::Once = std::sync::Once::new();
        REGISTERED.call_once(|| unsafe {
            let wc = WNDCLASSW {
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(wndproc),
                hInstance: hinstance.into(),
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                lpszClassName: CLASS,
                ..Default::default()
            };
            RegisterClassW(&wc);
        });

        let scale = crate::monitor::primary().map(|m| m.scale()).unwrap_or(1.0);
        let dip_height = panel_height(scale);
        let width = (PANEL_W * scale).round() as i32;
        let height = (dip_height * scale).round() as i32;
        let base = anchor_position(width, height);

        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_LAYERED,
                CLASS,
                &HSTRING::from("clipo"),
                WS_POPUP,
                base.0,
                base.1,
                width,
                height,
                None,
                None,
                Some(hinstance.into()),
                None,
            )?
        };

        // One source of truth for pixels: the monitor we anchor to. The shell
        // APIs disagree about DPI here, so we do not ask them again.
        let width = (PANEL_W * scale).round() as i32;
        let height = (dip_height * scale).round() as i32;
        let (x, y) = anchor_position(width, height);
        unsafe {
            let _ = SetWindowPos(hwnd, None, x, y, width, height, SWP_NOZORDER | SWP_NOACTIVATE);
        }

        let mut renderer = unsafe { Renderer::new(hwnd)? };
        renderer.set_dpi(scale * 96.0);
        renderer.resize(width as u32, height as u32);
        unsafe {
            apply_chrome(hwnd);
        }

        Ok(Self {
            hwnd,
            renderer,
            scale,
            dip_height: panel_height(scale),
            visible: false,
            page: Page::Home,
            scroll: 0.0,
            scroll_target: 0.0,
            max_scroll: 0.0,
            hits: Vec::new(),
            thumbs: std::collections::HashMap::new(),
            logo: None,
            logo_width: 0.0,
            hover: None,
            drag: None,
            page_snapshot: None,
            page_t: 1.0,
            page_dir: 1.0,
            anims: ui::Anims::new(),
            mouse: (-1.0, -1.0),
            open: 0.0,
            last_tick: Instant::now(),
            shown_at: Instant::now(),
            // Old enough that the very first toggle is never mistaken for the
            // echo of a blur-triggered hide.
            hidden_at: Instant::now() - std::time::Duration::from_secs(60),
            base,
            placed: (i32::MIN, i32::MIN, 0, 0),
            saved_sizes: None,
            listening: None,
            confirm: None,
            open_select: None,
            ctx_menu: None,
            hex_edit: None,
            client_edit: None,
        })
    }

    fn thumb(&mut self, path: &str) -> Option<ID2D1Bitmap> {
        if let Some(cached) = self.thumbs.get(path) {
            return cached.clone();
        }
        if self.thumbs.len() > 24 {
            self.thumbs.clear();
        }
        let scale = self.scale;
        let bitmap = self.renderer.load_thumb(
            path,
            (HOME_THUMB_W * scale).round() as u32,
            (HOME_THUMB_H * scale).round() as u32,
            10.0 * scale,
        );
        self.thumbs.insert(path.to_string(), bitmap.clone());
        bitmap
    }

    fn hit_at(&self, x: f32, y: f32) -> Option<Hit> {
        self.hits
            .iter()
            .rev()
            .find(|(_, rect)| rect.contains(x, y))
            .map(|(hit, _)| *hit)
    }

    fn paint(&mut self) {
        let palette = palette();
        self.hits.clear();

        let root = Rect::new(0.0, 0.0, PANEL_W, self.dip_height);
        let page = self.page;
        let scroll = self.scroll;
        let mouse = self.mouse;
        let listening = self.listening;

        // The wordmark is tinted with the palette text colour, so it only
        // needs building once.
        if self.logo.is_none() {
            let target_h = (LOGO_HEIGHT * self.scale).round() as u32;
            if let Some((bitmap, width)) = self.renderer.load_logo(LOGO, target_h, palette.text) {
                self.logo = Some(bitmap);
                self.logo_width = width as f32 / self.scale;
            }
        }

        self.renderer.begin();
        self.renderer.clear(crate::theme::Rgba::transparent());

        // The page on its way in slides over the page being left, which stays
        // still underneath it. One move, no double motion.
        let slide = if self.page_t < 1.0 {
            let eased = ui::ease_out(self.page_t);
            self.page_dir * (1.0 - eased) * 14.0 * self.scale
        } else {
            0.0
        };
        self.renderer.set_translate(slide);
        self.renderer
            .fill_round_vertical(root, RADIUS, palette.bg_top, palette.bg);
        self.renderer.stroke_round(
            root.inset(0.5),
            (RADIUS - 0.5).max(0.0),
            1.0,
            palette.border,
        );
        let history: Vec<(String, u32, u32, storage::HistoryKind, Option<u32>, u64)> =
            state::with(|s| {
                s.history
                    .iter()
                    .take(HOME_SLOTS)
                    .map(|e| {
                        (
                            e.path.clone(),
                            e.width,
                            e.height,
                            e.kind,
                            e.duration_secs,
                            e.size_bytes,
                        )
                    })
                    .collect()
            });
        let thumbs: Vec<Option<ID2D1Bitmap>> = if page == Page::Home {
            history
                .iter()
                .map(|(p, _, _, _, _, _)| self.thumb(p))
                .collect()
        } else {
            Vec::new()
        };
        let saved_sizes = if page == Page::Home {
            *self
                .saved_sizes
                .get_or_insert_with(crate::retention::saved_sizes)
        } else {
            (0, 0)
        };

        let open_select = self.open_select;
        let ctx_menu = self.ctx_menu;
        let hex_edit = self
            .hex_edit
            .as_ref()
            .map(|e| (e.field, e.buf.clone(), e.fresh));
        let client_edit = self
            .client_edit
            .as_ref()
            .map(|(buf, fresh)| (buf.clone(), *fresh));
        let (content_height, select_rects) = {
            let mut ui = Ui {
                r: &mut self.renderer,
                p: palette,
                hits: &mut self.hits,
                anims: &mut self.anims,
                mouse,
                clip: root,
            };
            match page {
                Page::Home => {
                    draw_home(
                        &mut ui,
                        root,
                        &history,
                        &thumbs,
                        saved_sizes,
                        root.height(),
                        self.logo.as_ref(),
                        self.logo_width,
                    );
                    (0.0, [None; SELECT_COUNT])
                }
                Page::Welcome => {
                    draw_welcome(&mut ui, root, self.logo.as_ref(), self.logo_width);
                    (0.0, [None; SELECT_COUNT])
                }
                Page::Settings => draw_settings(
                    &mut ui,
                    root,
                    scroll,
                    listening,
                    open_select,
                    hex_edit
                        .as_ref()
                        .map(|(field, buf, fresh)| (*field, buf.as_str(), *fresh)),
                    client_edit
                        .as_ref()
                        .map(|(buf, fresh)| (buf.as_str(), *fresh)),
                    root.height(),
                ),
            }
        };
        // Put the page being left back underneath, then lay the incoming page
        // on top of it at its shifted position.
        self.renderer.set_translate(0.0);
        if self.confirm.is_none() {
            if let Some(select) = open_select {
                if let Some(anchor) = select_rects[select.index()] {
                    let mut ui = Ui {
                        r: &mut self.renderer,
                        p: palette,
                        hits: &mut self.hits,
                        anims: &mut self.anims,
                        mouse,
                        clip: root,
                    };
                    draw_select_menu(&mut ui, root, select, anchor);
                }
            }
            if let Some(menu) = ctx_menu {
                let mut ui = Ui {
                    r: &mut self.renderer,
                    p: palette,
                    hits: &mut self.hits,
                    anims: &mut self.anims,
                    mouse,
                    clip: root,
                };
                draw_recent_menu(&mut ui, root, menu);
            }
        }
        if let Some(confirm) = self.confirm {
            let mut ui = Ui {
                r: &mut self.renderer,
                p: palette,
                hits: &mut self.hits,
                anims: &mut self.anims,
                mouse,
                clip: root,
            };
            // Confirmation dims the whole page; queued GDI icons would draw
            // after Direct2D and stay bright above the dim and card.
            ui.r.drop_icons_in(root);
            draw_confirm(&mut ui, root, confirm);
        }
        self.renderer.flush();
        if slide != 0.0 {
            let incoming = self.renderer.snapshot();
            if let Some(previous) = self.page_snapshot.take() {
                self.renderer.restore(&previous);
                self.renderer.overlay(&incoming, 0, 255);
                self.page_snapshot = Some(previous);
            }
        }
        self.renderer.present();

        let viewport = self.dip_height - 62.0 - 16.0;
        self.max_scroll = (content_height - viewport).max(0.0);
    }

    /// Mutate panel-local state only, and say what the caller should run next.
    /// Follow the pointer along a slider. The settings file is left alone here;
    /// only the release saves it.
    fn set_slider_at(&mut self, hit: Hit, x: f32) -> bool {
        let Some((_, rect)) = self.hits.iter().find(|(h, _)| *h == hit) else {
            return false;
        };
        let knob = 14.0;
        let left = rect.left + knob / 2.0;
        let width = (rect.width() - knob).max(1.0);
        let progress = ((x - left) / width).clamp(0.0, 1.0);
        let value = (progress * 100.0).round().clamp(1.0, 100.0) as u8;

        let current = state::with(|s| match hit {
            Hit::JpegQuality => s.settings.jpeg_quality,
            Hit::GaussianDensity => s.settings.gaussian_density,
            _ => s.settings.sound_volume,
        });
        if value == current {
            return false;
        }
        state::with(|s| match hit {
            Hit::JpegQuality => s.settings.jpeg_quality = value,
            Hit::GaussianDensity => s.settings.gaussian_density = value,
            _ => s.settings.sound_volume = value,
        });
        true
    }

    /// Note that a page change is starting. The framebuffer still holds the
    /// page being left, so a copy keeps it visible for the slide.
    fn start_page_switch(&mut self, dir: f32) {
        self.page_snapshot = Some(self.renderer.snapshot());
        self.page_t = 0.0;
        self.page_dir = dir;
    }
}

fn select_for_trigger(hit: Hit) -> Option<Select> {
    match hit {
        Hit::SelectLanguage => Some(Select::Language),
        Hit::SelectBlur => Some(Select::Blur),
        Hit::SelectFormat => Some(Select::Format),
        Hit::SelectFilename => Some(Select::Filename),
        Hit::SelectQuality => Some(Select::Quality),
        Hit::SelectUploadSite => Some(Select::UploadSite),
        _ => None,
    }
}

fn option_belongs(select: Select, hit: Hit) -> bool {
    matches!(
        (select, hit),
        (Select::Language, Hit::LangEn | Hit::LangTr)
            | (
                Select::Blur,
                Hit::BlurPixelate | Hit::BlurGaussian
            )
            | (Select::Format, Hit::FormatPng | Hit::FormatJpeg)
            | (
                Select::Filename,
                Hit::PatternShort | Hit::PatternLong | Hit::PatternPlain
            )
            | (
                Select::Quality,
                Hit::QualityLow | Hit::QualityMedium | Hit::QualityHigh
            )
            | (
                Select::UploadSite,
                Hit::SiteCatbox | Hit::SiteZeroXZero | Hit::SiteImgBB | Hit::SiteImgur
            )
    )
}

struct SelectOptions {
    labels: Vec<String>,
    hits: Vec<Hit>,
    selected: usize,
}

fn select_options(select: Select, settings: &Settings) -> SelectOptions {
    match select {
        Select::Language => SelectOptions {
            labels: vec!["English".into(), "Türkçe".into()],
            hits: vec![Hit::LangEn, Hit::LangTr],
            selected: if settings.language == "tr" { 1 } else { 0 },
        },
        Select::Blur => SelectOptions {
            labels: vec![
                i18n::t("settings.blur.pixelate"),
                i18n::t("settings.blur.gaussian"),
            ],
            hits: vec![Hit::BlurPixelate, Hit::BlurGaussian],
            selected: match settings.blur_style {
                BlurStyle::Pixelate => 0,
                BlurStyle::Gaussian => 1,
            },
        },
        Select::Format => SelectOptions {
            labels: vec![
                i18n::t("settings.format.png"),
                i18n::t("settings.format.jpeg"),
            ],
            hits: vec![Hit::FormatPng, Hit::FormatJpeg],
            selected: match settings.image_format {
                ImageFormat::Jpeg => 1,
                ImageFormat::Png => 0,
            },
        },
        Select::Filename => SelectOptions {
            labels: vec![
                "clipo_{date}_{time}".into(),
                "Screenshot {date} {time}".into(),
                "{date}_{time}".into(),
            ],
            hits: vec![Hit::PatternShort, Hit::PatternLong, Hit::PatternPlain],
            selected: match settings.filename_pattern.as_str() {
                "Screenshot {date} {time}" => 1,
                "{date}_{time}" => 2,
                _ => 0,
            },
        },
        Select::Quality => SelectOptions {
            labels: vec![
                i18n::t("settings.quality.low"),
                i18n::t("settings.quality.medium"),
                i18n::t("settings.quality.high"),
            ],
            hits: vec![Hit::QualityLow, Hit::QualityMedium, Hit::QualityHigh],
            selected: match settings.record_quality {
                VideoQuality::Low => 0,
                VideoQuality::Medium => 1,
                VideoQuality::High => 2,
            },
        },
        Select::UploadSite => SelectOptions {
            labels: vec![
                i18n::t("settings.upload_site.catbox"),
                i18n::t("settings.upload_site.zeroxzero"),
                i18n::t("settings.upload_site.imgbb"),
                i18n::t("settings.upload_site.imgur"),
            ],
            hits: vec![
                Hit::SiteCatbox,
                Hit::SiteZeroXZero,
                Hit::SiteImgBB,
                Hit::SiteImgur,
            ],
            selected: match settings.upload_site {
                UploadSite::Catbox => 0,
                UploadSite::ZeroXZero => 1,
                UploadSite::ImgBB => 2,
                UploadSite::Imgur => 3,
            },
        },
    }
}

fn draw_select_menu(ui: &mut Ui<'_, Hit>, root: Rect, select: Select, anchor: Rect) {
    let settings = state::with(|s| s.settings.clone());
    let options = select_options(select, &settings);
    let font = Font::new(TEXT_FAMILY, 12.0);
    let max_label = options
        .labels
        .iter()
        .map(|label| ui.r.measure(label, &font, 1_000.0).0)
        .fold(0.0_f32, f32::max);
    let language_menu = select == Select::Language;
    let menu_w = (max_label
        + 10.0
        + 10.0
        + 22.0
        + 14.0
        + if language_menu { 26.0 } else { 0.0 })
        .clamp(126.0, 220.0);
    let opt_h = 34.0;
    let pad = 4.0;
    let menu_h = options.labels.len() as f32 * opt_h + pad * 2.0;
    let left_min = root.left + 12.0;
    let left_max = root.right - 12.0 - menu_w;
    let x = (anchor.right - menu_w).clamp(left_min, left_max.max(left_min));
    let below = anchor.bottom + 2.0;
    let above = anchor.top - 2.0 - menu_h;
    let y = if below + menu_h <= root.bottom - 10.0 {
        below
    } else if above >= root.top + 10.0 {
        above
    } else {
        (root.bottom - 10.0 - menu_h).max(root.top + 10.0)
    };
    let card = Rect::new(x, y, menu_w, menu_h);
    ui.r.drop_icons_in(card);
    ui.hits.push((Hit::SelectPanel, card));
    ui.r.fill_round(card, 10.0, ui.p.surface);
    ui.r
        .stroke_round(card.inset(0.5), 9.5, 1.0, ui.p.border_strong);

    for (index, label) in options.labels.iter().enumerate() {
        let row = Rect::new(
            card.left + 4.0,
            card.top + pad + index as f32 * opt_h,
            card.width() - 8.0,
            opt_h,
        );
        let hit = options
            .hits
            .get(index)
            .copied()
            .unwrap_or(Hit::SelectPanel);
        let (hovered, t) = ui.interact_at(hit, "select.option", index as u32, row);
        if t > 0.01 || hovered {
            ui.r
                .fill_round(row, 7.0, ui.p.surface.mix(ui.p.surface_hover, t.max(0.6)));
        }
        let selected = index == options.selected;
        let text_font = if selected {
            font.clone().bold()
        } else {
            font.clone()
        };
        let color = if selected {
            ui.p.text
        } else if hovered {
            ui.p.text_muted.mix(ui.p.text, 0.35 + t * 0.65)
        } else {
            ui.p.text_muted
        };
        let text_left = if language_menu {
            let flag = Rect::new(
                row.left + 8.0,
                row.top + (row.height() - 16.0) / 2.0,
                20.0,
                16.0,
            );
            let flag_text = if index == 0 { FLAG_EN } else { FLAG_TR };
            ui.r.text(
                flag_text,
                Font::new(crate::fonts::EMOJI_FAMILY, 14.0),
                flag,
                ui.p.text,
            );
            row.left + 8.0 + 20.0 + 6.0
        } else {
            row.left + 10.0
        };
        ui.r.text(
            label,
            text_font,
            Rect::new(
                text_left,
                row.top + (row.height() - 18.0) / 2.0,
                row.width() - (text_left - row.left) - 28.0,
                18.0,
            ),
            color,
        );
        if selected {
            ui.r.icon(
                "check",
                Rect::new(row.right - 26.0, row.top + (row.height() - 14.0) / 2.0, 14.0, 14.0),
                13.0,
                ui.p.accent,
            );
        }
    }
}

fn draw_recent_menu(ui: &mut Ui<'_, Hit>, root: Rect, menu: CtxMenu) {
    let (is_image, uploaded) = state::with(|s| {
        s.history
            .get(menu.index)
            .map(|e| {
                (
                    e.kind == storage::HistoryKind::Screenshot,
                    e.uploaded_url.is_some(),
                )
            })
            .unwrap_or((false, false))
    });
    let mut labels = vec![
        i18n::t("panel.menu_open"),
        i18n::t("panel.menu_copy"),
    ];
    let mut hits = vec![Hit::CtxOpen(menu.index), Hit::CtxCopy(menu.index)];
    if is_image {
        if uploaded {
            labels.push(i18n::t("panel.menu_copy_link"));
            hits.push(Hit::CtxCopyLink(menu.index));
        } else {
            labels.push(i18n::t("panel.menu_upload"));
            hits.push(Hit::CtxUpload(menu.index));
        }
    }
    labels.push(i18n::t("panel.menu_delete"));
    hits.push(Hit::CtxDelete(menu.index));
    let font = Font::new(TEXT_FAMILY, 12.0);
    let max_label = labels
        .iter()
        .map(|label| ui.r.measure(label, &font, 1_000.0).0)
        .fold(0.0_f32, f32::max);
    let menu_w = (max_label + 48.0).clamp(126.0, 190.0);
    let opt_h = 34.0;
    let pad = 4.0;
    let menu_h = labels.len() as f32 * opt_h + pad * 2.0;
    let want_x = menu.x + 2.0;
    let want_y = menu.y + 2.0;
    let x = if want_x + menu_w <= root.right - 10.0 {
        want_x
    } else {
        (menu.x - menu_w - 2.0).max(root.left + 10.0)
    };
    let y = if want_y + menu_h <= root.bottom - 10.0 {
        want_y
    } else {
        (menu.y - menu_h - 2.0).max(root.top + 10.0)
    };
    let x = x.clamp(root.left + 10.0, (root.right - 10.0 - menu_w).max(root.left + 10.0));
    let y = y.clamp(root.top + 10.0, (root.bottom - 10.0 - menu_h).max(root.top + 10.0));
    let card = Rect::new(x, y, menu_w, menu_h);
    ui.r.drop_icons_in(card);
    ui.hits.push((Hit::CtxPanel, card));
    ui.r.fill_round(card, 10.0, ui.p.surface);
    ui.r
        .stroke_round(card.inset(0.5), 9.5, 1.0, ui.p.border_strong);

    for (index, label) in labels.iter().enumerate() {
        let row = Rect::new(
            card.left + 4.0,
            card.top + pad + index as f32 * opt_h,
            card.width() - 8.0,
            opt_h,
        );
        let (hovered, t) = ui.interact_at(hits[index], "ctx.option", index as u32, row);
        if t > 0.01 || hovered {
            ui.r
                .fill_round(row, 7.0, ui.p.surface.mix(ui.p.surface_hover, t.max(0.6)));
        }
        let is_delete = matches!(hits[index], Hit::CtxDelete(_));
        let color = if is_delete {
            ui.p.danger
        } else if hovered {
            ui.p.text
        } else {
            ui.p.text_muted.mix(ui.p.text, 0.45)
        };
        let icon_name = match hits[index] {
            Hit::CtxOpen(_) => "external-link",
            Hit::CtxCopy(_) => "copy",
            Hit::CtxCopyLink(_) => "link",
            Hit::CtxUpload(_) => "upload",
            Hit::CtxDelete(_) => "trash-2",
            _ => "",
        };
        if !icon_name.is_empty() {
            ui.r.icon(
                icon_name,
                Rect::new(
                    row.left + 10.0,
                    row.top + (row.height() - 14.0) / 2.0,
                    14.0,
                    14.0,
                ),
                12.0,
                color,
            );
        }
        ui.r.text(
            label,
            font.clone(),
            Rect::new(
                row.left + 32.0,
                row.top + (row.height() - 18.0) / 2.0,
                row.width() - 42.0,
                18.0,
            ),
            color,
        );
    }
}

impl Panel {
    fn activate(&mut self, hit: Hit) -> Option<Hit> {
        // A confirmation card only answers its own two buttons.
        if self.confirm.is_some() && !matches!(hit, Hit::ConfirmOk | Hit::ConfirmCancel) {
            return None;
        }
        if self.ctx_menu.is_some() {
            if matches!(
                hit,
                Hit::CtxOpen(_)
                    | Hit::CtxCopy(_)
                    | Hit::CtxCopyLink(_)
                    | Hit::CtxUpload(_)
                    | Hit::CtxDelete(_)
            ) {
                self.ctx_menu = None;
                return Some(hit);
            }
            if hit == Hit::CtxPanel {
                return None;
            }
            self.ctx_menu = None;
            return None;
        }
        if let Some(open) = self.open_select {
            if option_belongs(open, hit) {
                self.open_select = None;
                return Some(hit);
            }
            if hit == Hit::SelectPanel {
                return None;
            }
            if let Some(next) = select_for_trigger(hit) {
                self.open_select = if next == open { None } else { Some(next) };
                return None;
            }
            // Any other click closes the menu and is swallowed so it does not
            // activate the control underneath.
            self.open_select = None;
            return None;
        }
        if let Some(select) = select_for_trigger(hit) {
            self.ctx_menu = None;
            self.hex_edit = None;
            self.client_edit = None;
            self.open_select = Some(select);
            return None;
        }
        match hit {
            Hit::ImgurClientId => {
                if self.client_edit.is_none() {
                    let current = state::with(|s| s.settings.imgur_client_id.clone());
                    self.hex_edit = None;
                    self.client_edit = Some((current, true));
                }
                None
            }
            Hit::AccentHex | Hit::BackgroundHex => {
                let field = if matches!(hit, Hit::AccentHex) {
                    ColorField::Accent
                } else {
                    ColorField::Background
                };
                let palette = palette();
                let current = match field {
                    ColorField::Accent => palette.accent.to_hex(),
                    ColorField::Background => palette.bg_top.to_hex(),
                };
                self.hex_edit = Some(HexEdit {
                    field,
                    buf: theme::hex_string(current)
                        .trim_start_matches('#')
                        .to_string(),
                    fresh: true,
                });
                None
            }
            Hit::Settings => {
                self.start_page_switch(1.0);
                self.page = Page::Settings;
                self.scroll = 0.0;
                self.scroll_target = 0.0;
                None
            }
            Hit::Home => {
                if crate::retention::prune_missing_history() {
                    self.thumbs.clear();
                }
                self.saved_sizes = None;
                self.start_page_switch(-1.0);
                self.page = Page::Home;
                self.scroll = 0.0;
                self.scroll_target = 0.0;
                None
            }
            Hit::Help => {
                if self.page != Page::Welcome {
                    self.start_page_switch(1.0);
                    self.page = Page::Welcome;
                    self.scroll = 0.0;
                    self.scroll_target = 0.0;
                }
                None
            }
            Hit::WelcomeDone => {
                self.start_page_switch(-1.0);
                self.page = Page::Home;
                self.scroll = 0.0;
                self.scroll_target = 0.0;
                Some(Hit::WelcomeDone)
            }
            other => Some(other),
        }
    }
}

// ---------------------------------------------------------------------------
// State helpers
// ---------------------------------------------------------------------------

fn update(f: impl FnOnce(&mut Settings)) {
    state::with(|s| {
        f(&mut s.settings);
        storage::save_settings(&s.settings);
    });
}

fn commit_hex_edit(panel: &mut Panel) {
    let Some(edit) = panel.hex_edit.take() else {
        return;
    };
    if edit.buf.len() == 6 {
        if let Some(rgb) = theme::parse_hex(&edit.buf) {
            set_custom_color(edit.field, rgb);
        }
    }
}

fn commit_client_edit(panel: &mut Panel) {
    let Some((buf, _)) = panel.client_edit.take() else {
        return;
    };
    let value = buf.trim().to_string();
    update(|s| s.imgur_client_id = value);
}

fn handle_client_char(panel: &mut Panel, ch: char) -> bool {
    if panel.client_edit.is_none() {
        return false;
    }
    match ch {
        '\x1b' => {
            panel.client_edit = None;
        }
        '\r' | '\n' => {
            commit_client_edit(panel);
        }
        _ => {
            let Some((buf, fresh)) = panel.client_edit.as_mut() else {
                return false;
            };
            match ch {
                '\x08' => {
                    if *fresh {
                        buf.clear();
                        *fresh = false;
                    } else {
                        buf.pop();
                    }
                }
                c if !c.is_control() && buf.len() < 128 => {
                    if *fresh {
                        buf.clear();
                        *fresh = false;
                    }
                    buf.push(c);
                }
                _ => {}
            }
        }
    }
    true
}

fn set_custom_color(field: ColorField, rgb: u32) {
    let hex = theme::hex_string(rgb);
    update(|s| match field {
        ColorField::Accent => s.accent = hex,
        ColorField::Background => s.background = hex,
    });
}

fn apply_color_preset(field: ColorField, index: usize) {
    let hex = match field {
        ColorField::Accent => ACCENT_PRESETS.get(index),
        ColorField::Background => BACKGROUND_PRESETS.get(index),
    };
    if let Some(hex) = hex {
        update(|s| match field {
            ColorField::Accent => s.accent = (*hex).to_string(),
            ColorField::Background => s.background = (*hex).to_string(),
        });
    }
    PANEL.with(|c| {
        if let Some(p) = c.borrow_mut().as_mut() {
            p.hex_edit = None;
        }
    });
}

fn handle_hex_char(panel: &mut Panel, ch: char) -> (bool, Option<(ColorField, u32)>) {
    if panel.hex_edit.is_none() {
        return (false, None);
    }
    match ch {
        '\x1b' => {
            panel.hex_edit = None;
            (true, None)
        }
        '\x08' => {
            if let Some(edit) = panel.hex_edit.as_mut() {
                if edit.fresh {
                    edit.buf.clear();
                    edit.fresh = false;
                } else {
                    edit.buf.pop();
                }
            }
            (true, None)
        }
        '\r' | '\n' => {
            if let Some(edit) = panel.hex_edit.as_ref() {
                if edit.buf.len() == 6 {
                    if let Some(rgb) = theme::parse_hex(&edit.buf) {
                        let field = edit.field;
                        panel.hex_edit = None;
                        return (true, Some((field, rgb)));
                    }
                }
            }
            (true, None)
        }
        c if c.is_ascii_hexdigit() => {
            if let Some(edit) = panel.hex_edit.as_mut() {
                if edit.fresh {
                    edit.buf.clear();
                    edit.fresh = false;
                }
                if edit.buf.len() < 6 {
                    edit.buf.push(c.to_ascii_uppercase());
                }
            }
            (true, None)
        }
        _ => (false, None),
    }
}

/// Put every preference back to its default. The onboarding flags and the
/// capture history are kept so a reset does not replay the guide.
fn reset_all_settings() {
    let defaults = storage::Settings::default();
    crate::autostart::set(defaults.start_with_windows);
    if state::with(|s| s.settings.disable_snipping_tool) {
        crate::snipping::set_enabled(defaults.disable_snipping_tool);
    }
    let controller = state::with(|s| {
        let welcome = s.settings.welcome_seen;
        let hint = s.settings.editor_hint_seen;
        let mut defaults = storage::Settings::default();
        defaults.welcome_seen = welcome;
        defaults.editor_hint_seen = hint;
        s.settings = defaults;
        storage::save_settings(&s.settings);
        s.controller
    });
    i18n::init("system");
    Command::ReloadHotkeys.post(controller);
    PANEL.with(|c| {
        if let Some(p) = c.borrow_mut().as_mut() {
            p.scroll = 0.0;
            p.scroll_target = 0.0;
        }
    });
}

/// Repaint the panel if it exists (used after a background update check).
pub fn refresh() {
    invalidate();
}

fn reload_hotkeys() {
    let controller = state::with(|s| s.controller);
    Command::ReloadHotkeys.post(controller);
}

fn set_listening(binding: Option<Bind>) {
    PANEL.with(|cell| {
        if let Some(panel) = cell.borrow_mut().as_mut() {
            panel.listening = binding;
        }
    });
}

/// Window recording a hotkey, if any. The Print Screen hook delivers the key
/// there while it is swallowing the system event.
pub fn binding_listener() -> Option<HWND> {
    PANEL.with(|cell| {
        cell.borrow()
            .as_ref()
            .filter(|p| p.listening.is_some())
            .map(|p| p.hwnd)
    })
}

fn invalidate() {
    let hwnd = PANEL.with(|c| {
        c.borrow_mut().as_mut().map(|p| {
            p.saved_sizes = None;
            p.hwnd
        })
    });
    if let Some(hwnd) = hwnd {
        unsafe {
            let _ = InvalidateRect(Some(hwnd), None, false);
        }
    }
}

/// Run a settings action. Modal work lives here, outside any panel borrow.
fn action(hit: Hit) {
    match hit {
        Hit::CaptureArea => {
            hide();
            Command::CaptureArea.post(state::with(|s| s.controller));
            return;
        }
        Hit::CaptureFullscreen => {
            hide();
            Command::CaptureFullscreen.post(state::with(|s| s.controller));
            return;
        }
        Hit::OpenFolder => {
            let dir = state::with(|s| s.settings.output_dir());
            files::open(&dir.to_string_lossy());
        }
        Hit::OpenRecordings => {
            let dir = state::with(|s| s.settings.recordings_dir());
            files::open(&dir.to_string_lossy());
        }
        Hit::LangEn => {
            update(|s| s.language = "en".into());
            i18n::init("en");
        }
        Hit::LangTr => {
            update(|s| s.language = "tr".into());
            i18n::init("tr");
        }
        Hit::AccentPreset(index) => apply_color_preset(ColorField::Accent, index),
        Hit::BackgroundPreset(index) => apply_color_preset(ColorField::Background, index),
        Hit::StarGithub => files::open_url(crate::update::REPO_URL),
        Hit::WelcomeDone => update(|s| s.welcome_seen = true),
        Hit::ToggleCopy => update(|s| s.copy_to_clipboard = !s.copy_to_clipboard),
        Hit::ToggleSave => update(|s| s.save_to_file = !s.save_to_file),
        Hit::ToggleAutoUpload => update(|s| s.auto_upload = !s.auto_upload),
        Hit::SiteCatbox => update(|s| s.upload_site = UploadSite::Catbox),
        Hit::SiteZeroXZero => update(|s| s.upload_site = UploadSite::ZeroXZero),
        Hit::SiteImgBB => update(|s| s.upload_site = UploadSite::ImgBB),
        Hit::SiteImgur => update(|s| s.upload_site = UploadSite::Imgur),
        Hit::ToggleCursor => update(|s| s.include_cursor = !s.include_cursor),
        Hit::BlurPixelate => update(|s| s.blur_style = BlurStyle::Pixelate),
        Hit::BlurGaussian => update(|s| s.blur_style = BlurStyle::Gaussian),
        Hit::ToggleSound => update(|s| s.play_sound = !s.play_sound),
        Hit::SoundVolume => {
            storage::save_settings(&state::with(|s| s.settings.clone()));
            if state::with(|s| s.settings.play_sound) {
                crate::sound::play_shutter();
            }
        }
        Hit::ToggleToast => update(|s| s.show_toast = !s.show_toast),
        Hit::ToggleAutostart => {
            let enabled = !state::with(|s| s.settings.start_with_windows);
            autostart::set(enabled);
            update(|s| s.start_with_windows = enabled);
        }
        Hit::ToggleSnippingTool => {
            let disabled = !state::with(|s| s.settings.disable_snipping_tool);
            update(|s| s.disable_snipping_tool = disabled);
            crate::snipping::set_enabled(disabled);
            crate::controller::trace(&format!("settings: disable snipping tool={disabled}"));
        }
        Hit::PatternShort => update(|s| s.filename_pattern = "clipo_{date}_{time}".into()),
        Hit::PatternLong => update(|s| s.filename_pattern = "Screenshot {date} {time}".into()),
        Hit::PatternPlain => update(|s| s.filename_pattern = "{date}_{time}".into()),
        Hit::FormatPng => update(|s| s.image_format = ImageFormat::Png),
        Hit::FormatJpeg => update(|s| s.image_format = ImageFormat::Jpeg),
        Hit::QualityLow => update(|s| s.record_quality = VideoQuality::Low),
        Hit::QualityMedium => update(|s| s.record_quality = VideoQuality::Medium),
        Hit::QualityHigh => update(|s| s.record_quality = VideoQuality::High),
        Hit::JpegQuality | Hit::GaussianDensity => {
            storage::save_settings(&state::with(|s| s.settings.clone()));
        }
        Hit::Recent(index) => {
            if let Some(path) = state::with(|s| s.history.get(index).map(|e| e.path.clone())) {
                files::open(&path);
            }
        }
        Hit::RecentReveal(index) => {
            if let Some(path) = state::with(|s| s.history.get(index).map(|e| e.path.clone())) {
                files::reveal(&path);
            }
        }
        Hit::CtxOpen(index) => {
            if let Some(path) = state::with(|s| s.history.get(index).map(|e| e.path.clone())) {
                files::open(&path);
            }
        }
        Hit::CtxCopy(index) => copy_recent(index),
        Hit::CtxCopyLink(index) => copy_recent_link(index),
        Hit::CtxUpload(index) => upload_recent(index),
        Hit::CtxDelete(index) => delete_recent(index),
        Hit::BindArea | Hit::BindFullscreen | Hit::BindPanel | Hit::BindRecord => {
            let bind = match hit {
                Hit::BindArea => Bind::Area,
                Hit::BindFullscreen => Bind::Fullscreen,
                Hit::BindPanel => Bind::Panel,
                _ => Bind::Record,
            };
            set_listening(Some(bind));
            // Stop listening to real hotkeys while recording a new one,
            // otherwise pressing F10 would fire the screenshot overlay.
            Command::DisableHotkeys.post(state::with(|s| s.controller));
        }
        Hit::ClearBindArea | Hit::ClearBindFullscreen | Hit::ClearBindPanel | Hit::ClearBindRecord => {
            let bind = match hit {
                Hit::ClearBindArea => Bind::Area,
                Hit::ClearBindFullscreen => Bind::Fullscreen,
                Hit::ClearBindPanel => Bind::Panel,
                _ => Bind::Record,
            };
            set_listening(None);
            update(|s| bind_slot(&mut s.hotkeys, bind).clear());
            reload_hotkeys();
        }
        Hit::ResetHotkeys => {
            PANEL.with(|c| {
                if let Some(p) = c.borrow_mut().as_mut() {
                    p.confirm = Some(Confirm::Hotkeys);
                    p.open_select = None;
                }
            });
        }
        Hit::ResetSettings => {
            PANEL.with(|c| {
                if let Some(p) = c.borrow_mut().as_mut() {
                    p.confirm = Some(Confirm::Settings);
                    p.open_select = None;
                }
            });
        }
        Hit::CheckUpdates => {
            let controller = state::with(|s| s.controller);
            crate::update::check_now(controller);
        }
        Hit::ConfirmCancel => {
            PANEL.with(|c| {
                if let Some(p) = c.borrow_mut().as_mut() {
                    p.confirm = None;
                }
            });
        }
        Hit::ConfirmOk => {
            let confirm = PANEL.with(|c| c.borrow_mut().as_mut().and_then(|p| p.confirm.take()));
            match confirm {
                Some(Confirm::Settings) => reset_all_settings(),
                Some(Confirm::Hotkeys) => {
                    update(|s| s.hotkeys = storage::HotkeyConfig::default());
                    reload_hotkeys();
                }
                None => {}
            }
        }
        Hit::Record => {
            hide();
            Command::RecordArea.post(state::with(|s| s.controller));
        }
        Hit::HistMinus => {
            update(|s| s.history_limit = s.history_limit.saturating_sub(10).max(10));
            trim_history();
        }
        Hit::HistPlus => {
            update(|s| s.history_limit = (s.history_limit + 10).min(500));
            trim_history();
        }
        Hit::ToggleAutoDelete => {
            update(|s| s.auto_delete = !s.auto_delete);
            crate::retention::sweep();
        }
        Hit::RetMinus => {
            update(|s| s.retention_days = prev_retention(s.retention_days));
            crate::retention::sweep();
        }
        Hit::RetPlus => {
            update(|s| s.retention_days = next_retention(s.retention_days));
            crate::retention::sweep();
        }
        _ => {}
    }
    invalidate();
}

fn copy_recent(index: usize) {
    let Some((path, kind)) =
        state::with(|s| s.history.get(index).map(|e| (e.path.clone(), e.kind)))
    else {
        return;
    };
    if !std::path::Path::new(&path).exists() {
        return;
    }
    let copied = if kind == storage::HistoryKind::Screenshot {
        match crate::clipboard::decode_image_file(&path) {
            Ok(frame) => crate::clipboard::copy_image_file(&frame, &path),
            Err(error) => {
                crate::controller::trace(&format!("panel: decode for copy failed: {error:?}"));
                crate::clipboard::copy_file(&path)
            }
        }
    } else {
        crate::clipboard::copy_file(&path)
    };
    match copied {
        Ok(()) => {
            let name = std::path::Path::new(&path)
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();
            crate::toast::show(
                crate::toast::Kind::Success,
                &i18n::t("toast.copied"),
                Some(&name),
            );
        }
        Err(error) => {
            crate::controller::trace(&format!("panel: copy recent failed: {error:?}"));
            crate::toast::show(
                crate::toast::Kind::Error,
                &i18n::t("toast.copy_failed"),
                None,
            );
        }
    }
}

fn copy_recent_link(index: usize) {
    let Some(url) =
        state::with(|s| s.history.get(index).and_then(|e| e.uploaded_url.clone()))
    else {
        return;
    };
    match crate::clipboard::copy_text(&url) {
        Ok(()) => crate::toast::show(
            crate::toast::Kind::Success,
            &i18n::t("toast.uploaded"),
            Some(&url),
        ),
        Err(error) => {
            crate::controller::trace(&format!("panel: copy link failed: {error:?}"));
            crate::toast::show(
                crate::toast::Kind::Error,
                &i18n::t("toast.copy_failed"),
                None,
            );
        }
    }
}

fn upload_recent(index: usize) {
    let Some((path, kind)) =
        state::with(|s| s.history.get(index).map(|e| (e.path.clone(), e.kind)))
    else {
        return;
    };
    if kind != storage::HistoryKind::Screenshot || !std::path::Path::new(&path).exists() {
        return;
    }
    let (site, client_id, controller) = state::with(|s| {
        (
            s.settings.upload_site,
            s.settings.imgur_client_id.clone(),
            s.controller,
        )
    });
    crate::upload::start_file(path, site, client_id, controller);
}

fn delete_recent(index: usize) {
    let Some(path) = state::with(|s| s.history.get(index).map(|e| e.path.clone())) else {
        return;
    };
    let file = std::path::Path::new(&path);
    if file.exists() {
        if let Err(error) = std::fs::remove_file(file) {
            crate::controller::trace(&format!("panel: delete recent failed: {error:?}"));
            crate::toast::show(
                crate::toast::Kind::Error,
                &i18n::t("toast.delete_failed"),
                None,
            );
            return;
        }
    }
    state::with(|s| {
        if s.history.get(index).map(|e| e.path.as_str()) == Some(path.as_str()) {
            s.history.remove(index);
        }
        storage::save_history(&s.history);
    });
    PANEL.with(|cell| {
        if let Some(panel) = cell.borrow_mut().as_mut() {
            panel.saved_sizes = None;
            panel.ctx_menu = None;
        }
    });
    crate::controller::trace(&format!("panel: deleted recent {path}"));
}

/// Drop recent rows over the configured history limit and save the list.
fn trim_history() {
    state::with(|s| {
        let limit = s.settings.history_limit.max(1) as usize;
        if s.history.len() > limit {
            s.history.truncate(limit);
            storage::save_history(&s.history);
        }
    });
}

/// Retention period choices, in days.
const RETENTION_DAYS: [u32; 7] = [1, 7, 14, 30, 90, 180, 365];

fn next_retention(current: u32) -> u32 {
    RETENTION_DAYS
        .iter()
        .copied()
        .find(|&d| d > current)
        .unwrap_or(*RETENTION_DAYS.last().unwrap())
}

fn prev_retention(current: u32) -> u32 {
    RETENTION_DAYS
        .iter()
        .rev()
        .copied()
        .find(|&d| d < current)
        .unwrap_or(RETENTION_DAYS[0])
}

// ---------------------------------------------------------------------------
// Drawing
// ---------------------------------------------------------------------------

/// A minus / value / plus control, for small numeric settings.
fn stepper(
    ui: &mut Ui<'_, Hit>,
    minus: (Hit, &'static str),
    plus: (Hit, &'static str),
    rect: Rect,
    value: &str,
) {
    let size = rect.height();
    let left = Rect::new(rect.left, rect.top, 28.0, size);
    let right = Rect::new(rect.right - 28.0, rect.top, 28.0, size);
    let middle = Rect::new(
        left.right + 2.0,
        rect.top,
        (right.left - left.right - 4.0).max(1.0),
        rect.height(),
    );
    let (_, mt) = ui.interact(minus.0, minus.1, left);
    let (_, pt) = ui.interact(plus.0, plus.1, right);
    ui.text_centered(
        "-",
        Font::new(TEXT_FAMILY, 15.0),
        left,
        ui.p.text_muted.mix(ui.p.text, mt),
    );
    ui.text_centered(
        value,
        Font::new(TEXT_FAMILY, 12.0).bold(),
        middle,
        ui.p.text,
    );
    ui.text_centered(
        "+",
        Font::new(TEXT_FAMILY, 15.0),
        right,
        ui.p.text_muted.mix(ui.p.text, pt),
    );
}

fn home_row_hover(ui: &mut Ui<'_, Hit>, row: Rect, t: f32) {
    if t <= 0.01 {
        return;
    }
    let band = Rect::new(
        row.left,
        row.top + 5.0,
        row.width(),
        row.height() - 10.0,
    );
    ui.r.fill_round(
        band,
        band.height() / 2.0,
        ui.p.surface_hover.alpha(0.65 * t),
    );
}

fn home_key_chip(ui: &mut Ui<'_, Hit>, right: f32, center_y: f32, text: &str) {
    let font = Font::new(TEXT_FAMILY, 9.5);
    let (mw, _) = ui.r.measure(text, &font, 1_000.0);
    let w = (mw + 14.0).max(30.0);
    let chip = Rect::new(right - w, center_y - 11.0, w, 22.0);
    ui.r.stroke_round(
        chip.inset(0.5),
        6.5,
        1.0,
        ui.p.border.mix(ui.p.border_strong, 0.35),
    );
    ui.text_centered(text, font, chip, ui.p.text_muted);
}

fn draw_home(
    ui: &mut Ui<'_, Hit>,
    root: Rect,
    history: &[(String, u32, u32, storage::HistoryKind, Option<u32>, u64)],
    thumbs: &[Option<ID2D1Bitmap>],
    saved_sizes: (u64, u64),
    height: f32,
    logo: Option<&ID2D1Bitmap>,
    logo_width: f32,
) {
    match logo {
        Some(bitmap) => {
            ui.r
                .bitmap(bitmap, root.at(24.0, 21.0, logo_width, LOGO_HEIGHT));
        }
        None => {
            ui.text(
                "clipo",
                Font::new(DISPLAY_FAMILY, 24.0).bold(),
                root.at(24.0, 18.0, 160.0, 28.0),
                ui.p.text,
            );
        }
    }
    let tagline = i18n::t("app.tagline");
    ui.text(
        &tagline,
        Font::new(TEXT_FAMILY, 10.0),
        root.at(25.0, 46.0, 230.0, 14.0),
        ui.p.text_muted.mix(ui.p.text_faint, 0.35),
    );

    ui.glyph_button(
        Hit::Help,
        "g.help",
        root.at(PANEL_W - 24.0 - 28.0 - 68.0, 18.0, 28.0, 28.0),
        "circle-help",
    );
    ui.glyph_button(
        Hit::StarGithub,
        "g.star",
        root.at(PANEL_W - 24.0 - 28.0 - 34.0, 18.0, 28.0, 28.0),
        "star",
    );
    ui.glyph_button(
        Hit::Settings,
        "g.settings",
        root.at(PANEL_W - 24.0 - 28.0, 18.0, 28.0, 28.0),
        "settings",
    );

    let shot_hotkey = hotkey_label("capture_area");

    let row_left = 24.0;
    let row_width = PANEL_W - 48.0;
    let row_h = 53.0;
    let row_pad = 12.0;
    let icon_x = row_left + row_pad;
    let text_x = icon_x + 30.0;
    let key_right = row_left + row_width - row_pad;
    let title_y_offset = (row_h - 18.0) / 2.0;
    let recording = crate::record::is_recording();
    let record_title = if recording {
        i18n::t("panel.recording")
    } else {
        i18n::t("panel.record")
    };
    let record_chip = if recording {
        i18n::t("recording.stop")
    } else {
        let key = hotkey_label("record_area");
        if key.trim().is_empty() {
            "F9".to_string()
        } else {
            key
        }
    };
    let full_chip = hotkey_label("capture_fullscreen");

    ui.divider(row_left, 78.0, row_width);

    let shot_row = Rect::new(row_left, 78.0, row_width, row_h);
    let (_, shot_t) = ui.interact(Hit::CaptureArea, "row.capture", shot_row);
    home_row_hover(ui, shot_row, shot_t);
    ui.r.icon(
        "camera",
        Rect::new(icon_x, shot_row.top, 18.0, row_h),
        17.0,
        ui.p.text_muted.mix(ui.p.text, shot_t * 0.6),
    );
    ui.text(
        &i18n::t("panel.capture"),
        Font::new(TEXT_FAMILY, 13.5),
        Rect::new(text_x, shot_row.top + title_y_offset, 220.0, 18.0),
        ui.p.text,
    );
    if !shot_hotkey.trim().is_empty() {
        home_key_chip(ui, key_right, shot_row.top + row_h / 2.0, &shot_hotkey);
    }
    ui.divider(row_left, 78.0 + row_h, row_width);

    let record_row = Rect::new(row_left, 131.0, row_width, row_h);
    let (_, record_t) = ui.interact(Hit::Record, "row.record", record_row);
    home_row_hover(ui, record_row, record_t);
    ui.r.icon(
        "tv-minimal-play",
        Rect::new(icon_x, record_row.top, 18.0, row_h),
        17.0,
        if recording {
            ui.p.danger
        } else {
            ui.p.text_muted.mix(ui.p.text, record_t * 0.6)
        },
    );
    ui.text(
        &record_title,
        Font::new(TEXT_FAMILY, 13.5),
        Rect::new(text_x, record_row.top + title_y_offset, 220.0, 18.0),
        ui.p.text,
    );
    home_key_chip(
        ui,
        key_right,
        record_row.top + row_h / 2.0,
        &record_chip,
    );
    ui.divider(row_left, 131.0 + row_h, row_width);

    let full_row = Rect::new(row_left, 184.0, row_width, row_h);
    let (_, full_t) = ui.interact(Hit::CaptureFullscreen, "row.full", full_row);
    home_row_hover(ui, full_row, full_t);
    ui.r.icon(
        "monitor",
        Rect::new(icon_x, full_row.top, 18.0, row_h),
        17.0,
        ui.p.text_muted.mix(ui.p.text, full_t * 0.6),
    );
    ui.text(
        &i18n::t("panel.fullscreen"),
        Font::new(TEXT_FAMILY, 13.5),
        Rect::new(text_x, full_row.top + title_y_offset, 220.0, 18.0),
        ui.p.text,
    );
    if !full_chip.trim().is_empty() {
        home_key_chip(
            ui,
            key_right,
            full_row.top + row_h / 2.0,
            &full_chip,
        );
    }
    ui.divider(row_left, 184.0 + row_h, row_width);

    // Recent header and folder shortcut.
    let recent_y = 256.0;
    ui.text(
        &i18n::t("panel.recent"),
        Font::new(TEXT_FAMILY, 11.0).bold(),
        Rect::new(row_left, recent_y, 200.0, 18.0),
        ui.p.text_muted,
    );
    let link_font = Font::new(TEXT_FAMILY, 10.5);
    let links = [
        (
            Hit::OpenFolder,
            "home.open_images",
            i18n::t("panel.open_images"),
        ),
        (
            Hit::OpenRecordings,
            "home.open_recordings",
            i18n::t("panel.open_videos"),
        ),
    ];
    let icon_w = 12.0;
    let icon_gap = 4.0;
    let link_gap = 12.0;
    let widths: Vec<f32> = links
        .iter()
        .map(|(_, _, label)| ui.r.measure(label, &link_font, 500.0).0)
        .collect();
    let total: f32 = widths.iter().sum::<f32>()
        + links.len() as f32 * (icon_w + icon_gap)
        + link_gap * (links.len() - 1) as f32;
    let mut x = root.right - 24.0 - total;
    for ((hit, key, label), w) in links.into_iter().zip(widths) {
        let link_w = icon_w + icon_gap + w;
        let link_rect = Rect::new(x - 4.0, recent_y - 5.0, link_w + 8.0, 24.0);
        let (_, link_t) = ui.interact(hit, key, link_rect);
        let color = ui.p.text_faint.mix(ui.p.text, link_t);
        ui.r.icon(
            "folder",
            Rect::new(x, recent_y + 1.0, 14.0, 14.0),
            12.0,
            color,
        );
        ui.text(
            &label,
            link_font.clone(),
            Rect::new(x + icon_w + icon_gap, recent_y, w + 1.0, 16.0),
            color,
        );
        x += link_w + link_gap;
    }

    if history.is_empty() {
        ui.text(
            &i18n::t("panel.empty"),
            Font::new(TEXT_FAMILY, 12.5).bold(),
            Rect::new(row_left, 287.0, 300.0, 18.0),
            ui.p.text_muted,
        );
        let hint = i18n::t("panel.empty_hint").replace("{hotkey}", &shot_hotkey);
        ui.text(
            &hint,
            Font::new(TEXT_FAMILY, 10.5),
            Rect::new(row_left, 309.0, 300.0, 16.0),
            ui.p.text_faint,
        );
    } else {
        for (index, (path, _w, _h, kind, duration, _size)) in
            history.iter().take(HOME_SLOTS).enumerate()
        {
            let col = (index % 2) as f32;
            let row = (index / 2) as f32;
            let cell = Rect::new(
                row_left + col * (HOME_THUMB_W + HOME_GAP),
                HOME_GRID_TOP + row * (HOME_THUMB_H + HOME_GAP),
                HOME_THUMB_W,
                HOME_THUMB_H,
            );
            let (hovered, t) = ui.interact_at(Hit::Recent(index), "tile.recent", index as u32, cell);
            ui.r.fill_round(cell, 10.0, ui.p.surface_active);
            match thumbs.get(index).and_then(|t| t.as_ref()) {
                Some(bitmap) => ui.r.bitmap(bitmap, cell),
                None => {
                    let label = if *kind == storage::HistoryKind::Recording {
                        "MP4"
                    } else if std::path::Path::new(path)
                        .extension()
                        .and_then(|e| e.to_str())
                        .is_some_and(|e| e.eq_ignore_ascii_case("jpg"))
                    {
                        "JPG"
                    } else {
                        "PNG"
                    };
                    ui.text_centered(label, Font::new(TEXT_FAMILY, 9.5), cell, ui.p.text_faint);
                }
            }
            ui.r.stroke_round(
                cell.inset(0.5),
                9.5,
                1.0,
                ui.p.border.mix(ui.p.border_strong, t),
            );
            if *kind == storage::HistoryKind::Recording {
                let dur = format_duration(duration.unwrap_or(0) as u64);
                let font = Font::new(TEXT_FAMILY, 9.0).bold();
                let (dw, _) = ui.r.measure(&dur, &font, 200.0);
                let badge = Rect::new(cell.right - 6.0 - (dw + 10.0), cell.bottom - 22.0, dw + 10.0, 16.0);
                ui.r.fill_round(badge, 4.0, crate::theme::Rgba::rgb(0x0C0A08).alpha(0.78));
                ui.text_centered(&dur, font, badge, crate::theme::Rgba::rgb(0xF6F0E6));
            }
            if hovered {
                let button = Rect::new(cell.right - 30.0, cell.top + 6.0, 24.0, 24.0);
                let (_, ht) = ui.interact(Hit::RecentReveal(index), "tile.reveal", button);
                ui.r.fill_round(
                    button,
                    8.0,
                    ui.p.primary.mix(ui.p.primary_hover, ht * 0.7),
                );
                ui.r.icon("folder", button, 13.0, ui.p.on_primary);
            }
        }
    }

    let version = format!("v{}", env!("CARGO_PKG_VERSION"));
    ui.text(
        &version,
        Font::new(TEXT_FAMILY, 10.0),
        root.at(24.0, height - 29.0, 80.0, 16.0),
        ui.p.text_faint,
    );

    // Saved disk usage, kept apart for images and videos.
    let (image_bytes, video_bytes) = saved_sizes;
    let images = format!("{} {}", i18n::t("panel.images"), format_size(image_bytes));
    let videos = format!("{} {}", i18n::t("panel.videos"), format_size(video_bytes));
    let sep = "·";
    let small = Font::new(TEXT_FAMILY, 10.0);
    let (iw, _) = ui.r.measure(&images, &small, 10_000.0);
    let (vw, _) = ui.r.measure(&videos, &small, 10_000.0);
    let (sw, _) = ui.r.measure(sep, &small, 10_000.0);
    let gap = 6.0;
    let total = iw + vw + sw + gap * 2.0;
    let mut x = (root.right - 24.0 - total).max(96.0);
    let y = height - 29.0;
    ui.text(
        &images,
        small.clone(),
        Rect::new(x, y, iw + 1.0, 16.0),
        ui.p.text_faint,
    );
    x += iw + gap;
    ui.text(
        sep,
        small.clone(),
        Rect::new(x, y, sw + 1.0, 16.0),
        ui.p.text_faint,
    );
    x += sw + gap;
    ui.text(
        &videos,
        small,
        Rect::new(x, y, vw + 1.0, 16.0),
        ui.p.text_faint,
    );
}

/// Confirmation modal over the whole panel: dim background, a rounded card
/// with a title and body, and Cancel / Reset buttons.
fn draw_confirm(ui: &mut Ui<'_, Hit>, root: Rect, confirm: Confirm) {
    ui.r
        .fill_round(root, RADIUS, crate::theme::Rgba::rgb(0x000000).alpha(0.55));
    let (title_key, body_key) = match confirm {
        Confirm::Settings => (
            "confirm.reset_settings.title",
            "confirm.reset_settings.body",
        ),
        Confirm::Hotkeys => ("confirm.reset_hotkeys.title", "confirm.reset_hotkeys.body"),
    };
    let title = i18n::t(title_key);
    let body = i18n::t(body_key);
    let w = 308.0;
    let x = (PANEL_W - w) / 2.0;
    let body_font = Font::new(TEXT_FAMILY, 11.0).wrapped();
    let (_, body_h) = ui.r.measure(&body, &body_font, w - 40.0);
    let body_h = body_h.max(15.0);
    let card_h = 18.0 + 22.0 + 8.0 + body_h + 18.0 + 34.0 + 20.0;
    let top = ((root.height() - card_h) / 2.0).max(20.0);
    let card = Rect::new(x, top, w, card_h);
    ui.card(card, 18.0);
    ui.text(
        &title,
        Font::new(TEXT_FAMILY, 14.0).bold(),
        Rect::new(x + 20.0, top + 18.0, w - 40.0, 20.0),
        ui.p.text,
    );
    ui.text(
        &body,
        body_font,
        Rect::new(x + 20.0, top + 44.0, w - 40.0, body_h),
        ui.p.text_muted,
    );
    let bw = 126.0;
    let bh = 34.0;
    let by = top + card_h - 20.0 - bh;
    ui.button(
        Hit::ConfirmCancel,
        "b.confirm.cancel",
        Rect::new(x + 20.0, by, bw, bh),
        &i18n::t("confirm.cancel"),
        false,
    );
    ui.button(
        Hit::ConfirmOk,
        "b.confirm.ok",
        Rect::new(x + w - 20.0 - bw, by, bw, bh),
        &i18n::t("confirm.ok"),
        true,
    );
}

/// "just now", "5 min ago" and so on for the update check line.
fn checked_ago(ts: i64) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let diff = (now - ts).max(0);
    if diff < 60 {
        i18n::t("settings.checked_just_now")
    } else if diff < 3600 {
        i18n::t("settings.checked_minutes_ago").replace("{n}", &(diff / 60).to_string())
    } else if diff < 86_400 {
        i18n::t("settings.checked_hours_ago").replace("{n}", &(diff / 3600).to_string())
    } else {
        i18n::t("settings.checked_days_ago").replace("{n}", &(diff / 86_400).to_string())
    }
}

/// The first-run guide: four short cards and a Got it button. Opened again
/// from the "?" button in the Home header.
fn draw_welcome(ui: &mut Ui<'_, Hit>, root: Rect, logo: Option<&ID2D1Bitmap>, logo_width: f32) {
    match logo {
        Some(bitmap) => {
            ui.r.bitmap(bitmap, root.at(20.0, 16.0, logo_width, LOGO_HEIGHT));
        }
        None => {
            ui.text(
                "clipo",
                Font::new(DISPLAY_FAMILY, 20.0).bold(),
                root.at(20.0, 16.0, 160.0, 26.0),
                ui.p.text,
            );
        }
    }
    ui.text(
        &i18n::t("welcome.title"),
        Font::new(DISPLAY_FAMILY, 19.0).bold(),
        root.at(20.0, 46.0, PANEL_W - 40.0, 28.0),
        ui.p.text,
    );
    let subtitle = i18n::t("welcome.subtitle");
    let sub_font = Font::new(TEXT_FAMILY, 11.0).wrapped();
    let (_, sub_h) = ui.r.measure(&subtitle, &sub_font, PANEL_W - 40.0);
    let sub_h = sub_h.max(16.0);
    ui.text(&subtitle, sub_font, root.at(20.0, 76.0, PANEL_W - 40.0, sub_h), ui.p.text_muted);
    let mut y = 76.0 + sub_h + 14.0;

    let shot_hotkey = hotkey_label("capture_area");
    let full_hotkey = hotkey_label("capture_fullscreen");
    welcome_card(
        ui,
        &mut y,
        &i18n::t("welcome.shot_title"),
        Some(&shot_hotkey),
        &i18n::t("welcome.shot_hint"),
    );
    welcome_card(
        ui,
        &mut y,
        &i18n::t("welcome.full_title"),
        Some(&full_hotkey),
        &i18n::t("welcome.full_hint"),
    );
    welcome_card(
        ui,
        &mut y,
        &i18n::t("welcome.edit_title"),
        Some("1-5"),
        &i18n::t("welcome.edit_hint"),
    );
    welcome_card(
        ui,
        &mut y,
        &i18n::t("welcome.move_title"),
        Some("Space"),
        &i18n::t("welcome.move_hint"),
    );
    welcome_card(
        ui,
        &mut y,
        &i18n::t("welcome.tray_title"),
        None,
        &i18n::t("welcome.tray_hint"),
    );

    let button_w = 140.0;
    let button = Rect::new((PANEL_W - button_w) / 2.0, y + 6.0, button_w, 38.0);
    ui.button(
        Hit::WelcomeDone,
        "b.welcome",
        button,
        &i18n::t("welcome.got_it"),
        true,
    );
    let reopen = i18n::t("welcome.reopen");
    let reopen_font = Font::new(TEXT_FAMILY, 10.0).wrapped();
    let (_, rh) = ui.r.measure(&reopen, &reopen_font, PANEL_W - 48.0);
    ui.text(
        &reopen,
        reopen_font,
        Rect::new(24.0, button.bottom + 10.0, PANEL_W - 48.0, rh.max(14.0)),
        ui.p.text_faint,
    );
}

fn welcome_card(
    ui: &mut Ui<'_, Hit>,
    y: &mut f32,
    title: &str,
    chip: Option<&str>,
    hint: &str,
) {
    let x = 16.0;
    let w = PANEL_W - 32.0;
    let hint_font = Font::new(TEXT_FAMILY, 11.0).wrapped();
    let inner = w - 28.0;
    let (_, hint_h) = ui.r.measure(hint, &hint_font, inner);
    let hint_h = hint_h.max(15.0);
    let card_h = 34.0 + hint_h + 12.0;
    let card = Rect::new(x, *y, w, card_h);
    ui.card(card, 14.0);
    ui.text(
        title,
        Font::new(TEXT_FAMILY, 12.5).bold(),
        Rect::new(x + 14.0, *y + 11.0, w - 140.0, 18.0),
        ui.p.text,
    );
    if let Some(chip) = chip {
        let cw = (16.0 + chip.chars().count() as f32 * 7.0).max(34.0);
        let chip_rect = Rect::new(x + w - 14.0 - cw, *y + 9.0, cw, 22.0);
        ui.chip(chip_rect, chip, false);
    }
    ui.text(
        hint,
        hint_font,
        Rect::new(x + 14.0, *y + 34.0, inner, hint_h),
        ui.p.text_muted,
    );
    *y += card_h + 8.0;
}

fn draw_color_row(
    ui: &mut Ui<'_, Hit>,
    row: Rect,
    label: &str,
    field: ColorField,
    hex_edit: Option<(&str, bool)>,
    current_hex: u32,
    presets: &[&str],
) {
    ui.text(
        label,
        Font::new(TEXT_FAMILY, 12.5),
        Rect::new(row.left + 2.0, row.top + 12.0, row.width() - 150.0, 18.0),
        ui.p.text,
    );
    let field_rect = Rect::new(row.right - 88.0, row.top + 8.0, 88.0, 28.0);
    let (hex_hit, hex_key, preset_key) = match field {
        ColorField::Accent => (Hit::AccentHex, "accent.hex", "accent.preset"),
        ColorField::Background => (Hit::BackgroundHex, "background.hex", "background.preset"),
    };
    let (field_hover, field_t) = ui.interact_at(hex_hit, hex_key, 0, field_rect);
    let editing = hex_edit.is_some();
    ui.r.fill_round(
        field_rect,
        7.0,
        ui.p
            .bg
            .mix(ui.p.surface_hover, 0.55 + field_t * 0.25),
    );
    ui.r.stroke_round(
        field_rect.inset(0.5),
        6.5,
        1.0,
        if editing {
            ui.p.accent
        } else if field_hover {
            ui.p.border_strong
        } else {
            ui.p.border
        },
    );
    let shown_hex = match hex_edit {
        Some((buf, _)) => format!("#{buf}"),
        None => theme::hex_string(current_hex),
    };
    let hex_rect = Rect::new(
        field_rect.left + 8.0,
        field_rect.top + (field_rect.height() - 18.0) / 2.0,
        field_rect.width() - 16.0,
        18.0,
    );
    if matches!(hex_edit, Some((_, true))) {
        ui.r.fill_round(
            hex_rect.inset(1.0),
            4.0,
            ui.p.accent.alpha(0.28),
        );
    }
    ui.text(
        &shown_hex,
        Font::new(TEXT_FAMILY, 11.5).bold(),
        hex_rect,
        ui.p.text,
    );
    let preview = Rect::new(field_rect.left - 20.0, row.top + 14.0, 16.0, 16.0);
    let current = crate::theme::Rgba::rgb(current_hex);
    if field == ColorField::Background {
        ui.r.fill_round_vertical(
            preview,
            8.0,
            current,
            crate::theme::Rgba::rgb(0x000000),
        );
    } else {
        ui.r.fill_round(preview, 8.0, current);
    }
    ui.r.stroke_round(
        preview.inset(0.5),
        7.5,
        1.0,
        ui.p.border_strong,
    );

    for (index, hex) in presets.iter().enumerate() {
        let swatch = Rect::new(
            row.left + 2.0 + index as f32 * 30.0,
            row.top + 48.0,
            22.0,
            22.0,
        );
        let preset_hit = match field {
            ColorField::Accent => Hit::AccentPreset(index),
            ColorField::Background => Hit::BackgroundPreset(index),
        };
        let (hovered, t) =
            ui.interact_at(preset_hit, preset_key, index as u32, swatch);
        let Some(rgb) = theme::parse_hex(hex) else {
            continue;
        };
        let color = crate::theme::Rgba::rgb(rgb);
        let selected = rgb == current_hex;
        let inner = swatch.inset(if selected { 3.0 } else { 2.0 });
        ui.r.fill_round(
            inner,
            inner.height() / 2.0,
            color.mix(crate::theme::Rgba::rgb(0xFFFFFF), t * 0.12),
        );
        if selected {
            ui.r.stroke_round(swatch.inset(0.5), 10.5, 1.5, ui.p.text);
        } else if hovered || t > 0.01 {
            ui.r.stroke_round(
                swatch.inset(0.5),
                10.5,
                1.0,
                ui.p.border_strong.mix(ui.p.text, t * 0.4),
            );
        } else {
            ui.r.stroke_round(swatch.inset(0.5), 10.5, 1.0, ui.p.border);
        }
    }
    ui.divider(row.left, row.top + row.height() - 1.0, row.width());
}

fn draw_client_id_row(
    ui: &mut Ui<'_, Hit>,
    row: Rect,
    label: &str,
    hint: Option<&str>,
    edit: Option<(&str, bool)>,
    value: &str,
) {
    setting_row_reserved(ui, row, label, hint, true, 144.0);
    let field = Rect::new(row.right - 136.0, row.top + 13.0, 136.0, 28.0);
    let (hovered, t) = ui.interact_at(Hit::ImgurClientId, "upload.client_id", 0, field);
    let editing = edit.is_some();
    ui.r.fill_round(
        field,
        7.0,
        ui.p.bg.mix(ui.p.surface_hover, 0.55 + t * 0.25),
    );
    ui.r.stroke_round(
        field.inset(0.5),
        6.5,
        1.0,
        if editing {
            ui.p.accent
        } else if hovered {
            ui.p.border_strong
        } else {
            ui.p.border
        },
    );
    let (shown, fresh) = match edit {
        Some((buf, fresh)) => (buf.to_string(), fresh),
        None => {
            if value.is_empty() {
                (i18n::t("settings.imgur_client_id.placeholder"), false)
            } else {
                (value.to_string(), false)
            }
        }
    };
    let text_rect = Rect::new(
        field.left + 8.0,
        field.top + (field.height() - 18.0) / 2.0,
        field.width() - 16.0,
        18.0,
    );
    if fresh {
        ui.r.fill_round(text_rect.inset(1.0), 4.0, ui.p.accent.alpha(0.28));
    }
    ui.text(
        &shown,
        Font::new(TEXT_FAMILY, 11.0).bold(),
        text_rect,
        if edit.is_none() && value.is_empty() {
            ui.p.text_faint
        } else {
            ui.p.text
        },
    );
}

fn draw_settings(
    ui: &mut Ui<'_, Hit>,
    root: Rect,
    scroll: f32,
    listening: Option<Bind>,
    open_select: Option<Select>,
    hex_edit: Option<(ColorField, &str, bool)>,
    client_edit: Option<(&str, bool)>,
    height: f32,
) -> (f32, [Option<Rect>; SELECT_COUNT]) {
    ui.glyph_button(
        Hit::Home,
        "g.back",
        root.at(14.0, 14.0, 28.0, 28.0),
        "chevron-left",
    );
    ui.text(
        &i18n::t("settings.title"),
        Font::new(DISPLAY_FAMILY, 20.0).bold(),
        root.at(50.0, 15.0, 240.0, 28.0),
        ui.p.text,
    );

    let content = Rect::new(24.0, 62.0, PANEL_W - 48.0, height - 62.0 - 16.0);
    ui.r.push_clip(content);
    ui.clip = content;

    let settings = state::with(|s| s.settings.clone());
    let mut select_rects: [Option<Rect>; SELECT_COUNT] = [None; SELECT_COUNT];
    let mut y = content.top - scroll;

    // -- general ------------------------------------------------------------
    y = section(ui, content, y, &i18n::t("settings.section.general"));
    let mut col = card(ui, content, y, &[54.0, 86.0, 86.0, 54.0, 54.0]);
    let mut ry = col.top;

    let row = Rect::new(col.left, ry, col.width(), 54.0);
    setting_row(ui, row, &i18n::t("settings.language"), None, true);
    let choice = Rect::new(row.right - 140.0, row.top, 140.0, 54.0);
    select_rects[Select::Language.index()] = Some(choice);
    let model = select_options(Select::Language, &settings);
    let language_flag = if model.selected == 0 { FLAG_EN } else { FLAG_TR };
    ui.select_trigger_flag(
        Hit::SelectLanguage,
        "select.language",
        choice,
        &model.labels[model.selected],
        open_select == Some(Select::Language),
        language_flag,
    );
    ry += 54.0;

    // Accent and background colours: presets plus a hex field to type into.
    let row = Rect::new(col.left, ry, col.width(), 86.0);
    let accent_edit = match hex_edit {
        Some((ColorField::Accent, buf, fresh)) => Some((buf, fresh)),
        _ => None,
    };
    draw_color_row(
        ui,
        row,
        &i18n::t("settings.accent"),
        ColorField::Accent,
        accent_edit,
        ui.p.accent.to_hex(),
        &ACCENT_PRESETS,
    );
    ry += 86.0;

    let row = Rect::new(col.left, ry, col.width(), 86.0);
    let background_edit = match hex_edit {
        Some((ColorField::Background, buf, fresh)) => Some((buf, fresh)),
        _ => None,
    };
    draw_color_row(
        ui,
        row,
        &i18n::t("settings.background"),
        ColorField::Background,
        background_edit,
        ui.p.bg_top.to_hex(),
        &BACKGROUND_PRESETS,
    );
    ry += 86.0;

    let row = Rect::new(col.left, ry, col.width(), 54.0);
    setting_row_reserved(
        ui,
        row,
        &i18n::t("settings.history_limit"),
        Some(&i18n::t("settings.history_limit.hint")),
        true,
        124.0,
    );
    stepper(
        ui,
        (Hit::HistMinus, "s.hist.minus"),
        (Hit::HistPlus, "s.hist.plus"),
        Rect::new(row.right - 112.0, row.top + 13.0, 112.0, 28.0),
        &settings.history_limit.to_string(),
    );
    ry += 54.0;

    let row = Rect::new(col.left, ry, col.width(), 54.0);
    setting_row(
        ui,
        row,
        &i18n::t("settings.start_with_windows"),
        Some(&i18n::t("settings.start_with_windows.hint")),
        false,
    );
    ui.toggle(
        Hit::ToggleAutostart,
        "h.autostart",
        "v.autostart",
        Rect::new(row.right - 46.0, row.top + 14.0, 46.0, 26.0),
        settings.start_with_windows,
    );
    y = col.bottom + 18.0;

    // -- capture ------------------------------------------------------------
    y = section(ui, content, y, &i18n::t("settings.section.capture"));
    let capture_rows: &[f32] = if settings.blur_style == BlurStyle::Gaussian {
        &[54.0, 54.0, 44.0, 54.0]
    } else {
        &[54.0, 54.0, 54.0]
    };
    col = card(ui, content, y, capture_rows);
    let mut ry = col.top;
    let row = Rect::new(col.left, ry, col.width(), 54.0);
    setting_row(
        ui,
        row,
        &i18n::t("settings.include_cursor"),
        Some(&i18n::t("settings.include_cursor.hint")),
        true,
    );
    ui.toggle(
        Hit::ToggleCursor,
        "h.cursor",
        "v.cursor",
        Rect::new(row.right - 46.0, row.top + 14.0, 46.0, 26.0),
        settings.include_cursor,
    );
    ry += 54.0;

    // The Blur tool's look, used the next time the quick editor opens.
    let row = Rect::new(col.left, ry, col.width(), 54.0);
    setting_row(ui, row, &i18n::t("settings.blur_style"), None, true);
    let choice = Rect::new(row.right - 140.0, row.top, 140.0, 54.0);
    select_rects[Select::Blur.index()] = Some(choice);
    let model = select_options(Select::Blur, &settings);
    ui.select_trigger(
        Hit::SelectBlur,
        "select.blur",
        choice,
        &model.labels[model.selected],
        open_select == Some(Select::Blur),
    );
    ry += 54.0;

    // Gaussian strength only matters while the Gaussian style is picked.
    if settings.blur_style == BlurStyle::Gaussian {
        let row = Rect::new(col.left, ry, col.width(), 44.0);
        ui.text(
            &i18n::t("settings.gaussian_density"),
            Font::new(TEXT_FAMILY, 11.0),
            row.at(2.0, 14.0, 130.0, 16.0),
            ui.p.text_muted,
        );
        let value = settings.gaussian_density;
        ui.slider(
            Hit::GaussianDensity,
            "h.gauss",
            Rect::new(row.left + 136.0, row.top + 8.0, row.width() - 190.0, 28.0),
            value,
        );
        let percent = format!("{value}%");
        ui.text(
            &percent,
            Font::new(TEXT_FAMILY, 11.0),
            row.at(row.width() - 44.0, 14.0, 42.0, 16.0),
            ui.p.text_faint,
        );
        ui.divider(row.left, row.top + row.height() - 1.0, row.width());
        ry += 44.0;
    }

    // Keep Print Screen for clipo instead of Windows Snipping Tool.
    let row = Rect::new(col.left, ry, col.width(), 54.0);
    setting_row(
        ui,
        row,
        &i18n::t("settings.disable_snipping_tool"),
        Some(&i18n::t("settings.disable_snipping_tool.hint")),
        false,
    );
    ui.toggle(
        Hit::ToggleSnippingTool,
        "h.snip",
        "v.snip",
        Rect::new(row.right - 46.0, row.top + 14.0, 46.0, 26.0),
        settings.disable_snipping_tool,
    );
    ry += 54.0;
    let _ = ry;
    y = col.bottom + 18.0;

    // -- output -------------------------------------------------------------
    y = section(ui, content, y, &i18n::t("settings.section.output"));
    let mut output_rows: Vec<f32> = if settings.save_to_file {
        let mut rows = vec![54.0, 54.0, 62.0, 54.0, 54.0];
        if settings.image_format == ImageFormat::Jpeg {
            rows.push(44.0);
        }
        rows
    } else {
        vec![54.0, 54.0]
    };
    output_rows.push(62.0); // recordings folder
    output_rows.push(54.0); // auto-delete
    if settings.auto_delete {
        output_rows.push(54.0);
    }
    col = card(ui, content, y, &output_rows);
    let mut ry = col.top;

    let toggles = [
        (
            Hit::ToggleCopy,
            "settings.copy_clipboard",
            "settings.copy_clipboard.hint",
            settings.copy_to_clipboard,
            "h.copy",
            "v.copy",
        ),
        (
            Hit::ToggleSave,
            "settings.save_file",
            "settings.save_file.hint",
            settings.save_to_file,
            "h.save",
            "v.save",
        ),
    ];

    for (hit, label, hint, value, hover_key, value_key) in toggles {
        let row = Rect::new(col.left, ry, col.width(), 54.0);
        let hint = if hint.is_empty() {
            None
        } else {
            Some(i18n::t(hint))
        };
        setting_row(ui, row, &i18n::t(label), hint.as_deref(), true);
        ui.toggle(
            hit,
            hover_key,
            value_key,
            Rect::new(row.right - 46.0, row.top + 14.0, 46.0, 26.0),
            value,
        );
        ry += 54.0;
    }

    // The folder and the name only matter when a file is written.
    if settings.save_to_file {
        let row = Rect::new(col.left, ry, col.width(), 62.0);
        let folder = settings.output_dir().to_string_lossy().to_string();
        setting_row(ui, row, &i18n::t("settings.save_dir"), Some(&folder), true);
        ui.button(
            Hit::OpenFolder,
            "b.screenshots_folder",
            Rect::new(row.right - 64.0, row.top + 16.0, 64.0, 28.0),
            &i18n::t("settings.open"),
            false,
        );
        ry += 62.0;

        let row = Rect::new(col.left, ry, col.width(), 54.0);
        setting_row(ui, row, &i18n::t("settings.filename"), None, true);
        let choice = Rect::new(row.right - 180.0, row.top, 180.0, 54.0);
        select_rects[Select::Filename.index()] = Some(choice);
        let model = select_options(Select::Filename, &settings);
        ui.select_trigger(
            Hit::SelectFilename,
            "select.filename",
            choice,
            &model.labels[model.selected],
            open_select == Some(Select::Filename),
        );
        ry += 54.0;

        // Format and quality are file concerns too.
        let row = Rect::new(col.left, ry, col.width(), 54.0);
        setting_row(ui, row, &i18n::t("settings.image_format"), None, true);
        let choice = Rect::new(row.right - 140.0, row.top, 140.0, 54.0);
        select_rects[Select::Format.index()] = Some(choice);
        let model = select_options(Select::Format, &settings);
        ui.select_trigger(
            Hit::SelectFormat,
            "select.format",
            choice,
            &model.labels[model.selected],
            open_select == Some(Select::Format),
        );
        ry += 54.0;

        if settings.image_format == ImageFormat::Jpeg {
            let row = Rect::new(col.left, ry, col.width(), 44.0);
            ui.text(
                &i18n::t("settings.quality"),
                Font::new(TEXT_FAMILY, 11.0),
                row.at(2.0, 14.0, 110.0, 16.0),
                ui.p.text_muted,
            );
            let quality = settings.jpeg_quality;
            ui.slider(
                Hit::JpegQuality,
                "h.quality",
                Rect::new(row.left + 104.0, row.top + 8.0, row.width() - 160.0, 28.0),
                quality,
            );
            let percent = format!("{quality}%");
            ui.text(
                &percent,
                Font::new(TEXT_FAMILY, 11.0),
                row.at(row.width() - 44.0, 14.0, 42.0, 16.0),
                ui.p.text_faint,
            );
            ui.divider(row.left, row.top + row.height() - 1.0, row.width());
            ry += 44.0;
        }
    }

    // Recordings always go to Videos\clipo; offer the folder here too.
    let row = Rect::new(col.left, ry, col.width(), 62.0);
    let recordings = settings.recordings_dir().to_string_lossy().to_string();
    setting_row(
        ui,
        row,
        &i18n::t("settings.recordings_dir"),
        Some(&recordings),
        true,
    );
    ui.button(
        Hit::OpenRecordings,
        "b.recordings_folder",
        Rect::new(row.right - 64.0, row.top + 16.0, 64.0, 28.0),
        &i18n::t("settings.open"),
        false,
    );
    ry += 62.0;

    // Auto retention: old screenshots and recordings clipo saved get removed.
    let row = Rect::new(col.left, ry, col.width(), 54.0);
    setting_row(
        ui,
        row,
        &i18n::t("settings.auto_delete"),
        None,
        settings.auto_delete,
    );
    ui.toggle(
        Hit::ToggleAutoDelete,
        "h.autodelete",
        "v.autodelete",
        Rect::new(row.right - 46.0, row.top + 14.0, 46.0, 26.0),
        settings.auto_delete,
    );
    ry += 54.0;

    if settings.auto_delete {
        let row = Rect::new(col.left, ry, col.width(), 54.0);
        setting_row(ui, row, &i18n::t("settings.retention"), None, false);
        let days = settings.retention_days;
        let label = if days == 1 {
            i18n::t("settings.retention.one")
        } else {
            i18n::t("settings.retention.days").replace("{n}", &days.to_string())
        };
        stepper(
            ui,
            (Hit::RetMinus, "s.ret.minus"),
            (Hit::RetPlus, "s.ret.plus"),
            Rect::new(row.right - 142.0, row.top + 13.0, 142.0, 28.0),
            &label,
        );
    }

    y = col.bottom + 18.0;

    // -- upload -------------------------------------------------------------
    y = section(ui, content, y, &i18n::t("settings.section.upload"));
    let upload_rows: &[f32] = if settings.upload_site == UploadSite::Imgur {
        &[54.0, 54.0, 54.0]
    } else {
        &[54.0, 54.0]
    };
    col = card(ui, content, y, upload_rows);
    let mut ry = col.top;
    let row = Rect::new(col.left, ry, col.width(), 54.0);
    setting_row(
        ui,
        row,
        &i18n::t("settings.auto_upload"),
        Some(&i18n::t("settings.auto_upload.hint")),
        true,
    );
    ui.toggle(
        Hit::ToggleAutoUpload,
        "h.autoupload",
        "v.autoupload",
        Rect::new(row.right - 46.0, row.top + 14.0, 46.0, 26.0),
        settings.auto_upload,
    );
    ry += 54.0;

    let row = Rect::new(col.left, ry, col.width(), 54.0);
    setting_row_reserved(ui, row, &i18n::t("settings.upload_site"), None, true, 150.0);
    let choice = Rect::new(row.right - 140.0, row.top, 140.0, 54.0);
    select_rects[Select::UploadSite.index()] = Some(choice);
    let model = select_options(Select::UploadSite, &settings);
    ui.select_trigger(
        Hit::SelectUploadSite,
        "select.upload_site",
        choice,
        &model.labels[model.selected],
        open_select == Some(Select::UploadSite),
    );
    ry += 54.0;

    if settings.upload_site == UploadSite::Imgur {
        let row = Rect::new(col.left, ry, col.width(), 54.0);
        draw_client_id_row(
            ui,
            row,
            &i18n::t("settings.imgur_client_id"),
            Some(&i18n::t("settings.imgur_client_id.hint")),
            client_edit,
            &settings.imgur_client_id,
        );
        ry += 54.0;
    }
    let _ = ry;
    y = col.bottom + 18.0;

    // -- video --------------------------------------------------------------
    y = section(ui, content, y, &i18n::t("settings.section.video"));
    col = card(ui, content, y, &[54.0]);
    let row = Rect::new(col.left, col.top, col.width(), 54.0);
    setting_row_reserved(
        ui,
        row,
        &i18n::t("settings.record_quality"),
        Some(&i18n::t("settings.record_quality.hint")),
        true,
        150.0,
    );
    let choice = Rect::new(row.right - 140.0, row.top, 140.0, 54.0);
    select_rects[Select::Quality.index()] = Some(choice);
    let model = select_options(Select::Quality, &settings);
    ui.select_trigger(
        Hit::SelectQuality,
        "select.quality",
        choice,
        &model.labels[model.selected],
        open_select == Some(Select::Quality),
    );
    y = col.bottom + 18.0;

    // -- feedback -----------------------------------------------------------
    y = section(ui, content, y, &i18n::t("settings.section.feedback"));
    let feedback_rows: &[f32] = if settings.play_sound {
        &[54.0, 44.0, 54.0]
    } else {
        &[54.0, 54.0]
    };
    col = card(ui, content, y, feedback_rows);
    let mut ry = col.top;

    let row = Rect::new(col.left, ry, col.width(), 54.0);
    setting_row(ui, row, &i18n::t("settings.play_sound"), None, true);
    ui.toggle(
        Hit::ToggleSound,
        "h.sound",
        "v.sound",
        Rect::new(row.right - 46.0, row.top + 14.0, 46.0, 26.0),
        settings.play_sound,
    );
    ry += 54.0;

    // The slider only means something while the click is on.
    if settings.play_sound {
        let row = Rect::new(col.left, ry, col.width(), 44.0);
        ui.text(
            &i18n::t("settings.sound_volume"),
            Font::new(TEXT_FAMILY, 11.0),
            row.at(2.0, 14.0, 90.0, 16.0),
            ui.p.text_muted,
        );
        let value = settings.sound_volume;
        ui.slider(
            Hit::SoundVolume,
            "h.volume",
            Rect::new(row.left + 90.0, row.top + 8.0, row.width() - 146.0, 28.0),
            value,
        );
        let percent = format!("{value}%");
        ui.text(
            &percent,
            Font::new(TEXT_FAMILY, 11.0),
            row.at(row.width() - 44.0, 14.0, 42.0, 16.0),
            ui.p.text_faint,
        );
        ui.divider(row.left, row.top + row.height() - 1.0, row.width());
        ry += 44.0;
    }

    let row = Rect::new(col.left, ry, col.width(), 54.0);
    setting_row(ui, row, &i18n::t("settings.show_toast"), None, false);
    ui.toggle(
        Hit::ToggleToast,
        "h.toast",
        "v.toast",
        Rect::new(row.right - 46.0, row.top + 14.0, 46.0, 26.0),
        settings.show_toast,
    );
    y = col.bottom + 18.0;

    // -- shortcuts ----------------------------------------------------------
    y = section(ui, content, y, &i18n::t("settings.section.hotkeys"));
    col = card(ui, content, y, &[50.0, 50.0, 50.0, 50.0, 46.0]);
    let mut ry = col.top;

    let binds = [
        (
            Hit::BindArea,
            Hit::ClearBindArea,
            "settings.hotkeys.capture_area",
            settings.hotkeys.capture_area.clone(),
            Bind::Area,
            "b.hk.area",
            "b.hk.clear_area",
        ),
        (
            Hit::BindFullscreen,
            Hit::ClearBindFullscreen,
            "settings.hotkeys.capture_fullscreen",
            settings.hotkeys.capture_fullscreen.clone(),
            Bind::Fullscreen,
            "b.hk.full",
            "b.hk.clear_full",
        ),
        (
            Hit::BindPanel,
            Hit::ClearBindPanel,
            "settings.hotkeys.open_panel",
            settings.hotkeys.open_panel.clone(),
            Bind::Panel,
            "b.hk.panel",
            "b.hk.clear_panel",
        ),
        (
            Hit::BindRecord,
            Hit::ClearBindRecord,
            "settings.hotkeys.record_area",
            settings.hotkeys.record_area.clone(),
            Bind::Record,
            "b.hk.record",
            "b.hk.clear_record",
        ),
    ];

    for (hit, clear_hit, label, value, bind, key, clear_key) in binds {
        let row = Rect::new(col.left, ry, col.width(), 50.0);
        setting_row(ui, row, &i18n::t(label), None, true);
        let active = listening == Some(bind);
        let shown = hotkeys::display(&value);
        let has_value = !shown.trim().is_empty();
        let text = if active {
            i18n::t("settings.hotkeys.press")
        } else if !has_value {
            i18n::t("settings.hotkeys.none")
        } else {
            shown
        };
        let chip_font = Font::new(TEXT_FAMILY, 10.5);
        let (measured, _) = ui.r.measure(&text, &chip_font, 1_000.0);
        let w = (measured + 22.0).max(66.0);
        let chip_right = if has_value {
            row.right - 30.0
        } else {
            row.right
        };
        let chip = Rect::new(chip_right - w, row.top + 13.0, w, 26.0);
        ui.interact(hit, key, chip);
        ui.chip(chip, &text, active);
        if has_value {
            let clear = Rect::new(row.right - 26.0, row.top + 13.0, 26.0, 26.0);
            ui.glyph_button(clear_hit, clear_key, clear, "x");
        }
        ry += 50.0;
    }

    ui.button_icon(
        Hit::ResetHotkeys,
        "b.reset",
        Rect::new(col.left + 2.0, ry + 8.0, 160.0, 30.0),
        &i18n::t("settings.hotkeys.reset"),
        "rotate-ccw",
        false,
    );
    y = col.bottom + 18.0;

    // -- about --------------------------------------------------------------
    y = section(ui, content, y, &i18n::t("settings.section.about"));
    ui.text(
        &format!(
            "{} {}",
            i18n::t("settings.about.version"),
            env!("CARGO_PKG_VERSION")
        ),
        Font::new(TEXT_FAMILY, 11.5),
        Rect::new(content.left + 2.0, y, content.width(), 18.0),
        ui.p.text_muted,
    );
    ui.text(
        &i18n::t("settings.about.text"),
        Font::new(TEXT_FAMILY, 11.0).wrapped(),
        Rect::new(content.left + 2.0, y + 22.0, content.width() - 4.0, 40.0),
        ui.p.text_faint,
    );
    y += 72.0;
    let status = crate::update::status();
    let mut when = if status.checking {
        i18n::t("settings.checking_updates")
    } else {
        match status.last_check {
            Some(ts) => {
                let text = i18n::t("settings.last_update_check");
                text.replace("{when}", &checked_ago(ts))
            }
            None => i18n::t("settings.last_update_never"),
        }
    };
    if status.failed && !status.checking {
        when = format!("{when} · {}", i18n::t("settings.update_failed"));
    }
    ui.text(
        &when,
        Font::new(TEXT_FAMILY, 10.5),
        Rect::new(content.left + 2.0, y, content.width() - 4.0, 16.0),
        ui.p.text_faint,
    );
    y += 22.0;
    let check = if status.checking {
        i18n::t("settings.checking_updates")
    } else {
        i18n::t("settings.check_updates")
    };
    let check_w = (36.0 + check.chars().count() as f32 * 7.4).max(120.0);
    ui.button_icon(
        Hit::CheckUpdates,
        "b.check_updates",
        Rect::new(content.left + 2.0, y, check_w, 32.0),
        &check,
        "refresh-cw",
        false,
    );
    y += 42.0;
    let star = i18n::t("settings.star_github");
    let star_w = (36.0 + star.chars().count() as f32 * 7.4).max(120.0);
    ui.button_icon(
        Hit::StarGithub,
        "b.star",
        Rect::new(content.left + 2.0, y, star_w, 32.0),
        &star,
        "star",
        false,
    );
    y += 42.0;
    let reset = i18n::t("settings.reset_settings");
    let reset_w = (36.0 + reset.chars().count() as f32 * 7.4).max(120.0);
    ui.button_icon(
        Hit::ResetSettings,
        "b.reset_settings",
        Rect::new(content.left + 2.0, y, reset_w, 32.0),
        &reset,
        "trash-2",
        false,
    );
    y += 50.0;

    ui.clip = root;
    ui.r.pop_clip();

    // `y` starts at content.top - scroll, so add scroll back to report the
    // unscrolled content height.
    (y + scroll - content.top, select_rects)
}

/// A section heading, with the gap that keeps it attached to its rows.
fn section(ui: &mut Ui<'_, Hit>, content: Rect, y: f32, label: &str) -> f32 {
    ui.section_label(
        Rect::new(content.left + 2.0, y + 4.0, content.width(), 16.0),
        label,
    );
    y + 25.0
}

/// A cardless section body: the rows themselves carry the hairlines, so no
/// box is drawn around them. Returns the column rectangle rows are drawn in.
fn card(_ui: &mut Ui<'_, Hit>, content: Rect, y: f32, rows: &[f32]) -> Rect {
    let height = rows.iter().sum::<f32>();
    Rect::new(content.left, y, content.width(), height)
}

fn setting_row(ui: &mut Ui<'_, Hit>, row: Rect, label: &str, hint: Option<&str>, divider: bool) {
    setting_row_reserved(ui, row, label, hint, divider, 100.0);
}

/// Same as `setting_row`, but leaves `hint_reserve` px free on the right for
/// a wider control (a stepper) so long hints cannot run underneath it.
fn setting_row_reserved(
    ui: &mut Ui<'_, Hit>,
    row: Rect,
    label: &str,
    hint: Option<&str>,
    divider: bool,
    hint_reserve: f32,
) {
    let label_y = if hint.is_some() {
        (row.height() - 34.0) / 2.0
    } else {
        (row.height() - 18.0) / 2.0
    };
    ui.text(
        label,
        Font::new(TEXT_FAMILY, 12.5),
        row.at(2.0, label_y, (row.width() - 140.0).max(40.0), 18.0),
        ui.p.text,
    );
    if let Some(hint) = hint {
        let max_w = (row.width() - hint_reserve).max(40.0);
        let font = Font::new(TEXT_FAMILY, 10.0);
        let (measured, _) = ui.r.measure(hint, &font, 10_000.0);
        let shown = if measured <= max_w {
            hint.to_string()
        } else {
            let chars: Vec<char> = hint.chars().collect();
            let mut lo = 0usize;
            let mut hi = chars.len();
            while lo < hi {
                let mid = (lo + hi + 1) / 2;
                let mut candidate: String = chars[..mid].iter().collect();
                candidate.push('…');
                let (w, _) = ui.r.measure(&candidate, &font, 10_000.0);
                if w <= max_w {
                    lo = mid;
                } else {
                    hi = mid - 1;
                }
            }
            let mut out: String = chars[..lo].iter().collect();
            out.push('…');
            out
        };
        ui.text(
            &shown,
            font,
            row.at(2.0, label_y + 18.0, max_w, 15.0),
            ui.p.text_faint,
        );
    }
    let _ = divider;
    ui.divider(row.left, row.top + row.height() - 1.0, row.width());
}

fn format_duration(total_secs: u64) -> String {
    if total_secs >= 3600 {
        format!(
            "{}:{:02}:{:02}",
            total_secs / 3600,
            (total_secs % 3600) / 60,
            total_secs % 60
        )
    } else {
        format!("{:02}:{:02}", total_secs / 60, total_secs % 60)
    }
}

fn format_size(bytes: u64) -> String {
    if bytes >= 1_073_741_824 {
        format!("{:.1} GB", bytes as f64 / 1_073_741_824.0)
    } else if bytes >= 1_048_576 {
        format!("{:.1} MB", bytes as f64 / 1_048_576.0)
    } else if bytes >= 1024 {
        format!("{:.0} KB", bytes as f64 / 1024.0)
    } else {
        format!("{bytes} B")
    }
}

fn hotkey_label(which: &str) -> String {
    state::with(|s| {
        let spec = match which {
            "capture_fullscreen" => &s.settings.hotkeys.capture_fullscreen,
            "record_area" => &s.settings.hotkeys.record_area,
            _ => &s.settings.hotkeys.capture_area,
        };
        if spec.trim().is_empty() {
            i18n::t("settings.hotkeys.none")
        } else {
            hotkeys::display(spec)
        }
    })
}

pub fn palette() -> theme::Palette {
    let (accent, background) =
        state::with(|s| (s.settings.accent.clone(), s.settings.background.clone()));
    let mut palette = theme::BASE;
    if let Some(hex) = theme::parse_hex(&accent) {
        palette = palette.with_accent(hex);
    }
    if let Some(hex) = theme::parse_hex(&background) {
        palette = palette.with_background(hex);
    }
    palette
}

fn anchor_position(width: i32, height: i32) -> (i32, i32) {
    // Monitor rectangles are physical pixels for this process; SPI_GETWORKAREA
    // is not, so it is deliberately avoided.
    let work = crate::monitor::primary()
        .map(|m| m.work)
        .unwrap_or(crate::monitor::RectI::new(0, 0, 1920, 1080));
    let margin = 12;
    (
        work.x + work.w - width - margin,
        work.y + work.h - height - margin,
    )
}

unsafe fn apply_chrome(hwnd: HWND) {
    unsafe {
        let dark = windows::core::BOOL::from(true);
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &dark as *const _ as *const _,
            std::mem::size_of::<windows::core::BOOL>() as u32,
        );

        // The window surface is per-pixel alpha, so the rounded outline comes
        // from the drawing itself (see paint).

    }
}

// ---------------------------------------------------------------------------
// Keyboard
// ---------------------------------------------------------------------------

enum KeyResult {
    Ignore,
    Redraw,
    Close,
}

fn on_key(vk: u32) -> KeyResult {
    let listening = PANEL.with(|c| c.borrow().as_ref().and_then(|p| p.listening));
    let Some(bind) = listening else {
        return if vk == 0x1B {
            KeyResult::Close
        } else {
            KeyResult::Ignore
        };
    };

    if matches!(vk, 0x10 | 0x11 | 0x12 | 0x5B | 0x5C) {
        return KeyResult::Ignore;
    }
    if vk == 0x1B {
        set_listening(None);
        Command::EnableHotkeys.post(state::with(|s| s.controller));
        return KeyResult::Redraw;
    }

    let spec = hotkeys::format(modifier_state(), vk);
    assign_binding(bind, spec);
    reload_hotkeys();
    set_listening(None);
    KeyResult::Redraw
}

fn modifier_state() -> u32 {
    use windows::Win32::UI::Input::KeyboardAndMouse::{MOD_ALT, MOD_CONTROL, MOD_SHIFT, MOD_WIN};
    let mut mods = 0u32;
    unsafe {
        if GetKeyState(0x11) < 0 {
            mods |= MOD_CONTROL.0;
        }
        if GetKeyState(0x10) < 0 {
            mods |= MOD_SHIFT.0;
        }
        if GetKeyState(0x12) < 0 {
            mods |= MOD_ALT.0;
        }
        if GetKeyState(0x5B) < 0 || GetKeyState(0x5C) < 0 {
            mods |= MOD_WIN.0;
        }
    }
    mods
}

// ---------------------------------------------------------------------------
// Window procedure
// ---------------------------------------------------------------------------

/// Shared key-down path for `WM_KEYDOWN` and, while capturing a binding,
/// `WM_SYSKEYDOWN` (Windows sends F10 and Alt+key combinations as system
/// keys, so without this F10 could never be recorded as a hotkey).
unsafe fn handle_keydown(hwnd: HWND, vk: u32) -> LRESULT {
    unsafe {
        let client_editing = PANEL.with(|cell| {
            cell.borrow()
                .as_ref()
                .is_some_and(|p| p.client_edit.is_some())
        });
        if client_editing {
            if vk == 0x1B {
                PANEL.with(|cell| {
                    if let Some(p) = cell.borrow_mut().as_mut() {
                        p.client_edit = None;
                    }
                });
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            return LRESULT(0);
        }
        let hex_editing = PANEL.with(|cell| {
            cell.borrow()
                .as_ref()
                .is_some_and(|p| p.hex_edit.is_some())
        });
        if hex_editing {
            if vk == 0x1B {
                PANEL.with(|cell| {
                    if let Some(p) = cell.borrow_mut().as_mut() {
                        p.hex_edit = None;
                    }
                });
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            return LRESULT(0);
        }
        let popup_open = PANEL.with(|cell| {
            cell.borrow()
                .as_ref()
                .is_some_and(|p| p.open_select.is_some() || p.ctx_menu.is_some())
        });
        if popup_open {
            if vk == 0x1B {
                PANEL.with(|cell| {
                    if let Some(p) = cell.borrow_mut().as_mut() {
                        p.open_select = None;
                        p.ctx_menu = None;
                    }
                });
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            return LRESULT(0);
        }
        let confirm_open = PANEL.with(|cell| {
            cell.borrow()
                .as_ref()
                .is_some_and(|p| p.confirm.is_some())
        });
        if confirm_open {
            if vk == 0x1B {
                PANEL.with(|cell| {
                    if let Some(p) = cell.borrow_mut().as_mut() {
                        p.confirm = None;
                    }
                });
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            return LRESULT(0);
        }
        match on_key(vk) {
            KeyResult::Redraw => {
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            KeyResult::Close => hide(),
            KeyResult::Ignore => {}
        }
        LRESULT(0)
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_NCCALCSIZE if wparam.0 != 0 => LRESULT(0),
            WM_NCHITTEST => LRESULT(HTCLIENT as isize),
            WM_ERASEBKGND => LRESULT(1),
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let _ = BeginPaint(hwnd, &mut ps);
                PANEL.with(|cell| {
                    if let Some(panel) = cell.borrow_mut().as_mut() {
                        panel.paint();
                    }
                });
                let _ = EndPaint(hwnd, &ps);
                LRESULT(0)
            }
            WM_TIMER if wparam.0 == TIMER_ANIM => {
                let mut apply: Option<(i32, i32, i32, i32, u8, bool, bool)> = None;
                PANEL.with(|cell| {
                    if let Some(panel) = cell.borrow_mut().as_mut() {
                        let now = Instant::now();
                        let dt = (now - panel.last_tick).as_secs_f32().clamp(0.001, 0.03);
                        panel.last_tick = now;
                        let mut moving = panel.anims.step(dt);

                        // Smooth wheel scrolling.
                        let diff = panel.scroll_target - panel.scroll;
                        if diff.abs() > 0.5 {
                            panel.scroll += diff * (dt * 16.0).clamp(0.0, 1.0);
                            moving = true;
                        } else {
                            panel.scroll = panel.scroll_target;
                        }

                        if panel.open < 1.0 {
                            panel.open = (panel.open + dt / 0.16).min(1.0);
                        }
                        // Page transition: 0 -> 1, then the stale frame is
                        // dropped so the copy does not sit in memory.
                        if panel.page_t < 1.0 {
                            panel.page_t = (panel.page_t + dt / 0.20).min(1.0);
                            moving = true;
                            if panel.page_t >= 1.0 {
                                panel.page_snapshot = None;
                            }
                        }
                        let eased = ui::ease_out(panel.open);
                        let alpha = (eased * 255.0) as u8;
                        // Layered presentation carries its own alpha; mixing
                        // this with SetLayeredWindowAttributes breaks it.
                        panel.renderer.set_window_alpha(alpha);
                        let offset = ((1.0 - eased) * 14.0) as i32;
                        let width = (PANEL_W * panel.scale).round() as i32;
                        let height = (panel.dip_height * panel.scale).round() as i32;
                        let x = panel.base.0;
                        let y = panel.base.1 + offset;
                        let moved = panel.placed != (x, y, width, height);
                        panel.placed = (x, y, width, height);
                        apply = Some((
                            x,
                            y,
                            width,
                            height,
                            alpha,
                            !moving && panel.open >= 1.0,
                            moved,
                        ));
                    }
                });

                if let Some((x, y, w, h, _alpha, settle, moved)) = apply {
                    if moved {
                        let _ = SetWindowPos(
                            hwnd,
                            None,
                            x,
                            y,
                            w,
                            h,
                            SWP_NOZORDER | SWP_NOACTIVATE,
                        );
                    }
                    let _ = InvalidateRect(Some(hwnd), None, false);
                    if settle {
                        let _ = KillTimer(Some(hwnd), TIMER_ANIM);
                        fine_timer(false);
                    }
                }
                LRESULT(0)
            }
            WM_MOUSEMOVE => {
                let pos = client_point(lparam);
                let mut changed = false;
                // A slider keeps following the pointer while the button is down.
                let still_down = (wparam.0 & 0x0001) != 0;
                let dragging = PANEL.with(|cell| {
                    let mut guard = cell.borrow_mut();
                    let Some(panel) = guard.as_mut() else { return false };
                    // A release outside the window never reaches us, so drop
                    // the drag as soon as the button is seen up.
                    if !still_down {
                        panel.drag = None;
                        return false;
                    }
                    match panel.drag {
                        Some(hit @ (Hit::SoundVolume | Hit::JpegQuality | Hit::GaussianDensity)) => {
                            panel.set_slider_at(hit, pos.0)
                        }
                        _ => false,
                    }
                });
                if dragging {
                    let _ = InvalidateRect(Some(hwnd), None, false);
                    arm_animation(hwnd);
                    return LRESULT(0);
                }
                PANEL.with(|cell| {
                    if let Some(panel) = cell.borrow_mut().as_mut() {
                        let hit = panel.hit_at(pos.0, pos.1);
                        panel.mouse = pos;
                        if panel.hover != hit {
                            panel.hover = hit;
                            changed = true;
                        }
                    }
                });
                if changed {
                    // Keep the animation timer alive: it stops once everything
                    // settles, and hover fades need it running again.
                    arm_animation(hwnd);
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
                LRESULT(0)
            }
            WM_SETCURSOR => {
                let hand = PANEL.with(|cell| {
                    cell.borrow()
                        .as_ref()
                        .map(|panel| panel.hover.is_some())
                        .unwrap_or(false)
                });
                let which = if hand { IDC_HAND } else { IDC_ARROW };
                if let Ok(cursor) = LoadCursorW(None, which) {
                    let _ = SetCursor(Some(cursor));
                }
                LRESULT(1)
            }
            WM_LBUTTONDOWN => {
                let pos = client_point(lparam);
                let committed = PANEL.with(|cell| {
                    let mut guard = cell.borrow_mut();
                    let Some(panel) = guard.as_mut() else { return false };
                    let mut changed = false;
                    if panel.hex_edit.is_some()
                        && !matches!(
                            panel.hit_at(pos.0, pos.1),
                            Some(Hit::AccentHex | Hit::BackgroundHex)
                        )
                    {
                        commit_hex_edit(panel);
                        changed = true;
                    }
                    if panel.client_edit.is_some()
                        && !matches!(panel.hit_at(pos.0, pos.1), Some(Hit::ImgurClientId))
                    {
                        commit_client_edit(panel);
                        changed = true;
                    }
                    changed
                });
                if committed {
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
                let grabbed = PANEL.with(|cell| {
                    let mut guard = cell.borrow_mut();
                    let Some(panel) = guard.as_mut() else { return false };
                    if panel.confirm.is_some()
                        || panel.ctx_menu.is_some()
                        || panel.open_select.is_some()
                    {
                        return false;
                    }
                    panel.drag = None;
                    match panel.hit_at(pos.0, pos.1) {
                        Some(hit @ (Hit::SoundVolume | Hit::JpegQuality | Hit::GaussianDensity)) => {
                            panel.drag = Some(hit);
                            panel.set_slider_at(hit, pos.0)
                        }
                        _ => false,
                    }
                });
                if grabbed {
                    arm_animation(hwnd);
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                let pos = client_point(lparam);
                let was_dragging = PANEL.with(|cell| {
                    let mut guard = cell.borrow_mut();
                    guard.as_mut().and_then(|p| p.drag.take())
                });
                if let Some(hit) = was_dragging {
                    // Dragging only changes the value; the release is what
                    // writes it to disk (and previews the click).
                    action(hit);
                    return LRESULT(0);
                }
                let pending = PANEL.with(|cell| {
                    let mut guard = cell.borrow_mut();
                    let panel = guard.as_mut()?;
                    let Some(hit) = panel.hit_at(pos.0, pos.1) else {
                        // A click outside an open select or context menu closes it.
                        panel.open_select = None;
                        panel.ctx_menu = None;
                        return None;
                    };
                    panel.activate(hit)
                });
                arm_animation(hwnd);
                match pending {
                    Some(hit) => action(hit),
                    None => invalidate(),
                }
                LRESULT(0)
            }
            WM_RBUTTONUP => {
                let pos = client_point(lparam);
                let redraw = PANEL.with(|cell| {
                    let mut guard = cell.borrow_mut();
                    let Some(panel) = guard.as_mut() else { return false };
                    if panel.confirm.is_some() {
                        return false;
                    }
                    let index = match panel.hit_at(pos.0, pos.1) {
                        Some(Hit::Recent(index)) | Some(Hit::RecentReveal(index)) => Some(index),
                        _ => None,
                    };
                    if let Some(index) = index {
                        panel.ctx_menu = Some(CtxMenu {
                            index,
                            x: pos.0,
                            y: pos.1,
                        });
                        panel.open_select = None;
                        true
                    } else {
                        let changed = panel.ctx_menu.is_some() || panel.open_select.is_some();
                        panel.ctx_menu = None;
                        panel.open_select = None;
                        changed
                    }
                });
                if redraw {
                    arm_animation(hwnd);
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
                LRESULT(0)
            }
            WM_MOUSEWHEEL => {
                let closed_menu = PANEL.with(|cell| {
                    let mut guard = cell.borrow_mut();
                    let Some(panel) = guard.as_mut() else { return false };
                    if panel.open_select.take().is_some() || panel.ctx_menu.take().is_some() {
                        return true;
                    }
                    if panel.page == Page::Settings {
                        let delta = ((wparam.0 >> 16) & 0xFFFF) as i16 as f32 / 120.0;
                        panel.scroll_target =
                            (panel.scroll_target - delta * 54.0).clamp(0.0, panel.max_scroll);
                        return true;
                    }
                    false
                });
                if closed_menu {
                    arm_animation(hwnd);
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
                LRESULT(0)
            }
            WM_KEYDOWN => handle_keydown(hwnd, wparam.0 as u32),
            WM_SYSKEYDOWN => {
                // F10 and Alt+key arrive as system keys. Capture them only
                // while recording a binding; otherwise leave Alt+F4 and other
                // system shortcuts to the default window procedure.
                let listening = PANEL.with(|cell| {
                    cell.borrow()
                        .as_ref()
                        .is_some_and(|p| p.listening.is_some())
                });
                if listening {
                    handle_keydown(hwnd, wparam.0 as u32)
                } else {
                    DefWindowProcW(hwnd, msg, wparam, lparam)
                }
            }
            // Swallow the matching system key-up/char while the panel is
            // focused so F10 does not activate a menu or beep.
            WM_SYSKEYUP | WM_SYSCHAR => LRESULT(0),
            WM_CHAR => {
                let ch = char::from_u32(wparam.0 as u32).unwrap_or('\0');
                let (changed, apply) = PANEL.with(|cell| {
                    let mut guard = cell.borrow_mut();
                    let Some(panel) = guard.as_mut() else {
                        return (false, None);
                    };
                    if panel.confirm.is_some()
                        || panel.open_select.is_some()
                        || panel.ctx_menu.is_some()
                    {
                        return (false, None);
                    }
                    if panel.client_edit.is_some() {
                        let changed = handle_client_char(panel, ch);
                        return (changed, None);
                    }
                    handle_hex_char(panel, ch)
                });
                if let Some((field, rgb)) = apply {
                    set_custom_color(field, rgb);
                }
                if changed {
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
                LRESULT(0)
            }
            WM_ACTIVATE => {
                if (wparam.0 & 0xFFFF) == 0 {
                    let close_on_blur = state::with(|s| s.settings.close_panel_on_focus_loss);
                    let settled = PANEL.with(|cell| {
                        cell.borrow()
                            .as_ref()
                            .map(|p| p.shown_at.elapsed().as_millis() > 250)
                            .unwrap_or(true)
                    });
                    if close_on_blur && settled {
                        hide();
                    }
                }
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}

/// While an animation runs, ask Windows for 1 ms timer resolution. Without it
/// a 15 ms timer is delivered lazily (about 10 ms then about 22 ms), which
/// makes even a correctly eased scroll look uneven. Released when it stops.
static FINE_TIMER: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn fine_timer(on: bool) {
    use std::sync::atomic::Ordering;
    let was = FINE_TIMER.swap(on, Ordering::Relaxed);
    unsafe {
        if on && !was {
            let _ = windows::Win32::Media::timeBeginPeriod(1);
        } else if !on && was {
            let _ = windows::Win32::Media::timeEndPeriod(1);
        }
    }
}

fn arm_animation(hwnd: HWND) {
    PANEL.with(|cell| {
        if let Some(panel) = cell.borrow_mut().as_mut() {
            panel.last_tick = Instant::now();
        }
    });
    fine_timer(true);
    unsafe {
        SetTimer(Some(hwnd), TIMER_ANIM, 15, None);
    }
}

fn client_point(lparam: LPARAM) -> (f32, f32) {
    let x = (lparam.0 & 0xFFFF) as u16 as i16 as f32;
    let y = ((lparam.0 >> 16) & 0xFFFF) as u16 as i16 as f32;
    let scale = PANEL.with(|c| c.borrow().as_ref().map(|p| p.scale).unwrap_or(1.0));
    (x / scale, y / scale)
}