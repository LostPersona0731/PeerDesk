//! Reading the files the user copied or cut on this computer.

use std::{ffi::OsString, os::windows::ffi::OsStringExt, path::PathBuf, thread, time::Duration};

use windows::Win32::{
    Foundation::{HGLOBAL, HWND},
    System::{
        DataExchange::{
            CloseClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
            RegisterClipboardFormatW,
        },
        Memory::{GlobalLock, GlobalSize, GlobalUnlock},
        Ole::{CF_HDROP, DROPEFFECT_MOVE},
    },
    UI::Shell::{DragQueryFileW, HDROP},
};
use windows::core::w;

use crate::Copied;

/// How often, and how long apart, to try when another program holds the clipboard.
const OPEN_TRIES: u32 = 5;
const OPEN_PAUSE: Duration = Duration::from_millis(20);

/// What the clipboard holds, as far as files copied here go.
pub(crate) enum Read {
    Files(Copied),
    /// Readable, and no files on it.
    NoFiles,
    /// Could not be read (held by another program, or the data would not open).
    Busy,
}

/// Open the clipboard. Other programs (clipboard managers, the one that just
/// copied) hold it briefly, so ask a few times before giving up. The caller
/// closes it again when this returns true.
#[allow(unsafe_code)]
pub(crate) fn open_with_retries(owner: HWND) -> bool {
    for attempt in 0..OPEN_TRIES {
        // SAFETY: plain Win32 call; closed by the caller when it worked.
        if unsafe { OpenClipboard(Some(owner)) }.is_ok() {
            return true;
        }
        if attempt + 1 < OPEN_TRIES {
            thread::sleep(OPEN_PAUSE);
        }
    }
    false
}

/// The files on the clipboard right now.
#[allow(unsafe_code)]
pub(crate) fn read_copied(owner: HWND) -> Read {
    let hdrop_format = u32::from(CF_HDROP.0);
    // SAFETY: plain Win32 call.
    if unsafe { IsClipboardFormatAvailable(hdrop_format) }.is_err() {
        return Read::NoFiles;
    }
    if !open_with_retries(owner) {
        tracing::debug!("clipboard stayed busy; ignoring this copy");
        return Read::Busy;
    }
    let read = read_open_clipboard(hdrop_format);
    // SAFETY: we opened it above.
    unsafe {
        let _ = CloseClipboard();
    }
    read
}

/// Read paths and drop effect while the clipboard is open.
#[allow(unsafe_code)]
fn read_open_clipboard(hdrop_format: u32) -> Read {
    // SAFETY: the clipboard is open, so the handle is valid until it closes; the paths are
    // copied out before that.
    let paths = unsafe {
        let Ok(handle) = GetClipboardData(hdrop_format) else {
            return Read::Busy;
        };
        let hdrop = HDROP(handle.0);
        let count = DragQueryFileW(hdrop, u32::MAX, None);
        let mut paths = Vec::with_capacity(count as usize);
        for index in 0..count {
            let length = DragQueryFileW(hdrop, index, None) as usize;
            let mut buffer = vec![0u16; length + 1];
            let written = DragQueryFileW(hdrop, index, Some(&mut buffer)) as usize;
            paths.push(PathBuf::from(OsString::from_wide(
                &buffer[..written.min(length)],
            )));
        }
        paths
    };
    if paths.is_empty() {
        return Read::NoFiles;
    }
    // "Preferred DropEffect" says whether the files were cut.
    // SAFETY: plain Win32 call with a literal name.
    let drop_effect_format = unsafe { RegisterClipboardFormatW(w!("Preferred DropEffect")) };
    let cut = read_dword(drop_effect_format) == Some(DROPEFFECT_MOVE.0);
    Read::Files(Copied { paths, cut })
}

#[allow(unsafe_code)]
fn read_dword(format: u32) -> Option<u32> {
    // SAFETY: the clipboard is open; the memory is only read while locked and only if big enough.
    unsafe {
        IsClipboardFormatAvailable(format).ok()?;
        let handle = HGLOBAL(GetClipboardData(format).ok()?.0);
        if GlobalSize(handle) < 4 {
            return None;
        }
        let ptr = GlobalLock(handle);
        if ptr.is_null() {
            return None;
        }
        let value = ptr.cast::<u32>().read_unaligned();
        let _ = GlobalUnlock(handle);
        Some(value)
    }
}
