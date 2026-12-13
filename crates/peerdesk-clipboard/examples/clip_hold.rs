//! Holds a folder's files on the clipboard as virtual files, the way the app
//! does for files copied on the other computer, and prints what happens.
//!
//! ```text
//! clip_hold [--cut] [--delay <ms>] [--trace] <folder> [seconds]
//! ```
//!
//! `--delay` makes `fetch` wait that many milliseconds before it returns, like a slow
//! transfer would. `--trace` prints every question a paste target asks to stderr.
//!
//! One line per event: `offered <files>`, `fetch <id>`, `pasted <id> moved=<bool>`,
//! `copied cut=<bool> <paths>`, `replaced`. Stays for `seconds` (default 60), then takes
//! the files off the clipboard again.

use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use peerdesk_clipboard::{ClipFiles, Copied, Events, RemoteFile};

struct Printer {
    folder: PathBuf,
    delay: Duration,
}

impl Events for Printer {
    fn copied(&self, copied: Copied) {
        println!("copied cut={} {:?}", copied.cut, copied.paths);
    }

    fn replaced(&self) {
        println!("replaced");
    }

    fn fetch(&self, id: u64) -> anyhow::Result<PathBuf> {
        println!("fetch {id}");
        std::thread::sleep(self.delay);
        Ok(self.folder.clone())
    }

    fn pasted(&self, id: u64, moved: bool) {
        println!("pasted {id} moved={moved}");
    }
}

fn list(root: &Path, dir: &Path, out: &mut Vec<RemoteFile>) -> std::io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if path.is_dir() {
            list(root, &path, out)?;
        } else if let Ok(rel) = path.strip_prefix(root) {
            let name = rel
                .components()
                .map(|c| c.as_os_str().to_string_lossy())
                .collect::<Vec<_>>()
                .join("/");
            out.push(RemoteFile {
                name,
                size: entry.metadata()?.len(),
            });
        }
    }
    Ok(())
}

fn main() -> anyhow::Result<()> {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let cut = args.first().map(String::as_str) == Some("--cut");
    if cut {
        args.remove(0);
    }
    let mut delay = Duration::ZERO;
    if args.first().map(String::as_str) == Some("--delay") {
        let ms = args.get(1).and_then(|s| s.parse::<u64>().ok());
        let Some(ms) = ms else {
            anyhow::bail!("--delay needs a number of milliseconds");
        };
        delay = Duration::from_millis(ms);
        args.drain(..2);
    }
    if args.first().map(String::as_str) == Some("--trace") {
        args.remove(0);
        tracing_subscriber::fmt()
            .with_max_level(tracing::Level::TRACE)
            .with_writer(std::io::stderr)
            .with_thread_ids(true)
            .with_ansi(false)
            .init();
    }
    let Some(folder) = args.first().map(PathBuf::from) else {
        anyhow::bail!("usage: clip_hold [--cut] [--delay <ms>] [--trace] <folder> [seconds]");
    };
    let seconds: u64 = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(60);
    let mut files = Vec::new();
    list(&folder, &folder, &mut files)?;
    files.sort_by(|a, b| a.name.cmp(&b.name));
    let clip = ClipFiles::start(Arc::new(Printer { folder, delay }))?;
    let count = files.len();
    clip.offer(1, files, cut)?;
    println!("offered {count}");
    std::thread::sleep(Duration::from_secs(seconds));
    drop(clip);
    println!("done");
    Ok(())
}
