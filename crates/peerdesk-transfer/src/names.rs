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
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

/// Turn an untrusted `/`-separated name into a safe relative path, or `None`.
pub fn sanitize_relative(name: &str) -> Option<PathBuf> {
    let mut out = PathBuf::new();
    for part in name.split('/') {
        if part.is_empty() || part == "." || part == ".." {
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
