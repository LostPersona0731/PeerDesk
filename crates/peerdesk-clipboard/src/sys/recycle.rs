//! Moving files to the Recycle Bin.
//!
//! Windows cannot be told "recycle or leave it": when a file does not fit the bin
//! the shell deletes it for good and never asks (our trial with a sparse 8 TiB file
//! showed that, and the flags a progress sink sees say "recycle" anyway). So the
//! promise "never destroy anything" is kept with a safety net of hard links: before
//! the shell is asked, every file gets a second name in a hidden hold folder. If the
//! original name afterwards turns out destroyed instead of moved to the bin, the data
//! is still there under the second name and is linked back to where it was.

use std::{
    collections::hash_map::RandomState,
    fs::{self, OpenOptions},
    hash::{BuildHasher, Hasher},
    io,
    os::windows::{fs::OpenOptionsExt, io::AsRawHandle},
    path::{Component, Path, PathBuf, Prefix},
    thread,
};

use anyhow::{Context, Result, anyhow, bail};
use windows::{
    Win32::{
        Foundation::HANDLE,
        Storage::FileSystem::{
            BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_NORMAL,
            GetDriveTypeW, GetFileInformationByHandle, SetFileAttributesW,
        },
        System::{
            Com::{
                CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
                CoUninitialize,
            },
            WindowsProgramming::DRIVE_FIXED,
        },
        UI::Shell::{
            FOF_NO_UI, FOFX_RECYCLEONDELETE, FileOperation, IFileOperation,
            IFileOperationProgressSink, IShellItem, SHCreateItemFromParsingName,
        },
    },
    core::HSTRING,
};

/// More files than this in one item are not worth a safety net: the item stays.
const MAX_FILES: usize = 2000;

/// Move `paths` to the Recycle Bin, never for good, and with no window. What cannot
/// go is left where it is and named in the error (not on a fixed local drive, no
/// longer there, holds a link or junction, more than 2000 files, a drive without hard
/// links); the rest still go. If Windows destroys something instead of recycling it,
/// it is linked back to where it was and named in the error.
pub(crate) fn recycle(paths: &[PathBuf]) -> Result<()> {
    if paths.is_empty() {
        return Ok(());
    }
    let mut skipped = Vec::new();
    let mut ok = Vec::new();
    for path in paths {
        match check(path) {
            Ok(()) => ok.push(path.clone()),
            Err(why) => skipped.push(format!("{}: {why}", path.display())),
        }
    }
    let mut problems = skipped;
    if !ok.is_empty() {
        // The shell wants a COM apartment of its own, so use a short-lived thread
        // rather than whatever state the caller's thread is in.
        let result = thread::Builder::new()
            .name("peerdesk-recycle".into())
            .spawn(move || move_to_bin(&ok))
            .context("cannot start the recycle thread")?
            .join()
            .map_err(|_| anyhow!("the recycle thread panicked"))?;
        if let Err(e) = result {
            problems.push(format!("{e:#}"));
        }
    }
    if problems.is_empty() {
        Ok(())
    } else {
        bail!("not moved to the Recycle Bin: {}", problems.join("; "))
    }
}

/// Only existing things on a fixed local drive go to the bin; network and
/// removable drives have no bin, so Windows would delete there for good.
#[allow(unsafe_code)]
fn check(path: &Path) -> std::result::Result<(), &'static str> {
    if std::fs::symlink_metadata(path).is_err() {
        return Err("no longer exists");
    }
    let letter = match path.components().next() {
        Some(Component::Prefix(prefix)) => match prefix.kind() {
            Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => letter,
            _ => return Err("not on a fixed local drive"),
        },
        _ => return Err("not an absolute path on a local drive"),
    };
    let root = HSTRING::from(format!("{}:\\", letter as char));
    // SAFETY: `root` is a NUL-terminated string that outlives the call.
    if unsafe { GetDriveTypeW(&root) } == DRIVE_FIXED {
        Ok(())
    } else {
        Err("not on a fixed local drive")
    }
}

#[allow(unsafe_code)]
fn move_to_bin(paths: &[PathBuf]) -> Result<()> {
    // SAFETY: COM is initialised for this thread and undone before it ends; every COM
    // object is dropped inside `work` first.
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED)
            .ok()
            .context("cannot start COM")?;
        // One operation per path: a failure cancels everything still queued in
        // its operation, and the others should still go.
        let problems: Vec<String> = paths
            .iter()
            .filter_map(|path| {
                guarded(path)
                    .err()
                    .map(|e| format!("{}: {e:#}", path.display()))
            })
            .collect();
        CoUninitialize();
        if problems.is_empty() {
            Ok(())
        } else {
            bail!("{}", problems.join("; "))
        }
    }
}

/// Whether a file lost its original name to a real delete: it had `before` names
/// when the net was made and has fewer now. Moving it to the bin renames, so the
/// count stays; a delete for good takes one name away.
fn destroyed(before: u32, after: u32) -> bool {
    after < before
}

/// One file under the net: where it was, our second name for it, and how many names
/// it had once our link was made.
struct Held {
    original: PathBuf,
    link: PathBuf,
    names_before: u32,
}

/// The hold folder with a second name for every file of one item.
struct Net {
    dir: PathBuf,
    files: Vec<Held>,
    folders: Vec<PathBuf>,
}

/// Recycle one item with the net around it.
#[allow(unsafe_code)]
unsafe fn guarded(path: &Path) -> Result<()> {
    let net = hold(path).map_err(|why| anyhow!("{why}"))?;
    // SAFETY: COM is initialised on this thread (see `move_to_bin`).
    let moved = unsafe { work(path) };
    match (moved, release(net)) {
        (moved, Ok(())) => moved,
        (Ok(()), Err(kept)) => Err(anyhow!("{kept}")),
        (Err(e), Err(kept)) => Err(anyhow!("{e:#}; {kept}")),
    }
}

/// Every file and folder inside `path` (and `path` itself), without following links.
fn scan(path: &Path) -> std::result::Result<(Vec<PathBuf>, Vec<PathBuf>), String> {
    let mut files = Vec::new();
    let mut folders = Vec::new();
    let mut todo = vec![path.to_path_buf()];
    while let Some(next) = todo.pop() {
        let kind = fs::symlink_metadata(&next)
            .map_err(|e| format!("cannot look at {}: {e}", next.display()))?
            .file_type();
        if kind.is_symlink() {
            return Err(format!(
                "holds a link or junction ({}), so it is left alone",
                next.display()
            ));
        }
        if kind.is_dir() {
            let entries =
                fs::read_dir(&next).map_err(|e| format!("cannot read {}: {e}", next.display()))?;
            for entry in entries {
                let entry = entry.map_err(|e| format!("cannot read {}: {e}", next.display()))?;
                todo.push(entry.path());
            }
            folders.push(next);
        } else {
            files.push(next);
            if files.len() > MAX_FILES {
                return Err(format!(
                    "has more than {MAX_FILES} files, so it is left alone"
                ));
            }
        }
    }
    Ok((files, folders))
}

#[allow(unsafe_code)]
fn set_attributes(path: &Path, attributes: u32) {
    // SAFETY: the string outlives the call.
    let _ = unsafe {
        SetFileAttributesW(
            &HSTRING::from(path.as_os_str()),
            windows::Win32::Storage::FileSystem::FILE_FLAGS_AND_ATTRIBUTES(attributes),
        )
    };
}

/// How many names (hard links) the file behind `path` has.
#[allow(unsafe_code)]
fn name_count(path: &Path) -> io::Result<u32> {
    // Access 0: ask about the file without needing to read it.
    let file = OpenOptions::new().access_mode(0).open(path)?;
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: the handle stays open for the call and `info` is a valid out value.
    unsafe { GetFileInformationByHandle(HANDLE(file.as_raw_handle()), &mut info) }
        .map_err(io::Error::from)?;
    Ok(info.nNumberOfLinks)
}

/// Give every file of `path` a second name in a hidden folder next to it. On any
/// failure what was made is removed again and the reason comes back.
fn hold(path: &Path) -> std::result::Result<Net, String> {
    let (files, folders) = scan(path)?;
    let parent = path
        .parent()
        .ok_or_else(|| "has no folder to keep a safety copy of its names in".to_string())?;
    let random = RandomState::new().build_hasher().finish();
    let dir = parent.join(format!(".peerdesk-keep-{random:016x}"));
    fs::create_dir(&dir).map_err(|e| format!("cannot make a safety folder: {e}"))?;
    set_attributes(&dir, FILE_ATTRIBUTE_HIDDEN.0);
    let mut net = Net {
        dir,
        files: Vec::new(),
        folders,
    };
    for (n, original) in files.into_iter().enumerate() {
        let link = net.dir.join(n.to_string());
        let made = fs::hard_link(&original, &link)
            .and_then(|()| name_count(&link))
            .map_err(|e| format!("cannot make a safety link for {}: {e}", original.display()));
        match made {
            Ok(names_before) => net.files.push(Held {
                original,
                link,
                names_before,
            }),
            Err(why) => {
                // The link may exist even though counting failed.
                let _ = fs::remove_file(&link);
                for held in &net.files {
                    let _ = fs::remove_file(&held.link);
                }
                let _ = fs::remove_dir(&net.dir);
                return Err(why);
            }
        }
    }
    Ok(net)
}

/// After the shell is done: link back what it destroyed, drop our second names and
/// the hold folder. An error means the item could not go to the bin (and is where it
/// was) or that a hold folder had to stay.
fn release(net: Net) -> std::result::Result<(), String> {
    let mut restored = 0usize;
    let mut problems = Vec::new();
    let mut counts = Vec::new();
    for held in &net.files {
        counts.push(name_count(&held.link));
    }
    let any_destroyed = net.files.iter().zip(&counts).any(|(held, count)| {
        count
            .as_ref()
            .map_or(true, |after| destroyed(held.names_before, *after))
    });
    if any_destroyed {
        for folder in &net.folders {
            let _ = fs::create_dir_all(folder);
        }
    }
    for (held, count) in net.files.iter().zip(counts) {
        match count {
            Ok(after) if !destroyed(held.names_before, after) => {
                if let Err(e) = fs::remove_file(&held.link) {
                    problems.push(format!("cannot remove {}: {e}", held.link.display()));
                }
            }
            Ok(_) => {
                if let Some(folder) = held.original.parent() {
                    let _ = fs::create_dir_all(folder);
                }
                // `hard_link` never overwrites something that appeared meanwhile.
                match fs::hard_link(&held.link, &held.original) {
                    Ok(()) => {
                        restored += 1;
                        let _ = fs::remove_file(&held.link);
                    }
                    Err(e) => {
                        problems.push(format!("cannot put {} back: {e}", held.original.display()))
                    }
                }
            }
            Err(e) => problems.push(format!("cannot check {}: {e}", held.link.display())),
        }
    }
    if problems.is_empty() {
        if let Err(e) = fs::remove_dir(&net.dir) {
            problems.push(format!("cannot remove {}: {e}", net.dir.display()));
        }
    } else {
        set_attributes(&net.dir, FILE_ATTRIBUTE_NORMAL.0);
        problems.push(format!("what is left of it is in {}", net.dir.display()));
    }
    if !problems.is_empty() {
        Err(problems.join(", "))
    } else if restored > 0 {
        Err(format!(
            "it could not go to the Recycle Bin and is where it was ({restored} files put back)"
        ))
    } else {
        Ok(())
    }
}

#[allow(unsafe_code)]
unsafe fn work(path: &Path) -> Result<()> {
    // SAFETY: the calls below only use COM objects made here and strings that outlive them.
    unsafe {
        let operation: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL)
            .context("cannot start the file operation")?;
        // To the bin and never a window: not even Windows' own "delete for
        // good?" question, which nobody here could answer. If the shell destroys
        // the item anyway, the net in `guarded` puts it back.
        operation.SetOperationFlags(FOF_NO_UI | FOFX_RECYCLEONDELETE)?;
        let item: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(path.as_os_str()), None)
            .context("cannot open")?;
        operation
            .DeleteItem(&item, None::<&IFileOperationProgressSink>)
            .context("cannot queue")?;
        operation
            .PerformOperations()
            .context("the Recycle Bin move failed")?;
        if operation.GetAnyOperationsAborted()?.as_bool() {
            bail!("it could not go to the Recycle Bin and stays where it is");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::os::windows::fs::MetadataExt;

    use super::*;
    use crate::testutil::TempDir;

    fn holds_in(dir: &Path) -> Vec<String> {
        fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with(".peerdesk-keep-"))
            .collect()
    }

    #[test]
    fn a_lost_name_means_the_file_was_destroyed() {
        assert!(!destroyed(2, 2));
        assert!(!destroyed(2, 3));
        assert!(destroyed(2, 1));
        assert!(destroyed(3, 2));
    }

    #[test]
    fn missing_and_relative_paths_are_skipped_and_named() {
        assert!(recycle(&[]).is_ok());
        let dir = TempDir::new();
        let missing = dir.path().join("gone.txt");
        let error = recycle(&[missing.clone(), PathBuf::from("relative.txt")]).unwrap_err();
        let text = format!("{error:#}");
        assert!(text.contains("gone.txt: no longer exists"), "{text}");
        assert!(text.contains("relative.txt"), "{text}");
    }

    #[test]
    fn the_net_leaves_nothing_behind_when_the_shell_does_nothing() {
        let dir = TempDir::new();
        dir.write("item/a.txt", b"a");
        dir.write("item/sub/b.txt", b"b");
        let item = dir.path().join("item");
        let net = hold(&item).unwrap();
        assert_eq!(net.files.len(), 2);
        assert!(net.files.iter().all(|held| held.names_before == 2));
        // The shell "failed": nothing moved, so nothing is destroyed.
        release(net).unwrap();
        assert!(item.join("a.txt").exists() && item.join("sub/b.txt").exists());
        assert!(holds_in(dir.path()).is_empty());
    }

    #[test]
    fn the_net_links_back_what_was_destroyed() {
        let dir = TempDir::new();
        dir.write("item/a.txt", b"a");
        dir.write("item/sub/b.txt", b"b");
        let item = dir.path().join("item");
        let net = hold(&item).unwrap();
        // The shell "deleted for good".
        fs::remove_dir_all(&item).unwrap();
        let text = release(net).unwrap_err();
        assert!(text.contains("is where it was"), "{text}");
        assert_eq!(fs::read(item.join("a.txt")).unwrap(), b"a");
        assert_eq!(fs::read(item.join("sub/b.txt")).unwrap(), b"b");
        assert!(holds_in(dir.path()).is_empty());
    }

    #[test]
    fn items_with_too_many_files_are_left_alone() {
        let dir = TempDir::new();
        dir.write("many/0.txt", b"x");
        for n in 0..=MAX_FILES {
            fs::write(dir.path().join("many").join(format!("f{n}")), b"").unwrap();
        }
        let many = dir.path().join("many");
        assert!(hold(&many).is_err());
        assert!(holds_in(dir.path()).is_empty());
    }

    /// Puts a (tiny, unique) file in the real Recycle Bin, so it is not run in CI.
    #[test]
    #[ignore = "adds an entry to the real Recycle Bin"]
    fn real_recycle_moves_a_file_and_a_folder_to_the_bin() {
        let dir = TempDir::new();
        dir.write("peerdesk-recycle-test/inner.txt", b"x");
        dir.write("peerdesk-recycle-test/sub/deep.txt", b"z");
        dir.write("peerdesk-recycle-test.txt", b"y");
        let folder = dir.path().join("peerdesk-recycle-test");
        let file = dir.path().join("peerdesk-recycle-test.txt");
        recycle(&[folder.clone(), file.clone()]).unwrap();
        assert!(!folder.exists());
        assert!(!file.exists());
        assert!(holds_in(dir.path()).is_empty());
    }

    /// A folder with a junction inside is not touched at all: the shell could follow
    /// the junction and recycle (or destroy) what it points to.
    #[test]
    #[ignore = "makes a junction and calls the real shell"]
    fn real_recycle_refuses_a_folder_with_a_junction() {
        let dir = TempDir::new();
        dir.write("outer/real.txt", b"r");
        dir.write("target/precious.txt", b"p");
        let outer = dir.path().join("outer");
        let junction = outer.join("link");
        let status = std::process::Command::new("cmd")
            .arg("/c")
            .arg("mklink")
            .arg("/J")
            .arg(&junction)
            .arg(dir.path().join("target"))
            .output()
            .expect("cmd runs");
        assert!(status.status.success(), "{status:?}");
        let result = recycle(std::slice::from_ref(&outer));
        let there = outer.join("real.txt").exists()
            && junction.exists()
            && dir.path().join("target/precious.txt").exists();
        // Remove the junction itself, never what it points to.
        let _ = fs::remove_dir(&junction);
        let text = format!("{:#}", result.unwrap_err());
        assert!(text.contains("junction"), "{text}");
        assert!(there, "something was touched: {text}");
        assert!(holds_in(dir.path()).is_empty());
    }

    /// A file far bigger than the Recycle Bin can take, made without using disk space
    /// (an NTFS sparse file). Windows deletes such a file for good without asking (a
    /// plain `recycle` used to return Ok with the file gone); the net of hard links
    /// must bring it back, with an error that names it.
    #[test]
    #[ignore = "makes a huge sparse file and calls the real shell"]
    #[allow(unsafe_code)]
    fn real_recycle_brings_back_a_file_too_big_for_the_bin() {
        use std::os::windows::ffi::OsStrExt;

        use windows::{
            Win32::{
                Storage::FileSystem::GetCompressedFileSizeW,
                System::{IO::DeviceIoControl, Ioctl::FSCTL_SET_SPARSE},
            },
            core::PCWSTR,
        };

        const FILE_ATTRIBUTE_SPARSE_FILE: u32 = 0x200;
        const TIB: u64 = 1 << 40;

        let dir = TempDir::new();
        let big = dir.path().join("peerdesk-too-big-for-the-bin.bin");
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .share_mode(0)
            .open(&big)
            .unwrap();
        let mut returned = 0u32;
        // SAFETY: the handle is open for the whole call; no buffers are used.
        unsafe {
            DeviceIoControl(
                HANDLE(file.as_raw_handle()),
                FSCTL_SET_SPARSE,
                None,
                0,
                None,
                0,
                Some(&mut returned),
                None,
            )
        }
        .expect("this volume cannot make sparse files");
        assert_ne!(
            file.metadata().unwrap().file_attributes() & FILE_ATTRIBUTE_SPARSE_FILE,
            0,
            "the file is not sparse"
        );
        // Largest size the volume accepts: 8 TiB, else one TiB less each time.
        let size = (2..=8)
            .rev()
            .map(|n| n * TIB)
            .find(|size| file.set_len(*size).is_ok())
            .expect("the volume refuses files above 1 TiB");
        drop(file);
        let allocated = |path: &Path| {
            let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
            // SAFETY: `wide` is NUL-terminated and outlives the call.
            unsafe { GetCompressedFileSizeW(PCWSTR(wide.as_ptr()), None) }
        };
        assert!(allocated(&big) < 1 << 20, "not sparse-small before");

        let result = recycle(std::slice::from_ref(&big));
        // Look at everything first, then clean up whatever happened.
        let length = fs::metadata(&big).map(|m| m.len());
        let on_disk = big.exists().then(|| allocated(&big));
        let names = name_count(&big).ok();
        let holds = holds_in(dir.path());
        let _ = fs::remove_file(&big);
        eprintln!("size {size}, names after {names:?}, result {result:?}");

        let text = format!("{:#}", result.unwrap_err());
        assert!(text.contains("peerdesk-too-big-for-the-bin.bin"), "{text}");
        assert_eq!(length.unwrap(), size, "the file did not come back: {text}");
        assert!(on_disk.unwrap() < 1 << 20, "no longer small on disk");
        assert!(holds.is_empty(), "left a hold folder: {holds:?}");
    }
}
