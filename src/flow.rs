//! The user-visible actions: capture, then copy and/or save.

use std::path::PathBuf;

use crate::capture::{self, Frame};
use crate::{clipboard, encode, i18n, monitor, state, storage};

/// Capture the monitor under the cursor and deliver it.
pub fn capture_fullscreen() {
    let Ok(cursor) = cursor_pos() else { return };
    let Some(mon) = monitor::at_point(cursor.0, cursor.1) else {
        return;
    };
    let include_cursor = state::with(|s| s.settings.include_cursor);
    let frame = match capture::capture_monitor(&mon, include_cursor) {
        Ok(f) => f,
        Err(e) => {
            crate::controller::trace(&format!("flow: capture failed: {e:?}"));
            crate::toast::show(
                crate::toast::Kind::Error,
                &i18n::t("toast.capture_failed"),
                None,
            );
            return;
        }
    };
    deliver(&frame, "full");
}

/// Area capture through the frozen-screen selector.
pub fn capture_area() {
    if let Some(output) = crate::overlay::select_area() {
        match output {
            crate::overlay::AreaOutput::Deliver(frame) => deliver(&frame, "area"),
            crate::overlay::AreaOutput::Upload(frame) => upload_manual(frame),
        }
    }
}

fn upload_manual(frame: Frame) {
    let (save, site, client_id, format, quality, controller) = state::with(|s| {
        (
            s.settings.save_to_file,
            s.settings.upload_site,
            s.settings.imgur_client_id.clone(),
            s.settings.image_format,
            s.settings.jpeg_quality,
            s.controller,
        )
    });
    // Uploading copies the public link to the clipboard later, so never copy
    // the image here even when Copy to clipboard is on.
    let saved_path = if save { save_frame(&frame) } else { None };
    let filename = saved_path
        .as_ref()
        .and_then(|path| path.file_name().map(|n| n.to_string_lossy().to_string()))
        .unwrap_or_else(|| {
            state::with(|s| s.settings.file_name(storage::chrono_like::Stamp::now()))
        });
    if let Some(path) = saved_path.as_ref() {
        let detail = path.file_name().map(|n| n.to_string_lossy().to_string());
        crate::toast::show(
            crate::toast::Kind::Success,
            &i18n::t("toast.saved_title"),
            detail.as_deref(),
        );
    }
    crate::upload::start_frame(
        frame,
        site,
        format,
        quality,
        filename,
        client_id,
        saved_path.as_ref().map(|p| p.to_string_lossy().to_string()),
        controller,
    );
}

/// Save a frame using the current image settings, record it in history, and
/// run retention. Returns the saved path when the file exists.
fn save_frame(frame: &Frame) -> Option<PathBuf> {
    let (path, name) = state::with(|s| {
        let stamp = storage::chrono_like::Stamp::now();
        let name = s.settings.file_name(stamp.clone());
        let path: PathBuf = s.settings.output_dir().join(&name);
        (path, name)
    });
    let (format, quality) = state::with(|s| (s.settings.image_format, s.settings.jpeg_quality));
    match encode::save(frame, &path, format, quality) {
        Ok(()) => {}
        Err(e) => {
            crate::controller::trace(&format!("flow: save failed: {e:?}"));
            crate::toast::show(crate::toast::Kind::Error, &i18n::t("toast.save_failed"), None);
        }
    }
    if !path.exists() {
        return None;
    }
    let limit = state::with(|s| s.settings.history_limit as usize);
    let entry = storage::HistoryEntry {
        created: storage::chrono_like::Stamp::now().unix,
        path: path.to_string_lossy().to_string(),
        width: frame.width,
        height: frame.height,
        size_bytes: std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0),
        kind: storage::HistoryKind::Screenshot,
        duration_secs: None,
        uploaded_url: None,
    };
    state::with(|s| {
        s.history.push_front(entry);
        while s.history.len() > limit {
            s.history.pop_back();
        }
        storage::save_history(&s.history);
    });
    // Auto retention runs right after a save, so the folder never
    // keeps more than the configured number of days.
    crate::retention::sweep();
    let _ = name;
    Some(path)
}

/// Copy and/or save according to settings, then update history.
pub fn deliver(frame: &Frame, _tag: &str) {
    // The click belongs to the moment of capture, not to the copy/save work.
    crate::sound::play_shutter();

    let (
        copy,
        save,
        auto_upload,
        upload_site,
        imgur_client_id,
        image_format,
        jpeg_quality,
    ) = state::with(|s| {
        (
            s.settings.copy_to_clipboard,
            s.settings.save_to_file,
            s.settings.auto_upload,
            s.settings.upload_site,
            s.settings.imgur_client_id.clone(),
            s.settings.image_format,
            s.settings.jpeg_quality,
        )
    });

    let mut copied = false;
    if copy {
        match clipboard::copy_image(frame) {
            Ok(()) => copied = true,
            Err(e) => {
                crate::controller::trace(&format!("flow: clipboard failed: {e:?}"));
                crate::toast::show(crate::toast::Kind::Error, &i18n::t("toast.copy_failed"), None);
            }
        }
    }

    let saved_path = if save { save_frame(frame) } else { None };

    if auto_upload {
        let controller = state::with(|s| s.controller);
        let filename = state::with(|s| s.settings.file_name(storage::chrono_like::Stamp::now()));
        crate::upload::start_frame(
            Frame {
                width: frame.width,
                height: frame.height,
                bgra: frame.bgra.clone(),
            },
            upload_site,
            image_format,
            jpeg_quality,
            filename,
            imgur_client_id,
            saved_path.as_ref().map(|p| p.to_string_lossy().to_string()),
            controller,
        );
    }

    // One toast for the outcome, whichever combination is enabled. A failure
    // already reported itself above, so it is not repeated here.
    let detail = saved_path.as_ref().and_then(|path| {
        path.file_name()
            .map(|n| n.to_string_lossy().to_string())
    });
    match (copied, saved_path.is_some()) {
        (true, _) => crate::toast::show(
            crate::toast::Kind::Success,
            &i18n::t("toast.copied"),
            detail.as_deref(),
        ),
        (false, true) => crate::toast::show(
            crate::toast::Kind::Success,
            &i18n::t("toast.saved_title"),
            detail.as_deref(),
        ),
        (false, false) => {
            // Both destinations are off, so say that instead of doing nothing
            // silently. If one of them was on, it failed and already spoke.
            if !copy && !save && !auto_upload {
                crate::toast::show(
                    crate::toast::Kind::Info,
                    &i18n::t("toast.nowhere"),
                    Some(&i18n::t("toast.nowhere_hint")),
                );
            }
        }
    }
}

fn cursor_pos() -> windows::core::Result<(i32, i32)> {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;
    let mut pt = POINT::default();
    unsafe { GetCursorPos(&mut pt)? };
    Ok((pt.x, pt.y))
}

/// Human message for the tray balloon / future toast.
#[allow(dead_code)]
pub fn copied_message() -> String {
    i18n::t("toast.copied")
}
