//! Reading and writing pictures on the clipboard.

use std::{ffi::c_void, mem::size_of};

use anyhow::{Context, Result, anyhow, bail};
use windows::{
    Win32::{
        Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND},
        Graphics::Gdi::{
            BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, GetDC, GetDIBits,
            GetObjectW, HBITMAP, HGDIOBJ, ReleaseDC,
        },
        System::{
            DataExchange::{
                CloseClipboard, EmptyClipboard, GetClipboardData, IsClipboardFormatAvailable,
                RegisterClipboardFormatW, SetClipboardData,
            },
            Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock},
            Ole::{CF_BITMAP, CF_DIBV5, CF_TEXT, CF_UNICODETEXT},
        },
    },
    core::w,
};

use super::watch;
use crate::{Picture, PictureError, PictureLimits, Pixels, picture};

/// What the clipboard holds, as far as a picture goes.
pub(crate) enum Read {
    /// No picture, or text lies beside it.
    Nothing,
    Picture(Picture),
    /// A picture over the limits; it was not read.
    TooBig,
    /// Could not be read (held by another program, or the data would not open).
    Busy,
}

fn available(format: u32) -> bool {
    // SAFETY: plain Win32 call.
    #[allow(unsafe_code)]
    unsafe {
        IsClipboardFormatAvailable(format).is_ok()
    }
}

fn png_format() -> u32 {
    // SAFETY: plain Win32 call with a literal name.
    #[allow(unsafe_code)]
    unsafe {
        RegisterClipboardFormatW(w!("PNG"))
    }
}

/// The picture on the clipboard right now, if the user means one: the PNG format
/// first, else the bitmap Windows makes from any device-independent bitmap.
#[allow(unsafe_code)]
pub(crate) fn read_picture(owner: HWND, limits: PictureLimits) -> Read {
    // Programs like Excel put a picture of the cells beside the text; the text is
    // what the user means.
    if available(u32::from(CF_UNICODETEXT.0)) || available(u32::from(CF_TEXT.0)) {
        return Read::Nothing;
    }
    let png_format = png_format();
    let has_png = available(png_format);
    let has_bitmap = available(u32::from(CF_BITMAP.0));
    if !has_png && !has_bitmap {
        return Read::Nothing;
    }
    if !watch::open_with_retries(owner) {
        tracing::debug!("clipboard stayed busy; not looking for a picture");
        return Read::Busy;
    }
    let read = read_open_clipboard(png_format, has_png, has_bitmap, limits);
    // SAFETY: we opened it above.
    unsafe {
        let _ = CloseClipboard();
    }
    read
}

/// Copy the picture out while the clipboard is open.
fn read_open_clipboard(
    png_format: u32,
    has_png: bool,
    has_bitmap: bool,
    limits: PictureLimits,
) -> Read {
    if has_png {
        match read_png(png_format, limits) {
            Read::Nothing => {}
            // Loosely packed by its program, perhaps: our own packing of the
            // bitmap may still fit.
            Read::TooBig if has_bitmap => {}
            other => return other,
        }
    }
    if has_bitmap {
        return read_bitmap(limits);
    }
    Read::Nothing
}

#[allow(unsafe_code)]
fn read_png(format: u32, limits: PictureLimits) -> Read {
    // SAFETY: the clipboard is open, so the handle stays valid until it closes; the memory is
    // only read while locked and within the size Windows reports.
    unsafe {
        let Ok(handle) = GetClipboardData(format) else {
            return Read::Nothing;
        };
        let handle = HGLOBAL(handle.0);
        let size = GlobalSize(handle);
        if size == 0 {
            return Read::Nothing;
        }
        if size > limits.max_png_bytes {
            return Read::TooBig;
        }
        let ptr = GlobalLock(handle);
        if ptr.is_null() {
            return Read::Nothing;
        }
        let bytes = std::slice::from_raw_parts(ptr.cast::<u8>(), size).to_vec();
        let _ = GlobalUnlock(handle);
        Read::Picture(Picture::Png(bytes))
    }
}

#[allow(unsafe_code)]
fn read_bitmap(limits: PictureLimits) -> Read {
    // SAFETY: the clipboard is open, so the bitmap stays valid until it closes. It belongs to
    // the clipboard and is not deleted. The buffer is allocated only after the size passed the
    // limits, and is exactly the size `GetDIBits` is told.
    unsafe {
        let Ok(handle) = GetClipboardData(u32::from(CF_BITMAP.0)) else {
            return Read::Nothing;
        };
        let bitmap = HBITMAP(handle.0);
        let mut info = BITMAP::default();
        let got = GetObjectW(
            HGDIOBJ(bitmap.0),
            size_of::<BITMAP>() as i32,
            Some((&raw mut info).cast::<c_void>()),
        );
        if got == 0 || info.bmWidth <= 0 || info.bmHeight <= 0 {
            return Read::Nothing;
        }
        let (width, height) = (info.bmWidth as u32, info.bmHeight as u32);
        match limits.check_size(width, height) {
            Ok(()) => {}
            Err(PictureError::TooBig) => return Read::TooBig,
            Err(_) => return Read::Nothing,
        }
        let mut pixels = vec![0u8; width as usize * height as usize * 4];
        let mut header = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: info.bmWidth,
                // Negative: top row first.
                biHeight: -info.bmHeight,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let hdc = GetDC(None);
        let lines = GetDIBits(
            hdc,
            bitmap,
            0,
            height,
            Some(pixels.as_mut_ptr().cast::<c_void>()),
            &mut header,
            DIB_RGB_COLORS,
        );
        ReleaseDC(None, hdc);
        if lines != height as i32 {
            return Read::Nothing;
        }
        picture::fix_alpha(&mut pixels);
        Read::Picture(Picture::Bgra {
            width,
            height,
            pixels,
        })
    }
}

/// For the `clip_tool` example: the same reading, from outside the clipboard thread.
pub(crate) fn read_clipboard_picture(
    limits: PictureLimits,
) -> Result<Option<Picture>, PictureError> {
    match read_picture(HWND::default(), limits) {
        Read::Nothing => Ok(None),
        Read::Picture(picture) => Ok(Some(picture)),
        Read::TooBig => Err(PictureError::TooBig),
        Read::Busy => Err(PictureError::Invalid("the clipboard is busy".into())),
    }
}

/// A global memory block holding `bytes`, ready to be handed to the clipboard.
#[allow(unsafe_code)]
fn global_from(bytes: &[u8]) -> Result<HGLOBAL> {
    // SAFETY: the block is `bytes.len()` long while locked; it is freed again if it cannot be
    // filled.
    unsafe {
        let handle = GlobalAlloc(GMEM_MOVEABLE, bytes.len()).context("out of memory")?;
        let ptr = GlobalLock(handle);
        if ptr.is_null() {
            let _ = GlobalFree(Some(handle));
            bail!("cannot lock memory");
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr.cast::<u8>(), bytes.len());
        let _ = GlobalUnlock(handle);
        Ok(handle)
    }
}

/// Hand a block to the open clipboard. After success the system owns it; after a
/// failure it is ours to free.
#[allow(unsafe_code)]
fn give(format: u32, handle: HGLOBAL) -> Result<()> {
    // SAFETY: the clipboard is open and owned by this thread's window.
    let result = unsafe { SetClipboardData(format, Some(HANDLE(handle.0))) };
    match result {
        Ok(_) => Ok(()),
        Err(e) => {
            // SAFETY: the system did not take the block.
            unsafe {
                let _ = GlobalFree(Some(handle));
            }
            Err(anyhow!(e).context("cannot put the picture on the clipboard"))
        }
    }
}

/// Replace the clipboard's content by a picture: PNG bytes, and `CF_DIBV5` for
/// programs that know no PNG. The caller notes our own change afterwards.
#[allow(unsafe_code)]
pub(crate) fn write_picture(owner: HWND, png: &[u8], pixels: &Pixels) -> Result<()> {
    if png.is_empty() {
        bail!("no picture data");
    }
    let dib = picture::dibv5(pixels).map_err(|e| anyhow!(e))?;
    let png_block = global_from(png)?;
    let dib_block = match global_from(&dib) {
        Ok(block) => block,
        Err(e) => {
            // SAFETY: never handed to the system.
            unsafe {
                let _ = GlobalFree(Some(png_block));
            }
            return Err(e);
        }
    };
    if !watch::open_with_retries(owner) {
        // SAFETY: never handed to the system.
        unsafe {
            let _ = GlobalFree(Some(png_block));
            let _ = GlobalFree(Some(dib_block));
        }
        bail!("the clipboard is held by another program");
    }
    // SAFETY: the clipboard is open.
    let emptied = unsafe { EmptyClipboard() };
    let result = match emptied {
        Ok(()) => match give(png_format(), png_block) {
            Ok(()) => give(u32::from(CF_DIBV5.0), dib_block),
            Err(e) => {
                // SAFETY: never handed to the system.
                unsafe {
                    let _ = GlobalFree(Some(dib_block));
                }
                Err(e)
            }
        },
        Err(e) => {
            // SAFETY: never handed to the system.
            unsafe {
                let _ = GlobalFree(Some(png_block));
                let _ = GlobalFree(Some(dib_block));
            }
            Err(anyhow!(e).context("cannot empty the clipboard"))
        }
    };
    // SAFETY: we opened it above.
    unsafe {
        let _ = CloseClipboard();
    }
    result
}
