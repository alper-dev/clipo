//! Clipboard, written by hand so we control the formats exactly:
//! `CF_DIBV5` for maximum app compatibility and a registered `PNG` format for
//! apps that prefer lossless alpha.

use windows::Win32::Foundation::{HANDLE, HWND};
use windows::Win32::Foundation::GENERIC_READ;
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppBGRA, IWICFormatConverter, IWICImagingFactory,
    WICBitmapDitherTypeNone, WICBitmapPaletteTypeCustom, WICDecodeMetadataCacheOnLoad,
};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
};
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows::core::{HSTRING, Result, w};

use crate::capture::Frame;

const CF_DIBV5: u32 = 17;
const CF_HDROP: u32 = 15;
const CF_UNICODETEXT: u32 = 13;

fn alloc_and_copy(bytes: &[u8]) -> Option<HANDLE> {
    unsafe {
        let handle = GlobalAlloc(GMEM_MOVEABLE, bytes.len()).ok()?;
        let ptr = GlobalLock(handle);
        if ptr.is_null() {
            return None;
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr as *mut u8, bytes.len());
        let _ = GlobalUnlock(handle);
        Some(HANDLE(handle.0))
    }
}

/// BITMAPV5HEADER + top-down BGRA pixels.
fn dibv5_bytes(frame: &Frame) -> Vec<u8> {
    const HEADER: usize = 124;
    let pixel_bytes = (frame.width as usize) * (frame.height as usize) * 4;
    let mut out = vec![0u8; HEADER + pixel_bytes];

    let put = |out: &mut [u8], at: usize, value: u32| {
        out[at..at + 4].copy_from_slice(&value.to_le_bytes());
    };
    let put_i32 = |out: &mut [u8], at: usize, value: i32| {
        out[at..at + 4].copy_from_slice(&value.to_le_bytes());
    };

    put(&mut out, 0, HEADER as u32); // bV5Size
    put_i32(&mut out, 4, frame.width as i32); // bV5Width
    put_i32(&mut out, 8, -(frame.height as i32)); // bV5Height, negative = top-down
    out[12..14].copy_from_slice(&1u16.to_le_bytes()); // bV5Planes
    out[14..16].copy_from_slice(&32u16.to_le_bytes()); // bV5BitCount
    put(&mut out, 16, 3); // bV5Compression = BI_BITFIELDS
    put(&mut out, 20, pixel_bytes as u32); // bV5SizeImage
    put_i32(&mut out, 24, 2835); // bV5XPelsPerMeter
    put_i32(&mut out, 28, 2835); // bV5YPelsPerMeter
    put(&mut out, 32, 0); // bV5ClrUsed
    put(&mut out, 36, 0); // bV5ClrImportant
    put(&mut out, 40, 0x00FF_0000); // red mask
    put(&mut out, 44, 0x0000_FF00); // green mask
    put(&mut out, 48, 0x0000_00FF); // blue mask
    put(&mut out, 52, 0xFF00_0000); // alpha mask
    put(&mut out, 56, 0x7352_4742); // bV5CSType = 'BGRs'
    put(&mut out, 108, 4); // bV5GammaRed (LCS_GM_IMAGES)

    out[HEADER..].copy_from_slice(&frame.bgra);
    out
}

fn hdrop_bytes(path: &str) -> Vec<u8> {
    let mut wide: Vec<u16> = path.encode_utf16().collect();
    wide.push(0);
    wide.push(0);
    let mut out = Vec::with_capacity(20 + wide.len() * 2);
    out.extend_from_slice(&20u32.to_le_bytes()); // DROPFILES.pFiles
    out.extend_from_slice(&[0u8; 12]); // pt + fNC
    out.extend_from_slice(&1u32.to_le_bytes()); // fWide
    for unit in wide {
        out.extend_from_slice(&unit.to_le_bytes());
    }
    out
}

fn put_clipboard_formats(frame: Option<&Frame>, file: Option<&str>) -> Result<()> {
    let dib = frame.map(dibv5_bytes);
    let png = frame.map(crate::encode::png_bytes);
    let hdrop = file.map(hdrop_bytes);
    unsafe {
        OpenClipboard(Some(HWND::default()))?;
        let result = (|| -> Result<()> {
            EmptyClipboard()?;
            if let Some(dib) = dib.as_deref() {
                if let Some(handle) = alloc_and_copy(dib) {
                    SetClipboardData(CF_DIBV5, Some(handle))?;
                }
            }
            if let Some(png) = png.as_deref() {
                let format = RegisterClipboardFormatW(w!("PNG"));
                if format != 0 {
                    if let Some(handle) = alloc_and_copy(png) {
                        SetClipboardData(format, Some(handle))?;
                    }
                }
            }
            if let Some(hdrop) = hdrop.as_deref() {
                if let Some(handle) = alloc_and_copy(hdrop) {
                    SetClipboardData(CF_HDROP, Some(handle))?;
                }
            }
            let _: HSTRING = HSTRING::new();
            Ok(())
        })();
        let _ = CloseClipboard();
        result
    }
}

/// Decode a PNG or JPEG file into a top-down BGRA frame for the clipboard.
pub fn decode_image_file(path: &str) -> Result<Frame> {
    unsafe {
        let factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        let wide = HSTRING::from(path);
        let decoder = factory.CreateDecoderFromFilename(
            &wide,
            None,
            GENERIC_READ,
            WICDecodeMetadataCacheOnLoad,
        )?;
        let frame = decoder.GetFrame(0)?;
        let mut width = 0u32;
        let mut height = 0u32;
        frame.GetSize(&mut width, &mut height)?;
        let converter: IWICFormatConverter = factory.CreateFormatConverter()?;
        converter.Initialize(
            &frame,
            &GUID_WICPixelFormat32bppBGRA,
            WICBitmapDitherTypeNone,
            None,
            0.0,
            WICBitmapPaletteTypeCustom,
        )?;
        let stride = width as usize * 4;
        let mut bgra = vec![0u8; stride * height as usize];
        converter.CopyPixels(std::ptr::null(), stride as u32, &mut bgra)?;
        Ok(Frame {
            width,
            height,
            bgra,
        })
    }
}

pub fn copy_image(frame: &Frame) -> Result<()> {
    put_clipboard_formats(Some(frame), None)
}

/// Put plain text on the clipboard, such as an uploaded screenshot URL.
pub fn copy_text(text: &str) -> Result<()> {
    let mut wide: Vec<u16> = text.encode_utf16().collect();
    wide.push(0);
    let bytes = unsafe {
        std::slice::from_raw_parts(wide.as_ptr() as *const u8, wide.len() * 2)
    };
    unsafe {
        OpenClipboard(Some(HWND::default()))?;
        let result = (|| -> Result<()> {
            EmptyClipboard()?;
            if let Some(handle) = alloc_and_copy(bytes) {
                SetClipboardData(CF_UNICODETEXT, Some(handle))?;
            }
            Ok(())
        })();
        let _ = CloseClipboard();
        result
    }
}

/// Put a saved file on the clipboard as a file drop.
pub fn copy_file(path: &str) -> Result<()> {
    put_clipboard_formats(None, Some(path))
}

/// Put both the decoded image and the original file on the clipboard.
pub fn copy_image_file(frame: &Frame, path: &str) -> Result<()> {
    put_clipboard_formats(Some(frame), Some(path))
}
