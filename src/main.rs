#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod audio;
mod autostart;
mod capture;
mod clipboard;
mod controller;
mod diagnostics;
mod encode;
mod files;
mod flow;
mod fonts;
mod hotkeys;
mod i18n;
mod monitor;
mod overlay;
mod panel;
mod retention;
mod snipping;
mod icons;
mod sound;
mod state;
mod storage;
mod theme;
mod record;
mod toast;
mod tray;
mod update;
mod upload;

use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};

fn main() -> windows::core::Result<()> {
    // DirectWrite loads fonts from disk, so the embedded typeface has to be
    // mirrored there before any window is created.
    let _font_paths = fonts::ensure_on_disk();

    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        // The icon font lives inside the binary; register it for this process.
        let mut families = 0u32;
        let _ = windows::Win32::Graphics::Gdi::AddFontMemResourceEx(
            icons::FONT.as_ptr() as *const core::ffi::c_void,
            icons::FONT.len() as u32,
            None,
            &mut families,
        );
    }

    controller::run()
}
