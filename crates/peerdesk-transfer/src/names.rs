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
    walk(path, &base, out)
}

fn walk(path: &Path, name: &str, out: &mut Vec<(String, PathBuf)>) -> Result<()> {
    let meta = std::fs::symlink_metadata(path).with_context(|| format!("{}", path.display()))?;
    if meta.is_dir() {
        let mut children: Vec<_> = std::fs::read_dir(path)
            .with_context(|| format!("listing {}", path.display()))?
            .collect::<std::io::Result<_>>()?;
        children.sort_by_key(|e| e.file_name());
        for child in children {
            let child_name = format!("{name}/{}", child.file_name().to_string_lossy());
            walk(&child.path(), &child_name, out)?;
        }
    } else if meta.is_file() {
        out.push((name.to_string(), path.to_path_buf()));
    }
    // Symlinks and special files are skipped on purpose.
    Ok(())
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
/// U+202E "x\u{202E}fdp.exe" reads as "xexe.pdf" in a file list.
fn is_hidden_mark(c: char) -> bool {
    matches!(c,
        '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{FEFF}')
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
