//! Test helpers that act like a paste target: they ask an `IDataObject` for the
//! descriptor, the contents and the bookkeeping formats.

use std::{ffi::c_void, mem::ManuallyDrop, thread};

use windows::Win32::{
    Foundation::HGLOBAL,
    System::{
        Com::{
            COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize, DATADIR_GET,
            DVASPECT_CONTENT, FORMATETC, IDataObject, IStream, STGMEDIUM, TYMED_HGLOBAL,
            TYMED_ISTREAM,
        },
        Memory::{GlobalLock, GlobalSize, GlobalUnlock},
        Ole::ReleaseStgMedium,
    },
    UI::Shell::FILEDESCRIPTORW,
};

use super::offer::{Formats, hglobal_from};

/// Run `body` on a thread with COM initialised, as the clipboard thread has it.
pub(crate) fn with_com<R: Send + 'static>(body: impl FnOnce() -> R + Send + 'static) -> R {
    thread::spawn(move || {
        // SAFETY: balanced with CoUninitialize below; `body` has finished and dropped its
        // COM objects by then.
        #[allow(unsafe_code)]
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap();
        }
        let result = body();
        #[allow(unsafe_code)]
        unsafe {
            CoUninitialize();
        }
        result
    })
    .join()
    .unwrap()
}

fn fe(format: u16, lindex: i32, tymed: i32) -> FORMATETC {
    FORMATETC {
        cfFormat: format,
        ptd: std::ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex,
        tymed: tymed as u32,
    }
}

/// The bytes of an HGLOBAL format.
#[allow(unsafe_code)]
pub(crate) fn get_bytes(object: &IDataObject, format: u16) -> windows::core::Result<Vec<u8>> {
    let request = fe(format, -1, TYMED_HGLOBAL.0);
    // SAFETY: the medium returned holds an HGLOBAL (we asked for nothing else); it is read
    // while locked and then released.
    unsafe {
        let mut medium = object.GetData(&request)?;
        let handle: HGLOBAL = medium.u.hGlobal;
        let size = GlobalSize(handle);
        let ptr: *mut c_void = GlobalLock(handle);
        let bytes = std::slice::from_raw_parts(ptr.cast::<u8>(), size).to_vec();
        let _ = GlobalUnlock(handle);
        ReleaseStgMedium(&mut medium);
        Ok(bytes)
    }
}

/// `(name, size, is_dir)` for every entry of a FILEGROUPDESCRIPTORW.
#[allow(unsafe_code)]
pub(crate) fn parse_descriptor(bytes: &[u8]) -> Vec<(String, u64, bool)> {
    let count = u32::from_le_bytes(bytes[..4].try_into().unwrap()) as usize;
    let size = size_of::<FILEDESCRIPTORW>();
    assert_eq!(bytes.len(), 4 + count * size);
    (0..count)
        .map(|i| {
            // SAFETY: the length was checked above; the struct is packed so any address works.
            let d: FILEDESCRIPTORW = unsafe {
                bytes
                    .as_ptr()
                    .add(4 + i * size)
                    .cast::<FILEDESCRIPTORW>()
                    .read_unaligned()
            };
            let name = d.cFileName;
            let end = name.iter().position(|&u| u == 0).unwrap();
            let (high, low) = (d.nFileSizeHigh, d.nFileSizeLow);
            let attributes = d.dwFileAttributes;
            assert_ne!(d.dwFlags & 0x4000, 0, "FD_PROGRESSUI");
            (
                String::from_utf16(&name[..end]).unwrap(),
                (u64::from(high) << 32) | u64::from(low),
                attributes & 0x10 != 0,
            )
        })
        .collect()
}

/// The stream FileContents gives for entry `index`.
#[allow(unsafe_code)]
pub(crate) fn get_contents(object: &IDataObject, index: i32) -> windows::core::Result<IStream> {
    let request = fe(Formats::get().contents, index, TYMED_ISTREAM.0);
    // SAFETY: we asked for a stream, so the medium holds one; we take it out of the union.
    unsafe {
        let mut medium = object.GetData(&request)?;
        Ok(ManuallyDrop::take(&mut medium.u.pstm).expect("a stream"))
    }
}

/// Everything in a stream.
#[allow(unsafe_code)]
pub(crate) fn read_stream(stream: &IStream) -> Vec<u8> {
    let mut all = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let mut got = 0u32;
        // SAFETY: the buffer and the counter outlive the call.
        let hr = unsafe {
            stream.Read(
                chunk.as_mut_ptr().cast(),
                chunk.len() as u32,
                Some(&mut got),
            )
        };
        hr.ok().unwrap();
        if got == 0 {
            return all;
        }
        all.extend_from_slice(&chunk[..got as usize]);
    }
}

/// Write a DWORD format back to the data object, as a paste target does.
#[allow(unsafe_code)]
pub(crate) fn set_dword(object: &IDataObject, format: u16, value: u32) {
    let request = fe(format, -1, TYMED_HGLOBAL.0);
    let mut medium = STGMEDIUM {
        tymed: TYMED_HGLOBAL.0 as u32,
        ..Default::default()
    };
    medium.u.hGlobal = hglobal_from(&value.to_le_bytes()).unwrap();
    // SAFETY: valid FORMATETC and medium; fRelease hands the memory to the object.
    unsafe { object.SetData(&request, &medium, true).unwrap() };
}

/// The format ids `EnumFormatEtc(DATADIR_GET)` lists.
#[allow(unsafe_code)]
pub(crate) fn enum_formats(object: &IDataObject) -> Vec<u16> {
    // SAFETY: plain calls on live objects.
    unsafe {
        let list = object.EnumFormatEtc(DATADIR_GET.0 as u32).unwrap();
        let mut out = Vec::new();
        loop {
            let mut one = [fe(0, 0, 0)];
            let mut fetched = 0u32;
            let hr = list.Next(&mut one, Some(&mut fetched));
            if hr.0 != 0 || fetched == 0 {
                return out;
            }
            out.push(one[0].cfFormat);
        }
    }
}
