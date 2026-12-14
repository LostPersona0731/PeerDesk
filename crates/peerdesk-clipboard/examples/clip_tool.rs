//! Small command-line helper for manual and scripted clipboard tests.
//!
//! ```text
//! clip_tool put [--cut] <path>...   put real files on the clipboard (CF_HDROP)
//! clip_tool paste <out-dir>         paste virtual files like Explorer would
//! clip_tool formats                 list the formats now on the clipboard
//! clip_tool put-png <file>          put the file's bytes on the clipboard as "PNG" only
//! clip_tool get-image <out.png>     read the picture on the clipboard, write it as PNG,
//!                                   print WIDTHxHEIGHT and an FNV-1a hash of its B,G,R,A pixels
//! clip_tool owner                   process id of the clipboard owner, or "none"
//! ```
//!
//! `paste` prints one JSON line: `{"files": n, "bytes": n, "moved": bool}` or
//! `{"error": "..."}`.

#[cfg(not(windows))]
fn main() {
    eprintln!("clip_tool only works on Windows");
    std::process::exit(1);
}

#[cfg(windows)]
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = match tool::run(&args) {
        Ok(Some(line)) => {
            println!("{line}");
            0
        }
        Ok(None) => 0,
        Err(e) => {
            // `paste` reports errors as JSON so scripts can read one line either way.
            if args.first().map(String::as_str) == Some("paste") {
                println!(
                    "{{\"error\": \"{}\"}}",
                    tool::json_escape(&format!("{e:#}"))
                );
            } else {
                eprintln!("clip_tool: {e:#}");
            }
            1
        }
    };
    std::process::exit(code);
}

#[cfg(windows)]
#[allow(unsafe_code)]
mod tool {
    use std::{
        ffi::{OsStr, c_void},
        mem::{ManuallyDrop, size_of},
        os::windows::ffi::OsStrExt,
        path::{Path, PathBuf},
        thread,
        time::Duration,
    };

    use anyhow::{Context, Result, bail};
    use windows::{
        Win32::{
            Foundation::{HANDLE, HGLOBAL, POINT},
            System::{
                Com::{
                    DVASPECT_CONTENT, FORMATETC, IDataObject, IStream, STGMEDIUM, TYMED_HGLOBAL,
                    TYMED_ISTREAM,
                },
                DataExchange::{
                    CloseClipboard, EmptyClipboard, EnumClipboardFormats, GetClipboardFormatNameW,
                    GetClipboardOwner, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
                },
                Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock},
                Ole::{
                    CF_HDROP, DROPEFFECT_MOVE, OleGetClipboard, OleInitialize, OleUninitialize,
                    ReleaseStgMedium,
                },
            },
            UI::Shell::{DROPFILES, FILEDESCRIPTORW},
            UI::WindowsAndMessaging::GetWindowThreadProcessId,
        },
        core::{PCWSTR, w},
    };

    pub fn run(args: &[String]) -> Result<Option<String>> {
        match args.first().map(String::as_str) {
            Some("put") => {
                let mut cut = false;
                let mut paths = Vec::new();
                for arg in &args[1..] {
                    if arg == "--cut" {
                        cut = true;
                    } else {
                        paths.push(std::path::absolute(arg).with_context(|| arg.clone())?);
                    }
                }
                if paths.is_empty() {
                    bail!("put needs at least one path");
                }
                put(&paths, cut)?;
                Ok(None)
            }
            Some("paste") => {
                let [_, out] = args else {
                    bail!("usage: clip_tool paste <out-dir>");
                };
                let (files, bytes, moved) = paste(Path::new(out))?;
                Ok(Some(format!(
                    "{{\"files\": {files}, \"bytes\": {bytes}, \"moved\": {moved}}}"
                )))
            }
            Some("formats") => {
                for name in formats()? {
                    println!("{name}");
                }
                Ok(None)
            }
            Some("put-png") => {
                let [_, file] = args else {
                    bail!("usage: clip_tool put-png <file>");
                };
                put_png(Path::new(file))?;
                Ok(None)
            }
            Some("get-image") => {
                let [_, out] = args else {
                    bail!("usage: clip_tool get-image <out.png>");
                };
                get_image(Path::new(out)).map(Some)
            }
            Some("owner") => Ok(Some(owner())),
            _ => bail!(
                "usage: clip_tool put [--cut] <path>... | paste <out-dir> | formats | put-png <file> | get-image <out.png> | owner"
            ),
        }
    }

    pub fn json_escape(text: &str) -> String {
        let mut out = String::new();
        for ch in text.chars() {
            match ch {
                '"' => out.push_str("\\\""),
                '\\' => out.push_str("\\\\"),
                '\n' => out.push_str("\\n"),
                '\r' => out.push_str("\\r"),
                '\t' => out.push_str("\\t"),
                c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
                c => out.push(c),
            }
        }
        out
    }

    fn drop_effect_format() -> u32 {
        // SAFETY: plain call with a literal name.
        unsafe { RegisterClipboardFormatW(w!("Preferred DropEffect")) }
    }

    /// Open the clipboard, trying a few times because other programs hold it briefly.
    fn open_clipboard() -> Result<()> {
        for _ in 0..10 {
            // SAFETY: plain call; the caller closes the clipboard.
            if unsafe { OpenClipboard(None) }.is_ok() {
                return Ok(());
            }
            thread::sleep(Duration::from_millis(30));
        }
        bail!("the clipboard is held by another program")
    }

    fn global_from(bytes: &[u8]) -> Result<HGLOBAL> {
        // SAFETY: the block is `bytes.len()` long while locked and then handed on.
        unsafe {
            let handle = GlobalAlloc(GMEM_MOVEABLE, bytes.len())?;
            let ptr = GlobalLock(handle);
            if ptr.is_null() {
                bail!("cannot lock memory");
            }
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr.cast::<u8>(), bytes.len());
            let _ = GlobalUnlock(handle);
            Ok(handle)
        }
    }

    /// Put real files on the clipboard the way Explorer's Copy/Cut does.
    fn put(paths: &[PathBuf], cut: bool) -> Result<()> {
        for path in paths {
            if !path.exists() {
                bail!("{} does not exist", path.display());
            }
        }
        // A DROPFILES header, then the wide paths each ended by NUL, and one more NUL.
        let header = DROPFILES {
            pFiles: size_of::<DROPFILES>() as u32,
            pt: POINT::default(),
            fNC: false.into(),
            fWide: true.into(),
        };
        let mut bytes = vec![0u8; size_of::<DROPFILES>()];
        // SAFETY: DROPFILES is plain data; the vector is exactly its size.
        unsafe {
            std::ptr::copy_nonoverlapping(
                std::ptr::addr_of!(header).cast::<u8>(),
                bytes.as_mut_ptr(),
                bytes.len(),
            );
        }
        for path in paths {
            for unit in path.as_os_str().encode_wide().chain([0]) {
                bytes.extend_from_slice(&unit.to_le_bytes());
            }
        }
        bytes.extend_from_slice(&[0, 0]);
        let effect: u32 = if cut { DROPEFFECT_MOVE.0 } else { 1 };
        let files = global_from(&bytes)?;
        let effect = global_from(&effect.to_le_bytes())?;

        open_clipboard()?;
        // SAFETY: the clipboard is open; on success it owns the memory handed over.
        let result = unsafe {
            EmptyClipboard()
                .and_then(|()| SetClipboardData(u32::from(CF_HDROP.0), Some(HANDLE(files.0))))
                .and_then(|_| SetClipboardData(drop_effect_format(), Some(HANDLE(effect.0))))
        };
        // SAFETY: we opened it above.
        unsafe {
            let _ = CloseClipboard();
        }
        result.context("cannot put the files on the clipboard")?;
        Ok(())
    }

    /// Put a PNG file on the clipboard as the "PNG" format and nothing else.
    fn put_png(file: &Path) -> Result<()> {
        let bytes = std::fs::read(file).with_context(|| file.display().to_string())?;
        if bytes.is_empty() {
            bail!("the file is empty");
        }
        let block = global_from(&bytes)?;
        open_clipboard()?;
        // SAFETY: the clipboard is open; on success it owns the memory handed over.
        let result = unsafe {
            EmptyClipboard()
                .and_then(|()| SetClipboardData(registered(w!("PNG")), Some(HANDLE(block.0))))
        };
        // SAFETY: we opened it above.
        unsafe {
            let _ = CloseClipboard();
        }
        result.context("cannot put the picture on the clipboard")?;
        Ok(())
    }

    /// FNV-1a, 64 bits: a small stable hash to compare pixels between runs.
    fn fnv1a(bytes: &[u8]) -> u64 {
        bytes.iter().fold(0xcbf2_9ce4_8422_2325u64, |hash, &byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
        })
    }

    /// Read the clipboard picture with the crate's own code, save it as PNG, describe it.
    fn get_image(out: &Path) -> Result<String> {
        let limits = peerdesk_clipboard::PictureLimits {
            max_png_bytes: 256 << 20,
            max_pixels: 1 << 28,
            max_side: 65_535,
        };
        let picture = peerdesk_clipboard::read_clipboard_picture(limits)
            .map_err(|e| anyhow::anyhow!(e))?
            .context("no picture on the clipboard")?;
        let png = picture.into_png(limits).map_err(|e| anyhow::anyhow!(e))?;
        let pixels =
            peerdesk_clipboard::decode_png(&png.bytes, limits).map_err(|e| anyhow::anyhow!(e))?;
        std::fs::write(out, &png.bytes).with_context(|| out.display().to_string())?;
        Ok(format!(
            "{}x{} {:016x}",
            pixels.width,
            pixels.height,
            fnv1a(&pixels.bgra)
        ))
    }

    /// Process id of the program that owns the clipboard.
    fn owner() -> String {
        // SAFETY: plain Win32 calls; the window may vanish at any moment, which gives 0.
        unsafe {
            let Ok(window) = GetClipboardOwner() else {
                return "none".into();
            };
            let mut pid = 0u32;
            if GetWindowThreadProcessId(window, Some(&mut pid)) == 0 || pid == 0 {
                return "none".into();
            }
            pid.to_string()
        }
    }

    fn format_name(format: u32) -> String {
        match format {
            1 => "CF_TEXT".into(),
            2 => "CF_BITMAP".into(),
            3 => "CF_METAFILEPICT".into(),
            7 => "CF_OEMTEXT".into(),
            8 => "CF_DIB".into(),
            13 => "CF_UNICODETEXT".into(),
            14 => "CF_ENHMETAFILE".into(),
            15 => "CF_HDROP".into(),
            16 => "CF_LOCALE".into(),
            17 => "CF_DIBV5".into(),
            _ => {
                let mut buffer = [0u16; 256];
                // SAFETY: the buffer outlives the call.
                let length = unsafe { GetClipboardFormatNameW(format, &mut buffer) };
                if length > 0 {
                    String::from_utf16_lossy(&buffer[..length as usize])
                } else {
                    format!("CF_{format}")
                }
            }
        }
    }

    fn formats() -> Result<Vec<String>> {
        open_clipboard()?;
        let mut names = Vec::new();
        let mut format = 0;
        loop {
            // SAFETY: the clipboard is open.
            format = unsafe { EnumClipboardFormats(format) };
            if format == 0 {
                break;
            }
            names.push(format_name(format));
        }
        // SAFETY: we opened it above.
        unsafe {
            let _ = CloseClipboard();
        }
        Ok(names)
    }

    fn format_etc(format: u32, lindex: i32, tymed: i32) -> FORMATETC {
        FORMATETC {
            cfFormat: format as u16,
            ptd: std::ptr::null_mut(),
            dwAspect: DVASPECT_CONTENT.0,
            lindex,
            tymed: tymed as u32,
        }
    }

    fn registered(name: PCWSTR) -> u32 {
        // SAFETY: plain call with a NUL-terminated name.
        unsafe { RegisterClipboardFormatW(name) }
    }

    /// The bytes of an HGLOBAL format, or `None` if the data object does not have it.
    fn hglobal_bytes(data: &IDataObject, format: u32) -> Option<Vec<u8>> {
        let request = format_etc(format, -1, TYMED_HGLOBAL.0);
        // SAFETY: an HGLOBAL medium holds a global handle; read while locked, then released.
        unsafe {
            let mut medium = data.GetData(&request).ok()?;
            let handle = medium.u.hGlobal;
            let size = GlobalSize(handle);
            let ptr: *mut c_void = GlobalLock(handle);
            let bytes = if ptr.is_null() {
                None
            } else {
                let copy = std::slice::from_raw_parts(ptr.cast::<u8>(), size).to_vec();
                let _ = GlobalUnlock(handle);
                Some(copy)
            };
            ReleaseStgMedium(&mut medium);
            bytes
        }
    }

    struct Entry {
        name: String,
        is_dir: bool,
    }

    fn parse_descriptor(bytes: &[u8]) -> Result<Vec<Entry>> {
        let size = size_of::<FILEDESCRIPTORW>();
        let count = u32::from_le_bytes(bytes.get(..4).context("descriptor too short")?.try_into()?);
        let count = count as usize;
        if bytes.len() < 4 + count * size {
            bail!("descriptor shorter than its item count says");
        }
        (0..count)
            .map(|i| {
                // SAFETY: the length was checked above; the struct is packed so any address is fine.
                let d = unsafe {
                    bytes
                        .as_ptr()
                        .add(4 + i * size)
                        .cast::<FILEDESCRIPTORW>()
                        .read_unaligned()
                };
                let name = d.cFileName;
                let end = name.iter().position(|&u| u == 0).unwrap_or(name.len());
                let attributes = d.dwFileAttributes;
                Ok(Entry {
                    name: String::from_utf16(&name[..end]).context("bad file name")?,
                    is_dir: attributes & 0x10 != 0,
                })
            })
            .collect()
    }

    /// A relative path that stays inside the output folder.
    fn safe_relative(name: &str) -> Result<PathBuf> {
        let mut path = PathBuf::new();
        for part in name.split(['\\', '/']) {
            if part.is_empty() || part == "." || part == ".." || part.contains(':') {
                bail!("refusing the file name {name:?}");
            }
            path.push(OsStr::new(part));
        }
        Ok(path)
    }

    fn copy_stream(stream: &IStream, target: &Path) -> Result<u64> {
        let mut file = std::fs::File::create(target)
            .with_context(|| format!("cannot create {}", target.display()))?;
        let mut chunk = vec![0u8; 64 * 1024];
        let mut total = 0u64;
        loop {
            let mut got = 0u32;
            // SAFETY: the buffer and counter outlive the call.
            let hr = unsafe {
                stream.Read(
                    chunk.as_mut_ptr().cast(),
                    chunk.len() as u32,
                    Some(&mut got),
                )
            };
            hr.ok().context("reading a file stream failed")?;
            if got == 0 {
                return Ok(total);
            }
            std::io::Write::write_all(&mut file, &chunk[..got as usize])?;
            total += u64::from(got);
        }
    }

    /// Paste into `out`: returns (files, bytes, moved).
    fn paste(out: &Path) -> Result<(usize, u64, bool)> {
        // SAFETY: balanced by OleUninitialize below, after every COM object is dropped.
        unsafe { OleInitialize(None) }.context("OleInitialize failed")?;
        let result = paste_inner(out);
        // SAFETY: balances the OleInitialize above.
        unsafe { OleUninitialize() };
        result
    }

    fn paste_inner(out: &Path) -> Result<(usize, u64, bool)> {
        // SAFETY: plain call.
        let data = unsafe { OleGetClipboard() }.context("cannot read the clipboard")?;
        let descriptor_format = registered(w!("FileGroupDescriptorW"));
        let contents_format = registered(w!("FileContents"));
        let Some(descriptor) = hglobal_bytes(&data, descriptor_format) else {
            bail!("the clipboard holds no virtual files");
        };
        let effect = hglobal_bytes(&data, drop_effect_format())
            .and_then(|b| Some(u32::from_le_bytes(b.get(..4)?.try_into().ok()?)));
        std::fs::create_dir_all(out)?;
        let (mut files, mut bytes) = (0usize, 0u64);
        for (index, entry) in parse_descriptor(&descriptor)?.iter().enumerate() {
            let target = out.join(safe_relative(&entry.name)?);
            if entry.is_dir {
                std::fs::create_dir_all(&target)?;
                continue;
            }
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let request = format_etc(contents_format, index as i32, TYMED_ISTREAM.0);
            // SAFETY: we asked for a stream, so the medium holds one; we take it out of the union.
            let stream = unsafe {
                let mut medium = data
                    .GetData(&request)
                    .with_context(|| format!("no content for {}", entry.name))?;
                ManuallyDrop::take(&mut medium.u.pstm).context("no stream in the medium")?
            };
            bytes += copy_stream(&stream, &target)?;
            files += 1;
        }
        // After a cut, tell the source the files were moved so it can drop its originals.
        let mut moved = false;
        if effect == Some(DROPEFFECT_MOVE.0) {
            let request = format_etc(registered(w!("Paste Succeeded")), -1, TYMED_HGLOBAL.0);
            let medium = STGMEDIUM {
                tymed: TYMED_HGLOBAL.0 as u32,
                u: windows::Win32::System::Com::STGMEDIUM_0 {
                    hGlobal: global_from(&DROPEFFECT_MOVE.0.to_le_bytes())?,
                },
                ..Default::default()
            };
            // SAFETY: valid FORMATETC and medium; fRelease hands the memory over.
            moved = unsafe { data.SetData(&request, &medium, true) }.is_ok();
        }
        Ok((files, bytes, moved))
    }
}
