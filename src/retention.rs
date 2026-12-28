//! Auto retention: removes screenshots clipo itself saved once they are older
//! than the configured number of days.
//!
//! Only files that follow the current file name pattern with one of the image
//! extensions clipo writes are considered, so unrelated files in the folder
//! are never touched.

use std::collections::VecDeque;
use std::path::Path;
use std::time::{Duration, SystemTime};

use crate::{state, storage};

/// Run one cleanup pass. Cheap enough to call at startup and after a capture.
#[derive(Clone, Copy, PartialEq, Eq)]
enum MediaKind {
    Image,
    Recording,
}

pub fn sweep() {
    let (enabled, days, shots_dir, recordings_dir, pattern) = state::with(|s| {
        (
            s.settings.auto_delete,
            s.settings.retention_days.max(1),
            s.settings.output_dir(),
            s.settings.recordings_dir(),
            s.settings.filename_pattern.clone(),
        )
    });
    if enabled
        && let Some(cutoff) =
            SystemTime::now().checked_sub(Duration::from_secs(days as u64 * 86_400))
    {
        let _ = sweep_dir(&shots_dir, &pattern, MediaKind::Image, cutoff);
        let _ = sweep_dir(&recordings_dir, &pattern, MediaKind::Recording, cutoff);
    }
    // History should not point at files that are gone (deleted here or by
    // hand), so keep the list honest even when auto retention is off.
    prune_missing_history();
}

/// Drop history entries whose files were removed outside clipo.
/// Returns true when the history changed.
pub fn prune_missing_history() -> bool {
    state::with(|s| {
        let changed = retain_existing(&mut s.history);
        if changed {
            storage::save_history(&s.history);
        }
        changed
    })
}

fn retain_existing(history: &mut VecDeque<storage::HistoryEntry>) -> bool {
    let before = history.len();
    history.retain(|e| Path::new(&e.path).exists());
    history.len() != before
}

/// Total bytes of saved screenshots and recordings clipo itself wrote, using
/// the same matching rule as auto retention. Returns `(images, videos)`.
pub fn saved_sizes() -> (u64, u64) {
    let (shots_dir, recordings_dir, pattern) = state::with(|s| {
        (
            s.settings.output_dir(),
            s.settings.recordings_dir(),
            s.settings.filename_pattern.clone(),
        )
    });
    (
        dir_bytes(&shots_dir, &pattern, MediaKind::Image),
        dir_bytes(&recordings_dir, &pattern, MediaKind::Recording),
    )
}

fn dir_bytes(dir: &Path, pattern: &str, kind: MediaKind) -> u64 {
    let mut total = 0u64;
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_file() || !is_clipo_file(&path, pattern, kind) {
                continue;
            }
            if let Ok(meta) = entry.metadata() {
                total = total.saturating_add(meta.len());
            }
        }
    }
    total
}

fn sweep_dir(dir: &Path, pattern: &str, kind: MediaKind, cutoff: SystemTime) -> bool {
    let mut removed = false;
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            if !is_clipo_file(&path, pattern, kind) {
                continue;
            }
            let Ok(modified) = entry.metadata().and_then(|m| m.modified()) else {
                continue;
            };
            if modified < cutoff && std::fs::remove_file(&path).is_ok() {
                removed = true;
            }
        }
    }
    removed
}

/// True when `path` looks like a file clipo wrote with `pattern`: the current
/// name pattern for the stem and an extension for the expected media kind.
fn is_clipo_file(path: &Path, pattern: &str, kind: MediaKind) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    let ext = ext.to_ascii_lowercase();
    let allowed = match kind {
        MediaKind::Image => matches!(ext.as_str(), "png" | "jpg" | "jpeg"),
        MediaKind::Recording => ext == "mp4",
    };
    if !allowed {
        return false;
    }
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
    let p: Vec<char> = pattern.chars().collect();
    let s: Vec<char> = stem.chars().collect();
    if matches_at(&p, &s) {
        return true;
    }
    if kind != MediaKind::Recording {
        return false;
    }
    let Some((base, number)) = stem.strip_suffix(')').and_then(|s| s.rsplit_once(" (")) else {
        return false;
    };
    number.parse::<u32>().is_ok_and(|n| n >= 2 && n.to_string() == number)
        && matches_at(&p, &base.chars().collect::<Vec<_>>())
}

/// Match a file stem against the name pattern. `{date}` is `YYYY-MM-DD`,
/// `{time}` is `HH-MM-SS`, `{datetime}` is both joined by `_`.
fn matches_at(pattern: &[char], stem: &[char]) -> bool {
    if pattern.is_empty() {
        return stem.is_empty();
    }
    let head: String = pattern.iter().take(10).collect();
    for (token, shape) in [
        ("{datetime}", "dddd-dd-dd_dd-dd-dd"),
        ("{date}", "dddd-dd-dd"),
        ("{time}", "dd-dd-dd"),
    ] {
        if head.starts_with(token) {
            let need = shape.chars().count();
            if stem.len() < need {
                return false;
            }
            for (want, got) in shape.chars().zip(stem.iter().take(need)) {
                let ok = if want == 'd' {
                    got.is_ascii_digit()
                } else {
                    *got == want
                };
                if !ok {
                    return false;
                }
            }
            return matches_at(&pattern[token.chars().count()..], &stem[need..]);
        }
    }
    if stem.first() == pattern.first() {
        matches_at(&pattern[1..], &stem[1..])
    } else {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(pattern: &str, stem: &str) -> bool {
        matches_at(
            &pattern.chars().collect::<Vec<_>>(),
            &stem.chars().collect::<Vec<_>>(),
        )
    }

    #[test]
    fn matches_the_three_built_in_patterns() {
        assert!(m("clipo_{date}_{time}", "clipo_2026-12-15_18-06-42"));
        assert!(m("Screenshot {date} {time}", "Screenshot 2026-12-15 18-06-42"));
        assert!(m("{date}_{time}", "2026-12-15_18-06-42"));
        assert!(m("clipo_{date}", "clipo_2026-12-15"));
    }

    #[test]
    fn rejects_other_names() {
        assert!(!m("clipo_{date}_{time}", "clipo_holiday.png"));
        assert!(!m("clipo_{date}_{time}", "notes_2026-12-15_18-06-42"));
        assert!(!m("{date}_{time}", "26-12-15_18-06-42"));
        assert!(!m("clipo_{date}_{time}", "clipo_2026-12-15_18-06-42_extra"));
    }

    #[test]
    fn separates_image_and_recording_files() {
        let pattern = "clipo_{date}_{time}";
        let img = Path::new("clipo_2026-12-15_18-06-42.png");
        let vid = Path::new("clipo_2026-12-15_18-06-42.mp4");
        let other = Path::new("clipo_2026-12-15_18-06-42.mkv");
        assert!(is_clipo_file(img, pattern, MediaKind::Image));
        assert!(!is_clipo_file(img, pattern, MediaKind::Recording));
        assert!(is_clipo_file(vid, pattern, MediaKind::Recording));
        assert!(!is_clipo_file(vid, pattern, MediaKind::Image));
        assert!(!is_clipo_file(other, pattern, MediaKind::Recording));
    }

    #[test]
    fn drops_history_entries_for_missing_files() {
        let dir = std::env::temp_dir().join(format!("clipo-history-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let present = dir.join("clipo_2026-12-20_13-00-00.png");
        std::fs::write(&present, b"x").unwrap();
        let make = |path: &Path| storage::HistoryEntry {
            created: 1,
            path: path.to_string_lossy().to_string(),
            width: 1,
            height: 1,
            size_bytes: 1,
            kind: storage::HistoryKind::Screenshot,
            duration_secs: None,
        };
        let mut history = VecDeque::from([
            make(&present),
            make(&dir.join("missing.png")),
        ]);
        assert!(retain_existing(&mut history));
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].path, present.to_string_lossy());
        assert!(!retain_existing(&mut history));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn recognizes_only_numbered_recording_collisions() {
        let pattern = "clipo_{date}_{time}";
        let recording = |name: &str| is_clipo_file(Path::new(name), pattern, MediaKind::Recording);
        assert!(recording("clipo_2026-12-15_18-06-42 (2).mp4"));
        assert!(recording("clipo_2026-12-15_18-06-42 (10).mp4"));
        assert!(!recording("holiday (2).mp4"));
        assert!(!recording("clipo_2026-12-15_18-06-42 (1).mp4"));
        assert!(!recording("clipo_2026-12-15_18-06-42 (02).mp4"));
        assert!(!recording("clipo_2026-12-15_18-06-42 (copy).mp4"));
        assert!(!is_clipo_file(Path::new("clipo_2026-12-15_18-06-42 (2).png"), pattern, MediaKind::Image));
    }

    #[test]
    fn sums_matching_images_and_recordings_separately() {
        let dir = std::env::temp_dir().join(format!("clipo-size-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let pattern = "clipo_{date}_{time}";
        std::fs::write(dir.join("clipo_2026-12-20_13-00-00.png"), vec![1u8; 100]).unwrap();
        std::fs::write(dir.join("clipo_2026-12-20_13-00-01.jpg"), vec![2u8; 50]).unwrap();
        std::fs::write(dir.join("clipo_2026-12-20_13-00-02.mp4"), vec![3u8; 300]).unwrap();
        std::fs::write(dir.join("other_2026-12-20_13-00-03.png"), vec![4u8; 999]).unwrap();
        assert_eq!(dir_bytes(&dir, pattern, MediaKind::Image), 150);
        assert_eq!(dir_bytes(&dir, pattern, MediaKind::Recording), 300);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
