//! Screenshot upload to the sites picked in Settings.
//!
//! Uploads run on a worker thread. The result returns to the UI thread through
//! the controller command, which copies the link and shows a toast. Only
//! screenshots are supported for now.

use std::collections::VecDeque;
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::Networking::WinHttp::*;
use windows::core::{HSTRING, PCWSTR, w};

use crate::capture::Frame;
use crate::controller::trace;
use crate::storage::{ImageFormat, UploadSite};
use crate::{app::Command, encode, i18n};

const USER_AGENT: &str = concat!(
    "clipo/",
    env!("CARGO_PKG_VERSION"),
    " (https://github.com/alper-dev/clipo)"
);
const IMGBB_MAX_BYTES: usize = 32_000_000;
const IMGUR_MAX_BYTES: usize = 20_000_000;

/// One finished upload, queued for the UI thread.
pub struct UploadNotice {
    pub site: UploadSite,
    pub url: Option<String>,
    /// History file to mark as uploaded when this was a screenshot file.
    pub path: Option<String>,
}

static NOTICES: OnceLock<Mutex<VecDeque<UploadNotice>>> = OnceLock::new();

fn notice_slot() -> &'static Mutex<VecDeque<UploadNotice>> {
    NOTICES.get_or_init(|| Mutex::new(VecDeque::new()))
}

/// Take every finished upload since the last call.
pub fn take_notices() -> Vec<UploadNotice> {
    notice_slot()
        .lock()
        .ok()
        .map(|mut q| q.drain(..).collect())
        .unwrap_or_default()
}

/// Remember the public link for a file in Recent, so it is not uploaded twice.
pub fn remember_upload(path: &str, url: &str) {
    let changed = crate::state::with(|s| {
        let mut changed = false;
        for entry in s.history.iter_mut() {
            if entry.path == path && entry.uploaded_url.as_deref() != Some(url) {
                entry.uploaded_url = Some(url.to_string());
                changed = true;
            }
        }
        if changed {
            crate::storage::save_history(&s.history);
        }
        changed
    });
    if changed {
        crate::panel::refresh();
    }
}

/// Human name of a site, used in toasts.
pub fn site_label(site: UploadSite) -> String {
    i18n::t(match site {
        UploadSite::Catbox => "settings.upload_site.catbox",
        UploadSite::ZeroXZero => "settings.upload_site.zeroxzero",
        UploadSite::ImgBB => "settings.upload_site.imgbb",
        UploadSite::Imgur => "settings.upload_site.imgur",
    })
}

/// Encode and upload a screenshot frame on a worker thread.
pub fn start_frame(
    frame: Frame,
    site: UploadSite,
    format: ImageFormat,
    jpeg_quality: u8,
    filename: String,
    imgur_client_id: String,
    history_path: Option<String>,
    controller: HWND,
) {
    let controller = controller.0 as isize;
    std::thread::spawn(move || {
        let result = encode_frame(&frame, format, jpeg_quality).and_then(|(bytes, mime)| {
            upload_image(site, &bytes, &filename, mime, &imgur_client_id)
        });
        finish(controller, site, result, history_path);
    });
}

/// Upload an existing screenshot file on a worker thread.
pub fn start_file(path: String, site: UploadSite, imgur_client_id: String, controller: HWND) {
    let controller = controller.0 as isize;
    let history_path = Some(path.clone());
    std::thread::spawn(move || {
        let filename = std::path::Path::new(&path)
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "screenshot.png".to_string());
        let extension = std::path::Path::new(&path)
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("png")
            .to_ascii_lowercase();
        let mime = match extension.as_str() {
            "jpg" | "jpeg" => "image/jpeg",
            _ => "image/png",
        };
        let result = std::fs::read(&path)
            .map_err(|e| format!("read failed: {e}"))
            .and_then(|bytes| upload_image(site, &bytes, &filename, mime, &imgur_client_id));
        finish(controller, site, result, history_path);
    });
}

fn finish(
    controller: isize,
    site: UploadSite,
    result: Result<String, String>,
    path: Option<String>,
) {
    let url = match result {
        Ok(url) => {
            trace(&format!("upload: {site:?} ok: {url}"));
            Some(url)
        }
        Err(error) => {
            trace(&format!("upload: {site:?} failed: {error}"));
            None
        }
    };
    if let Ok(mut queue) = notice_slot().lock() {
        queue.push_back(UploadNotice { site, url, path });
    }
    unsafe {
        let controller = HWND(controller as *mut core::ffi::c_void);
        let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
            Some(controller),
            crate::app::WM_CLIPO,
            WPARAM(Command::UploadDone as usize),
            LPARAM(0),
        );
    }
}

fn encode_frame(
    frame: &Frame,
    format: ImageFormat,
    jpeg_quality: u8,
) -> Result<(Vec<u8>, &'static str), String> {
    match format {
        ImageFormat::Png => Ok((encode::png_bytes(frame), "image/png")),
        ImageFormat::Jpeg => Ok((encode::jpeg_bytes(frame, jpeg_quality), "image/jpeg")),
    }
}

fn upload_image(
    site: UploadSite,
    bytes: &[u8],
    filename: &str,
    mime: &str,
    imgur_client_id: &str,
) -> Result<String, String> {
    match site {
        UploadSite::Catbox => upload_catbox(bytes, filename, mime),
        UploadSite::ZeroXZero => upload_0x0(bytes, filename, mime),
        UploadSite::ImgBB => upload_imgbb(bytes, filename, mime),
        UploadSite::Imgur => upload_imgur(bytes, filename, mime, imgur_client_id),
    }
}

fn upload_catbox(bytes: &[u8], filename: &str, mime: &str) -> Result<String, String> {
    let fields = vec![("reqtype", "fileupload".to_string())];
    let response = post_multipart(
        "catbox.moe",
        "/user/api.php",
        &fields,
        "fileToUpload",
        filename,
        mime,
        bytes,
        &[],
    )?;
    let url = text_url(&response.body)?;
    if !url.starts_with("https://") {
        return Err(format!(
            "Catbox returned an unexpected response: {}",
            response.status
        ));
    }
    Ok(url)
}

fn upload_0x0(bytes: &[u8], filename: &str, mime: &str) -> Result<String, String> {
    let response = post_multipart("0x0.st", "/", &[], "file", filename, mime, bytes, &[])?;
    text_url(&response.body)
}

fn upload_imgbb(bytes: &[u8], filename: &str, mime: &str) -> Result<String, String> {
    if bytes.len() > IMGBB_MAX_BYTES {
        return Err("image is larger than ImgBB's 32 MB limit".into());
    }
    let homepage = http_request(
        "GET",
        "imgbb.com",
        "/",
        &[("Accept", "text/html"), ("User-Agent", USER_AGENT)],
        None,
    )
    .map_err(|e| format!("ImgBB page: {e}"))?;
    if !(200..300).contains(&homepage.status) {
        return Err(format!("ImgBB page returned HTTP {}", homepage.status));
    }
    let html = String::from_utf8_lossy(&homepage.body);
    let token = parse_imgbb_token(&html)
        .ok_or_else(|| "ImgBB anonymous form token was not found".to_string())?;
    let cookie = parse_cookie(&homepage.headers).unwrap_or_default();

    let title = filename
        .rsplit_once('.')
        .map(|(stem, _)| stem.to_string())
        .unwrap_or_else(|| filename.to_string());
    let fields = vec![
        ("action", "upload".to_string()),
        ("type", "file".to_string()),
        ("auth_token", token),
        ("timestamp", now_millis().to_string()),
        ("title", title),
    ];
    let mut headers: Vec<(&str, &str)> = vec![
        ("Accept", "application/json"),
        ("X-Requested-With", "XMLHttpRequest"),
        ("Origin", "https://imgbb.com"),
        ("Referer", "https://imgbb.com/"),
    ];
    if !cookie.is_empty() {
        headers.push(("Cookie", cookie.as_str()));
    }
    let response = post_multipart(
        "imgbb.com",
        "/json",
        &fields,
        "source",
        filename,
        mime,
        bytes,
        &headers,
    )?;
    parse_imgbb_response(&response.body)
}

fn upload_imgur(
    bytes: &[u8],
    filename: &str,
    mime: &str,
    client_id: &str,
) -> Result<String, String> {
    let client_id = client_id.trim();
    if client_id.is_empty() {
        return Err("Imgur needs a Client-ID in Settings".into());
    }
    if bytes.len() > IMGUR_MAX_BYTES {
        return Err("image is larger than Imgur's 20 MB limit".into());
    }
    let fields = vec![("type", "file".to_string())];
    let auth = format!("Client-ID {client_id}");
    let headers = vec![
        ("Authorization", auth.as_str()),
        ("Accept", "application/json"),
    ];
    let response = post_multipart(
        "api.imgur.com",
        "/3/image",
        &fields,
        "image",
        filename,
        mime,
        bytes,
        &headers,
    )?;
    parse_imgur_response(&response.body)
}

struct HttpResponse {
    status: u32,
    headers: String,
    body: Vec<u8>,
}

fn http_request(
    method: &str,
    host: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<&[u8]>,
) -> Result<HttpResponse, String> {
    if body.is_some_and(|b| b.len() > u32::MAX as usize) {
        return Err("request body is too large".into());
    }
    unsafe {
        let session = WinHttpOpen(
            w!("clipo-upload"),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        );
        if session.is_null() {
            return Err("could not open network session".into());
        }
        let _ = WinHttpSetTimeouts(session, 10_000, 15_000, 30_000, 60_000);
        let result = http_request_inner(session, method, host, path, headers, body);
        let _ = WinHttpCloseHandle(session);
        result
    }
}

unsafe fn http_request_inner(
    session: *mut core::ffi::c_void,
    method: &str,
    host: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<&[u8]>,
) -> Result<HttpResponse, String> {
    unsafe {
        let host_w = HSTRING::from(host);
        let method_w = HSTRING::from(method);
        let path_w = HSTRING::from(path);
        let connect = WinHttpConnect(session, &host_w, 443, 0);
        if connect.is_null() {
            return Err("network connect failed".into());
        }
        let request = WinHttpOpenRequest(
            connect,
            &method_w,
            &path_w,
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            WINHTTP_FLAG_SECURE,
        );
        if request.is_null() {
            let _ = WinHttpCloseHandle(connect);
            return Err("request creation failed".into());
        }
        let outcome = (|| -> Result<HttpResponse, String> {
            if !headers.is_empty() {
                let mut text = String::new();
                for (name, value) in headers {
                    text.push_str(name);
                    text.push_str(": ");
                    text.push_str(value);
                    text.push_str("\r\n");
                }
                let wide: Vec<u16> = text.encode_utf16().collect();
                WinHttpAddRequestHeaders(
                    request,
                    &wide,
                    WINHTTP_ADDREQ_FLAG_ADD | WINHTTP_ADDREQ_FLAG_REPLACE,
                )
                .map_err(|e| format!("add headers: {e:?}"))?;
            }
            let len = body.map(|b| b.len()).unwrap_or(0) as u32;
            let ptr = body
                .map(|b| b.as_ptr() as *const core::ffi::c_void)
                .unwrap_or(std::ptr::null());
            WinHttpSendRequest(request, None, Some(ptr), len, len, 0)
                .map_err(|e| format!("send: {e:?}"))?;
            WinHttpReceiveResponse(request, std::ptr::null_mut())
                .map_err(|e| format!("receive: {e:?}"))?;

            let mut status = 0u32;
            let mut len = std::mem::size_of::<u32>() as u32;
            WinHttpQueryHeaders(
                request,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                PCWSTR::null(),
                Some(&mut status as *mut u32 as *mut core::ffi::c_void),
                &mut len,
                std::ptr::null_mut(),
            )
            .map_err(|e| format!("status: {e:?}"))?;

            let mut header_buf = vec![0u16; 8192];
            let mut header_len = (header_buf.len() * 2) as u32;
            let headers_text = if WinHttpQueryHeaders(
                request,
                WINHTTP_QUERY_RAW_HEADERS_CRLF,
                PCWSTR::null(),
                Some(header_buf.as_mut_ptr() as *mut core::ffi::c_void),
                &mut header_len,
                std::ptr::null_mut(),
            )
            .is_ok()
            {
                let chars = (header_len as usize / 2).min(header_buf.len());
                String::from_utf16_lossy(&header_buf[..chars])
            } else {
                String::new()
            };

            let mut body_bytes = Vec::new();
            let mut buf = [0u8; 16 * 1024];
            loop {
                let mut read = 0u32;
                WinHttpReadData(
                    request,
                    buf.as_mut_ptr() as *mut core::ffi::c_void,
                    buf.len() as u32,
                    &mut read,
                )
                .map_err(|e| format!("read: {e:?}"))?;
                if read == 0 {
                    break;
                }
                if body_bytes.len() + read as usize > 4 * 1024 * 1024 {
                    return Err("response is too large".into());
                }
                body_bytes.extend_from_slice(&buf[..read as usize]);
            }
            if !(200..300).contains(&status) {
                let snippet: String = String::from_utf8_lossy(&body_bytes)
                    .chars()
                    .take(160)
                    .collect();
                return Err(format!("HTTP {status}: {snippet}"));
            }
            Ok(HttpResponse {
                status,
                headers: headers_text,
                body: body_bytes,
            })
        })();
        let _ = WinHttpCloseHandle(request);
        let _ = WinHttpCloseHandle(connect);
        outcome
    }
}

fn post_multipart(
    host: &str,
    path: &str,
    fields: &[(&str, String)],
    file_field: &str,
    filename: &str,
    mime: &str,
    bytes: &[u8],
    extra_headers: &[(&str, &str)],
) -> Result<HttpResponse, String> {
    let boundary = format!("----clipo-{}", now_millis());
    let body = multipart_body(&boundary, fields, file_field, filename, mime, bytes);
    let content_type = format!("multipart/form-data; boundary={boundary}");
    let mut headers: Vec<(&str, &str)> = vec![
        ("Content-Type", content_type.as_str()),
        ("User-Agent", USER_AGENT),
    ];
    headers.extend_from_slice(extra_headers);
    http_request("POST", host, path, &headers, Some(&body))
}

fn multipart_body(
    boundary: &str,
    fields: &[(&str, String)],
    file_field: &str,
    filename: &str,
    mime: &str,
    bytes: &[u8],
) -> Vec<u8> {
    let safe_name = sanitize_filename(filename);
    let mut body = Vec::with_capacity(bytes.len() + 512);
    for (name, value) in fields {
        body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
        body.extend_from_slice(
            format!("Content-Disposition: form-data; name=\"{name}\"\r\n\r\n").as_bytes(),
        );
        body.extend_from_slice(value.as_bytes());
        body.extend_from_slice(b"\r\n");
    }
    body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
    body.extend_from_slice(
        format!(
            "Content-Disposition: form-data; name=\"{}\"; filename=\"{}\"\r\nContent-Type: {}\r\n\r\n",
            sanitize_filename(file_field),
            safe_name,
            mime
        )
        .as_bytes(),
    );
    body.extend_from_slice(bytes);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    body
}

fn sanitize_filename(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| {
            if c.is_control() || c == '"' || c == '\\' || c == '/' {
                '_'
            } else {
                c
            }
        })
        .collect();
    if cleaned.trim().is_empty() {
        "screenshot.png".to_string()
    } else {
        cleaned
    }
}

fn now_millis() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

fn text_url(body: &[u8]) -> Result<String, String> {
    let text = String::from_utf8_lossy(body);
    let line = text
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .ok_or_else(|| "upload site returned an empty response".to_string())?;
    if valid_url(line) {
        Ok(line.to_string())
    } else {
        Err(format!(
            "upload site returned: {}",
            line.chars().take(120).collect::<String>()
        ))
    }
}

fn parse_imgbb_token(html: &str) -> Option<String> {
    let start = html.find("auth_token")?;
    let rest = &html[start + "auth_token".len()..];
    let rest = rest.strip_prefix('"').unwrap_or(rest);
    let rest = rest.strip_prefix('\\').unwrap_or(rest);
    let rest = rest
        .trim_start_matches('"')
        .trim_start_matches('\'')
        .trim_start();
    let rest = rest.strip_prefix('=').unwrap_or(rest);
    let rest = rest.strip_prefix(':').unwrap_or(rest);
    let rest = rest.trim_start();
    let quote = rest.chars().next()?;
    if quote != '"' && quote != '\'' {
        return None;
    }
    let after = &rest[quote.len_utf8()..];
    let end = after.find(quote)?;
    let token = &after[..end];
    if token.len() >= 16
        && token
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        Some(token.to_string())
    } else {
        None
    }
}

fn parse_cookie(headers: &str) -> Option<String> {
    let mut cookies = Vec::new();
    for line in headers.lines() {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        if !name.trim().eq_ignore_ascii_case("set-cookie") {
            continue;
        }
        if let Some(pair) = value.trim().split(';').next() {
            let pair = pair.trim();
            if !pair.is_empty() {
                cookies.push(pair.to_string());
            }
        }
    }
    if cookies.is_empty() {
        None
    } else {
        Some(cookies.join("; "))
    }
}

fn parse_imgbb_response(body: &[u8]) -> Result<String, String> {
    let json: serde_json::Value =
        serde_json::from_slice(body).map_err(|_| "ImgBB returned invalid JSON".to_string())?;
    if json.get("success").and_then(|v| v.as_bool()) == Some(false) {
        return Err("ImgBB rejected the upload".into());
    }
    let url = json
        .get("image")
        .and_then(|image| image.get("url"))
        .and_then(|v| v.as_str())
        .ok_or_else(|| "ImgBB response had no image URL".to_string())?;
    if valid_url(url) {
        Ok(url.to_string())
    } else {
        Err("ImgBB returned an invalid image URL".into())
    }
}

fn parse_imgur_response(body: &[u8]) -> Result<String, String> {
    let json: serde_json::Value =
        serde_json::from_slice(body).map_err(|_| "Imgur returned invalid JSON".to_string())?;
    if json.get("success").and_then(|v| v.as_bool()) == Some(false) {
        return Err("Imgur rejected the upload".into());
    }
    let url = json
        .get("data")
        .and_then(|data| data.get("link"))
        .and_then(|v| v.as_str())
        .ok_or_else(|| "Imgur response had no link".to_string())?;
    if valid_url(url) {
        Ok(url.to_string())
    } else {
        Err("Imgur returned an invalid link".into())
    }
}

fn valid_url(url: &str) -> bool {
    url.starts_with("https://")
        && url.len() <= 2048
        && !url
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || matches!(c, '"' | '<' | '>' | '`'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_imgbb_anonymous_token_and_cookie() {
        let html = r#"<script>PF.obj.config.auth_token="06ba25c8522c2a69e5b90311295ffeff5469e30a";</script>"#;
        assert_eq!(
            parse_imgbb_token(html).as_deref(),
            Some("06ba25c8522c2a69e5b90311295ffeff5469e30a")
        );
        let headers = "HTTP/1.1 200 OK\r\nSet-Cookie: PHPSESSID=abc123; path=/; HttpOnly\r\n\r\n";
        assert_eq!(parse_cookie(headers).as_deref(), Some("PHPSESSID=abc123"));
    }

    #[test]
    fn parses_upload_responses_and_rejects_bad_urls() {
        let imgbb = br#"{"success":true,"image":{"url":"https://i.ibb.co/abc/clipo.png"}}"#;
        assert_eq!(
            parse_imgbb_response(imgbb).unwrap(),
            "https://i.ibb.co/abc/clipo.png"
        );
        let imgur =
            br#"{"success":true,"status":200,"data":{"link":"https://i.imgur.com/abc.png"}}"#;
        assert_eq!(
            parse_imgur_response(imgur).unwrap(),
            "https://i.imgur.com/abc.png"
        );
        assert!(parse_imgbb_response(br#"{"success":false}"#).is_err());
        assert!(!valid_url("http://example.com/a.png"));
        assert!(!valid_url("https://example.com/a b.png"));
        assert!(valid_url("https://files.catbox.moe/abc.png"));
    }

    #[test]
    fn imgur_without_client_id_fails_before_network() {
        assert!(upload_imgur(b"x", "shot.png", "image/png", "  ").is_err());
    }

    #[test]
    fn multipart_contains_fields_file_and_safe_name() {
        let body = multipart_body(
            "bound",
            &[("action", "upload".to_string())],
            "source",
            "shot\"\r\n.png",
            "image/png",
            b"PNGDATA",
        );
        let text = String::from_utf8_lossy(&body);
        assert!(text.contains("name=\"action\"\r\n\r\nupload"));
        assert!(text.contains("filename=\"shot___.png\""));
        assert!(text.contains("Content-Type: image/png\r\n\r\nPNGDATA"));
        assert!(text.ends_with("--bound--\r\n"));
    }
}
