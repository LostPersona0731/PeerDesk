//! The list of entries a paste target sees: files plus the folders they sit
//! in. Pure code, so it is tested without a clipboard.

use std::collections::HashSet;

use crate::RemoteFile;

/// Longest name Windows allows in a file descriptor (260 UTF-16 units with the NUL).
pub(crate) const MAX_NAME_UNITS: usize = 259;

/// One line of the "FileGroupDescriptorW" list. The index of an entry in the
/// list is the `lindex` a paste target uses to ask for its content.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Entry {
    /// Relative path with '\\' separators.
    pub name: String,
    pub size: u64,
    pub is_dir: bool,
}

/// Turn the announced names into the entry list: every folder that appears in a
/// name gets an entry of its own, before the entries inside it. A name that ends
/// in '/' is a folder with nothing in it. Those whose name cannot be shown (too
/// long, or not a plain relative path) are skipped.
pub(crate) fn layout(files: &[RemoteFile]) -> Vec<Entry> {
    let mut out = Vec::new();
    let mut dirs: HashSet<String> = HashSet::new();
    for file in files {
        let plain = file.name.strip_suffix('/');
        let Some(name) = backslash_name(plain.unwrap_or(&file.name)) else {
            tracing::warn!(name = %file.name, "skipping a file whose name cannot go on the clipboard");
            continue;
        };
        // Parents come first because shorter prefixes are met first.
        for (i, ch) in name.char_indices() {
            if ch == '\\' && dirs.insert(name[..i].to_owned()) {
                out.push(Entry {
                    name: name[..i].to_owned(),
                    size: 0,
                    is_dir: true,
                });
            }
        }
        if plain.is_none() {
            out.push(Entry {
                name,
                size: file.size,
                is_dir: false,
            });
        } else if dirs.insert(name.clone()) {
            out.push(Entry {
                name,
                size: 0,
                is_dir: true,
            });
        }
    }
    out
}

/// The entries that lie in no folder: what was copied.
pub(crate) fn tops(entries: &[Entry]) -> impl Iterator<Item = &str> {
    entries
        .iter()
        .map(|e| e.name.as_str())
        .filter(|n| !n.contains('\\'))
}

/// Whether a relative name with '/' separators fits on the clipboard. One that
/// does not is missing from a paste, so the caller asks before it offers.
pub(crate) fn fits(name: &str) -> bool {
    backslash_name(name).is_some()
}

/// The name with '\\' separators, or `None` when it does not fit a descriptor
/// or is not a plain relative path. The caller has already checked names; this
/// is a last safety net because the name ends up in a path on disk.
fn backslash_name(name: &str) -> Option<String> {
    let name = name.replace('/', "\\");
    if name.encode_utf16().count() > MAX_NAME_UNITS {
        return None;
    }
    let plain = name
        .split('\\')
        .all(|part| !part.is_empty() && part != "." && part != ".." && !part.contains([':', '\0']));
    plain.then_some(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(name: &str, size: u64) -> RemoteFile {
        RemoteFile {
            name: name.to_owned(),
            size,
        }
    }

    fn shape(entries: &[Entry]) -> Vec<(&str, u64, bool)> {
        entries
            .iter()
            .map(|e| (e.name.as_str(), e.size, e.is_dir))
            .collect()
    }

    #[test]
    fn nested_folders_come_before_their_files() {
        let list = layout(&[
            file("a.txt", 1),
            file("dir/b.txt", 2),
            file("dir/sub/c.txt", 3),
            file("dir/d.txt", 4),
            file("other/e.txt", 5),
        ]);
        assert_eq!(
            shape(&list),
            vec![
                ("a.txt", 1, false),
                ("dir", 0, true),
                ("dir\\b.txt", 2, false),
                ("dir\\sub", 0, true),
                ("dir\\sub\\c.txt", 3, false),
                ("dir\\d.txt", 4, false),
                ("other", 0, true),
                ("other\\e.txt", 5, false),
            ]
        );
    }

    #[test]
    fn a_name_ending_in_a_slash_is_an_empty_folder() {
        let list = layout(&[
            file("alone/", 0),
            file("d/a.txt", 1),
            file("d/hollow/", 0),
            file("/", 0),
            file("x//", 0),
        ]);
        assert_eq!(
            shape(&list),
            vec![
                ("alone", 0, true),
                ("d", 0, true),
                ("d\\a.txt", 1, false),
                ("d\\hollow", 0, true),
            ]
        );
        assert_eq!(tops(&list).collect::<Vec<_>>(), ["alone", "d"]);
    }

    #[test]
    fn deep_file_emits_every_missing_parent_once() {
        let list = layout(&[file("a/b/c/f", 7), file("a/b/g", 8)]);
        assert_eq!(
            shape(&list),
            vec![
                ("a", 0, true),
                ("a\\b", 0, true),
                ("a\\b\\c", 0, true),
                ("a\\b\\c\\f", 7, false),
                ("a\\b\\g", 8, false),
            ]
        );
    }

    #[test]
    fn overlong_name_is_skipped_but_the_limit_itself_fits() {
        let fits = "x".repeat(MAX_NAME_UNITS);
        let too_long = "y".repeat(MAX_NAME_UNITS + 1);
        let list = layout(&[file(&too_long, 1), file(&fits, 2)]);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].name, fits);
        // The slash becomes a backslash of the same width, so the limit is on units.
        let folder = format!("{}/{}", "d".repeat(100), "f".repeat(MAX_NAME_UNITS - 101));
        assert_eq!(layout(&[file(&folder, 1)]).len(), 2);
        let folder = format!("{}/{}", "d".repeat(100), "f".repeat(MAX_NAME_UNITS - 100));
        assert!(layout(&[file(&folder, 1)]).is_empty());
    }

    #[test]
    fn name_length_counts_utf16_units() {
        // Each of these is one char but two UTF-16 units.
        let name = "\u{1F600}".repeat(130);
        assert!(layout(&[file(&name, 1)]).is_empty());
        let name = "\u{1F600}".repeat(129);
        assert_eq!(layout(&[file(&name, 1)]).len(), 1);
    }

    #[test]
    fn unsafe_names_are_skipped() {
        let list = layout(&[
            file("../x", 1),
            file("a/../x", 1),
            file("c:/x", 1),
            file("", 1),
            file("a//b", 1),
            file("ok", 1),
        ]);
        assert_eq!(shape(&list), vec![("ok", 1, false)]);
    }

    #[test]
    fn big_sizes_are_kept_whole() {
        let size = (5u64 << 32) + 123;
        assert_eq!(layout(&[file("big.bin", size)])[0].size, size);
    }
}
