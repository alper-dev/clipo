//! Screen recording: full monitor to H.264 MP4 via Windows Graphics Capture
//! and Media Foundation, with a floating bar that follows the panel palette.
//!
//! `F9` dims the monitor under the cursor with a live (not frozen) veil and
//! opens a pre-recording bar. It holds microphone and system audio switches,
//! their device selectors and a Start button. Start (or Enter) records
//! immediately and removes the veil; the bar becomes a timer with Stop (or
//! `F9`). Esc or `F9` before Start closes the bar without recording.
//! Microphone and system audio are mixed into one AAC stereo track. The bar
//! and veil are never part of the capture.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, SyncSender};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{
    COLORREF, CloseHandle, HANDLE, HWND, LPARAM, LRESULT, POINT, RECT, WAIT_OBJECT_0, WPARAM,
};
use windows::Win32::Graphics::Direct3D::D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_COMPARISON_NEVER,
    D3D11_FILTER_MIN_MAG_MIP_LINEAR, D3D11_FLOAT32_MAX, D3D11_SAMPLER_DESC,
    D3D11_TEXTURE_ADDRESS_CLAMP, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11_VIEWPORT,
    ID3D11DepthStencilView, ID3D11Device, ID3D11DeviceContext, ID3D11PixelShader,
    ID3D11RenderTargetView, ID3D11SamplerState, ID3D11ShaderResourceView, ID3D11Texture2D,
    ID3D11VertexShader,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateSolidBrush, DeleteObject, EndPaint, FillRect, InvalidateRect, PAINTSTRUCT,
    ScreenToClient, ValidateRect,
};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::System::Threading::{CreateEventW, SetEvent, WaitForMultipleObjects};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    HOT_KEY_MODIFIERS, MOD_NOREPEAT, RegisterHotKey, UnregisterHotKey,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, Interface, PCWSTR, w};

use crate::audio::{self, DeviceList, Source, CHANNELS, SAMPLE_RATE};
use crate::capture::{self, CaptureStream};
use crate::monitor::{self, Monitor};
use crate::panel::render::{Font, Rect, Renderer};
use crate::panel::ui::TEXT_FAMILY;
use crate::theme::Rgba;
use crate::{i18n, panel, state, storage};

pub mod replay;

const CLASS: PCWSTR = w!("clipo.recordbar");
const DIM_CLASS: PCWSTR = w!("clipo.recorddim");
const TIMER_ANIM: usize = 1;
const TIMER_POLL: usize = 2;
const TIMER_REC: usize = 3;
const HOTKEY_ESC: i32 = 0x71A1;
const HOTKEY_ENTER: i32 = 0x71A2;
const WM_RECORD_START: u32 = WM_APP + 11;
const WM_REFRESH_READY: u32 = WM_APP + 12;
const WM_CANCEL_READY: u32 = WM_APP + 13;

// Geometry in DIPs, matching the screenshot hint bar.
const TOP: f32 = 34.0;
const BAR_H: f32 = 46.0;
const RADIUS: f32 = 14.0;
const PAD: f32 = 18.0;
const SWITCH_W: f32 = 30.0;
const SWITCH_H: f32 = 18.0;
const ICON: f32 = 16.0;
const GAP_SWITCH: f32 = 8.0;
const GAP_ICON: f32 = 7.0;
const GAP_LABEL: f32 = 10.0;
const GAP_CHIP: f32 = 8.0;
const DIV_GAP: f32 = 15.0;
const DIV_TOTAL: f32 = DIV_GAP * 2.0 + 1.0;
const SELECT_H: f32 = 30.0;
const CHIP_H: f32 = 24.0;
const POPUP_GAP: f32 = 6.0;
const POPUP_PAD: f32 = 8.0;
const POPUP_ROW: f32 = 30.0;
const REC_W: f32 = 170.0;
const RES_SELECT_W: f32 = 88.0;
const FPS_SELECT_W: f32 = 88.0;
const FPS_OPTIONS: [u32; 2] = [30, 60];
const HEIGHT_OPTIONS: [u32; 5] = [2160, 1440, 1080, 720, 480];

const REC_DOT: Rgba = Rgba::rgb(0xFF5F57);

const STOP_RECT_DIPS: Rect = Rect {
    left: 84.0,
    top: 8.0,
    right: 114.0,
    bottom: 38.0,
};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ReadyHit {
    MicToggle,
    AudioToggle,
    ReplayToggle,
    MicSelect,
    AudioSelect,
    ResolutionSelect,
    FpsSelect,
    Start,
    Cancel,
    PopupRow(usize),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum PopupKind {
    Mic,
    Audio,
    Resolution,
    Fps,
}

enum PopupChoice {
    DefaultDevice,
    Device(String),
    Height(u32),
    Fps(u32),
}

struct PopupEntry {
    label: String,
    selected: bool,
    choice: PopupChoice,
}

struct Ready {
    monitor: Monitor,
    mic: DeviceList,
    audio: DeviceList,
    popup: Option<PopupKind>,
    /// Window that was foreground before the bar took focus; handed back when
    /// recording starts or the ready bar closes.
    previous_foreground: HWND,
}

struct Recording {
    started: Instant,
    stop: Arc<AtomicBool>,
    handle: JoinHandle<Result<RecInfo, String>>,
    path: PathBuf,
    last_sec: u64,
}

enum Phase {
    Idle,
    Ready(Ready),
    Recording(Recording),
}

struct BarWindow {
    hwnd: HWND,
    renderer: Renderer,
    scale: f32,
    hits: Vec<(ReadyHit, Rect)>,
    hover: Option<ReadyHit>,
    pressed: Option<ReadyHit>,
    stop_hover: bool,
    stop_pressed: bool,
    // Animations, all 0..=1.
    open_t: f32,
    mic_t: f32,
    audio_t: f32,
    replay_t: f32,
    hover_t: f32,
    popup_t: f32,
    anim_armed: bool,
    anim_last: Instant,
}

struct DimOverlay {
    hwnd: HWND,
}

struct Recorder {
    bar: Option<BarWindow>,
    phase: Phase,
}

struct RecInfo {
    width: u32,
    height: u32,
    duration_secs: u32,
    size_bytes: u64,
}

#[derive(Clone, Copy)]
struct ReadyAnim {
    mic_t: f32,
    audio_t: f32,
    replay_t: f32,
    hover_t: f32,
    popup_t: f32,
}

static FINE_TIMER: AtomicBool = AtomicBool::new(false);

thread_local! {
    static RECORDER: RefCell<Option<Recorder>> = const { RefCell::new(None) };
    static DIM_OVERLAY: RefCell<Option<DimOverlay>> = const { RefCell::new(None) };
}

fn with_rec<R>(f: impl FnOnce(&mut Recorder) -> R) -> R {
    RECORDER.with(|cell| {
        let mut guard = cell.borrow_mut();
        if guard.is_none() {
            *guard = Some(Recorder {
                bar: None,
                phase: Phase::Idle,
            });
        }
        f(guard.as_mut().expect("recorder state"))
    })
}

fn fine_timer(on: bool) {
    let was = FINE_TIMER.swap(on, Ordering::Relaxed);
    unsafe {
        if on && !was {
            let _ = windows::Win32::Media::timeBeginPeriod(1);
        } else if !on && was {
            let _ = windows::Win32::Media::timeEndPeriod(1);
        }
    }
}

/// Exponential approach toward `target`; true while still moving.
fn smooth(cur: &mut f32, target: f32, rate: f32, dt: f32) -> bool {
    let diff = target - *cur;
    if diff.abs() < 0.0015 {
        *cur = target;
        return false;
    }
    *cur += diff * (1.0 - (-rate * dt).exp());
    if (*cur - target).abs() < 0.0015 {
        *cur = target;
        return false;
    }
    true
}

fn arm_anim(hwnd: HWND) {
    let armed = RECORDER.with(|cell| {
        let mut guard = cell.borrow_mut();
        let Some(bar) = guard.as_mut().and_then(|r| r.bar.as_mut()) else {
            return false;
        };
        if bar.anim_armed {
            return false;
        }
        bar.anim_armed = true;
        bar.anim_last = Instant::now();
        true
    });
    if armed {
        fine_timer(true);
        unsafe {
            SetTimer(Some(hwnd), TIMER_ANIM, 15, None);
        }
    }
}

fn stop_anim(hwnd: HWND) {
    RECORDER.with(|cell| {
        if let Some(bar) = cell.borrow_mut().as_mut().and_then(|r| r.bar.as_mut()) {
            if bar.hwnd == hwnd {
                bar.anim_armed = false;
            }
        }
    });
    unsafe {
        let _ = KillTimer(Some(hwnd), TIMER_ANIM);
    }
    fine_timer(false);
}

fn anim_tick(hwnd: HWND) {
    let settings = state::with(|s| s.settings.clone());
    let still = RECORDER.with(|cell| {
        let mut guard = cell.borrow_mut();
        let Some(rec) = guard.as_mut() else {
            return false;
        };
        let Some(bar) = rec.bar.as_mut() else {
            return false;
        };
        if bar.hwnd != hwnd {
            return false;
        }
        let now = Instant::now();
        let dt = now
            .duration_since(bar.anim_last)
            .as_secs_f32()
            .clamp(0.001, 0.05);
        bar.anim_last = now;
        let mut active = false;
        active |= smooth(&mut bar.open_t, 1.0, 15.0, dt);
        active |= smooth(
            &mut bar.mic_t,
            if settings.record_mic { 1.0 } else { 0.0 },
            20.0,
            dt,
        );
        active |= smooth(
            &mut bar.audio_t,
            if settings.record_system_audio { 1.0 } else { 0.0 },
            20.0,
            dt,
        );
        active |= smooth(
            &mut bar.replay_t,
            if settings.replay_enabled { 1.0 } else { 0.0 },
            20.0,
            dt,
        );
        let hover_target = match &rec.phase {
            Phase::Ready(_) => {
                if bar.hover.is_some() {
                    1.0
                } else {
                    0.0
                }
            }
            Phase::Recording(_) => {
                if bar.stop_hover {
                    1.0
                } else {
                    0.0
                }
            }
            Phase::Idle => 0.0,
        };
        active |= smooth(&mut bar.hover_t, hover_target, 18.0, dt);
        let popup_target = match &rec.phase {
            Phase::Ready(ready) if ready.popup.is_some() => 1.0,
            _ => 0.0,
        };
        active |= smooth(&mut bar.popup_t, popup_target, 20.0, dt);
        active
    });
    let _ = unsafe { InvalidateRect(Some(hwnd), None, false) };
    if !still {
        RECORDER.with(|cell| {
            if let Some(bar) = cell.borrow_mut().as_mut().and_then(|r| r.bar.as_mut()) {
                if bar.hwnd == hwnd {
                    bar.anim_armed = false;
                }
            }
        });
        unsafe {
            let _ = KillTimer(Some(hwnd), TIMER_ANIM);
        }
        fine_timer(false);
    }
}

/// Re-enumerate audio endpoints while the ready bar is open, so plugging in
/// headphones updates an already-open device list too.
fn poll_devices() {
    let ready = RECORDER.with(|cell| {
        cell.borrow()
            .as_ref()
            .is_some_and(|r| matches!(r.phase, Phase::Ready(_)))
    });
    if !ready {
        return;
    }
    let mic = audio::devices(Source::Microphone);
    let audio = audio::devices(Source::SystemAudio);
    let changed = RECORDER.with(|cell| {
        let mut guard = cell.borrow_mut();
        let Some(rec) = guard.as_mut() else {
            return false;
        };
        let Phase::Ready(ready) = &mut rec.phase else {
            return false;
        };
        if ready.mic == mic && ready.audio == audio {
            false
        } else {
            ready.mic = mic;
            ready.audio = audio;
            true
        }
    });
    if changed {
        refresh_ready_window(false);
    }
}

/// True while a recording is being encoded.
pub fn is_recording() -> bool {
    RECORDER.with(|cell| {
        cell.borrow()
            .as_ref()
            .is_some_and(|r| matches!(r.phase, Phase::Recording(_)))
    })
}

/// Handle the record hotkey or the Record card: show the pre-recording bar,
/// cancel it, or stop an active recording.
pub fn toggle() {
    let kind = RECORDER.with(|cell| {
        cell.borrow().as_ref().map(|r| match r.phase {
            Phase::Idle => 0u8,
            Phase::Ready(_) => 1,
            Phase::Recording(_) => 2,
        })
    });
    match kind {
        Some(1) => cancel_ready(),
        Some(2) => stop_recording(false),
        _ => show_ready(),
    }
}

/// Stop and finalize a recording before the app exits.
pub fn shutdown() {
    let kind = RECORDER.with(|cell| {
        cell.borrow().as_ref().map(|r| match r.phase {
            Phase::Idle => 0u8,
            Phase::Ready(_) => 1,
            Phase::Recording(_) => 2,
        })
    });
    match kind {
        Some(1) => cancel_ready(),
        Some(2) => stop_recording(true),
        _ => {}
    }
}

fn cursor_pos() -> Option<(i32, i32)> {
    let mut p = POINT::default();
    unsafe { GetCursorPos(&mut p) }.ok()?;
    Some((p.x, p.y))
}

// ---------------------------------------------------------------------------
// Ready (pre-recording) phase
// ---------------------------------------------------------------------------

fn show_ready() {
    let Some((cx, cy)) = cursor_pos() else { return };
    let Some(monitor) = monitor::at_point(cx, cy) else {
        return;
    };
    let previous_foreground = unsafe { GetForegroundWindow() };
    if ensure_bar().is_none() {
        crate::controller::trace("record: could not create bar window");
        crate::toast::show(
            crate::toast::Kind::Error,
            &i18n::t("toast.record_failed"),
            None,
        );
        return;
    }
    let mic = audio::devices(Source::Microphone);
    let audio = audio::devices(Source::SystemAudio);
    let settings = state::with(|s| s.settings.clone());
    with_rec(|rec| {
        rec.phase = Phase::Ready(Ready {
            monitor: monitor.clone(),
            mic,
            audio,
            popup: None,
            previous_foreground,
        });
        if let Some(bar) = rec.bar.as_mut() {
            bar.open_t = 0.0;
            bar.mic_t = if settings.record_mic { 1.0 } else { 0.0 };
            bar.audio_t = if settings.record_system_audio { 1.0 } else { 0.0 };
            bar.replay_t = if settings.replay_enabled { 1.0 } else { 0.0 };
            bar.hover_t = 0.0;
            bar.popup_t = 0.0;
            bar.hover = None;
            bar.pressed = None;
        }
    });
    show_dim(&monitor);
    refresh_ready_window(true);
    // Take the foreground while the ready bar is open so mouse input does not
    // reach a game or app behind the dim layer.
    if let Some(hwnd) = bar_hwnd() {
        focus_bar(hwnd);
    }
    register_ready_hotkeys();
    if let Some(hwnd) = bar_hwnd() {
        unsafe {
            SetTimer(Some(hwnd), TIMER_POLL, 400, None);
        }
        arm_anim(hwnd);
    }
    panel::refresh();
    crate::controller::trace(&format!(
        "record: ready on monitor {:?} (mic devices {}, audio devices {})",
        monitor.rect,
        RECORDER.with(|cell| {
            cell.borrow().as_ref().map_or(0, |r| match &r.phase {
                Phase::Ready(ready) => ready.mic.devices.len(),
                _ => 0,
            })
        }),
        RECORDER.with(|cell| {
            cell.borrow().as_ref().map_or(0, |r| match &r.phase {
                Phase::Ready(ready) => ready.audio.devices.len(),
                _ => 0,
            })
        })
    ));
}

fn cancel_ready() {
    let hwnd = bar_hwnd();
    unregister_ready_hotkeys();
    let previous = RECORDER.with(|cell| {
        let mut guard = cell.borrow_mut();
        let Some(rec) = guard.as_mut() else {
            return None;
        };
        if let Phase::Ready(ready) = &rec.phase {
            let previous = ready.previous_foreground;
            rec.phase = Phase::Idle;
            Some(previous)
        } else {
            None
        }
    });
    if let Some(previous) = previous {
        restore_foreground(previous);
        hide_dim();
        if let Some(hwnd) = hwnd {
            hide_bar(hwnd);
        }
        panel::refresh();
        crate::controller::trace("record: ready cancelled");
    }
}

fn refresh_ready_window(show: bool) {
    let info = RECORDER.with(|cell| {
        let mut guard = cell.borrow_mut();
        let rec = guard.as_mut()?;
        let bar = rec.bar.as_mut()?;
        let Phase::Ready(ready) = &rec.phase else {
            return None;
        };
        let scale = ready.monitor.scale();
        let monitor_dip_w = ready.monitor.rect.w as f32 / scale;
        let metrics = ready_metrics(&mut bar.renderer, monitor_dip_w);
        let popup_h = if ready.popup.is_some() {
            POPUP_GAP + POPUP_PAD * 2.0 + popup_rows(ready) as f32 * POPUP_ROW
        } else {
            0.0
        };
        let total_h = BAR_H + popup_h;
        let px_w = (metrics.bar_w * scale).round().max(1.0) as i32;
        let px_h = (total_h * scale).round().max(1.0) as i32;
        bar.scale = scale;
        bar.renderer.set_dpi(scale * 96.0);
        bar.renderer.resize(px_w as u32, px_h as u32);
        let x = ready.monitor.rect.x + (ready.monitor.rect.w - px_w) / 2;
        let y = ready.monitor.rect.y + (TOP * scale).round() as i32;
        Some((bar.hwnd, x, y, px_w, px_h))
    });
    let Some((hwnd, x, y, px_w, px_h)) = info else {
        return;
    };
    unsafe {
        let flags = if show {
            SWP_NOACTIVATE | SWP_SHOWWINDOW
        } else {
            SWP_NOACTIVATE
        };
        let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), x, y, px_w, px_h, flags);
        if show {
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
}

fn popup_rows(ready: &Ready) -> usize {
    match ready.popup {
        Some(PopupKind::Mic) => 1 + ready.mic.devices.len().min(9),
        Some(PopupKind::Audio) => 1 + ready.audio.devices.len().min(9),
        Some(PopupKind::Resolution) => {
            resolution_options(ready.monitor.rect.h.max(2) as u32).len()
        }
        Some(PopupKind::Fps) => FPS_OPTIONS.len(),
        None => 0,
    }
}

fn resolution_options(native: u32) -> Vec<u32> {
    let mut options = vec![native];
    for height in HEIGHT_OPTIONS {
        if height < native && !options.contains(&height) {
            options.push(height);
        }
    }
    options
}

fn effective_height(setting: u32, native: u32) -> u32 {
    if setting == 0 || setting > native {
        native
    } else {
        setting & !1
    }
}

fn resolution_label(setting: u32, native: u32) -> String {
    format!("{}p", effective_height(setting, native))
}

fn effective_fps(setting: u32) -> u32 {
    if setting == 60 { 60 } else { 30 }
}

fn fps_label(setting: u32) -> String {
    format!("{} fps", effective_fps(setting))
}

fn popup_entries(kind: PopupKind, ready: &Ready, settings: &storage::Settings) -> Vec<PopupEntry> {
    match kind {
        PopupKind::Mic | PopupKind::Audio => {
            let (devices, default_id, saved) = match kind {
                PopupKind::Mic => (
                    &ready.mic.devices,
                    ready.mic.default_id.as_deref(),
                    settings.record_mic_device.as_str(),
                ),
                _ => (
                    &ready.audio.devices,
                    ready.audio.default_id.as_deref(),
                    settings.record_output_device.as_str(),
                ),
            };
            let saved_valid = !saved.trim().is_empty() && devices.iter().any(|d| d.id == saved);
            let default_label = match default_id.and_then(|id| devices.iter().find(|d| d.id == id)) {
                Some(device) => format!("{} - {}", i18n::t("record_bar.default"), device.name),
                None => i18n::t("record_bar.default"),
            };
            let mut entries = vec![PopupEntry {
                label: default_label,
                selected: !saved_valid,
                choice: PopupChoice::DefaultDevice,
            }];
            for device in devices.iter().take(9) {
                entries.push(PopupEntry {
                    label: device.name.clone(),
                    selected: saved_valid && device.id == saved,
                    choice: PopupChoice::Device(device.id.clone()),
                });
            }
            entries
        }
        PopupKind::Resolution => {
            let native = ready.monitor.rect.h.max(2) as u32;
            let selected = effective_height(settings.record_height, native);
            resolution_options(native)
                .into_iter()
                .enumerate()
                .map(|(index, height)| PopupEntry {
                    label: format!("{height}p"),
                    selected: height == selected,
                    choice: PopupChoice::Height(if index == 0 { 0 } else { height }),
                })
                .collect()
        }
        PopupKind::Fps => {
            let selected = effective_fps(settings.record_fps);
            FPS_OPTIONS
                .iter()
                .map(|&fps| PopupEntry {
                    label: format!("{fps} fps"),
                    selected: fps == selected,
                    choice: PopupChoice::Fps(fps),
                })
                .collect()
        }
    }
}

fn register_ready_hotkeys() {
    let Some(hwnd) = bar_hwnd() else { return };
    unsafe {
        let mods = HOT_KEY_MODIFIERS(MOD_NOREPEAT.0);
        if let Err(error) = RegisterHotKey(Some(hwnd), HOTKEY_ESC, mods, 0x1B) {
            crate::controller::trace(&format!("record: Esc hotkey failed: {error:?}"));
        }
        if let Err(error) = RegisterHotKey(Some(hwnd), HOTKEY_ENTER, mods, 0x0D) {
            crate::controller::trace(&format!("record: Enter hotkey failed: {error:?}"));
        }
    }
}

fn unregister_ready_hotkeys() {
    if let Some(hwnd) = bar_hwnd() {
        unsafe {
            let _ = UnregisterHotKey(Some(hwnd), HOTKEY_ESC);
            let _ = UnregisterHotKey(Some(hwnd), HOTKEY_ENTER);
        }
    }
}

fn update_saved(f: impl FnOnce(&mut storage::Settings)) {
    state::with(|s| {
        f(&mut s.settings);
        storage::save_settings(&s.settings);
    });
    replay::sync();
}

fn refresh_replay_switch() {
    if let Some(hwnd) = bar_hwnd() {
        arm_anim(hwnd);
    }
}

fn current_device<'a>(list: &'a DeviceList, saved: &str) -> Option<&'a audio::DeviceInfo> {
    if !saved.trim().is_empty() {
        if let Some(device) = list.devices.iter().find(|d| d.id == saved) {
            return Some(device);
        }
    }
    let default = list.default_id.as_deref();
    default
        .and_then(|id| list.devices.iter().find(|d| d.id == id))
        .or_else(|| list.devices.first())
}

fn post_to_bar(hwnd: HWND, message: u32) {
    unsafe {
        let _ = PostMessageW(Some(hwnd), message, WPARAM(0), LPARAM(0));
    }
}

fn ready_click(hwnd: HWND, hit: ReadyHit) {
    match hit {
        ReadyHit::ReplayToggle => replay::toggle(),
        ReadyHit::MicToggle => {
            update_saved(|s| s.record_mic = !s.record_mic);
            arm_anim(hwnd);
            let _ = unsafe { InvalidateRect(Some(hwnd), None, false) };
        }
        ReadyHit::AudioToggle => {
            update_saved(|s| s.record_system_audio = !s.record_system_audio);
            arm_anim(hwnd);
            let _ = unsafe { InvalidateRect(Some(hwnd), None, false) };
        }
        ReadyHit::MicSelect
        | ReadyHit::AudioSelect
        | ReadyHit::ResolutionSelect
        | ReadyHit::FpsSelect => {
            let kind = match hit {
                ReadyHit::MicSelect => PopupKind::Mic,
                ReadyHit::AudioSelect => PopupKind::Audio,
                ReadyHit::ResolutionSelect => PopupKind::Resolution,
                _ => PopupKind::Fps,
            };
            let currently_same = RECORDER.with(|cell| {
                cell.borrow().as_ref().is_some_and(|rec| match &rec.phase {
                    Phase::Ready(ready) => ready.popup == Some(kind),
                    _ => false,
                })
            });
            if currently_same {
                with_rec(|rec| {
                    if let Phase::Ready(ready) = &mut rec.phase {
                        ready.popup = None;
                    }
                    if let Some(bar) = rec.bar.as_mut() {
                        bar.popup_t = 0.0;
                    }
                });
            } else {
                // Refresh the endpoint list when the menu opens, so a device
                // plugged in after F9 is offered too.
                let refreshed = match kind {
                    PopupKind::Mic => Some(audio::devices(Source::Microphone)),
                    PopupKind::Audio => Some(audio::devices(Source::SystemAudio)),
                    _ => None,
                };
                with_rec(|rec| {
                    if let Phase::Ready(ready) = &mut rec.phase {
                        ready.popup = Some(kind);
                        match kind {
                            PopupKind::Mic => {
                                if let Some(list) = refreshed {
                                    ready.mic = list;
                                }
                            }
                            PopupKind::Audio => {
                                if let Some(list) = refreshed {
                                    ready.audio = list;
                                }
                            }
                            _ => {}
                        }
                    }
                    if let Some(bar) = rec.bar.as_mut() {
                        bar.popup_t = 0.0;
                    }
                });
            }
            arm_anim(hwnd);
            post_to_bar(hwnd, WM_REFRESH_READY);
        }
        ReadyHit::Start => post_to_bar(hwnd, WM_RECORD_START),
        ReadyHit::Cancel => post_to_bar(hwnd, WM_CANCEL_READY),
        ReadyHit::PopupRow(row) => {
            let settings = state::with(|s| s.settings.clone());
            let picked = RECORDER.with(|cell| {
                let guard = cell.borrow();
                let Some(rec) = guard.as_ref() else {
                    return None;
                };
                let Phase::Ready(ready) = &rec.phase else {
                    return None;
                };
                let Some(kind) = ready.popup else {
                    return None;
                };
                let entries = popup_entries(kind, ready, &settings);
                entries
                    .into_iter()
                    .nth(row)
                    .map(|entry| (kind, entry.choice))
            });
            let Some((kind, choice)) = picked else {
                return;
            };
            update_saved(|s| match choice {
                PopupChoice::DefaultDevice => match kind {
                    PopupKind::Mic => s.record_mic_device.clear(),
                    PopupKind::Audio => s.record_output_device.clear(),
                    _ => {}
                },
                PopupChoice::Device(id) => match kind {
                    PopupKind::Mic => s.record_mic_device = id,
                    PopupKind::Audio => s.record_output_device = id,
                    _ => {}
                },
                PopupChoice::Height(height) => s.record_height = height,
                PopupChoice::Fps(fps) => s.record_fps = fps,
            });
            with_rec(|rec| {
                if let Phase::Ready(ready) = &mut rec.phase {
                    ready.popup = None;
                }
                if let Some(bar) = rec.bar.as_mut() {
                    bar.popup_t = 0.0;
                }
            });
            post_to_bar(hwnd, WM_REFRESH_READY);
        }
    }
}

// ---------------------------------------------------------------------------
// Recording start / stop
// ---------------------------------------------------------------------------

#[derive(Clone, PartialEq, Eq)]
struct AudioConfig {
    mic: bool,
    audio: bool,
    mic_device: String,
    audio_device: String,
    height: u32,
    fps: u32,
    quality: storage::VideoQuality,
}

impl From<&storage::Settings> for AudioConfig {
    fn from(settings: &storage::Settings) -> Self {
        Self {
            mic: settings.record_mic,
            audio: settings.record_system_audio,
            mic_device: settings.record_mic_device.clone(),
            audio_device: settings.record_output_device.clone(),
            height: settings.record_height,
            fps: effective_fps(settings.record_fps),
            quality: settings.record_quality,
        }
    }
}

fn reserve_recording(path: PathBuf) -> std::io::Result<PathBuf> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut candidate = path.clone();
    let mut number = 1;
    loop {
        match std::fs::File::create_new(&candidate) {
            Ok(_) => return Ok(candidate),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                number += 1;
                let stem = path.file_stem().unwrap_or_default().to_string_lossy();
                candidate = path.with_file_name(format!("{stem} ({number}).mp4"));
            }
            Err(e) => return Err(e),
        }
    }
}

fn begin_recording() {
    let Some((monitor, previous_foreground)) = RECORDER.with(|cell| {
        cell.borrow().as_ref().and_then(|rec| match &rec.phase {
            Phase::Ready(ready) => Some((ready.monitor.clone(), ready.previous_foreground)),
            _ => None,
        })
    }) else {
        return;
    };
    let settings = state::with(|s| s.settings.clone());
    let stamp = storage::chrono_like::Stamp::now();
    let path = settings.recordings_dir().join(settings.recording_name(stamp));
    let path = match reserve_recording(path) {
        Ok(path) => path,
        Err(error) => {
            crate::controller::trace(&format!("record: could not create file: {error}"));
            crate::toast::show(crate::toast::Kind::Error, &i18n::t("toast.record_failed"), None);
            return;
        }
    };
    let stop = Arc::new(AtomicBool::new(false));
    let worker_stop = Arc::clone(&stop);
    let worker_path = path.clone();
    let hmon = monitor.hmon.0 as isize;
    let audio_cfg = AudioConfig::from(&settings);
    // Take the dim overlay off screen before the capture worker starts so it
    // can never end up in a frame.
    hide_dim();
    if let Some(hwnd) = bar_hwnd() {
        unsafe {
            let _ = KillTimer(Some(hwnd), TIMER_POLL);
        }
    }
    // Hand input back before the worker starts capturing, so a game that
    // pauses on focus loss is already live in the first frames.
    restore_foreground(previous_foreground);
    // Recordings always show the mouse cursor; the setting only affects screenshots.
    // Create the WGC item and session on this STA UI thread; the encoder
    // worker only consumes frames from the free-threaded frame pool.
    let preopened_wgc = SendWgc(capture::open_preopened_wgc(monitor.hmon, true));
    let handle = std::thread::spawn(move || {
        worker(worker_path, hmon, audio_cfg, worker_stop, preopened_wgc)
    });
    unregister_ready_hotkeys();
    with_rec(|rec| {
        rec.phase = Phase::Recording(Recording {
            started: Instant::now(),
            stop,
            handle,
            path: path.clone(),
            last_sec: 0,
        });
    });
    show_recording_bar(&monitor);
    crate::controller::trace(&format!(
        "record: started {} (mic={} audio={} height={} fps={})",
        path.display(),
        settings.record_mic,
        settings.record_system_audio,
        if settings.record_height == 0 {
            "native".to_string()
        } else {
            settings.record_height.to_string()
        },
        effective_fps(settings.record_fps)
    ));
}

fn show_recording_bar(monitor: &Monitor) {
    let info = RECORDER.with(|cell| {
        let mut guard = cell.borrow_mut();
        let rec = guard.as_mut()?;
        let bar = rec.bar.as_mut()?;
        let Phase::Recording(_) = &rec.phase else {
            return None;
        };
        let scale = monitor.scale();
        let px_w = (REC_W * scale).round().max(1.0) as i32;
        let px_h = (BAR_H * scale).round().max(1.0) as i32;
        bar.scale = scale;
        bar.hover = None;
        bar.pressed = None;
        bar.stop_hover = false;
        bar.stop_pressed = false;
        bar.open_t = 1.0;
        bar.hover_t = 0.0;
        bar.popup_t = 0.0;
        bar.renderer.set_dpi(scale * 96.0);
        bar.renderer.resize(px_w as u32, px_h as u32);
        let x = monitor.rect.x + (monitor.rect.w - px_w) / 2;
        let y = monitor.rect.y + (TOP * scale).round() as i32;
        Some((bar.hwnd, x, y, px_w, px_h))
    });
    let Some((hwnd, x, y, px_w, px_h)) = info else {
        return;
    };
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
        bar_affinity(hwnd);
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        stop_anim(hwnd);
        let _ = KillTimer(Some(hwnd), TIMER_POLL);
        SetTimer(Some(hwnd), TIMER_REC, 100, None);
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
}

fn stop_recording(silent: bool) {
    let taken = RECORDER.with(|cell| {
        let mut guard = cell.borrow_mut();
        let Some(rec) = guard.as_mut() else {
            return None;
        };
        match std::mem::replace(&mut rec.phase, Phase::Idle) {
            Phase::Recording(recording) => Some(recording),
            other => {
                rec.phase = other;
                None
            }
        }
    });
    let Some(recording) = taken else {
        return;
    };
    hide_dim();
    let hwnd = bar_hwnd();
    if let Some(hwnd) = hwnd {
        hide_bar(hwnd);
    }
    finish_recording(recording, silent);
    panel::refresh();
}

fn finish_recording(recording: Recording, silent: bool) {
    recording.stop.store(true, Ordering::Relaxed);
    let outcome = match recording.handle.join() {
        Ok(result) => result,
        Err(_) => Err("recording thread panicked".to_string()),
    };
    finish_file(recording.path, outcome, silent);
}

fn finish_file(path: PathBuf, outcome: Result<RecInfo, String>, silent: bool) {
    match outcome {
        Ok(info) => {
            crate::controller::trace(&format!(
                "record: saved {} {}x{} {}s {} bytes",
                path.display(),
                info.width,
                info.height,
                info.duration_secs,
                info.size_bytes
            ));
            let path_string = path.to_string_lossy().to_string();
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();
            let limit = state::with(|s| s.settings.history_limit.max(1) as usize);
            let entry = storage::HistoryEntry {
                created: storage::chrono_like::Stamp::now().unix,
                path: path_string,
                width: info.width,
                height: info.height,
                size_bytes: info.size_bytes,
                kind: storage::HistoryKind::Recording,
                duration_secs: Some(info.duration_secs),
            };
            state::with(|s| {
                s.history.push_front(entry);
                while s.history.len() > limit {
                    s.history.pop_back();
                }
                storage::save_history(&s.history);
            });
            if !silent {
                crate::toast::show(
                    crate::toast::Kind::Success,
                    &i18n::t("toast.saved_title"),
                    Some(&name),
                );
            }
        }
        Err(error) => {
            crate::controller::trace(&format!("record: failed: {error}"));
            let _ = std::fs::remove_file(&path);
            if !silent {
                let key = if error.starts_with("audio") {
                    "toast.audio_failed"
                } else {
                    "toast.record_failed"
                };
                crate::toast::show(crate::toast::Kind::Error, &i18n::t(key), None);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Bar window
// ---------------------------------------------------------------------------

/// Put the recording bar back on top after the dim layer was clicked. A
/// topmost borderless window still gets raised when clicked, which would
/// cover the bar and make it unclickable until it is lifted again.
fn raise_bar() {
    if let Some(hwnd) = bar_hwnd() {
        unsafe {
            let _ = SetWindowPos(
                hwnd,
                Some(HWND_TOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE,
            );
        }
    }
}

/// Activate the ready bar explicitly; its `WM_MOUSEACTIVATE` handler keeps
/// ordinary clicks from stealing focus, so this is the one place that takes it.
fn focus_bar(hwnd: HWND) {
    unsafe {
        if !SetForegroundWindow(hwnd).as_bool() {
            crate::controller::trace("record: could not focus bar");
        }
    }
}

/// Give focus back to the window that was active before the ready bar took
/// it, unless the user already moved to another window.
fn restore_foreground(previous: HWND) {
    if previous.0.is_null() {
        return;
    }
    unsafe {
        if !IsWindow(Some(previous)).as_bool() || !IsWindowVisible(previous).as_bool() {
            return;
        }
        let current = GetForegroundWindow();
        let ours = bar_hwnd().is_some_and(|bar| current == bar)
            || DIM_OVERLAY.with(|cell| {
                cell.borrow()
                    .as_ref()
                    .is_some_and(|dim| current == dim.hwnd)
            });
        if ours && !SetForegroundWindow(previous).as_bool() {
            crate::controller::trace("record: could not restore foreground");
        }
    }
}

fn bar_hwnd() -> Option<HWND> {
    RECORDER.with(|cell| {
        cell.borrow()
            .as_ref()
            .and_then(|r| r.bar.as_ref().map(|b| b.hwnd))
    })
}

fn ensure_bar() -> Option<HWND> {
    if let Some(hwnd) = bar_hwnd() {
        return Some(hwnd);
    }
    unsafe {
        let hinstance = GetModuleHandleW(None).ok()?;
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
        let created = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_LAYERED,
            CLASS,
            &HSTRING::from("clipo recording"),
            WS_POPUP,
            0,
            0,
            REC_W as i32,
            BAR_H as i32,
            None,
            None,
            Some(hinstance.into()),
            None,
        );
        let Ok(hwnd) = created else {
            return None;
        };
        let Ok(mut renderer) = Renderer::new(hwnd) else {
            let _ = DestroyWindow(hwnd);
            return None;
        };
        renderer.set_dpi(96.0);
        renderer.resize(REC_W as u32, BAR_H as u32);
        bar_affinity(hwnd);
        with_rec(|rec| {
            rec.bar = Some(BarWindow {
                hwnd,
                renderer,
                scale: 1.0,
                hits: Vec::new(),
                hover: None,
                pressed: None,
                stop_hover: false,
                stop_pressed: false,
                open_t: 1.0,
                mic_t: 0.0,
                audio_t: 1.0,
                replay_t: 0.0,
                hover_t: 0.0,
                popup_t: 0.0,
                anim_armed: false,
                anim_last: Instant::now(),
            });
        });
        Some(hwnd)
    }
}

/// Keep the floating bar out of the recording. Needs Windows 10 2004 or later;
/// on older builds the call fails and the bar simply stays visible in frames.
fn bar_affinity(hwnd: HWND) {
    if let Err(error) = exclude_from_capture(hwnd) {
        crate::controller::trace(&format!("record: display affinity failed: {error:?}"));
    }
}

/// Apply WDA_EXCLUDEFROMCAPTURE. On some Windows configurations (notably
/// layered windows on headless VMs) the call fails with
/// ERROR_NOT_ENOUGH_MEMORY even for plain layered windows; briefly clearing
/// WS_EX_LAYERED lets Windows accept the affinity, then the style is restored.
fn exclude_from_capture(hwnd: HWND) -> windows::core::Result<()> {
    unsafe {
        match SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE) {
            Ok(()) => Ok(()),
            Err(error) => {
                if error.code().0 as u32 == 0x8007_0008 {
                    let style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
                    if style & WS_EX_LAYERED.0 as isize != 0 {
                        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, style & !(WS_EX_LAYERED.0 as isize));
                        let retry = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
                        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, style);
                        return retry;
                    }
                }
                Err(error)
            }
        }
    }
}

fn hide_bar(hwnd: HWND) {
    stop_anim(hwnd);
    unsafe {
        let _ = KillTimer(Some(hwnd), TIMER_POLL);
        let _ = KillTimer(Some(hwnd), TIMER_REC);
        let _ = ShowWindow(hwnd, SW_HIDE);
    }
}

fn ensure_dim() -> Option<HWND> {
    if let Some(hwnd) = DIM_OVERLAY.with(|cell| cell.borrow().as_ref().map(|d| d.hwnd)) {
        return Some(hwnd);
    }
    unsafe {
        let hinstance = GetModuleHandleW(None).ok()?;
        static REGISTERED: std::sync::Once = std::sync::Once::new();
        REGISTERED.call_once(|| {
            let wc = WNDCLASSW {
                lpfnWndProc: Some(dim_wndproc),
                hInstance: hinstance.into(),
                lpszClassName: DIM_CLASS,
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                ..Default::default()
            };
            RegisterClassW(&wc);
        });
        let created = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_LAYERED | WS_EX_NOACTIVATE,
            DIM_CLASS,
            &HSTRING::from("clipo dim"),
            WS_POPUP,
            0,
            0,
            100,
            100,
            None,
            None,
            Some(hinstance.into()),
            None,
        );
        let Ok(hwnd) = created else {
            return None;
        };
        DIM_OVERLAY.with(|cell| {
            *cell.borrow_mut() = Some(DimOverlay { hwnd });
        });
        Some(hwnd)
    }
}

/// A live black veil over the monitor behind the ready bar. It is not a
/// screenshot, so whatever plays behind it keeps moving.
fn show_dim(monitor: &Monitor) {
    let Some(hwnd) = ensure_dim() else { return };
    unsafe {
        let _ = exclude_from_capture(hwnd);
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            monitor.rect.x,
            monitor.rect.y,
            monitor.rect.w,
            monitor.rect.h,
            SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
        let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 140, LWA_ALPHA);
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
}

fn hide_dim() {
    let hwnd = DIM_OVERLAY.with(|cell| cell.borrow().as_ref().map(|d| d.hwnd));
    if let Some(hwnd) = hwnd {
        unsafe {
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
    }
}

extern "system" fn dim_wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_ERASEBKGND => LRESULT(1),
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let dc = BeginPaint(hwnd, &mut ps);
                let mut rc = RECT::default();
                let _ = GetClientRect(hwnd, &mut rc);
                let brush = CreateSolidBrush(COLORREF(0));
                let _ = FillRect(dc, &rc, brush);
                let _ = DeleteObject(brush.into());
                let _ = EndPaint(hwnd, &ps);
                LRESULT(0)
            }
            WM_MOUSEACTIVATE => {
                raise_bar();
                LRESULT(MA_NOACTIVATE as isize)
            }
            // Swallow clicks on the dimmed area so they do not reach the app
            // underneath while the recording bar is open. Clicking the dim
            // must not lift it over the bar, so keep the bar topmost.
            WM_LBUTTONDOWN
            | WM_LBUTTONUP
            | WM_LBUTTONDBLCLK
            | WM_RBUTTONDOWN
            | WM_RBUTTONUP
            | WM_RBUTTONDBLCLK
            | WM_MBUTTONDOWN
            | WM_MBUTTONUP
            | WM_MBUTTONDBLCLK => {
                raise_bar();
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}

fn point_from_lparam(lparam: LPARAM) -> (i32, i32) {
    (
        (lparam.0 & 0xFFFF) as i16 as i32,
        ((lparam.0 >> 16) & 0xFFFF) as i16 as i32,
    )
}

fn dip_point(hwnd: HWND, lparam: LPARAM) -> (f32, f32) {
    let (px, py) = point_from_lparam(lparam);
    let scale = RECORDER.with(|cell| {
        cell.borrow()
            .as_ref()
            .and_then(|r| r.bar.as_ref().map(|b| b.scale))
            .unwrap_or(1.0)
    });
    let _ = hwnd;
    (px as f32 / scale, py as f32 / scale)
}

fn hit_at_ready(bar: &BarWindow, x: f32, y: f32) -> Option<ReadyHit> {
    bar.hits
        .iter()
        .find(|(_, rect)| rect.contains(x, y))
        .map(|(hit, _)| *hit)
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

enum TickAction {
    None,
    Redraw,
    Finished(Recording),
}

fn tick(hwnd: HWND) {
    let action = RECORDER.with(|cell| {
        let mut guard = cell.borrow_mut();
        let Some(rec) = guard.as_mut() else {
            return TickAction::None;
        };
        match &mut rec.phase {
            Phase::Idle | Phase::Ready(_) => TickAction::None,
            Phase::Recording(recording) => {
                if recording.handle.is_finished() {
                    if let Phase::Recording(recording) =
                        std::mem::replace(&mut rec.phase, Phase::Idle)
                    {
                        return TickAction::Finished(recording);
                    }
                    TickAction::None
                } else {
                    let sec = recording.started.elapsed().as_secs();
                    if sec != recording.last_sec {
                        recording.last_sec = sec;
                        TickAction::Redraw
                    } else {
                        TickAction::None
                    }
                }
            }
        }
    });
    match action {
        TickAction::None => {}
        TickAction::Redraw => {
            let _ = unsafe { InvalidateRect(Some(hwnd), None, false) };
        }
        TickAction::Finished(recording) => {
            if let Some(hwnd) = bar_hwnd() {
                hide_bar(hwnd);
            }
            finish_recording(recording, false);
            panel::refresh();
        }
    }
}

fn paint_bar(hwnd: HWND) {
    let settings = state::with(|s| s.settings.clone());
    RECORDER.with(|cell| {
        let mut guard = cell.borrow_mut();
        let Some(rec) = guard.as_mut() else { return };
        let Recorder { bar, phase } = rec;
        let Some(bar) = bar.as_mut() else { return };
        if bar.hwnd != hwnd {
            return;
        }
        let window_alpha = (bar.open_t.clamp(0.0, 1.0) * 255.0).round() as u8;
        bar.renderer.set_window_alpha(window_alpha);
        match phase {
            Phase::Idle => {}
            Phase::Ready(ready) => {
                let monitor_dip_w = ready.monitor.rect.w as f32 / ready.monitor.scale();
                let metrics = ready_metrics(&mut bar.renderer, monitor_dip_w);
                let hover = bar.hover;
                let anim = ReadyAnim {
                    mic_t: bar.mic_t,
                    audio_t: bar.audio_t,
                    replay_t: bar.replay_t,
                    hover_t: bar.hover_t,
                    popup_t: bar.popup_t,
                };
                let hits = draw_ready(&mut bar.renderer, ready, &settings, &metrics, hover, anim);
                bar.hits = hits;
            }
            Phase::Recording(recording) => {
                draw_recording(
                    &mut bar.renderer,
                    recording,
                    bar.stop_hover,
                    bar.stop_pressed,
                    bar.hover_t,
                );
            }
        }
    });
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_ERASEBKGND => LRESULT(1),
            WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
            WM_PAINT => {
                let _ = ValidateRect(Some(hwnd), None);
                paint_bar(hwnd);
                LRESULT(0)
            }
            WM_TIMER => {
                match wparam.0 {
                    TIMER_ANIM => anim_tick(hwnd),
                    TIMER_POLL => poll_devices(),
                    TIMER_REC => tick(hwnd),
                    _ => {}
                }
                LRESULT(0)
            }
            WM_HOTKEY => {
                match wparam.0 as i32 {
                    HOTKEY_ESC => {
                        let popup_open = RECORDER.with(|cell| {
                            cell.borrow().as_ref().is_some_and(|rec| match &rec.phase {
                                Phase::Ready(ready) => ready.popup.is_some(),
                                _ => false,
                            })
                        });
                        if popup_open {
                            with_rec(|rec| {
                                if let Phase::Ready(ready) = &mut rec.phase {
                                    ready.popup = None;
                                }
                                if let Some(bar) = rec.bar.as_mut() {
                                    bar.popup_t = 0.0;
                                }
                            });
                            post_to_bar(hwnd, WM_REFRESH_READY);
                        } else {
                            post_to_bar(hwnd, WM_CANCEL_READY);
                        }
                    }
                    HOTKEY_ENTER => {
                        post_to_bar(hwnd, WM_RECORD_START);
                    }
                    _ => {}
                }
                LRESULT(0)
            }
            WM_MOUSEMOVE => {
                let (x, y) = dip_point(hwnd, lparam);
                let changed = RECORDER.with(|cell| {
                    let mut guard = cell.borrow_mut();
                    let Some(rec) = guard.as_mut() else {
                        return false;
                    };
                    let Some(bar) = rec.bar.as_mut() else {
                        return false;
                    };
                    match &rec.phase {
                        Phase::Ready(_) => {
                            let hit = hit_at_ready(bar, x, y);
                            let changed = bar.hover != hit;
                            if changed {
                                bar.hover = hit;
                                if hit.is_some() {
                                    bar.hover_t = 0.0;
                                }
                            }
                            changed
                        }
                        Phase::Recording(_) => {
                            let over = STOP_RECT_DIPS.contains(x, y);
                            let changed = bar.stop_hover != over;
                            if changed {
                                bar.stop_hover = over;
                                if over {
                                    bar.hover_t = 0.0;
                                }
                            }
                            changed
                        }
                        Phase::Idle => false,
                    }
                });
                if changed {
                    arm_anim(hwnd);
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
                LRESULT(0)
            }
            WM_SETCURSOR => {
                let hit_test = (lparam.0 & 0xFFFF) as u16;
                if hit_test == HTCLIENT as u16 {
                    let mut p = POINT::default();
                    let _ = GetCursorPos(&mut p);
                    let _ = ScreenToClient(hwnd, &mut p);
                    let over = RECORDER.with(|cell| {
                        let guard = cell.borrow();
                        let Some(rec) = guard.as_ref() else {
                            return false;
                        };
                        let Some(bar) = rec.bar.as_ref() else {
                            return false;
                        };
                        let x = p.x as f32 / bar.scale;
                        let y = p.y as f32 / bar.scale;
                        match &rec.phase {
                            Phase::Ready(_) => hit_at_ready(bar, x, y).is_some(),
                            Phase::Recording(_) => STOP_RECT_DIPS.contains(x, y),
                            Phase::Idle => false,
                        }
                    });
                    let cursor_id = if over { IDC_HAND } else { IDC_ARROW };
                    if let Ok(cursor) = LoadCursorW(None, cursor_id) {
                        let _ = SetCursor(Some(cursor));
                    }
                    return LRESULT(1);
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_LBUTTONDOWN => {
                let (x, y) = dip_point(hwnd, lparam);
                RECORDER.with(|cell| {
                    let mut guard = cell.borrow_mut();
                    let Some(rec) = guard.as_mut() else { return };
                    let Some(bar) = rec.bar.as_mut() else { return };
                    match &rec.phase {
                        Phase::Ready(_) => {
                            bar.pressed = hit_at_ready(bar, x, y);
                        }
                        Phase::Recording(_) => {
                            if STOP_RECT_DIPS.contains(x, y) {
                                bar.stop_pressed = true;
                            }
                        }
                        Phase::Idle => {}
                    }
                });
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                let (x, y) = dip_point(hwnd, lparam);
                let ready_hit = RECORDER.with(|cell| {
                    let mut guard = cell.borrow_mut();
                    let Some(rec) = guard.as_mut() else {
                        return None;
                    };
                    let Some(bar) = rec.bar.as_mut() else {
                        return None;
                    };
                    match &rec.phase {
                        Phase::Ready(_) => {
                            let pressed = bar.pressed.take();
                            let current = hit_at_ready(bar, x, y);
                            if pressed.is_some() && pressed == current {
                                current
                            } else {
                                None
                            }
                        }
                        Phase::Recording(_) => {
                            let pressed = std::mem::take(&mut bar.stop_pressed);
                            if pressed && STOP_RECT_DIPS.contains(x, y) {
                                let controller = state::with(|s| s.controller);
                                crate::app::Command::RecordArea.post(controller);
                            }
                            None
                        }
                        Phase::Idle => None,
                    }
                });
                if let Some(hit) = ready_hit {
                    ready_click(hwnd, hit);
                }
                let _ = InvalidateRect(Some(hwnd), None, false);
                LRESULT(0)
            }
            WM_RECORD_START => {
                begin_recording();
                LRESULT(0)
            }
            WM_REFRESH_READY => {
                refresh_ready_window(false);
                LRESULT(0)
            }
            WM_CANCEL_READY => {
                cancel_ready();
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}

// ---------------------------------------------------------------------------
// Drawing
// ---------------------------------------------------------------------------

fn label_font() -> Font {
    Font::new(TEXT_FAMILY, 13.0)
}

fn selector_font() -> Font {
    Font::new(TEXT_FAMILY, 12.0)
}

fn key_font() -> Font {
    Font::new(TEXT_FAMILY, 12.0).bold()
}

fn bold_font() -> Font {
    Font::new(TEXT_FAMILY, 13.0).bold()
}

fn draw_label(
    renderer: &mut Renderer,
    text: &str,
    font: &Font,
    x: f32,
    center_y: f32,
    color: Rgba,
) -> f32 {
    let (w, h) = renderer.measure(text, font, 10_000.0);
    renderer.text(
        text,
        font.clone(),
        Rect::new(x, center_y - h / 2.0, w + 1.0, h + 1.0),
        color,
    );
    w
}

fn bar_palette() -> crate::theme::BarPalette {
    panel::palette().bar()
}

fn draw_key_chip(renderer: &mut Renderer, rect: Rect, text: &str) {
    let palette = bar_palette();
    renderer.stroke_round(rect.inset(0.5), 6.5, 1.0, palette.border_soft);
    let font = key_font();
    let (w, h) = renderer.measure(text, &font, 10_000.0);
    renderer.text(
        text,
        font,
        Rect::new(
            rect.left + (rect.width() - w) / 2.0,
            rect.top + (rect.height() - h) / 2.0,
            w + 1.0,
            h + 1.0,
        ),
        palette.muted,
    );
}

fn draw_switch(renderer: &mut Renderer, rect: Rect, t: f32) {
    let t = t.clamp(0.0, 1.0);
    let palette = bar_palette();
    renderer.fill_round(rect, rect.height() / 2.0, palette.active.mix(palette.accent, t));
    renderer.stroke_round(
        rect.inset(0.5),
        (rect.height() - 1.0) / 2.0,
        1.0,
        palette.border_soft.mix(palette.accent, t),
    );
    let knob = rect.height() - 4.0;
    let travel = (rect.width() - knob - 4.0).max(0.0);
    let knob_x = rect.left + 2.0 + travel * t;
    renderer.fill_round(
        Rect::new(knob_x, rect.top + 2.0, knob, knob),
        knob / 2.0,
        palette.muted.mix(palette.on_accent, t),
    );
}

fn fit_text(renderer: &mut Renderer, text: &str, font: &Font, max_w: f32) -> String {
    let (w, _) = renderer.measure(text, font, 10_000.0);
    if w <= max_w {
        return text.to_string();
    }
    let chars: Vec<char> = text.chars().collect();
    let mut lo = 0usize;
    let mut hi = chars.len();
    while lo < hi {
        let mid = (lo + hi + 1) / 2;
        let mut candidate: String = chars[..mid].iter().collect();
        candidate.push('…');
        let (cw, _) = renderer.measure(&candidate, font, 10_000.0);
        if cw <= max_w {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    let mut out: String = chars[..lo].iter().collect();
    out.push('…');
    out
}

/// Snap a DIP rect to whole device pixels so Direct2D fills end crisply at
/// fractional display scales (for example 30 DIP is 37.5 px at 125%).
fn snap_rect(rect: Rect, scale: f32) -> Rect {
    let left = (rect.left * scale).round();
    let top = (rect.top * scale).round();
    let right = (rect.right * scale).round();
    let bottom = (rect.bottom * scale).round();
    Rect::new(
        left / scale,
        top / scale,
        (right - left) / scale,
        (bottom - top) / scale,
    )
}

fn draw_selector(
    renderer: &mut Renderer,
    rect: Rect,
    text: &str,
    empty: bool,
    open: bool,
    hovered: bool,
    hover_t: f32,
) {
    let hover = if hovered { hover_t.clamp(0.0, 1.0) } else { 0.0 };
    let palette = bar_palette();
    let bg = if open {
        palette.hover.mix(palette.accent, 0.16)
    } else {
        palette.hover.mix(palette.active, hover)
    };
    renderer.fill_round(rect, 8.0, bg);
    let font = selector_font();
    let max_text = (rect.width() - 34.0).max(10.0);
    let label = fit_text(renderer, text, &font, max_text);
    let (w, h) = renderer.measure(&label, &font, 10_000.0);
    renderer.text(
        &label,
        font,
        Rect::new(
            rect.left + 10.0,
            rect.top + (rect.height() - h) / 2.0,
            w + 1.0,
            h + 1.0,
        ),
        if empty { palette.faint } else { palette.text },
    );
    renderer.icon(
        "chevron-down",
        Rect::new(
            rect.right - 8.0 - 12.0,
            rect.top + (rect.height() - 12.0) / 2.0,
            12.0,
            12.0,
        ),
        12.0,
        palette.muted,
    );
}

fn draw_divider(renderer: &mut Renderer, x: f32, center_y: f32) -> f32 {
    renderer.fill(
        Rect::new(x + DIV_GAP, center_y - 9.0, 1.0, 18.0),
        bar_palette().border_soft,
    );
    x + DIV_TOTAL
}

struct ReadyMetrics {
    bar_w: f32,
    select_w: f32,
    mic_label_w: f32,
    audio_label_w: f32,
    show_replay_label: bool,
    start_w: f32,
    enter_w: f32,
    esc_w: f32,
}

fn ready_metrics(renderer: &mut Renderer, monitor_dip_w: f32) -> ReadyMetrics {
    let label = label_font();
    let (mic_label_w, _) = renderer.measure(&i18n::t("record_bar.mic"), &label, 10_000.0);
    let (audio_label_w, _) = renderer.measure(&i18n::t("record_bar.audio"), &label, 10_000.0);
    let (start_text_w, _) = renderer.measure(&i18n::t("record_bar.start"), &bold_font(), 10_000.0);
    let (cancel_w, _) = renderer.measure(&i18n::t("record_bar.cancel"), &label, 10_000.0);
    let (enter_text_w, _) = renderer.measure("Enter", &key_font(), 10_000.0);
    let (esc_text_w, _) = renderer.measure("Esc", &key_font(), 10_000.0);
    let mic_fixed = SWITCH_W + GAP_SWITCH + ICON + GAP_ICON + mic_label_w + GAP_LABEL;
    let audio_fixed = SWITCH_W + GAP_SWITCH + ICON + GAP_ICON + audio_label_w + GAP_LABEL;
    let start_w = 12.0 + 13.0 + 5.0 + start_text_w + 12.0;
    let enter_w = enter_text_w + 16.0;
    let esc_w = esc_text_w + 16.0;
    let res_group = ICON + GAP_ICON + RES_SELECT_W;
    let fps_group = ICON + GAP_ICON + FPS_SELECT_W;
    let base = PAD * 2.0
        + mic_fixed
        + audio_fixed
        + res_group
        + fps_group
        + 5.0 * DIV_TOTAL
        + start_w
        + GAP_CHIP
        + enter_w
        + esc_w
        + GAP_CHIP
        + cancel_w;
    let available = (monitor_dip_w - 32.0).max(420.0);
    let replay_full_w = SWITCH_W
        + GAP_SWITCH
        + renderer.measure(&i18n::t("record_bar.replay"), &label, 10_000.0).0
        + DIV_TOTAL;
    let replay_compact_w = SWITCH_W + GAP_SWITCH + ICON + DIV_TOTAL;
    let show_replay_label = available >= base + 140.0 + replay_full_w;
    let base = base + if show_replay_label {
        replay_full_w
    } else {
        replay_compact_w
    };
    let select_w = ((available - base) / 2.0).clamp(56.0, 150.0);
    ReadyMetrics {
        bar_w: base + 2.0 * select_w,
        show_replay_label,
        select_w,
        mic_label_w,
        audio_label_w,
        start_w,
        enter_w,
        esc_w,
    }
}

fn draw_ready(
    renderer: &mut Renderer,
    ready: &Ready,
    settings: &storage::Settings,
    m: &ReadyMetrics,
    hover: Option<ReadyHit>,
    anim: ReadyAnim,
) -> Vec<(ReadyHit, Rect)> {
    let mut hits = Vec::new();
    let mid = BAR_H / 2.0;
    let p = bar_palette();
    let scale = ready.monitor.scale();
    renderer.begin();
    renderer.clear(Rgba::transparent());
    renderer.fill_round(Rect::new(0.0, 0.0, m.bar_w, BAR_H), RADIUS, p.bg);
    renderer.stroke_round(
        Rect::new(0.0, 0.0, m.bar_w, BAR_H).inset(0.5),
        (RADIUS - 0.5).max(0.0),
        1.0,
        p.border,
    );

    let mut x = PAD;

    // Microphone group.
    let mic_switch = Rect::new(x, mid - SWITCH_H / 2.0, SWITCH_W, SWITCH_H);
    draw_switch(renderer, mic_switch, anim.mic_t);
    hits.push((
        ReadyHit::MicToggle,
        Rect::new(x - 4.0, mid - 14.0, SWITCH_W + 8.0, 28.0),
    ));
    x += SWITCH_W + GAP_SWITCH;
    renderer.icon(
        "mic",
        Rect::new(x, mid - ICON / 2.0, ICON, ICON),
        ICON,
        p.muted.mix(p.text, anim.mic_t),
    );
    x += ICON + GAP_ICON;
    draw_label(
        renderer,
        &i18n::t("record_bar.mic"),
        &label_font(),
        x,
        mid,
        p.muted.mix(p.text, anim.mic_t),
    );
    x += m.mic_label_w + GAP_LABEL;
    let mic_sel = snap_rect(Rect::new(x, mid - SELECT_H / 2.0, m.select_w, SELECT_H), scale);
    let mic_saved = settings.record_mic_device.as_str();
    let mic_device = current_device(&ready.mic, mic_saved);
    let mic_text = mic_device
        .map(|d| d.name.clone())
        .unwrap_or_else(|| i18n::t("record_bar.no_devices"));
    draw_selector(
        renderer,
        mic_sel,
        &mic_text,
        ready.mic.devices.is_empty(),
        ready.popup == Some(PopupKind::Mic),
        hover == Some(ReadyHit::MicSelect),
        anim.hover_t,
    );
    hits.push((ReadyHit::MicSelect, mic_sel));
    x += m.select_w;
    x = draw_divider(renderer, x, mid);

    // System audio group.
    let audio_switch = Rect::new(x, mid - SWITCH_H / 2.0, SWITCH_W, SWITCH_H);
    draw_switch(renderer, audio_switch, anim.audio_t);
    hits.push((
        ReadyHit::AudioToggle,
        Rect::new(x - 4.0, mid - 14.0, SWITCH_W + 8.0, 28.0),
    ));
    x += SWITCH_W + GAP_SWITCH;
    renderer.icon(
        "volume-2",
        Rect::new(x, mid - ICON / 2.0, ICON, ICON),
        ICON,
        p.muted.mix(p.text, anim.audio_t),
    );
    x += ICON + GAP_ICON;
    draw_label(
        renderer,
        &i18n::t("record_bar.audio"),
        &label_font(),
        x,
        mid,
        p.muted.mix(p.text, anim.audio_t),
    );
    x += m.audio_label_w + GAP_LABEL;
    let audio_sel = snap_rect(Rect::new(x, mid - SELECT_H / 2.0, m.select_w, SELECT_H), scale);
    let audio_saved = settings.record_output_device.as_str();
    let audio_device = current_device(&ready.audio, audio_saved);
    let audio_text = audio_device
        .map(|d| d.name.clone())
        .unwrap_or_else(|| i18n::t("record_bar.no_devices"));
    draw_selector(
        renderer,
        audio_sel,
        &audio_text,
        ready.audio.devices.is_empty(),
        ready.popup == Some(PopupKind::Audio),
        hover == Some(ReadyHit::AudioSelect),
        anim.hover_t,
    );
    hits.push((ReadyHit::AudioSelect, audio_sel));
    x += m.select_w;
    x = draw_divider(renderer, x, mid);

    // Resolution.
    renderer.icon(
        "monitor",
        Rect::new(x, mid - ICON / 2.0, ICON, ICON),
        ICON,
        p.muted,
    );
    x += ICON + GAP_ICON;
    let res_sel = snap_rect(
        Rect::new(x, mid - SELECT_H / 2.0, RES_SELECT_W, SELECT_H),
        scale,
    );
    let res_text = resolution_label(settings.record_height, ready.monitor.rect.h.max(2) as u32);
    draw_selector(
        renderer,
        res_sel,
        &res_text,
        false,
        ready.popup == Some(PopupKind::Resolution),
        hover == Some(ReadyHit::ResolutionSelect),
        anim.hover_t,
    );
    hits.push((ReadyHit::ResolutionSelect, res_sel));
    x += RES_SELECT_W;
    x = draw_divider(renderer, x, mid);

    // Frame rate.
    renderer.icon(
        "clock",
        Rect::new(x, mid - ICON / 2.0, ICON, ICON),
        ICON,
        p.muted,
    );
    x += ICON + GAP_ICON;
    let fps_sel = snap_rect(
        Rect::new(x, mid - SELECT_H / 2.0, FPS_SELECT_W, SELECT_H),
        scale,
    );
    let fps_text = fps_label(settings.record_fps);
    draw_selector(
        renderer,
        fps_sel,
        &fps_text,
        false,
        ready.popup == Some(PopupKind::Fps),
        hover == Some(ReadyHit::FpsSelect),
        anim.hover_t,
    );
    hits.push((ReadyHit::FpsSelect, fps_sel));
    x += FPS_SELECT_W;
    x = draw_divider(renderer, x, mid);

    // Replay toggle (switches to compact icon on narrow monitors so it stays reachable).
    let switch = Rect::new(x, mid - SWITCH_H / 2.0, SWITCH_W, SWITCH_H);
    draw_switch(renderer, switch, anim.replay_t);
    let left = x;
    x += SWITCH_W + GAP_SWITCH;
    if m.show_replay_label {
        x += draw_label(
            renderer,
            &i18n::t("record_bar.replay"),
            &label_font(),
            x,
            mid,
            p.muted.mix(p.text, anim.replay_t),
        );
    } else {
        renderer.icon(
            "rotate-ccw",
            Rect::new(x, mid - ICON / 2.0, ICON, ICON),
            ICON,
            p.muted.mix(p.text, anim.replay_t),
        );
        x += ICON;
    }
    hits.push((
        ReadyHit::ReplayToggle,
        Rect::new(left - 4.0, mid - 14.0, x - left + 8.0, 28.0),
    ));
    x = draw_divider(renderer, x, mid);

    // Start + Enter.
    let start_rect = Rect::new(x, mid - 16.0, m.start_w, 32.0);
    let start_hover = if hover == Some(ReadyHit::Start) {
        anim.hover_t.clamp(0.0, 1.0)
    } else {
        0.0
    };
    renderer.fill_round(start_rect, 16.0, p.accent.mix(p.accent_hover, start_hover));
    renderer.icon(
        "play",
        Rect::new(start_rect.left + 12.0, mid - 6.5, 13.0, 13.0),
        13.0,
        p.on_accent,
    );
    draw_label(
        renderer,
        &i18n::t("record_bar.start"),
        &bold_font(),
        start_rect.left + 12.0 + 13.0 + 5.0,
        mid,
        p.on_accent,
    );
    hits.push((ReadyHit::Start, start_rect));
    x = start_rect.right + GAP_CHIP;
    let enter_rect = Rect::new(x, mid - CHIP_H / 2.0, m.enter_w, CHIP_H);
    draw_key_chip(renderer, enter_rect, "Enter");
    x += m.enter_w;
    x = draw_divider(renderer, x, mid);

    // Esc + Cancel.
    let esc_rect = Rect::new(x, mid - CHIP_H / 2.0, m.esc_w, CHIP_H);
    draw_key_chip(renderer, esc_rect, "Esc");
    x += m.esc_w + GAP_CHIP;
    let cancel_hover = if hover == Some(ReadyHit::Cancel) {
        anim.hover_t.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let cancel_color = p.muted.mix(p.text, cancel_hover);
    let cancel_w = draw_label(
        renderer,
        &i18n::t("record_bar.cancel"),
        &label_font(),
        x,
        mid,
        cancel_color,
    );
    hits.push((
        ReadyHit::Cancel,
        Rect::new(
            esc_rect.left - 4.0,
            mid - 14.0,
            x + cancel_w + 8.0 - (esc_rect.left - 4.0),
            28.0,
        ),
    ));

    // Popup list (devices, resolution or frame rate), fading and sliding
    // down when opened.
    if let Some(kind) = ready.popup {
        let popup_t = anim.popup_t.clamp(0.0, 1.0);
        let tint = |c: Rgba| c.alpha(c.a * popup_t);
        let entries = popup_entries(kind, ready, settings);
        let rows = entries.len();
        let base_w: f32 = match kind {
            PopupKind::Mic | PopupKind::Audio => 320.0,
            PopupKind::Resolution => 190.0,
            PopupKind::Fps => 150.0,
        };
        let popup_w = base_w.min((m.bar_w - 16.0).max(120.0));
        let popup_h = POPUP_PAD * 2.0 + rows as f32 * POPUP_ROW;
        let anchor_left = match kind {
            PopupKind::Mic => mic_sel.left,
            PopupKind::Audio => audio_sel.right - popup_w,
            PopupKind::Resolution => res_sel.left,
            PopupKind::Fps => fps_sel.left,
        };
        let left = anchor_left.clamp(8.0, (m.bar_w - popup_w - 8.0).max(8.0));
        let top = BAR_H + POPUP_GAP + (1.0 - popup_t) * 6.0;
        let card = snap_rect(Rect::new(left, top, popup_w, popup_h), scale);
        renderer.fill_round(card, 12.0, tint(p.bg));
        renderer.stroke_round(
            card.inset(0.5),
            (12.0_f32 - 0.5).max(0.0),
            1.0,
            tint(p.border),
        );

        let font = selector_font();
        let label_max = (card.width() - 12.0 - 48.0).max(40.0);
        for (index, entry) in entries.iter().enumerate() {
            let row = snap_rect(
                Rect::new(
                    card.left + 6.0,
                    card.top + POPUP_PAD + index as f32 * POPUP_ROW,
                    card.width() - 12.0,
                    POPUP_ROW - 2.0,
                ),
                scale,
            );
            if hover == Some(ReadyHit::PopupRow(index)) {
                let hover_amt = anim.hover_t.clamp(0.0, 1.0).max(0.6);
                renderer.fill_round(
                    row,
                    8.0,
                    p.bg.mix(p.hover, hover_amt).alpha(popup_t),
                );
            }
            let label = fit_text(renderer, &entry.label, &font, label_max);
            let (w, h) = renderer.measure(&label, &font, 10_000.0);
            let row_font = if entry.selected {
                font.clone().bold()
            } else {
                font.clone()
            };
            let row_color = if entry.selected {
                p.text
            } else if hover == Some(ReadyHit::PopupRow(index)) {
                p.muted.mix(p.text, 0.55)
            } else {
                p.muted
            };
            renderer.text(
                &label,
                row_font,
                Rect::new(
                    row.left + 10.0,
                    row.top + (row.height() - h) / 2.0,
                    w + 1.0,
                    h + 1.0,
                ),
                tint(row_color),
            );
            if entry.selected {
                renderer.icon(
                    "check",
                    Rect::new(
                        row.right - 28.0,
                        row.top + (row.height() - 14.0) / 2.0,
                        14.0,
                        14.0,
                    ),
                    14.0,
                    tint(p.accent),
                );
            }
            hits.push((ReadyHit::PopupRow(index), row));
        }
    }

    renderer.end();
    hits
}

fn draw_recording(
    renderer: &mut Renderer,
    recording: &Recording,
    stop_hover: bool,
    stop_pressed: bool,
    hover_t: f32,
) {
    let mid = BAR_H / 2.0;
    let p = bar_palette();
    renderer.begin();
    renderer.clear(Rgba::transparent());
    renderer.fill_round(Rect::new(0.0, 0.0, REC_W, BAR_H), RADIUS, p.bg);
    renderer.stroke_round(
        Rect::new(0.0, 0.0, REC_W, BAR_H).inset(0.5),
        (RADIUS - 0.5).max(0.0),
        1.0,
        p.border,
    );

    renderer.fill_round(Rect::new(16.0, mid - 5.0, 10.0, 10.0), 5.0, REC_DOT);
    let timer = format_duration(recording.started.elapsed().as_secs());
    draw_label(
        renderer,
        &timer,
        &Font::new(TEXT_FAMILY, 13.0).bold(),
        34.0,
        mid,
        p.text,
    );

    let stop_hover_amt = if stop_hover {
        hover_t.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let stop_color = if stop_pressed {
        p.accent
    } else {
        p.accent.mix(p.accent_hover, stop_hover_amt)
    };
    renderer.fill_round(STOP_RECT_DIPS, STOP_RECT_DIPS.height() / 2.0, stop_color);
    renderer.icon(
        "square",
        Rect::new(
            STOP_RECT_DIPS.left + (STOP_RECT_DIPS.width() - 12.0) / 2.0,
            mid - 6.0,
            12.0,
            12.0,
        ),
        12.0,
        p.on_accent,
    );
    draw_key_chip(renderer, Rect::new(122.0, mid - CHIP_H / 2.0, 32.0, CHIP_H), "F9");
    renderer.end();
}

// ---------------------------------------------------------------------------
// Audio capture and mixing
// ---------------------------------------------------------------------------

struct AudioSet {
    stop: Arc<AtomicBool>,
    handles: Vec<JoinHandle<()>>,
    mic_rx: Option<Receiver<Vec<i16>>>,
    sys_rx: Option<Receiver<Vec<i16>>>,
    mic_pending: VecDeque<i16>,
    sys_pending: VecDeque<i16>,
    /// Optional slack beyond the samples requested in a single `mix_frames`
    /// call. Normal recordings leave this `None` so stalls never drop audio;
    /// Replay caps excess drift/sleep backlog while preserving full catch-up
    /// windows up to 30 seconds.
    backlog_slack: Option<usize>,
    stop_event: Option<HANDLE>,
    events: Vec<HANDLE>,
}

impl AudioSet {
    fn start(
        mic: Option<String>,
        audio: Option<String>,
        backlog_slack: Option<usize>,
    ) -> Result<Self, String> {
        let stop = Arc::new(AtomicBool::new(false));
        // Event handles let the capture threads sleep until the device has
        // data instead of waking every 4 ms. If an event cannot be created
        // or the endpoint rejects event mode, the thread reports the error
        // and retries in polling mode.
        let stop_event = unsafe { CreateEventW(None, true, false, None) }.ok();
        let stop_raw = stop_event.map(|h| h.0 as isize).unwrap_or(0);
        let mut set = Self {
            stop: Arc::clone(&stop),
            handles: Vec::new(),
            mic_rx: None,
            sys_rx: None,
            mic_pending: VecDeque::new(),
            sys_pending: VecDeque::new(),
            backlog_slack,
            stop_event,
            events: Vec::new(),
        };
        if let Some(id) = mic {
            let (tx, rx) = mpsc::channel();
            let (ready_tx, ready_rx) = mpsc::sync_channel(1);
            let thread_stop = Arc::clone(&stop);
            let event = if stop_event.is_some() {
                unsafe { CreateEventW(None, false, false, None) }.ok()
            } else {
                None
            };
            let event_raw = event.map(|h| h.0 as isize).unwrap_or(0);
            if let Some(ev) = event {
                set.events.push(ev);
            }
            let handle = std::thread::spawn(move || {
                audio_thread(
                    Source::Microphone,
                    id,
                    thread_stop,
                    tx,
                    ready_tx,
                    event_raw,
                    stop_raw,
                )
            });
            set.mic_rx = Some(rx);
            set.handles.push(handle);
            if let Err(error) = wait_audio_ready(ready_rx) {
                return Err(format!("audio: microphone: {error}"));
            }
        }
        if let Some(id) = audio {
            let (tx, rx) = mpsc::channel();
            let (ready_tx, ready_rx) = mpsc::sync_channel(1);
            let thread_stop = Arc::clone(&stop);
            let event = if stop_event.is_some() {
                unsafe { CreateEventW(None, false, false, None) }.ok()
            } else {
                None
            };
            let event_raw = event.map(|h| h.0 as isize).unwrap_or(0);
            if let Some(ev) = event {
                set.events.push(ev);
            }
            let handle = std::thread::spawn(move || {
                audio_thread(
                    Source::SystemAudio,
                    id,
                    thread_stop,
                    tx,
                    ready_tx,
                    event_raw,
                    stop_raw,
                )
            });
            set.sys_rx = Some(rx);
            set.handles.push(handle);
            if let Err(error) = wait_audio_ready(ready_rx) {
                return Err(format!("audio: system audio: {error}"));
            }
        }
        Ok(set)
    }

    #[cfg(test)]
    fn from_channels(
        mic_rx: Option<Receiver<Vec<i16>>>,
        sys_rx: Option<Receiver<Vec<i16>>>,
        backlog_slack: Option<usize>,
    ) -> Self {
        Self {
            stop: Arc::new(AtomicBool::new(false)),
            handles: Vec::new(),
            mic_rx,
            sys_rx,
            mic_pending: VecDeque::new(),
            sys_pending: VecDeque::new(),
            backlog_slack,
            stop_event: None,
            events: Vec::new(),
        }
    }

    fn mix_frames(&mut self, frames: usize) -> Vec<i16> {
        let samples = frames * CHANNELS;
        drain_channel(
            &mut self.mic_rx,
            &mut self.mic_pending,
            samples,
            self.backlog_slack,
        );
        drain_channel(
            &mut self.sys_rx,
            &mut self.sys_pending,
            samples,
            self.backlog_slack,
        );
        let mut out = Vec::with_capacity(samples);
        for _ in 0..samples {
            let mic = self.mic_pending.pop_front().unwrap_or(0) as i32;
            let sys = self.sys_pending.pop_front().unwrap_or(0) as i32;
            out.push((mic + sys).clamp(i16::MIN as i32, i16::MAX as i32) as i16);
        }
        out
    }
}

impl Drop for AudioSet {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(ev) = self.stop_event {
            unsafe {
                let _ = SetEvent(ev);
            }
        }
        self.mic_rx.take();
        self.sys_rx.take();
        for handle in self.handles.drain(..) {
            let _ = handle.join();
        }
        for event in self.events.drain(..) {
            unsafe {
                let _ = CloseHandle(event);
            }
        }
        if let Some(ev) = self.stop_event.take() {
            unsafe {
                let _ = CloseHandle(ev);
            }
        }
    }
}

fn drain_channel(
    rx: &mut Option<Receiver<Vec<i16>>>,
    pending: &mut VecDeque<i16>,
    needed: usize,
    backlog_slack: Option<usize>,
) {
    if let Some(rx) = rx {
        while let Ok(chunk) = rx.try_recv() {
            pending.extend(chunk);
        }
        if let Some(slack) = backlog_slack {
            let len = pending.len();
            if len > needed.saturating_add(slack) {
                pending.drain(..len - needed);
            }
        }
    }
}

fn wait_audio_ready(rx: Receiver<Result<(), String>>) -> Result<(), String> {
    match rx.recv_timeout(Duration::from_secs(3)) {
        Ok(Ok(())) => Ok(()),
        Ok(Err(error)) => Err(error),
        Err(_) => Err("capture thread did not start".into()),
    }
}

fn audio_thread(
    source: Source,
    device_id: String,
    stop: Arc<AtomicBool>,
    tx: Sender<Vec<i16>>,
    ready: SyncSender<Result<(), String>>,
    event_raw: isize,
    stop_raw: isize,
) {
    let initialized = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
    let audio_event = (event_raw != 0).then(|| HANDLE(event_raw as *mut core::ffi::c_void));
    let stop_event = (stop_raw != 0).then(|| HANDLE(stop_raw as *mut core::ffi::c_void));
    let mut event_mode = audio_event.is_some();
    let mut capture = if let Some(event) = audio_event {
        match audio::open_capture(source, &device_id, Some(event)) {
            Ok(capture) => capture,
            Err(error) => {
                crate::controller::trace(&format!(
                    "record: audio event mode failed ({error}); polling instead"
                ));
                event_mode = false;
                match audio::open_capture(source, &device_id, None) {
                    Ok(capture) => capture,
                    Err(error) => {
                        let _ = ready.send(Err(error));
                        if initialized {
                            unsafe { CoUninitialize() };
                        }
                        return;
                    }
                }
            }
        }
    } else {
        match audio::open_capture(source, &device_id, None) {
            Ok(capture) => capture,
            Err(error) => {
                let _ = ready.send(Err(error));
                if initialized {
                    unsafe { CoUninitialize() };
                }
                return;
            }
        }
    };
    if ready.send(Ok(())).is_err() {
        capture.stop();
        drop(capture);
        if initialized {
            unsafe { CoUninitialize() };
        }
        return;
    }
    let mut buffer = Vec::new();
    loop {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        let mut read_now = !event_mode;
        if event_mode {
            if let (Some(ev), Some(stop_ev)) = (audio_event, stop_event) {
                let wait = unsafe { WaitForMultipleObjects(&[ev, stop_ev], false, 100) };
                let code = wait.0;
                if code == WAIT_OBJECT_0.0 {
                    read_now = true;
                } else if code == WAIT_OBJECT_0.0 + 1 {
                    break;
                }
            } else {
                read_now = true;
            }
        }
        if read_now {
            buffer.clear();
            match capture.read(&mut buffer) {
                Ok(()) => {
                    if !buffer.is_empty() && tx.send(std::mem::take(&mut buffer)).is_err() {
                        break;
                    }
                }
                Err(error) => {
                    crate::controller::trace(&format!("record: audio read failed: {error}"));
                    break;
                }
            }
        }
        if !event_mode {
            std::thread::sleep(Duration::from_millis(4));
        }
    }
    capture.stop();
    drop(capture);
    if initialized {
        unsafe { CoUninitialize() };
    }
}

// ---------------------------------------------------------------------------
// Capture + encode worker
// ---------------------------------------------------------------------------

struct SendWgc(Option<CaptureStream>);

// The WGC stream is created on the UI thread. Its device is multithread-
// protected, its frame pool is free-threaded, and open_preopened_wgc verifies
// that the WinRT objects are agile before handing the stream to the worker.
unsafe impl Send for SendWgc {}

fn worker(
    path: PathBuf,
    hmon: isize,
    audio_cfg: AudioConfig,
    stop: Arc<AtomicBool>,
    wgc: SendWgc,
) -> Result<RecInfo, String> {
    let result = with_media(|| {
        run_recording(Target::File(&path), hmon, &audio_cfg, &stop, wgc.0)
    });
    if result.is_err() {
        let _ = std::fs::remove_file(path);
    }
    result
}

fn with_media<T>(run: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    let com_initialized = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
    let mf_started = unsafe { MFStartup(MF_VERSION, MFSTARTUP_LITE) }.is_ok();
    if !mf_started {
        if com_initialized {
            unsafe { CoUninitialize() };
        }
        return Err("Media Foundation could not start".into());
    }
    let result = run();
    unsafe {
        let _ = MFShutdown();
    }
    if com_initialized {
        unsafe { CoUninitialize() };
    }
    result
}

#[derive(Clone, Copy)]
enum Target<'a> {
    File(&'a std::path::Path),
    Replay(&'a replay::Session),
}

impl Target<'_> {
    fn discard_partial(self) {
        if let Self::File(path) = self {
            let _ = std::fs::remove_file(path);
        }
    }

    fn size(self) -> u64 {
        match self {
            Self::File(path) => std::fs::metadata(path).map(|m| m.len()).unwrap_or(0),
            Self::Replay(_) => 0,
        }
    }

    fn audio_ticks(self, frame_index: &mut i64, elapsed: Duration, fps: u32) -> usize {
        match self {
            Self::File(_) => 1,
            Self::Replay(_) => replay::advance(frame_index, elapsed, fps),
        }
    }

    fn audio_backlog_slack(self) -> Option<usize> {
        match self {
            Self::File(_) => None,
            Self::Replay(_) => Some(SAMPLE_RATE as usize * CHANNELS),
        }
    }
}

enum AttemptErr {
    /// Path unavailable before any frame was written; try the next one.
    Fallback(String),
    /// Recording cannot continue on this path.
    Fatal(String),
}

fn target_resolution(width: u32, height: u32, requested_height: u32) -> (u32, u32) {
    if requested_height > 0 && requested_height < height {
        let oh = (requested_height & !1).max(2).min(height & !1);
        let ow = (((width as f64 * oh as f64 / height as f64) / 2.0).round().max(1.0) as u32) * 2;
        (ow.max(2), oh.max(2))
    } else {
        (width, height)
    }
}

/// Record the monitor, preferring the zero-copy GPU pipeline. If that path
/// cannot start, retry with hardware Media Foundation transforms on CPU
/// frames, then with the pure software encoder.
fn run_recording(
    output: Target<'_>,
    hmon: isize,
    audio_cfg: &AudioConfig,
    stop: &Arc<AtomicBool>,
    mut wgc: Option<CaptureStream>,
) -> Result<RecInfo, String> {
    if let Target::File(path) = output
        && let Some(parent) = path.parent()
    {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    match run_recording_gpu(output, hmon, audio_cfg, stop, &mut wgc) {
        Ok(info) => return Ok(info),
        Err(AttemptErr::Fatal(error)) => return Err(error),
        Err(AttemptErr::Fallback(reason)) => {
            crate::controller::trace(&format!(
                "record: gpu path unavailable ({reason}); trying cpu hardware"
            ));
            output.discard_partial();
        }
    }
    match run_recording_cpu(output, hmon, audio_cfg, stop, &mut wgc, true) {
        Ok(info) => Ok(info),
        Err(AttemptErr::Fatal(error)) => Err(error),
        Err(AttemptErr::Fallback(reason)) => {
            crate::controller::trace(&format!(
                "record: cpu hardware unavailable ({reason}); trying software"
            ));
            output.discard_partial();
            match run_recording_cpu(output, hmon, audio_cfg, stop, &mut wgc, false) {
                Ok(info) => Ok(info),
                Err(AttemptErr::Fallback(error)) | Err(AttemptErr::Fatal(error)) => Err(error),
            }
        }
    }
}

const SCALE_VS: &[u8] = include_bytes!("../assets/shaders/scale_vs.cso");
const SCALE_PS: &[u8] = include_bytes!("../assets/shaders/scale_ps.cso");
const GPU_RING: usize = 4;

fn create_gpu_texture(
    device: &ID3D11Device,
    width: u32,
    height: u32,
) -> Result<ID3D11Texture2D, String> {
    unsafe {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_RENDER_TARGET.0) as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let mut texture: Option<ID3D11Texture2D> = None;
        device
            .CreateTexture2D(&desc, None, Some(&mut texture))
            .map_err(|e| format!("gpu texture: {e:?}"))?;
        texture.ok_or_else(|| "gpu texture not created".to_string())
    }
}

/// Fullscreen-triangle shader that bilinearly scales a capture texture into
/// the encoder's input ring on the GPU.
struct GpuScaler {
    context: ID3D11DeviceContext,
    vs: ID3D11VertexShader,
    ps: ID3D11PixelShader,
    sampler: ID3D11SamplerState,
    srv: ID3D11ShaderResourceView,
    rtv: Vec<ID3D11RenderTargetView>,
    out_w: u32,
    out_h: u32,
}

impl GpuScaler {
    fn new(
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        source: &ID3D11Texture2D,
        targets: &[ID3D11Texture2D],
        out_w: u32,
        out_h: u32,
    ) -> Result<Self, String> {
        unsafe {
            let mut vs: Option<ID3D11VertexShader> = None;
            device
                .CreateVertexShader(SCALE_VS, None, Some(&mut vs))
                .map_err(|e| format!("scale vertex shader: {e:?}"))?;
            let mut ps: Option<ID3D11PixelShader> = None;
            device
                .CreatePixelShader(SCALE_PS, None, Some(&mut ps))
                .map_err(|e| format!("scale pixel shader: {e:?}"))?;
            let sampler_desc = D3D11_SAMPLER_DESC {
                Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
                AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
                MipLODBias: 0.0,
                MaxAnisotropy: 1,
                ComparisonFunc: D3D11_COMPARISON_NEVER,
                BorderColor: [0.0; 4],
                MinLOD: 0.0,
                MaxLOD: D3D11_FLOAT32_MAX,
            };
            let mut sampler: Option<ID3D11SamplerState> = None;
            device
                .CreateSamplerState(&sampler_desc, Some(&mut sampler))
                .map_err(|e| format!("scale sampler: {e:?}"))?;
            let mut srv: Option<ID3D11ShaderResourceView> = None;
            device
                .CreateShaderResourceView(source, None, Some(&mut srv))
                .map_err(|e| format!("scale source view: {e:?}"))?;
            let mut rtv = Vec::with_capacity(targets.len());
            for target in targets {
                let mut view: Option<ID3D11RenderTargetView> = None;
                device
                    .CreateRenderTargetView(target, None, Some(&mut view))
                    .map_err(|e| format!("scale target view: {e:?}"))?;
                rtv.push(view.ok_or_else(|| "scale target view missing".to_string())?);
            }
            Ok(Self {
                context: context.clone(),
                vs: vs.ok_or_else(|| "scale vertex shader missing".to_string())?,
                ps: ps.ok_or_else(|| "scale pixel shader missing".to_string())?,
                sampler: sampler.ok_or_else(|| "scale sampler missing".to_string())?,
                srv: srv.ok_or_else(|| "scale source view missing".to_string())?,
                rtv,
                out_w,
                out_h,
            })
        }
    }

    fn render(&self, slot: usize) {
        unsafe {
            let target = [Some(self.rtv[slot].clone())];
            self.context
                .OMSetRenderTargets(Some(&target), None::<&ID3D11DepthStencilView>);
            let viewport = D3D11_VIEWPORT {
                TopLeftX: 0.0,
                TopLeftY: 0.0,
                Width: self.out_w as f32,
                Height: self.out_h as f32,
                MinDepth: 0.0,
                MaxDepth: 1.0,
            };
            self.context.RSSetViewports(Some(&[viewport]));
            self.context.VSSetShader(&self.vs, None);
            self.context.PSSetShader(&self.ps, None);
            let srv = [Some(self.srv.clone())];
            self.context.PSSetShaderResources(0, Some(&srv));
            let sampler = [Some(self.sampler.clone())];
            self.context.PSSetSamplers(0, Some(&sampler));
            self.context
                .IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            self.context.Draw(3, 0);
            let none_srv: [Option<ID3D11ShaderResourceView>; 1] = [None];
            self.context.PSSetShaderResources(0, Some(&none_srv));
            let none_rt: [Option<ID3D11RenderTargetView>; 1] = [None];
            self.context
                .OMSetRenderTargets(Some(&none_rt), None::<&ID3D11DepthStencilView>);
        }
    }
}

struct MediaSink<'a> {
    writer: IMFSinkWriter,
    stream_index: u32,
    audio: Option<AudioStream>,
    replay: Option<replay::Buffer<'a>>,
    width: u32,
    height: u32,
}

impl<'a> MediaSink<'a> {
    fn new(
        output: Target<'a>,
        attributes: Option<&IMFAttributes>,
        width: u32,
        height: u32,
        with_audio: bool,
        fps: u32,
        quality: storage::VideoQuality,
    ) -> Result<Self, String> {
        let (writer, replay) = match output {
            Target::File(path) => {
                let wide = HSTRING::from(path.as_os_str());
                let writer = unsafe {
                    MFCreateSinkWriterFromURL(&wide, None::<&IMFByteStream>, attributes)
                }.map_err(|e| format!("sink writer: {e:?}"))?;
                (writer, None)
            }
            Target::Replay(session) => {
                let buffer = replay::Buffer::new(session, attributes, width, height, fps, quality)?;
                let writer = buffer.writer()?;
                (writer, Some(buffer))
            }
        };
        let (stream_index, audio) = unsafe {
            setup_sink_streams(
                &writer,
                width,
                height,
                with_audio && replay.is_none(),
                fps,
                quality,
                &MFVideoFormat_RGB32,
            )?
        };
        Ok(Self { writer, stream_index, audio, replay, width, height })
    }

    fn write_video(&mut self, sample: &IMFSample, timestamp: i64, duration: i64) -> Result<(), String> {
        let time = if let Some(buffer) = &mut self.replay {
            buffer.next_frame(&mut self.writer, &mut self.stream_index, timestamp)?
        } else {
            timestamp
        };
        unsafe {
            sample.SetSampleTime(time).map_err(|e| format!("sample time: {e:?}"))?;
            sample.SetSampleDuration(duration).map_err(|e| format!("sample duration: {e:?}"))?;
            self.writer.WriteSample(self.stream_index, sample).map_err(|e| format!("write sample: {e:?}"))
        }
    }

    fn write_gpu_frame(
        &mut self,
        texture: &ID3D11Texture2D,
        timestamp: i64,
        duration: i64,
    ) -> Result<(), String> {
        unsafe {
            let buffer = MFCreateDXGISurfaceBuffer(&ID3D11Texture2D::IID, texture, 0, false)
                .map_err(|e| format!("gpu surface buffer: {e:?}"))?;
            let linear: IMF2DBuffer = buffer
                .cast()
                .map_err(|e| format!("gpu 2d buffer: {e:?}"))?;
            let length = linear
                .GetContiguousLength()
                .map_err(|e| format!("gpu buffer length: {e:?}"))?;
            buffer
                .SetCurrentLength(length)
                .map_err(|e| format!("gpu buffer set length: {e:?}"))?;
            let sample = MFCreateSample().map_err(|e| format!("gpu sample: {e:?}"))?;
            sample
                .AddBuffer(&buffer)
                .map_err(|e| format!("gpu sample add buffer: {e:?}"))?;
            self.write_video(&sample, timestamp, duration)
        }
    }

    fn write_audio(&mut self, pcm: &[i16]) -> Result<(), String> {
        if let Some(buffer) = &mut self.replay {
            buffer.write_audio(pcm);
            return Ok(());
        }
        unsafe { write_audio_to(&self.writer, &mut self.audio, pcm) }
    }

    fn finalize(&mut self) -> Result<(), String> {
        if let Some(buffer) = &mut self.replay {
            return buffer.finish(&self.writer);
        }
        unsafe { self.writer.Finalize() }.map_err(|e| format!("finalize: {e:?}"))
    }
}

fn run_recording_gpu(
    output: Target<'_>,
    hmon: isize,
    audio_cfg: &AudioConfig,
    stop: &Arc<AtomicBool>,
    wgc: &mut Option<CaptureStream>,
) -> Result<RecInfo, AttemptErr> {
    let hmon = windows::Win32::Graphics::Gdi::HMONITOR(hmon as *mut core::ffi::c_void);
    let mut stream = match wgc.take() {
        Some(stream) => stream,
        None => CaptureStream::open_gpu_hmon(hmon, true).map_err(|_| {
            crate::controller::trace("record: gpu capture unavailable, trying fallback");
            AttemptErr::Fallback(
                "Could not open Windows Graphics Capture or DXGI Desktop Duplication".to_string(),
            )
        })?,
    };
    let result = run_recording_gpu_with_stream(output, &mut stream, audio_cfg, stop);
    if matches!(result, Err(AttemptErr::Fallback(_))) && matches!(&stream, CaptureStream::Wgc(_)) {
        *wgc = Some(stream);
    }
    result
}

fn run_recording_gpu_with_stream(
    output: Target<'_>,
    stream: &mut CaptureStream,
    audio_cfg: &AudioConfig,
    stop: &Arc<AtomicBool>,
) -> Result<RecInfo, AttemptErr> {
    let (width, height) = stream.dimensions();
    if width == 0 || height == 0 {
        return Err(AttemptErr::Fallback("capture has no size".into()));
    }
    let fps = effective_fps(audio_cfg.fps);
    let fps64 = fps as u64;
    let frames_per_tick = (SAMPLE_RATE / fps) as usize;
    let frame_ns = 1_000_000_000 / fps64;
    let video_timestamp = |index: i64| index * 10_000_000 / fps as i64;
    let (out_w, out_h) = target_resolution(width, height, audio_cfg.height);
    let scale_needed = out_w != width || out_h != height;

    let (device, context) = stream
        .d3d()
        .map_err(|e| AttemptErr::Fallback(format!("d3d context: {e:?}")))?;
    let mut token = 0u32;
    let mut manager: Option<IMFDXGIDeviceManager> = None;
    unsafe {
        MFCreateDXGIDeviceManager(&mut token, &mut manager)
            .map_err(|e| AttemptErr::Fallback(format!("gpu device manager: {e:?}")))?;
    }
    let manager = manager.ok_or_else(|| AttemptErr::Fallback("no gpu device manager".into()))?;
    unsafe {
        manager
            .ResetDevice(&device, token)
            .map_err(|e| AttemptErr::Fallback(format!("gpu reset device: {e:?}")))?;
    }

    let mut ring = Vec::with_capacity(GPU_RING);
    for _ in 0..GPU_RING {
        ring.push(
            create_gpu_texture(&device, out_w, out_h)
                .map_err(AttemptErr::Fallback)?,
        );
    }
    let (source_texture, scaler) = if scale_needed {
        let source = create_gpu_texture(&device, width, height).map_err(AttemptErr::Fallback)?;
        let scaler = GpuScaler::new(&device, &context, &source, &ring, out_w, out_h)
            .map_err(AttemptErr::Fallback)?;
        (Some(source), Some(scaler))
    } else {
        (None, None)
    };

    let attributes = unsafe { sink_attributes(Some(&manager)) }.map_err(AttemptErr::Fallback)?;
    let with_audio = audio_cfg.mic || audio_cfg.audio;
    let mut sink = MediaSink::new(
        output,
        Some(&attributes),
        out_w,
        out_h,
        with_audio,
        fps,
        audio_cfg.quality,
    )
    .map_err(
        |error| {
            if error.starts_with("audio") {
                AttemptErr::Fatal(error)
            } else {
                AttemptErr::Fallback(error)
            }
        },
    )?;
    let mut audio = if with_audio {
        Some(
            AudioSet::start(
                audio_cfg.mic.then(|| audio_cfg.mic_device.clone()),
                audio_cfg.audio.then(|| audio_cfg.audio_device.clone()),
                output.audio_backlog_slack(),
            )
            .map_err(AttemptErr::Fatal)?,
        )
    } else {
        None
    };

    // Wait for the first GPU frame, copying it into the first ring texture.
    let deadline = Instant::now() + Duration::from_millis(1500);
    loop {
        if stop.load(Ordering::Relaxed) {
            return Err(AttemptErr::Fatal("Stopped before the first frame".into()));
        }
        let grabbed = if scale_needed {
            let source = source_texture.as_ref().expect("gpu source");
            match stream.grab_gpu(source) {
                Ok(Some(dims)) => {
                    if dims != (width, height) {
                        return Err(AttemptErr::Fallback(
                            "capture size changed before first frame".into(),
                        ));
                    }
                    scaler.as_ref().expect("gpu scaler").render(0);
                    Ok(true)
                }
                Ok(None) => Ok(false),
                Err(error) => Err(error),
            }
        } else {
            match stream.grab_gpu(&ring[0]) {
                Ok(Some(dims)) => {
                    if dims != (width, height) {
                        return Err(AttemptErr::Fallback(
                            "capture size changed before first frame".into(),
                        ));
                    }
                    Ok(true)
                }
                Ok(None) => Ok(false),
                Err(error) => Err(error),
            }
        };
        match grabbed {
            Ok(true) => break,
            Ok(false) => {}
            Err(error) => {
                crate::controller::trace(&format!("record: gpu first frame error: {error:?}"));
                return Err(AttemptErr::Fallback("gpu capture failed".into()));
            }
        }
        if Instant::now() > deadline {
            return Err(AttemptErr::Fallback("no gpu frame arrived".into()));
        }
        std::thread::sleep(Duration::from_millis(2));
    }

    let start = Instant::now();
    let first_duration = video_timestamp(1) - video_timestamp(0);
    sink.write_gpu_frame(&ring[0], 0, first_duration)
        .map_err(|e| {
            crate::controller::trace(&format!("record: gpu first write failed: {e}"));
            AttemptErr::Fallback(e)
        })?;
    if let Some(set) = audio.as_mut() {
        let pcm = set.mix_frames(frames_per_tick);
        sink.write_audio(&pcm).map_err(AttemptErr::Fatal)?;
    }
    let mut frame_index: i64 = 1;
    // Ring cursor and the texture of the last captured frame. When Windows
    // Graphics Capture has no new frame this instant, repeat that texture
    // instead of writing an uninitialized or stale ring slot.
    let mut next_slot = 1 % GPU_RING;
    let mut last_slot = 0usize;

    while !stop.load(Ordering::Relaxed) {
        let target = start + Duration::from_nanos(frame_index as u64 * frame_ns);
        let now = Instant::now();
        if target > now {
            std::thread::sleep(target - now);
        }
        if stop.load(Ordering::Relaxed) {
            break;
        }
        if scale_needed {
            let source = source_texture.as_ref().expect("gpu source");
            match stream.grab_gpu(source) {
                Ok(Some(dims)) => {
                    if dims != (width, height) {
                        return Err(AttemptErr::Fatal(
                            "The display size changed while recording".into(),
                        ));
                    }
                    scaler.as_ref().expect("gpu scaler").render(next_slot);
                    last_slot = next_slot;
                    next_slot = (next_slot + 1) % GPU_RING;
                }
                Ok(None) => {}
                Err(error) => {
                    crate::controller::trace(&format!("record: gpu grab error: {error:?}"));
                    return Err(AttemptErr::Fatal("Screen capture stopped".into()));
                }
            }
        } else {
            match stream.grab_gpu(&ring[next_slot]) {
                Ok(Some(dims)) => {
                    if dims != (width, height) {
                        return Err(AttemptErr::Fatal(
                            "The display size changed while recording".into(),
                        ));
                    }
                    last_slot = next_slot;
                    next_slot = (next_slot + 1) % GPU_RING;
                }
                Ok(None) => {}
                Err(error) => {
                    crate::controller::trace(&format!("record: gpu grab error: {error:?}"));
                    return Err(AttemptErr::Fatal("Screen capture stopped".into()));
                }
            }
        }
        let audio_ticks = output.audio_ticks(&mut frame_index, start.elapsed(), fps);
        let timestamp = video_timestamp(frame_index);
        let duration = video_timestamp(frame_index + 1) - timestamp;
        sink.write_gpu_frame(&ring[last_slot], timestamp, duration)
            .map_err(|e| {
                crate::controller::trace(&format!("record: gpu write failed: {e}"));
                AttemptErr::Fatal(e)
            })?;
        if let Some(set) = audio.as_mut() {
            let pcm = set.mix_frames(frames_per_tick * audio_ticks);
            sink.write_audio(&pcm).map_err(AttemptErr::Fatal)?;
        }
        frame_index += 1;
    }

    sink.finalize().map_err(|e| {
        crate::controller::trace(&format!("record: finalize failed: {e}"));
        AttemptErr::Fatal(e)
    })?;
    let size_bytes = output.size();
    let duration_secs = ((frame_index as u64) / fps64).max(1) as u32;
    crate::controller::trace(&format!(
        "record: pipeline gpu {} {}x{} @ {} fps ({} frames)",
        if scale_needed { "scaled" } else { "native" },
        out_w,
        out_h,
        fps,
        frame_index
    ));
    Ok(RecInfo {
        width: out_w,
        height: out_h,
        duration_secs,
        size_bytes,
    })
}

fn run_recording_cpu(
    output: Target<'_>,
    hmon: isize,
    audio_cfg: &AudioConfig,
    stop: &Arc<AtomicBool>,
    wgc: &mut Option<CaptureStream>,
    hardware: bool,
) -> Result<RecInfo, AttemptErr> {
    let hmon = windows::Win32::Graphics::Gdi::HMONITOR(hmon as *mut core::ffi::c_void);
    let mut stream = match wgc.take() {
        Some(stream) => stream,
        None => CaptureStream::open_hmon(hmon, true).map_err(|e| {
            crate::controller::trace(&format!("record: capture open failed: {e:?}"));
            AttemptErr::Fatal("Could not open screen capture".to_string())
        })?,
    };
    let result = run_recording_cpu_with_stream(output, &mut stream, audio_cfg, stop, hardware);
    if matches!(result, Err(AttemptErr::Fallback(_))) && matches!(&stream, CaptureStream::Wgc(_)) {
        *wgc = Some(stream);
    }
    result
}

fn run_recording_cpu_with_stream(
    output: Target<'_>,
    stream: &mut CaptureStream,
    audio_cfg: &AudioConfig,
    stop: &Arc<AtomicBool>,
    hardware: bool,
) -> Result<RecInfo, AttemptErr> {
    let mut bgra: Vec<u8> = Vec::new();
    let deadline = Instant::now() + Duration::from_millis(1500);
    let (width, height) = loop {
        if stop.load(Ordering::Relaxed) {
            return Err(AttemptErr::Fatal("Stopped before the first frame".into()));
        }
        match stream.grab(&mut bgra) {
            Ok(Some(dims)) => break dims,
            Ok(None) => {}
            Err(error) => {
                crate::controller::trace(&format!("record: first frame error: {error:?}"));
                return Err(AttemptErr::Fatal("Could not capture a frame".into()));
            }
        }
        if Instant::now() > deadline {
            return Err(AttemptErr::Fatal("No frame arrived".into()));
        }
        std::thread::sleep(Duration::from_millis(2));
    };

    let fps = effective_fps(audio_cfg.fps);
    let fps64 = fps as u64;
    let frames_per_tick = (SAMPLE_RATE / fps) as usize;
    let frame_ns = 1_000_000_000 / fps64;
    let video_timestamp = |index: i64| index * 10_000_000 / fps as i64;

    let (out_w, out_h) = target_resolution(width, height, audio_cfg.height);
    let scale_needed = out_w != width || out_h != height;
    let mut scaled: Vec<u8> = Vec::new();

    let attributes = if hardware {
        Some(unsafe { sink_attributes(None) }.map_err(AttemptErr::Fallback)?)
    } else {
        None
    };
    let with_audio = audio_cfg.mic || audio_cfg.audio;
    let mut sink = MediaSink::new(
        output,
        attributes.as_ref(),
        out_w,
        out_h,
        with_audio,
        fps,
        audio_cfg.quality,
    )
    .map_err(|error| {
        crate::controller::trace(&format!("record: writer setup failed: {error}"));
        if error.starts_with("audio") {
            AttemptErr::Fatal(error)
        } else if hardware {
            AttemptErr::Fallback(error)
        } else {
            AttemptErr::Fatal(error)
        }
    })?;
    let mut audio = if with_audio {
        Some(
            AudioSet::start(
                audio_cfg.mic.then(|| audio_cfg.mic_device.clone()),
                audio_cfg.audio.then(|| audio_cfg.audio_device.clone()),
                output.audio_backlog_slack(),
            )
            .map_err(AttemptErr::Fatal)?,
        )
    } else {
        None
    };

    let start = Instant::now();
    if scale_needed {
        scale_bgra(&bgra, width, height, out_w, out_h, &mut scaled);
    }
    let first_frame: &[u8] = if scale_needed { &scaled } else { &bgra };
    let first_duration = video_timestamp(1) - video_timestamp(0);
    sink.write_frame(first_frame, 0, first_duration)
        .map_err(|e| {
            crate::controller::trace(&format!("record: first write failed: {e}"));
            if hardware {
                AttemptErr::Fallback(e)
            } else {
                AttemptErr::Fatal(e)
            }
        })?;
    if let Some(set) = audio.as_mut() {
        let pcm = set.mix_frames(frames_per_tick);
        sink.write_audio(&pcm).map_err(AttemptErr::Fatal)?;
    }
    let mut frame_index: i64 = 1;

    while !stop.load(Ordering::Relaxed) {
        let target = start + Duration::from_nanos(frame_index as u64 * frame_ns);
        let now = Instant::now();
        if target > now {
            std::thread::sleep(target - now);
        }
        if stop.load(Ordering::Relaxed) {
            break;
        }
        match stream.grab(&mut bgra) {
            Ok(Some(dims)) if dims != (width, height) => {
                return Err(AttemptErr::Fatal(
                    "The display size changed while recording".into(),
                ));
            }
            Ok(_) => {}
            Err(error) => {
                crate::controller::trace(&format!("record: grab error: {error:?}"));
                return Err(AttemptErr::Fatal("Screen capture stopped".into()));
            }
        }
        if scale_needed {
            scale_bgra(&bgra, width, height, out_w, out_h, &mut scaled);
        }
        let frame_slice: &[u8] = if scale_needed { &scaled } else { &bgra };
        let audio_ticks = output.audio_ticks(&mut frame_index, start.elapsed(), fps);
        let timestamp = video_timestamp(frame_index);
        let duration = video_timestamp(frame_index + 1) - timestamp;
        sink.write_frame(frame_slice, timestamp, duration)
            .map_err(|e| {
                crate::controller::trace(&format!("record: write failed: {e}"));
                AttemptErr::Fatal(e)
            })?;
        if let Some(set) = audio.as_mut() {
            let pcm = set.mix_frames(frames_per_tick * audio_ticks);
            sink.write_audio(&pcm).map_err(AttemptErr::Fatal)?;
        }
        frame_index += 1;
    }

    sink.finalize().map_err(|e| {
        crate::controller::trace(&format!("record: finalize failed: {e}"));
        AttemptErr::Fatal(e)
    })?;
    let size_bytes = output.size();
    let duration_secs = ((frame_index as u64) / fps64).max(1) as u32;
    crate::controller::trace(&format!(
        "record: pipeline cpu {} {}x{} @ {} fps ({} frames)",
        if hardware { "hardware" } else { "software" },
        out_w,
        out_h,
        fps,
        frame_index
    ));
    Ok(RecInfo {
        width: out_w,
        height: out_h,
        duration_secs,
        size_bytes,
    })
}

/// Area-average (bilinear) BGRA downscale for monitors larger than the
/// chosen output height. The destination keeps the monitor's aspect ratio.
fn scale_bgra(src: &[u8], sw: u32, sh: u32, dw: u32, dh: u32, out: &mut Vec<u8>) {
    let dst_len = dw as usize * dh as usize * 4;
    out.clear();
    out.resize(dst_len, 0);
    if sw < 2 || sh < 2 || dw < 2 || dh < 2 {
        return;
    }
    let sw_us = sw as usize;
    let sh_us = sh as usize;
    let dst_us = dw as usize;
    if src.len() < sw_us * sh_us * 4 {
        return;
    }
    let max_p = |len: u32| -> u64 {
        ((len.saturating_sub(1)) as u64) * 256
    };
    let x_map: Vec<(usize, usize, u32)> = (0..dw)
        .map(|dx| {
            let pos = ((dx as u64 * 2 + 1) * sw as u64 * 128 / dw as u64)
                .saturating_sub(128)
                .min(max_p(sw));
            let x0 = (pos >> 8) as usize;
            let x1 = (x0 + 1).min(sw_us - 1);
            (x0, x1, (pos & 0xFF) as u32)
        })
        .collect();
    let y_map: Vec<(usize, usize, u32)> = (0..dh)
        .map(|dy| {
            let pos = ((dy as u64 * 2 + 1) * sh as u64 * 128 / dh as u64)
                .saturating_sub(128)
                .min(max_p(sh));
            let y0 = (pos >> 8) as usize;
            let y1 = (y0 + 1).min(sh_us - 1);
            (y0, y1, (pos & 0xFF) as u32)
        })
        .collect();
    let src_stride = sw_us * 4;
    let dst_stride = dst_us * 4;
    for dy in 0..dh as usize {
        let (y0, y1, wy) = y_map[dy];
        let iy0 = 256 - wy;
        let iy1 = wy;
        let row0 = &src[y0 * src_stride..(y0 + 1) * src_stride];
        let row1 = &src[y1 * src_stride..(y1 + 1) * src_stride];
        let out_row = &mut out[dy * dst_stride..(dy + 1) * dst_stride];
        for dx in 0..dst_us {
            let (x0, x1, wx) = x_map[dx];
            let ix0 = 256 - wx;
            let ix1 = wx;
            let a = x0 * 4;
            let b = x1 * 4;
            let o = dx * 4;
            for c in 0..4 {
                let p00 = row0[a + c] as u32;
                let p01 = row0[b + c] as u32;
                let p10 = row1[a + c] as u32;
                let p11 = row1[b + c] as u32;
                let top = p00 * ix0 + p01 * ix1;
                let bottom = p10 * ix0 + p11 * ix1;
                out_row[o + c] = ((top * iy0 + bottom * iy1) >> 16) as u8;
            }
        }
    }
}

struct AudioStream {
    index: u32,
    frames_written: u64,
}

fn memory_sample(bytes: u32) -> Result<(IMFSample, IMFMediaBuffer), String> {
    unsafe {
        let buffer = MFCreateMemoryBuffer(bytes).map_err(|e| format!("memory buffer: {e:?}"))?;
        let sample = MFCreateSample().map_err(|e| format!("sample: {e:?}"))?;
        sample.AddBuffer(&buffer).map_err(|e| format!("add buffer: {e:?}"))?;
        Ok((sample, buffer))
    }
}

fn video_bitrate(width: u32, height: u32, fps: u32, quality: storage::VideoQuality) -> u32 {
    let (factor, min, max) = match quality {
        storage::VideoQuality::Low => (1u64, 1_000_000u64, 8_000_000u64),
        storage::VideoQuality::Medium => (2, 1_000_000, 16_000_000),
        storage::VideoQuality::High => (4, 2_000_000, 24_000_000),
    };
    ((width as u64 * height as u64 * factor * fps as u64 / 30).clamp(min, max)) as u32
}

/// Add the H.264 video and optional AAC audio streams to a sink writer.
/// Shared by the CPU-memory and GPU-texture recording paths.
unsafe fn setup_sink_streams(
    writer: &IMFSinkWriter,
    width: u32,
    height: u32,
    with_audio: bool,
    fps: u32,
    quality: storage::VideoQuality,
    input_format: &windows::core::GUID,
) -> Result<(u32, Option<AudioStream>), String> {
    unsafe {
    let fps64 = fps as u64;
    let output = MFCreateMediaType().map_err(|e| format!("output type: {e:?}"))?;
    output
        .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
        .map_err(|e| format!("major: {e:?}"))?;
    output
        .SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)
        .map_err(|e| format!("codec: {e:?}"))?;
    let bitrate = video_bitrate(width, height, fps, quality);
    output
        .SetUINT32(&MF_MT_AVG_BITRATE, bitrate)
        .map_err(|e| format!("bitrate: {e:?}"))?;
    output
        .SetUINT64(&MF_MT_FRAME_SIZE, ((width as u64) << 32) | height as u64)
        .map_err(|e| format!("size: {e:?}"))?;
    output
        .SetUINT64(&MF_MT_FRAME_RATE, (fps64 << 32) | 1)
        .map_err(|e| format!("rate: {e:?}"))?;
    output
        .SetUINT32(
            &MF_MT_INTERLACE_MODE,
            MFVideoInterlace_Progressive.0 as u32,
        )
        .map_err(|e| format!("interlace: {e:?}"))?;
    output
        .SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, (1u64 << 32) | 1)
        .map_err(|e| format!("aspect: {e:?}"))?;
    let stream_index = writer
        .AddStream(&output)
        .map_err(|e| format!("add stream: {e:?}"))?;

    let audio = setup_audio(writer, with_audio)?;

    let input = MFCreateMediaType().map_err(|e| format!("input type: {e:?}"))?;
    input
        .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
        .map_err(|e| format!("input major: {e:?}"))?;
    input
        .SetGUID(&MF_MT_SUBTYPE, input_format)
        .map_err(|e| format!("input format: {e:?}"))?;
    input
        .SetUINT64(&MF_MT_FRAME_SIZE, ((width as u64) << 32) | height as u64)
        .map_err(|e| format!("input size: {e:?}"))?;
    input
        .SetUINT64(&MF_MT_FRAME_RATE, (fps64 << 32) | 1)
        .map_err(|e| format!("input rate: {e:?}"))?;
    input
        .SetUINT32(
            &MF_MT_INTERLACE_MODE,
            MFVideoInterlace_Progressive.0 as u32,
        )
        .map_err(|e| format!("input interlace: {e:?}"))?;
    input
        .SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, (1u64 << 32) | 1)
        .map_err(|e| format!("input aspect: {e:?}"))?;
    writer
        .SetInputMediaType(stream_index, &input, None::<&IMFAttributes>)
        .map_err(|e| format!("input media type: {e:?}"))?;
    writer.BeginWriting().map_err(|e| format!("begin writing: {e:?}"))?;
    Ok((stream_index, audio))

    }}

unsafe fn setup_audio(writer: &IMFSinkWriter, with_audio: bool) -> Result<Option<AudioStream>, String> {
    if !with_audio {
        return Ok(None);
    }
    unsafe {
        let out_audio = MFCreateMediaType().map_err(|e| format!("audio output: {e:?}"))?;
        out_audio
            .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)
            .map_err(|e| format!("audio major: {e:?}"))?;
        out_audio
            .SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_AAC)
            .map_err(|e| format!("audio codec: {e:?}"))?;
        out_audio
            .SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, CHANNELS as u32)
            .map_err(|e| format!("audio channels: {e:?}"))?;
        out_audio
            .SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, SAMPLE_RATE)
            .map_err(|e| format!("audio rate: {e:?}"))?;
        out_audio
            .SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)
            .map_err(|e| format!("audio bits: {e:?}"))?;
        out_audio
            .SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, 16_000)
            .map_err(|e| format!("audio bytes: {e:?}"))?;
        let audio_index = writer
            .AddStream(&out_audio)
            .map_err(|e| format!("add audio stream: {e:?}"))?;

        let in_audio = MFCreateMediaType().map_err(|e| format!("audio input: {e:?}"))?;
        in_audio
            .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)
            .map_err(|e| format!("audio input major: {e:?}"))?;
        in_audio
            .SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM)
            .map_err(|e| format!("audio input codec: {e:?}"))?;
        in_audio
            .SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, CHANNELS as u32)
            .map_err(|e| format!("audio input channels: {e:?}"))?;
        in_audio
            .SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, SAMPLE_RATE)
            .map_err(|e| format!("audio input rate: {e:?}"))?;
        in_audio
            .SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)
            .map_err(|e| format!("audio input bits: {e:?}"))?;
        in_audio
            .SetUINT32(
                &MF_MT_AUDIO_AVG_BYTES_PER_SECOND,
                SAMPLE_RATE * CHANNELS as u32 * 2,
            )
            .map_err(|e| format!("audio input bytes: {e:?}"))?;
        in_audio
            .SetUINT32(
                &MF_MT_AUDIO_BLOCK_ALIGNMENT,
                (CHANNELS * 2) as u32,
            )
            .map_err(|e| format!("audio input alignment: {e:?}"))?;
        writer
            .SetInputMediaType(audio_index, &in_audio, None::<&IMFAttributes>)
            .map_err(|e| format!("audio input media type: {e:?}"))?;

        Ok(Some(AudioStream {
            index: audio_index,
            frames_written: 0,
        }))
    }
}

/// Create the sink writer's attributes. The GPU path registers the D3D
/// device manager; the hardware-only CPU path just asks for hardware MFTs.
unsafe fn sink_attributes(
    device_manager: Option<&IMFDXGIDeviceManager>,
) -> Result<IMFAttributes, String> {
    unsafe {
    let mut attributes: Option<IMFAttributes> = None;
    MFCreateAttributes(&mut attributes, 2).map_err(|e| format!("attributes: {e:?}"))?;
    let attributes = attributes.expect("sink attributes");
    attributes
        .SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1)
        .map_err(|e| format!("hardware transforms: {e:?}"))?;
    if let Some(manager) = device_manager {
        attributes
            .SetUnknown(&MF_SINK_WRITER_D3D_MANAGER, manager)
            .map_err(|e| format!("d3d manager: {e:?}"))?;
    }
    Ok(attributes)

    }}

unsafe fn write_audio_to(
    writer: &IMFSinkWriter,
    audio: &mut Option<AudioStream>,
    pcm: &[i16],
) -> Result<(), String> {
    unsafe {
    let Some(audio) = audio.as_mut() else {
        return Ok(());
    };
    let frames = (pcm.len() / CHANNELS) as u64;
    if frames == 0 {
        return Ok(());
    }
    let bytes = std::mem::size_of_val(pcm);
    let (sample, buffer) = memory_sample(bytes as u32)?;
    let ts = (audio.frames_written as i128 * 10_000_000 / SAMPLE_RATE as i128) as i64;
    let next =
        ((audio.frames_written + frames) as i128 * 10_000_000 / SAMPLE_RATE as i128) as i64;
    let mut data: *mut u8 = std::ptr::null_mut();
    buffer
        .Lock(&mut data, None, None)
        .map_err(|e| format!("audio lock: {e:?}"))?;
    std::ptr::copy_nonoverlapping(pcm.as_ptr() as *const u8, data, bytes);
    buffer
        .Unlock()
        .map_err(|e| format!("audio unlock: {e:?}"))?;
    buffer
        .SetCurrentLength(bytes as u32)
        .map_err(|e| format!("audio length: {e:?}"))?;
    sample
        .SetSampleTime(ts)
        .map_err(|e| format!("audio time: {e:?}"))?;
    sample
        .SetSampleDuration(next - ts)
        .map_err(|e| format!("audio duration: {e:?}"))?;
    writer
        .WriteSample(audio.index, &sample)
        .map_err(|e| format!("write audio: {e:?}"))?;
    audio.frames_written += frames;
    Ok(())

    }}

impl MediaSink<'_> {
    fn write_frame(&mut self, bgra: &[u8], timestamp: i64, duration: i64) -> Result<(), String> {
        let row = self.width as usize * 4;
        let h = self.height as usize;
        if bgra.len() < row * h {
            return Err("Frame buffer too small".into());
        }
        unsafe {
            let bytes = (row * h) as u32;
            let (sample, buffer) = memory_sample(bytes)?;
            let mut data: *mut u8 = std::ptr::null_mut();
            buffer
                .Lock(&mut data, None, None)
                .map_err(|e| format!("lock buffer: {e:?}"))?;
            // RGB32 input to the media pipeline is bottom-up BGRA.
            for y in 0..h {
                let src = bgra.as_ptr().add(y * row);
                let dst = data.add((h - 1 - y) * row);
                std::ptr::copy_nonoverlapping(src, dst, row);
            }
            buffer
                .Unlock()
                .map_err(|e| format!("unlock buffer: {e:?}"))?;
            buffer
                .SetCurrentLength(bytes)
                .map_err(|e| format!("buffer length: {e:?}"))?;
            self.write_video(&sample, timestamp, duration)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn duration_formatting() {
        assert_eq!(format_duration(0), "00:00");
        assert_eq!(format_duration(65), "01:05");
        assert_eq!(format_duration(3600 + 61), "1:01:01");
    }

    #[test]
    fn video_quality_scales_bitrate() {
        use storage::VideoQuality::{High, Low, Medium};
        assert_eq!(video_bitrate(1920, 1080, 30, Low), 2_073_600);
        assert_eq!(video_bitrate(1920, 1080, 30, Medium), 4_147_200);
        assert_eq!(video_bitrate(1920, 1080, 30, High), 8_294_400);
        assert_eq!(video_bitrate(1920, 1080, 60, Medium), 8_294_400);
        assert_eq!(video_bitrate(3840, 2160, 60, Medium), 16_000_000);
        assert_eq!(video_bitrate(3840, 2160, 60, High), 24_000_000);
        assert_eq!(video_bitrate(640, 480, 30, Low), 1_000_000);
        assert_eq!(video_bitrate(320, 240, 30, High), 2_000_000);
    }

    #[test]
    fn resolution_and_fps_choices() {
        assert_eq!(effective_height(0, 1080), 1080);
        assert_eq!(effective_height(720, 1080), 720);
        assert_eq!(effective_height(2160, 1080), 1080);
        assert_eq!(resolution_options(1080), vec![1080, 720, 480]);
        assert_eq!(resolution_options(1440), vec![1440, 1080, 720, 480]);
        assert_eq!(resolution_options(720), vec![720, 480]);
        assert_eq!(effective_fps(0), 30);
        assert_eq!(effective_fps(60), 60);
        assert_eq!(effective_fps(59), 30);
        assert_eq!(fps_label(60), "60 fps");
    }

    #[test]
    fn downscale_keeps_average_colour() {
        let src: Vec<u8> = (0..4 * 4 * 4).map(|i| if i % 4 == 2 { 120 } else { 40 }).collect();
        let mut out = Vec::new();
        scale_bgra(&src, 4, 4, 2, 2, &mut out);
        assert_eq!(out.len(), 2 * 2 * 4);
        assert!(out.chunks(4).all(|p| p == [40, 40, 120, 40]));
        // Horizontal gradient: left two columns dark, right two bright.
        let mut src2 = Vec::new();
        for _y in 0..2 {
            for x in 0..4 {
                let v = if x < 2 { 0u8 } else { 200u8 };
                src2.extend_from_slice(&[v, v, v, 255]);
            }
        }
        let mut out2 = Vec::new();
        scale_bgra(&src2, 4, 2, 2, 2, &mut out2);
        let row: Vec<u8> = out2.chunks(4).map(|p| p[0]).collect();
        assert!(row[0] < 20 && row[1] > 180, "{row:?}");
    }
}
