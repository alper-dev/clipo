//! The message loop and the hidden window that owns the tray icon and hotkeys.

use windows::Win32::Foundation::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, Result, w};

use crate::app::{Command, WM_CLIPO};
use crate::hotkeys::Hotkeys;
use crate::record::replay;
use crate::tray::Tray;
use crate::{flow, i18n, panel, state, storage};

const CLASS: PCWSTR = w!("clipo.controller");
const MUTEX: PCWSTR = w!("Local\\clipo-single-instance");

/// A second launch should not start a second copy: it should wake the first one.
fn forward_to_running_instance(open_settings: bool) -> bool {
    unsafe {
        let existing = FindWindowW(CLASS, None).unwrap_or_default();
        if existing.is_invalid() {
            return false;
        }
        let command = if open_settings {
            Command::OpenSettings
        } else {
            Command::TogglePanel
        };
        command.post(existing);
        true
    }
}

pub fn run() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let wants_settings = args.iter().any(|a| a == "--settings");
    let wants_panel = args.iter().any(|a| a == "--panel") || wants_settings;
    let wants_welcome = args.iter().any(|a| a == "--welcome");
    let retry_mutex = args.iter().any(|a| a == "--retry-mutex");
    let just_updated = args.iter().any(|a| a == "--just-updated");

    // A previous update leaves its old exe behind; clean it up now that no
    // one is using it.
    crate::update::clean_leftovers();

    unsafe {
        // Single instance.
        // Held for the process lifetime so a second copy exits early. The copy
        // started by the updater retries briefly while the old one exits.
        let mut tries = 0;
        let (_mutex, last) = loop {
            let mutex = CreateMutexW(None, true, MUTEX)?;
            // Capture once: any call in between can overwrite the last error.
            let last = GetLastError();
            if last == windows::Win32::Foundation::ERROR_ALREADY_EXISTS && retry_mutex && tries < 60 {
                let _ = CloseHandle(mutex);
                std::thread::sleep(std::time::Duration::from_millis(100));
                tries += 1;
                continue;
            }
            break (mutex, last);
        };
        if last == windows::Win32::Foundation::ERROR_ALREADY_EXISTS {
            forward_to_running_instance(wants_settings);
            return Ok(());
        }

        crate::diagnostics::start_session();
        let hinstance = GetModuleHandleW(None)?;

        let wc = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: hinstance.into(),
            lpszClassName: CLASS,
            ..Default::default()
        };
        if RegisterClassW(&wc) == 0 {
            return Err(windows::core::Error::from_thread());
        }

        // A real (but invisible) window: the shell needs one for the tray icon.
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            CLASS,
            w!("clipo"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(hinstance.into()),
            None,
        )?;

        trace("startup: controller window created");
        let settings = storage::load_settings();
        i18n::init(&settings.language);
        let limit = settings.history_limit.max(1) as usize;
        let history = storage::load_history(limit);

        let first_run = !settings.welcome_seen;

        state::init(hwnd, settings.clone(), history);
        crate::snipping::set_enabled(settings.disable_snipping_tool);
        // Remove saved screenshots past the retention period before the tray
        // comes up.
        crate::retention::sweep();

        let mut tray = match Tray::new(hwnd, "clipo") {
            Ok(tray) => {
                trace("startup: tray added");
                tray
            }
            Err(error) => {
                trace(&format!("startup: tray failed {error:?}"));
                return Err(error);
            }
        };
        let mut hotkeys = register_hotkeys(hwnd, &settings);
        replay::sync();

        // Silent update checks in the background.
        crate::update::start_background(hwnd);

        if wants_panel {
            Command::TogglePanel.post(hwnd);
        }
        if wants_settings {
            Command::OpenSettings.post(hwnd);
        }
        if wants_welcome || (first_run && !wants_panel && !wants_settings) {
            Command::OpenWelcome.post(hwnd);
        }

        if just_updated {
            let title = i18n::t("toast.updated").replace("{v}", env!("CARGO_PKG_VERSION"));
            crate::toast::show(crate::toast::Kind::Success, &title, None);
        }

        trace("startup: entering message loop");
        let taskbar_created = RegisterWindowMessageW(w!("TaskbarCreated"));
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            if msg.hwnd == hwnd && msg.message == taskbar_created {
                tray.restore();
                trace("tray restored after explorer restart");
                continue;
            }
            if msg.hwnd == hwnd && tray.handle(msg.message, msg.lParam) {
                continue;
            }
            match msg.message {
                // Only the controller's own hotkeys are handled here; the
                // recording bar registers Esc/Enter on its own window, and
                // those must be dispatched to its window procedure.
                WM_HOTKEY if msg.hwnd == hwnd => {
                    let id = msg.wParam.0 as i32;
                    if let Some(command) = hotkeys.resolve(id) {
                        dispatch(command);
                    }
                }
                WM_CLIPO => match Command::from_wparam(msg.wParam.0) {
                    Some(Command::ShowTrayMenu) => {
                        trace("command: ShowTrayMenu");
                        tray.show_menu();
                    }
                    Some(Command::DisableHotkeys) => {
                        trace("command: DisableHotkeys");
                        hotkeys.unregister_all(hwnd);
                    }
                    Some(Command::EnableHotkeys) => {
                        trace("command: EnableHotkeys");
                        let settings = state::with(|s| s.settings.clone());
                        hotkeys = register_hotkeys(hwnd, &settings);
                    }
                    Some(Command::ReloadHotkeys) => {
                        trace("command: ReloadHotkeys");
                        hotkeys.unregister_all(hwnd);
                        let settings = state::with(|s| s.settings.clone());
                        hotkeys = register_hotkeys(hwnd, &settings);
                        replay::sync();
                    }
                    Some(command) => dispatch(command),
                    None => trace(&format!("command: unknown {}", msg.wParam.0)),
                },
                _ => {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
        }

        hotkeys.unregister_all(hwnd);
        replay::shutdown();
        crate::snipping::shutdown();
        Ok(())
    }
}

fn register_hotkeys(hwnd: HWND, settings: &storage::Settings) -> Hotkeys {
    let keys = Hotkeys::register(hwnd, &bindings_for(settings));
    if replay_hotkey_failed(settings, &keys) {
        replay::set_enabled(false);
        crate::toast::show(crate::toast::Kind::Error, &i18n::t("toast.replay_key"), None);
    }
    keys
}

/// Only disable Replay when a configured hotkey failed to register (conflict,
/// blocked key, etc.). A deliberately cleared hotkey keeps buffering.
fn replay_hotkey_failed(settings: &storage::Settings, keys: &Hotkeys) -> bool {
    settings.replay_enabled
        && !settings.hotkeys.save_replay.trim().is_empty()
        && !keys
            .bindings
            .iter()
            .any(|key| key.command == Command::SaveReplay)
}

fn bindings_for(settings: &storage::Settings) -> Vec<(String, Command)> {
    let mut bindings = vec![
        (settings.hotkeys.capture_area.clone(), Command::CaptureArea),
        (
            settings.hotkeys.capture_fullscreen.clone(),
            Command::CaptureFullscreen,
        ),
        (settings.hotkeys.open_panel.clone(), Command::TogglePanel),
        (settings.hotkeys.record_area.clone(), Command::RecordArea),
    ];
    let blocked = settings.disable_snipping_tool
        && crate::hotkeys::parse(&settings.hotkeys.save_replay).is_some_and(|(_, key)| key == 0x2C);
    if settings.replay_enabled && !blocked {
        bindings.push((settings.hotkeys.save_replay.clone(), Command::SaveReplay));
    }
    bindings
}

pub(crate) fn trace(msg: &str) {
    crate::diagnostics::log(msg);
}

fn dispatch(command: Command) {
    trace(&format!("command: {command:?}"));
    match command {
        Command::CaptureArea => {
            panel::hide();
            flow::capture_area();
        }
        Command::CaptureFullscreen => {
            panel::hide();
            flow::capture_fullscreen();
        }
        Command::TogglePanel => panel::toggle(),
        Command::OpenSettings => panel::open_settings(),
        Command::OpenWelcome => panel::open_welcome(),
        Command::RecordArea => {
            panel::hide();
            crate::record::toggle();
        }
        Command::SaveReplay => replay::save(),
        Command::ReplayChanged => replay::poll(false),
        Command::UpdateChanged => {
            if let Some(notice) = crate::update::take_notice() {
                match notice {
                    crate::update::Notice::UpToDate => {
                        let title = i18n::t("toast.update_uptodate")
                            .replace("{v}", env!("CARGO_PKG_VERSION"));
                        crate::toast::show(crate::toast::Kind::Success, &title, None);
                    }
                    crate::update::Notice::Failed => {
                        crate::toast::show(
                            crate::toast::Kind::Error,
                            &i18n::t("toast.update_failed"),
                            None,
                        );
                    }
                }
            }
            panel::refresh();
        }
        Command::ReloadHotkeys => {}
        Command::ShowTrayMenu => {}
        Command::DisableHotkeys => {}
        Command::EnableHotkeys => {}
        Command::Quit => {
            crate::record::shutdown();
            let hwnd = state::with(|s| s.controller);
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
        }
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_DESTROY => {
                PostQuitMessage(0);
                LRESULT(0)
            }
            crate::tray::WM_TRAY => {
                // The shell may SendMessage this straight to the window, which
                // never reaches the GetMessage loop, so handle it here.
                let event = (lparam.0 as u32) & 0xFFFF;
                match event {
                    // Version 4 sends NIN_SELECT *and* WM_LBUTTONUP for one
                    // click; acting on both would open and close instantly.
                    crate::tray::NIN_SELECT | crate::tray::NIN_KEYSELECT => {
                        Command::TogglePanel.post(hwnd)
                    }
                    WM_CONTEXTMENU => Command::ShowTrayMenu.post(hwnd),
                    _ => {}
                }
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replay_shortcut_is_opt_in_and_rebindable() {
        let mut settings = storage::Settings::default();
        let key = |settings: &storage::Settings| {
            bindings_for(settings).into_iter().find(|(_, cmd)| *cmd == Command::SaveReplay)
        };
        assert!(key(&settings).is_none());
        settings.replay_enabled = true;
        assert_eq!(key(&settings).unwrap().0, "Alt+F8");
        settings.hotkeys.save_replay = "Ctrl+F7".into();
        assert_eq!(key(&settings).unwrap().0, "Ctrl+F7");
        settings.hotkeys.save_replay = "PrintScreen".into();
        assert!(key(&settings).is_some());
        settings.disable_snipping_tool = true;
        assert!(key(&settings).is_none());
    }

    #[test]
    fn cleared_replay_hotkey_does_not_disable_replay() {
        let mut settings = storage::Settings::default();
        settings.replay_enabled = true;
        let empty = Hotkeys::empty();

        // Configured hotkey that failed to register is treated as a failure.
        assert!(replay_hotkey_failed(&settings, &empty));

        // Clearing the hotkey deliberately must not disable Replay.
        settings.hotkeys.save_replay = String::new();
        assert!(!replay_hotkey_failed(&settings, &empty));
        settings.hotkeys.save_replay = "   ".into();
        assert!(!replay_hotkey_failed(&settings, &empty));

        // A registered SaveReplay binding is never a failure.
        settings.hotkeys.save_replay = "Alt+F8".into();
        let mut registered = Hotkeys::empty();
        registered.bindings.push(crate::hotkeys::Binding {
            command: Command::SaveReplay,
            id: 1,
        });
        assert!(!replay_hotkey_failed(&settings, &registered));

        // Disabled Replay never triggers failure.
        settings.replay_enabled = false;
        assert!(!replay_hotkey_failed(&settings, &empty));
    }
}
