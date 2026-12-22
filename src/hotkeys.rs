//! Global hotkeys: parsing "Ctrl+Shift+S" style strings and registering them.

use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN, RegisterHotKey,
    UnregisterHotKey,
};

use crate::app::Command;

#[derive(Clone, Debug)]
pub struct Binding {
    pub command: Command,
    pub id: i32,
}

pub struct Hotkeys {
    pub bindings: Vec<Binding>,
    next_id: i32,
}

impl Hotkeys {
    pub fn empty() -> Self {
        Self {
            bindings: Vec::new(),
            next_id: 1,
        }
    }

    /// Register every non-empty spec. Failures are logged instead of fatal, so
    /// one conflicting key never stops the app from starting. Duplicate specs
    /// are skipped: the first action keeps the key and later ones are ignored.
    pub fn register(hwnd: HWND, specs: &[(String, Command)]) -> Self {
        let mut hotkeys = Self::empty();
        let mut seen: Vec<(u32, u32)> = Vec::new();
        for (spec, command) in specs {
            if spec.trim().is_empty() {
                continue;
            }
            let Some(key) = parse(spec) else {
                crate::controller::trace(&format!("hotkey not understood: {spec}"));
                continue;
            };
            if seen.contains(&key) {
                crate::controller::trace(&format!("hotkey duplicate ignored: {spec}"));
                continue;
            }
            seen.push(key);
            let id = hotkeys.next_id;
            hotkeys.next_id += 1;
            let result = unsafe {
                RegisterHotKey(
                    Some(hwnd),
                    id,
                    HOT_KEY_MODIFIERS(key.0 | MOD_NOREPEAT.0),
                    key.1,
                )
            };
            if let Err(error) = result {
                crate::controller::trace(&format!("hotkey {spec} failed: {error:?}"));
                continue;
            }
            hotkeys.bindings.push(Binding {
                command: *command,
                id,
            });
        }
        hotkeys
    }

    pub fn resolve(&self, id: i32) -> Option<Command> {
        self.bindings
            .iter()
            .find(|b| b.id == id)
            .map(|b| b.command)
    }

    pub fn unregister_all(&mut self, hwnd: HWND) {
        for binding in &self.bindings {
            unsafe {
                let _ = UnregisterHotKey(Some(hwnd), binding.id);
            }
        }
        self.bindings.clear();
    }
}

/// Parse "Ctrl+Alt+K" into (modifiers, virtual key).
pub fn parse(spec: &str) -> Option<(u32, u32)> {
    let mut mods = 0u32;
    let mut key = None;

    for part in spec.split('+').map(str::trim).filter(|p| !p.is_empty()) {
        match part.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => mods |= MOD_CONTROL.0,
            "shift" => mods |= MOD_SHIFT.0,
            "alt" => mods |= MOD_ALT.0,
            "win" | "super" | "meta" => mods |= MOD_WIN.0,
            other => key = Some(vk_from_name(other)?),
        }
    }

    key.map(|vk| (mods, vk))
}

pub fn vk_from_name(name: &str) -> Option<u32> {
    let upper = name.to_ascii_uppercase();

    if let Some(hex) = upper.strip_prefix("0X") {
        if let Ok(vk) = u32::from_str_radix(hex, 16) {
            if vk > 0 && vk <= 0xFF {
                return Some(vk);
            }
        }
        return None;
    }

    if let Some(rest) = upper.strip_prefix("NUMPAD") {
        if let Ok(n) = rest.parse::<u32>() {
            if n <= 9 {
                return Some(0x60 + n);
            }
        }
    }
    if let Some(rest) = upper.strip_prefix("NUM") {
        if let Ok(n) = rest.parse::<u32>() {
            if n <= 9 {
                return Some(0x60 + n);
            }
        }
    }

    if let Some(rest) = upper.strip_prefix('F') {
        if let Ok(n) = rest.parse::<u32>() {
            if (1..=24).contains(&n) {
                return Some(0x70 + n - 1);
            }
        }
    }

    let single = match upper.as_str() {
        "CLEAR" => return Some(0x0C),
        "SHIFT" => return Some(0x10),
        "CTRL" | "CONTROL" => return Some(0x11),
        "ALT" => return Some(0x12),
        "PAUSE" => return Some(0x13),
        "CAPSLOCK" => return Some(0x14),
        "KANAMODE" | "KANA" => return Some(0x15),
        "IMEON" => return Some(0x16),
        "JUNJA" => return Some(0x17),
        "FINAL" => return Some(0x18),
        "HANJA" | "KANJI" => return Some(0x19),
        "IMEOFF" => return Some(0x1A),
        "ESC" | "ESCAPE" => return Some(0x1B),
        "CONVERT" => return Some(0x1C),
        "NONCONVERT" => return Some(0x1D),
        "ACCEPT" => return Some(0x1E),
        "MODECHANGE" => return Some(0x1F),
        "SELECT" => return Some(0x29),
        "PRINT" => return Some(0x2A),
        "EXECUTE" => return Some(0x2B),
        "PRINTSCREEN" | "PRTSC" | "PRTSCN" => return Some(0x2C),
        "INSERT" | "INS" => return Some(0x2D),
        "DELETE" | "DEL" => return Some(0x2E),
        "HELP" => return Some(0x2F),
        "LWIN" | "WIN" | "SUPER" | "META" => return Some(0x5B),
        "RWIN" => return Some(0x5C),
        "APPS" => return Some(0x5D),
        "SLEEP" => return Some(0x5F),
        "MULTIPLY" | "NUM_MULTIPLY" | "NUMPAD_MULTIPLY" => return Some(0x6A),
        "ADD" | "NUM_ADD" | "NUMPAD_ADD" => return Some(0x6B),
        "SEPARATOR" => return Some(0x6C),
        "SUBTRACT" | "NUM_SUBTRACT" | "NUMPAD_SUBTRACT" => return Some(0x6D),
        "DECIMAL" | "NUM_DECIMAL" | "NUMPAD_DECIMAL" => return Some(0x6E),
        "DIVIDE" | "NUM_DIVIDE" | "NUMPAD_DIVIDE" => return Some(0x6F),
        "NUMLOCK" => return Some(0x90),
        "SCROLLLOCK" => return Some(0x91),
        "LSHIFT" => return Some(0xA0),
        "RSHIFT" => return Some(0xA1),
        "LCTRL" => return Some(0xA2),
        "RCTRL" => return Some(0xA3),
        "LALT" => return Some(0xA4),
        "RALT" => return Some(0xA5),
        "BROWSERBACK" => return Some(0xA6),
        "BROWSERFORWARD" => return Some(0xA7),
        "BROWSERREFRESH" => return Some(0xA8),
        "BROWSERSTOP" => return Some(0xA9),
        "BROWSERSEARCH" => return Some(0xAA),
        "BROWSERFAVORITES" => return Some(0xAB),
        "BROWSERHOME" => return Some(0xAC),
        "VOLUMEMUTE" => return Some(0xAD),
        "VOLUMEDOWN" => return Some(0xAE),
        "VOLUMEUP" => return Some(0xAF),
        "MEDIANEXTTRACK" => return Some(0xB0),
        "MEDIAPREVTRACK" => return Some(0xB1),
        "MEDIASTOP" => return Some(0xB2),
        "MEDIAPLAYPAUSE" => return Some(0xB3),
        "LAUNCHMAIL" => return Some(0xB4),
        "LAUNCHMEDIASELECT" => return Some(0xB5),
        "LAUNCHAPP1" => return Some(0xB6),
        "LAUNCHAPP2" => return Some(0xB7),
        "OEM8" => return Some(0xDF),
        "OEMAX" => return Some(0xE1),
        "OEM102" => return Some(0xE2),
        "HOME" => return Some(0x24),
        "END" => return Some(0x23),
        "PAGEUP" | "PGUP" => return Some(0x21),
        "PAGEDOWN" | "PGDN" => return Some(0x22),
        "UP" => return Some(0x26),
        "DOWN" => return Some(0x28),
        "LEFT" => return Some(0x25),
        "RIGHT" => return Some(0x27),
        "SPACE" => return Some(0x20),
        "ENTER" | "RETURN" => return Some(0x0D),
        "TAB" => return Some(0x09),
        "BACKSPACE" => return Some(0x08),
        "," | "COMMA" => return Some(0xBC),
        "." | "PERIOD" => return Some(0xBE),
        "/" | "SLASH" => return Some(0xBF),
        ";" | "SEMICOLON" => return Some(0xBA),
        "'" | "QUOTE" => return Some(0xDE),
        "[" | "LBRACKET" => return Some(0xDB),
        "]" | "RBRACKET" => return Some(0xDD),
        "-" | "MINUS" => return Some(0xBD),
        "=" | "EQUALS" => return Some(0xBB),
        "`" | "BACKTICK" => return Some(0xC0),
        "\\" | "BACKSLASH" => return Some(0xDC),
        other if other.chars().count() == 1 => other.chars().next()?,
        _ => return None,
    };

    let code = single as u32;
    if (0x30..=0x39).contains(&code) || (0x41..=0x5A).contains(&code) {
        Some(code)
    } else {
        None
    }
}

/// Display name for a virtual key. Recognized keys get their normal name;
/// anything else stays as raw hex (`0xE8`) so it can still be shown and
/// parsed back.
pub fn name_from_vk(vk: u32) -> String {
    if (0x70..=0x87).contains(&vk) {
        return format!("F{}", vk - 0x70 + 1);
    }
    if (0x41..=0x5A).contains(&vk) {
        return ((vk as u8) as char).to_string();
    }
    if (0x30..=0x39).contains(&vk) {
        return ((vk as u8) as char).to_string();
    }
    if (0x60..=0x69).contains(&vk) {
        return format!("Num{}", vk - 0x60);
    }
    let name = match vk {
        0x08 => "Backspace",
        0x09 => "Tab",
        0x0C => "Clear",
        0x0D => "Enter",
        0x10 => "Shift",
        0x11 => "Ctrl",
        0x12 => "Alt",
        0x13 => "Pause",
        0x14 => "CapsLock",
        0x15 => "KanaMode",
        0x16 => "ImeOn",
        0x17 => "Junja",
        0x18 => "Final",
        0x19 => "Hanja",
        0x1A => "ImeOff",
        0x1B => "Esc",
        0x1C => "Convert",
        0x1D => "NonConvert",
        0x1E => "Accept",
        0x1F => "ModeChange",
        0x20 => "Space",
        0x21 => "PageUp",
        0x22 => "PageDown",
        0x23 => "End",
        0x24 => "Home",
        0x25 => "Left",
        0x26 => "Up",
        0x27 => "Right",
        0x28 => "Down",
        0x29 => "Select",
        0x2A => "Print",
        0x2B => "Execute",
        0x2C => "PrintScreen",
        0x2D => "Insert",
        0x2E => "Delete",
        0x2F => "Help",
        0x5B => "LWin",
        0x5C => "RWin",
        0x5D => "Apps",
        0x5F => "Sleep",
        0x6A => "Multiply",
        0x6B => "Add",
        0x6C => "Separator",
        0x6D => "Subtract",
        0x6E => "Decimal",
        0x6F => "Divide",
        0x90 => "NumLock",
        0x91 => "ScrollLock",
        0xA0 => "LShift",
        0xA1 => "RShift",
        0xA2 => "LCtrl",
        0xA3 => "RCtrl",
        0xA4 => "LAlt",
        0xA5 => "RAlt",
        0xA6 => "BrowserBack",
        0xA7 => "BrowserForward",
        0xA8 => "BrowserRefresh",
        0xA9 => "BrowserStop",
        0xAA => "BrowserSearch",
        0xAB => "BrowserFavorites",
        0xAC => "BrowserHome",
        0xAD => "VolumeMute",
        0xAE => "VolumeDown",
        0xAF => "VolumeUp",
        0xB0 => "MediaNextTrack",
        0xB1 => "MediaPrevTrack",
        0xB2 => "MediaStop",
        0xB3 => "MediaPlayPause",
        0xB4 => "LaunchMail",
        0xB5 => "LaunchMediaSelect",
        0xB6 => "LaunchApp1",
        0xB7 => "LaunchApp2",
        0xBA => ";",
        0xBB => "=",
        0xBC => ",",
        0xBD => "-",
        0xBE => ".",
        0xBF => "/",
        0xC0 => "`",
        0xDB => "[",
        0xDC => "\\",
        0xDD => "]",
        0xDE => "'",
        0xDF => "Oem8",
        0xE1 => "OemAx",
        0xE2 => "Oem102",
        _ => return format!("0x{vk:02X}"),
    };
    name.into()
}

/// Human-readable form of a modifiers + key pair. Unknown keys stay hex.
pub fn format(mods: u32, vk: u32) -> String {
    let mut parts = Vec::new();
    if mods & MOD_CONTROL.0 != 0 {
        parts.push("Ctrl".to_string());
    }
    if mods & MOD_SHIFT.0 != 0 {
        parts.push("Shift".to_string());
    }
    if mods & MOD_ALT.0 != 0 {
        parts.push("Alt".to_string());
    }
    if mods & MOD_WIN.0 != 0 {
        parts.push("Win".to_string());
    }
    parts.push(name_from_vk(vk));
    parts.join("+")
}

/// True when both specs parse to the same modifiers and virtual key. Empty
/// specs never match: an unset binding is not a collision.
pub fn same_binding(a: &str, b: &str) -> bool {
    let (Some(key_a), Some(key_b)) = (parse(a), parse(b)) else {
        return false;
    };
    key_a == key_b
}

/// Canonical display for a stored spec. Older builds saved unmapped keys as
/// hex (for example `Ctrl+0xC0`); show them as their key name when known.
pub fn display(spec: &str) -> String {
    if spec.trim().is_empty() {
        return String::new();
    }
    match parse(spec) {
        Some((mods, vk)) => format(mods, vk),
        None => spec.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backtick_formats_as_its_key_name() {
        assert_eq!(format(MOD_CONTROL.0, 0xC0), "Ctrl+`");
        assert_eq!(parse("Ctrl+`"), Some((MOD_CONTROL.0, 0xC0)));
        assert_eq!(display("Ctrl+0xC0"), "Ctrl+`");
    }

    #[test]
    fn enumerated_keys_round_trip() {
        for (vk, name) in [
            (0x60, "Num0"),
            (0x69, "Num9"),
            (0x6A, "Multiply"),
            (0x0C, "Clear"),
            (0xB3, "MediaPlayPause"),
            (0xDC, "\\"),
        ] {
            assert_eq!(name_from_vk(vk), name);
            assert_eq!(parse(name), Some((0, vk)));
        }
    }

    #[test]
    fn unrecognized_keys_stay_as_hex() {
        assert_eq!(format(MOD_CONTROL.0, 0xE8), "Ctrl+0xE8");
        assert_eq!(parse("Ctrl+0xE8"), Some((MOD_CONTROL.0, 0xE8)));
    }

    #[test]
    fn same_binding_compares_parsed_keys() {
        assert!(same_binding("F10", "f10"));
        assert!(same_binding("Ctrl+F10", "Ctrl+0x79"));
        assert!(!same_binding("Ctrl+F10", "F10"));
        assert!(!same_binding("", ""));
        assert!(!same_binding("F10", ""));
    }
}
