//! Settings and capture history on disk.
//!
//! Everything lives under `%APPDATA%\clipo\`. Files are written atomically
//! (temp file + rename) so a crash never leaves a half-written config.

use std::collections::VecDeque;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub const CONFIG_VERSION: u32 = 1;

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ImageFormat {
    Png,
    Jpeg,
}

impl ImageFormat {
    pub fn extension(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpg",
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum BlurStyle {
    /// Blocks of averaged colour.
    #[default]
    Pixelate,
    /// Smooth blur that smears the content.
    #[serde(alias = "frosted")]
    Gaussian,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum VideoQuality {
    Low,
    #[default]
    Medium,
    High,
}

/// Where manual and automatic screenshot uploads go.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum UploadSite {
    #[default]
    #[serde(rename = "catbox")]
    Catbox,
    #[serde(rename = "0x0")]
    ZeroXZero,
    #[serde(rename = "imgbb")]
    ImgBB,
    #[serde(rename = "imgur")]
    Imgur,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct HotkeyConfig {
    pub capture_area: String,
    pub capture_fullscreen: String,
    pub open_panel: String,
    pub record_area: String,
}

impl HotkeyConfig {
    /// Drop repeated combinations, keeping the first action that has them.
    /// Older builds allowed duplicates, but Windows only registers the first
    /// hotkey for a combination, so later duplicates never worked anyway.
    pub fn drop_duplicate_bindings(&mut self) {
        let mut seen: Vec<(u32, u32)> = Vec::new();
        for slot in [
            &mut self.capture_area,
            &mut self.capture_fullscreen,
            &mut self.open_panel,
            &mut self.record_area,
        ] {
            let Some(key) = crate::hotkeys::parse(slot) else {
                continue;
            };
            if seen.contains(&key) {
                slot.clear();
            } else {
                seen.push(key);
            }
        }
    }
}

impl Default for HotkeyConfig {
    fn default() -> Self {
        Self {
            capture_area: "F10".into(),
            capture_fullscreen: "Ctrl+F10".into(),
            open_panel: "".into(),
            record_area: "F9".into(),
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct Settings {
    pub version: u32,
    pub language: String,
    /// Custom accent color as `#RRGGBB`; empty keeps the default accent.
    pub accent: String,
    /// Custom background top color as `#RRGGBB`; empty keeps the default top.
    pub background: String,
    /// The welcome guide was seen once; only shown automatically on first run.
    pub welcome_seen: bool,
    /// The quick editor controls hint was shown until the first shape.
    pub editor_hint_seen: bool,

    pub copy_to_clipboard: bool,
    pub save_to_file: bool,
    pub save_dir: String,
    pub filename_pattern: String,
    pub image_format: ImageFormat,
    pub jpeg_quality: u8,
    pub include_cursor: bool,
    /// How the Blur tool hides an area: mosaic or smooth Gaussian blur.
    pub blur_style: BlurStyle,
    /// Strength of the Gaussian blur, 1..=100 (50 keeps the original look).
    pub gaussian_density: u8,
    /// Delete screenshots and recordings clipo saved itself once they are
    /// older than `retention_days`.
    pub auto_delete: bool,
    pub retention_days: u32,

    /// Upload every screenshot after capture and copy its link.
    pub auto_upload: bool,
    /// Site used for manual and automatic screenshot uploads.
    pub upload_site: UploadSite,
    /// Optional Imgur application id for anonymous uploads.
    pub imgur_client_id: String,

    /// Turn off the Print Screen key launching Windows Snipping Tool.
    pub disable_snipping_tool: bool,
    pub play_sound: bool,
    /// Shutter click loudness, 0..=100.
    pub sound_volume: u8,
    pub show_toast: bool,
    pub start_with_windows: bool,
    pub close_panel_on_focus_loss: bool,
    pub history_limit: u32,

    /// Record the microphone into the MP4. Off by default; opt in from the
    /// recording bar.
    pub record_mic: bool,
    /// Record the selected output device's sound (WASAPI loopback).
    pub record_system_audio: bool,
    /// WASAPI endpoint ids chosen in the recording bar; empty = system default.
    pub record_mic_device: String,
    pub record_output_device: String,
    /// Recording output height; 0 keeps the monitor's native resolution.
    pub record_height: u32,
    /// Recording frame rate: 30 or 60.
    pub record_fps: u32,
    /// H.264 bitrate target: Low, Medium (default) or High.
    pub record_quality: VideoQuality,

    pub hotkeys: HotkeyConfig,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            version: CONFIG_VERSION,
            language: "system".into(),
            accent: String::new(),
            background: String::new(),
            welcome_seen: false,
            editor_hint_seen: false,

            copy_to_clipboard: true,
            save_to_file: true,
            save_dir: String::new(),
            filename_pattern: "clipo_{date}_{time}".into(),
            image_format: ImageFormat::Png,
            jpeg_quality: 92,
            include_cursor: false,
            blur_style: BlurStyle::Gaussian,
            gaussian_density: 50,
            auto_delete: true,
            retention_days: 7,

            auto_upload: false,
            upload_site: UploadSite::Catbox,
            imgur_client_id: String::new(),

            disable_snipping_tool: false,
            play_sound: true,
            sound_volume: 25,
            show_toast: true,
            start_with_windows: true,
            close_panel_on_focus_loss: true,
            history_limit: 100,

            record_mic: false,
            record_system_audio: true,
            record_mic_device: String::new(),
            record_output_device: String::new(),
            record_height: 0,
            record_fps: 30,
            record_quality: VideoQuality::Medium,

            hotkeys: HotkeyConfig::default(),
        }
    }
}

impl Settings {
    /// Folder where screenshots are written.
    pub fn output_dir(&self) -> PathBuf {
        if self.save_dir.trim().is_empty() {
            default_output_dir()
        } else {
            PathBuf::from(self.save_dir.trim())
        }
    }

    /// Folder where recordings are written. Recordings always live in
    /// `Videos\clipo`, separate from the configurable screenshot folder.
    pub fn recordings_dir(&self) -> PathBuf {
        default_recordings_dir()
    }

    /// Build a file name from the pattern, e.g. `clipo_2026-12-13_14-05-33.png`.
    fn file_stem(&self, when: chrono_like::Stamp) -> String {
        let mut name = self.filename_pattern.clone();
        name = name.replace("{date}", &when.date);
        name = name.replace("{time}", &when.time);
        name = name.replace("{datetime}", &when.datetime());
        if name.trim().is_empty() {
            name = "clipo".into();
        }
        name
    }

    pub fn file_name(&self, when: chrono_like::Stamp) -> String {
        format!("{}.{}", self.file_stem(when), self.image_format.extension())
    }

    /// Screen recording file name: same pattern, `.mp4` extension.
    pub fn recording_name(&self, when: chrono_like::Stamp) -> String {
        format!("{}.mp4", self.file_stem(when))
    }
}

/// The tiny bit of date formatting we need, without pulling a date crate in.
pub mod chrono_like {
    use std::time::{SystemTime, UNIX_EPOCH};

    #[derive(Clone, Debug)]
    pub struct Stamp {
        pub date: String,
        pub time: String,
        pub unix: i64,
    }

    impl Stamp {
        pub fn now() -> Self {
            let unix = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0);
            Self::local(unix).unwrap_or_else(|| Self::from_unix(unix))
        }

        /// Local wall clock, which is what file names should show.
        fn local(unix: i64) -> Option<Self> {
            use windows::Win32::System::SystemInformation::GetLocalTime;
            let st = unsafe { GetLocalTime() };
            if st.wYear == 0 {
                return None;
            }
            let (month, day) = (st.wMonth as u32, st.wDay as u32);
            let (hour, minute, second) = (st.wHour as u32, st.wMinute as u32, st.wSecond as u32);
            Some(Self {
                date: format!("{:04}-{month:02}-{day:02}", st.wYear),
                time: format!("{hour:02}-{minute:02}-{second:02}"),
                unix,
            })
        }

        pub fn from_unix(secs: i64) -> Self {
            // Civil-from-days, no leap-second handling needed at this precision.
            let days = secs.div_euclid(86_400);
            let rem = secs.rem_euclid(86_400);
            let z = days + 719_468;
            let era = z.div_euclid(146_097);
            let doe = z.rem_euclid(146_097);
            let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
            let y = yoe + era * 400;
            let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
            let mp = (5 * doy + 2) / 153;
            let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
            let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
            let year = if m <= 2 { y + 1 } else { y };
            let hour = (rem / 3600) as u32;
            let minute = ((rem % 3600) / 60) as u32;
            let second = (rem % 60) as u32;
            Self {
                date: format!("{year:04}-{m:02}-{d:02}"),
                time: format!("{hour:02}-{minute:02}-{second:02}"),
                unix: secs,
            }
        }

        pub fn datetime(&self) -> String {
            format!("{}_{}", self.date, self.time)
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct HistoryEntry {
    /// Unix seconds, also the identity of the entry.
    pub created: i64,
    pub path: String,
    pub width: u32,
    pub height: u32,
    pub size_bytes: u64,
    pub kind: HistoryKind,
    /// Length of a screen recording, missing for screenshots and old entries.
    #[serde(default)]
    pub duration_secs: Option<u32>,
    /// Public upload URL when this screenshot was uploaded.
    #[serde(default)]
    pub uploaded_url: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum HistoryKind {
    Screenshot,
    Recording,
}

pub fn config_dir() -> PathBuf {
    dirs::config_dir()
        .map(|p| p.join("clipo"))
        .unwrap_or_else(|| PathBuf::from("."))
}

pub fn default_output_dir() -> PathBuf {
    dirs::picture_dir()
        .map(|p| p.join("clipo"))
        .unwrap_or_else(|| config_dir().join("screenshots"))
}

pub fn default_recordings_dir() -> PathBuf {
    dirs::video_dir()
        .map(|p| p.join("clipo"))
        .unwrap_or_else(|| config_dir().join("recordings"))
}

fn settings_file() -> PathBuf {
    config_dir().join("settings.json")
}

fn history_file() -> PathBuf {
    config_dir().join("history.json")
}

fn write_atomic(path: &Path, data: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, data)?;
    if path.exists() {
        let _ = fs::remove_file(path);
    }
    fs::rename(&tmp, path)
}

pub fn load_settings() -> Settings {
    let Ok(text) = fs::read_to_string(settings_file()) else {
        return Settings::default();
    };
    let mut settings: Settings = serde_json::from_str(&text).unwrap_or_default();
    settings.hotkeys.drop_duplicate_bindings();
    settings
}

pub fn save_settings(settings: &Settings) {
    if let Ok(text) = serde_json::to_vec_pretty(settings) {
        let _ = write_atomic(&settings_file(), &text);
    }
}

pub fn load_history(limit: usize) -> VecDeque<HistoryEntry> {
    let Ok(text) = fs::read_to_string(history_file()) else {
        return VecDeque::new();
    };
    let mut items: VecDeque<HistoryEntry> = serde_json::from_str(&text).unwrap_or_default();
    items.retain(|e| Path::new(&e.path).exists());
    while items.len() > limit {
        items.pop_back();
    }
    items
}

pub fn save_history(history: &VecDeque<HistoryEntry>) {
    if let Ok(text) = serde_json::to_vec(history) {
        let _ = write_atomic(&history_file(), &text);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fresh_defaults_match_the_requested_setup() {
        let s = Settings::default();
        assert!(s.start_with_windows);
        assert_eq!(s.history_limit, 100);
        assert!(!s.include_cursor);
        assert_eq!(s.blur_style, BlurStyle::Gaussian);
        assert!(s.auto_delete);
        assert_eq!(s.retention_days, 7);
        assert!(s.accent.is_empty());
        assert!(s.background.is_empty());
        assert!(!s.disable_snipping_tool);
        assert_eq!(s.record_quality, VideoQuality::Medium);
    }

    #[test]
    fn upload_settings_default_to_off_and_catbox() {
        let s = Settings::default();
        assert!(!s.auto_upload);
        assert_eq!(s.upload_site, UploadSite::Catbox);
        assert!(s.imgur_client_id.is_empty());

        let old: Settings = serde_json::from_str(r#"{"language":"en"}"#).unwrap();
        assert!(!old.auto_upload);
        assert_eq!(old.upload_site, UploadSite::Catbox);
        let saved: Settings =
            serde_json::from_str(r#"{"upload_site":"0x0"}"#).unwrap();
        assert_eq!(saved.upload_site, UploadSite::ZeroXZero);
    }

    #[test]
    fn old_settings_default_to_medium_video_quality() {
        let s: Settings = serde_json::from_str(r#"{"record_fps":60}"#).unwrap();
        assert_eq!(s.record_fps, 60);
        assert_eq!(s.record_quality, VideoQuality::Medium);
    }

    #[test]
    fn old_theme_setting_is_ignored() {
        let s: Settings = serde_json::from_str(r#"{"theme":"light","language":"en"}"#).unwrap();
        assert_eq!(s.language, "en");
        assert!(s.accent.is_empty());
    }

    #[test]
    fn legacy_frosted_blur_loads_as_gaussian() {
        let s: Settings =
            serde_json::from_str(r#"{"blur_style":"frosted"}"#).unwrap();
        assert_eq!(s.blur_style, BlurStyle::Gaussian);
    }

    #[test]
    fn accent_hex_parses_and_formats() {
        assert_eq!(crate::theme::parse_hex("#12AB34"), Some(0x12AB34));
        assert_eq!(crate::theme::parse_hex("5b8def"), Some(0x5B8DEF));
        assert_eq!(crate::theme::parse_hex("#12AB3"), None);
        assert_eq!(crate::theme::hex_string(0x12AB34), "#12AB34");
    }

    #[test]
    fn duplicate_hotkeys_keep_only_the_first_action() {
        let mut keys = HotkeyConfig {
            capture_area: "F10".into(),
            capture_fullscreen: "Ctrl+F10".into(),
            open_panel: "F10".into(),
            record_area: "Ctrl+0x79".into(),
        };
        keys.drop_duplicate_bindings();
        assert_eq!(keys.capture_area, "F10");
        assert_eq!(keys.capture_fullscreen, "Ctrl+F10");
        assert_eq!(keys.open_panel, "");
        assert_eq!(keys.record_area, "");
    }
}
