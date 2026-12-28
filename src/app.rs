//! Cross-module plumbing: the command enum that tray, hotkeys and the panel all
//! speak, and the one custom window message used to carry it.

use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_APP};

/// Posted to the controller window to run a command on the UI thread.
pub const WM_CLIPO: u32 = WM_APP + 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
pub enum Command {
    CaptureArea = 1,
    CaptureFullscreen = 2,
    TogglePanel = 3,
    OpenSettings = 4,
    Quit = 5,
    ReloadHotkeys = 6,
    ShowTrayMenu = 7,
    DisableHotkeys = 8,
    EnableHotkeys = 9,
    OpenWelcome = 10,
    RecordArea = 11,
    UpdateChanged = 12,
    SaveReplay = 13,
    ReplayChanged = 14,
}

impl Command {
    pub fn post(self, hwnd: HWND) {
        unsafe {
            let _ = PostMessageW(Some(hwnd), WM_CLIPO, WPARAM(self as usize), LPARAM(0));
        }
    }

    pub fn from_wparam(value: usize) -> Option<Self> {
        Some(match value {
            1 => Self::CaptureArea,
            2 => Self::CaptureFullscreen,
            3 => Self::TogglePanel,
            4 => Self::OpenSettings,
            5 => Self::Quit,
            6 => Self::ReloadHotkeys,
            7 => Self::ShowTrayMenu,
            8 => Self::DisableHotkeys,
            9 => Self::EnableHotkeys,
            10 => Self::OpenWelcome,
            11 => Self::RecordArea,
            12 => Self::UpdateChanged,
            13 => Self::SaveReplay,
            14 => Self::ReplayChanged,
            _ => return None,
        })
    }
}
