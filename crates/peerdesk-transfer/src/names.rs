//! File name handling. Names in an offer come from the remote peer and must be
//! treated as hostile: no absolute paths, no `..`, no Windows device names.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

/// Walk `path` (file or folder) and collect `(relative name, absolute path)`.
pub(crate) fn collect(path: &Path, out: &mut Vec<(String, PathBuf)>) -> Result<()> {
    let base = path
        .file_name()
        .with_context(|| format!("{} has no file name", path.display()))?
        .to_string_lossy()
        .into_owned();
    walk(path, &base, out, &mut Vec::new(), usize::MAX).map(drop)
}

/// Stops early once `out` and `hollow` hold more than `max` (the caller
/// checks). Folders with nothing in them go into `hollow`, by name. Returns
/// whether all that is there went into the two: links and special files do not.
fn walk(
    path: &Path,
    name: &str,
    out: &mut Vec<(String, PathBuf)>,
    hollow: &mut Vec<String>,
    max: usize,
) -> Result<bool> {
    let meta = std::fs::symlink_metadata(path).with_context(|| format!("{}", path.display()))?;
    if meta.is_dir() {
        let mut whole = true;
        let mut children: Vec<_> = std::fs::read_dir(path)
            .with_context(|| format!("listing {}", path.display()))?
            .collect::<std::io::Result<_>>()?;
        children.sort_by_key(|e| e.file_name());
        if children.is_empty() {
            hollow.push(name.to_string());
        }
        for child in children {
            if out.len() + hollow.len() > max {
                break;
            }
            let child_name = format!("{name}/{}", child.file_name().to_string_lossy());
            whole &= walk(&child.path(), &child_name, out, hollow, max)?;
        }
        Ok(whole)
    } else if meta.is_file() {
        out.push((name.to_string(), path.to_path_buf()));
        Ok(true)
    } else {
        // Symlinks and special files are skipped on purpose.
        Ok(false)
    }
}

/// What [`list_limited`] found.
#[derive(Debug, PartialEq, Eq)]
pub enum Listing {
    /// Every file, as `prepare` would offer it, and the names of the folders
    /// with nothing in them, which an offer cannot carry.
    Files(Vec<crate::Entry>, Vec<String>),
    /// More files and empty folders than the limit; the walk stopped early.
    TooMany,
}

/// The files under `paths` with the relative names and sizes `prepare` would
/// put in an offer, without hashing anything. Gives up as soon as there are
/// more than `max` files and empty folders, so copying a whole drive does not walk it.
pub fn list_limited(paths: &[PathBuf], max: usize) -> Result<Listing> {
    list(paths, max).map(|(listing, _)| listing)
}

/// Whether `paths` hold exactly `entries` and the empty folders `hollow` now:
/// nothing added, gone or of another size since they were listed, and nothing
/// a listing leaves out. To be asked before the originals of files that were
/// sent are taken away.
pub fn still_exactly(
    paths: &[PathBuf],
    entries: &[crate::Entry],
    hollow: &[String],
) -> Result<bool> {
    let (listing, whole) = list(paths, entries.len() + hollow.len())?;
    Ok(whole && matches!(listing, Listing::Files(f, h) if f == entries && h == hollow))
}

/// The files, and whether they are all that is there (see [`walk`]).
fn list(paths: &[PathBuf], max: usize) -> Result<(Listing, bool)> {
    let mut files = Vec::new();
    let mut hollow = Vec::new();
    let mut whole = true;
    for path in paths {
        let path =
            std::path::absolute(path).with_context(|| format!("resolving {}", path.display()))?;
        let base = path
            .file_name()
            .with_context(|| format!("{} has no file name", path.display()))?
            .to_string_lossy()
            .into_owned();
        whole &= walk(&path, &base, &mut files, &mut hollow, max)?;
        if files.len() + hollow.len() > max {
            return Ok((Listing::TooMany, whole));
        }
    }
    let mut entries = Vec::with_capacity(files.len());
    for (name, path) in files {
        let size = std::fs::metadata(&path)
            .with_context(|| format!("reading {}", path.display()))?
            .len();
        entries.push(crate::Entry { name, size });
    }
    Ok((Listing::Files(entries, hollow), whole))
}

const RESERVED: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9", "CONIN$",
    "CONOUT$", "COM¹", "COM²", "COM³", "LPT¹", "LPT²", "LPT³",
];

/// One name on NTFS is at most 255 UTF-16 code units.
const MAX_PART_UNITS: usize = 255;
const MAX_PARTS: usize = 32;
const MAX_NAME_CHARS: usize = 1024;

/// Zero-width and direction-control characters. They are invisible, so with
/// U+202E "x\u{202E}fdp.exe" reads as "xexe.pdf" in a file list. The two
/// joiners, U+200C and U+200D, are not among them: Persian, Hindi and many
/// emoji are written with them, and they do not change the order of a name.
fn is_hidden_mark(c: char) -> bool {
    matches!(c,
        '\u{200B}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}'
        | '\u{2066}'..='\u{2069}' | '\u{FEFF}')
}

/// A file cannot be offered because the other side would not save it under
/// its name (see [`sanitize_relative`]): too long, or a character in it that
/// is hidden or that Windows does not allow.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BadName(
    /// The file's own name, fit to be shown (see [`shown`]).
    pub String,
);

impl std::fmt::Display for BadName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "bad file name: {}", self.0)
    }
}

impl std::error::Error for BadName {}

/// The last part of a relative name, fit to be shown: not endless, and with
/// what is hidden in it made visible.
pub fn shown(name: &str) -> String {
    const MAX: usize = 80;
    let last = name.rsplit('/').next().unwrap_or(name);
    let mut out: String = last
        .chars()
        .take(MAX)
        .map(|c| match is_hidden_mark(c) || c.is_control() {
            true => '\u{FFFD}',
            false => c,
        })
        .collect();
    if last.chars().count() > MAX {
        out.push('…');
    }
    out
}

/// Turn an untrusted `/`-separated name into a safe relative path, or `None`.
pub fn sanitize_relative(name: &str) -> Option<PathBuf> {
    if name.chars().count() > MAX_NAME_CHARS || name.split('/').count() > MAX_PARTS {
        return None;
    }
    let mut out = PathBuf::new();
    for part in name.split('/') {
        if part.is_empty() || part == "." || part == ".." {
            return None;
        }
        if part.encode_utf16().count() > MAX_PART_UNITS || part.chars().any(is_hidden_mark) {
            return None;
        }
        if part
            .chars()
            .any(|c| c.is_control() || matches!(c, '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|'))
        {
            return None;
        }
        if part.ends_with('.') || part.ends_with(' ') {
            return None;
        }
        let stem = part.split('.').next().unwrap_or(part).to_ascii_uppercase();
        if RESERVED.contains(&stem.as_str()) {
            return None;
        }
        out.push(part);
    }
    (!out.as_os_str().is_empty()).then_some(out)
}

/// `a.txt` -> `a (1).txt` -> `a (2).txt` ... until the path is free.
pub(crate) fn unique_path(path: &Path) -> PathBuf {
    if !path.exists() {
        return path.to_path_buf();
    }
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let ext = path
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();
    (1..)
        .map(|n| path.with_file_name(format!("{stem} ({n}){ext}")))
        .find(|p| !p.exists())
        .expect("infinite iterator")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listing_matches_what_prepare_collects_and_stops_early() {
        let dir = std::env::temp_dir().join(format!("pd-list-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("t/sub")).unwrap();
        std::fs::write(dir.join("t/b.txt"), b"bb").unwrap();
        std::fs::write(dir.join("t/sub/a.txt"), b"a").unwrap();
        std::fs::write(dir.join("single.bin"), b"12345").unwrap();
        let paths = vec![dir.join("t"), dir.join("single.bin")];

        let mut collected = Vec::new();
        for p in &paths {
            collect(p, &mut collected).unwrap();
        }
        let names: Vec<_> = collected.iter().map(|(n, _)| n.clone()).collect();
        let Listing::Files(files, hollow) = list_limited(&paths, 10).unwrap() else {
            panic!("expected files");
        };
        assert!(hollow.is_empty());
        assert_eq!(
            files.iter().map(|f| f.name.clone()).collect::<Vec<_>>(),
            names
        );
        assert_eq!(
            files.iter().map(|f| f.size).collect::<Vec<_>>(),
            vec![2, 1, 5]
        );
        // Exactly at the limit is fine, one more is too many.
        assert!(matches!(
            list_limited(&paths, 3).unwrap(),
            Listing::Files(..)
        ));
        assert_eq!(list_limited(&paths, 2).unwrap(), Listing::TooMany);
        // Empty folders are named, and count too.
        std::fs::create_dir_all(dir.join("t/z/hollow")).unwrap();
        std::fs::create_dir(dir.join("alone")).unwrap();
        let more = [paths.clone(), vec![dir.join("alone")]].concat();
        let Listing::Files(files, hollow) = list_limited(&more, 5).unwrap() else {
            panic!("expected files");
        };
        assert_eq!(files.len(), 3);
        assert_eq!(hollow, ["t/z/hollow", "alone"]);
        assert_eq!(list_limited(&more, 4).unwrap(), Listing::TooMany);
        // An empty file is a file.
        std::fs::write(dir.join("zero.txt"), b"").unwrap();
        let Listing::Files(files, _) = list_limited(&[dir.join("zero.txt")], 5).unwrap() else {
            panic!("expected files");
        };
        assert_eq!((files[0].name.as_str(), files[0].size), ("zero.txt", 0));
        // A path that is gone is an error, not an empty list.
        assert!(list_limited(&[dir.join("missing")], 10).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_traversal_and_absolute() {
        for bad in [
            "../x",
            "a/../../x",
            "/etc/passwd",
            "C:/Windows/x",
            "a\\..\\b",
            "",
            "a//b",
            "./a",
            "CON",
            "nul.txt",
            "a/LPT1.log",
            "trailing.",
            "trailing ",
            "a\u{0}b",
        ] {
            assert_eq!(sanitize_relative(bad), None, "{bad:?} should be rejected");
        }
    }

    #[test]
    fn rejects_hidden_marks_and_extra_device_names() {
        for bad in [
            "x\u{202E}fdp.exe",
            "a/b\u{200B}c",
            "\u{200E}a",
            "a\u{200F}b",
            "\u{FEFF}a",
            "a\u{2066}b",
            "CONIN$",
            "conout$.txt",
            "COM\u{B9}",
            "lpt\u{B3}.txt",
        ] {
            assert_eq!(sanitize_relative(bad), None, "{bad:?} should be rejected");
        }
    }

    #[test]
    fn limits_part_length_and_depth() {
        assert!(sanitize_relative(&"a".repeat(255)).is_some());
        assert_eq!(sanitize_relative(&"a".repeat(256)), None);
        // 128 chars of U+1F600 are 256 UTF-16 units.
        assert_eq!(sanitize_relative(&"\u{1F600}".repeat(128)), None);
        assert!(sanitize_relative(&["d"; 32].join("/")).is_some());
        assert_eq!(sanitize_relative(&["d"; 33].join("/")), None);
        let long = vec!["a".repeat(200); 6].join("/");
        assert_eq!(sanitize_relative(&long), None);
        assert!(sanitize_relative("a/b/c/d.txt").is_some());
    }

    #[test]
    fn accepts_normal_names() {
        assert_eq!(
            sanitize_relative("fotoğraflar/2026/şubat.jpg"),
            Some(PathBuf::from("fotoğraflar").join("2026").join("şubat.jpg"))
        );
        assert_eq!(sanitize_relative("console.log"), Some("console.log".into()));
        // Persian with a zero-width non-joiner, an emoji held by joiners.
        for name in [
            "نامه\u{200C}ها.pdf",
            "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}.png",
        ] {
            assert_eq!(sanitize_relative(name), Some(name.into()));
        }
    }

    #[test]
    fn a_refused_name_is_shown_with_what_is_hidden_in_it() {
        assert_eq!(shown("a/b/x\u{202E}fdp.exe"), "x\u{FFFD}fdp.exe");
        assert_eq!(shown("tab\there"), "tab\u{FFFD}here");
        let long = shown(&"ş".repeat(300));
        assert_eq!(long.chars().count(), 81);
        assert!(long.ends_with('…'));
    }

    #[test]
    fn originals_that_changed_or_were_not_sent_whole_are_noticed() {
        let dir = std::env::temp_dir().join(format!("pd-same-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("t/sub")).unwrap();
        std::fs::write(dir.join("t/sub/a.txt"), b"a").unwrap();
        std::fs::write(dir.join("one.bin"), b"12345").unwrap();
        let paths = vec![dir.join("t"), dir.join("one.bin")];
        let Listing::Files(sent, _) = list_limited(&paths, 10).unwrap() else {
            panic!("expected files");
        };
        assert!(still_exactly(&paths, &sent, &[]).unwrap());

        // A file added to a folder since then, or one that grew.
        std::fs::write(dir.join("t/new.txt"), b"n").unwrap();
        assert!(!still_exactly(&paths, &sent, &[]).unwrap());
        std::fs::remove_file(dir.join("t/new.txt")).unwrap();
        std::fs::write(dir.join("one.bin"), b"123456").unwrap();
        assert!(!still_exactly(&paths, &sent, &[]).unwrap());
        std::fs::write(dir.join("one.bin"), b"54321").unwrap();
        assert!(still_exactly(&paths, &sent, &[]).unwrap());

        // An empty folder that was not announced, inside or by itself.
        std::fs::create_dir(dir.join("t/empty")).unwrap();
        assert!(!still_exactly(&paths, &sent, &[]).unwrap());
        assert!(still_exactly(&paths, &sent, &["t/empty".into()]).unwrap());
        std::fs::remove_dir(dir.join("t/empty")).unwrap();
        assert!(!still_exactly(&paths, &sent, &["t/empty".into()]).unwrap());
        std::fs::create_dir(dir.join("alone")).unwrap();
        let more = [paths.clone(), vec![dir.join("alone")]].concat();
        assert!(!still_exactly(&more, &sent, &[]).unwrap());
        assert!(still_exactly(&more, &sent, &["alone".into()]).unwrap());

        // One that is gone is an error, not a yes.
        std::fs::remove_file(dir.join("one.bin")).unwrap();
        assert!(still_exactly(&paths, &sent, &[]).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unique_path_skips_existing() {
        let dir = std::env::temp_dir().join(format!("pd-names-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let a = dir.join("a.txt");
        std::fs::write(&a, b"x").unwrap();
        assert_eq!(unique_path(&a), dir.join("a (1).txt"));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
