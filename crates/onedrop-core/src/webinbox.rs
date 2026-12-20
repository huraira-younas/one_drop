//! Files that arrive from a browser (the One Drop website). The app's web
//! view receives them over WebRTC and hands the bytes to Rust, which writes
//! them here under the same rules as files from another app:
//!
//! - every path is cleaned with [`sanitize_rel_path`], so nothing lands
//!   outside the save folder;
//! - a top-level folder is always a new one (`Photos`, `Photos (1)`, ...), so
//!   a sender cannot add files to a folder that was already there;
//! - a file is written to `.onedrop-partial/` first and gets its real name
//!   only once all of it arrived, without ever replacing an existing file;
//! - finished files are marked as downloaded, so the system checks them
//!   before they run.

use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, ensure};

use crate::fsio::{create_unique_dir, mark_downloaded, rename_unique};
use crate::proto::path::sanitize_rel_path;
use crate::receive::{PARTIAL_DIR, SPACE_MARGIN};

/// One transfer from a browser.
pub struct WebInbox {
    save_dir: PathBuf,
    /// Top-level folder as sent → the folder made for it.
    tops: HashMap<String, String>,
    first: Option<PathBuf>,
    /// Bytes still allowed: what the user accepted.
    left: u64,
}

/// One file being written.
pub struct WebFile {
    file: File,
    part: PathBuf,
    dest: PathBuf,
    size: u64,
    written: u64,
}

impl WebInbox {
    /// A transfer of `total` bytes, the size the user accepted. Refused when
    /// the save folder's disk has no room for it.
    pub fn new(save_dir: &Path, total: u64) -> Result<Self> {
        fs::create_dir_all(save_dir.join(PARTIAL_DIR))
            .with_context(|| format!("creating {}", save_dir.display()))?;
        if let Ok(free) = fs4::available_space(save_dir) {
            ensure!(
                free >= total.saturating_add(SPACE_MARGIN),
                "Not enough free space in {}",
                save_dir.display()
            );
        }
        Ok(Self {
            save_dir: save_dir.to_path_buf(),
            tops: HashMap::new(),
            first: None,
            left: total,
        })
    }

    /// Starts the file at `rel` ("photo.jpg" or "Photos/2026/a.jpg").
    pub fn file(&mut self, rel: &str, size: u64) -> Result<WebFile> {
        ensure!(size <= self.left, "the sender sent more than it offered");
        self.left -= size;
        let parts = sanitize_rel_path(rel).map_err(|e| anyhow!("bad file name {rel:?}: {e}"))?;
        let dest = if parts.len() == 1 {
            self.save_dir.join(not_partial(&parts[0]))
        } else {
            let sent = parts[0].clone();
            let top = match self.tops.get(&sent) {
                Some(top) => top.clone(),
                None => {
                    let made = create_unique_dir(&self.save_dir, not_partial(&sent))
                        .with_context(|| format!("creating a folder for {sent}"))?;
                    mark_downloaded(&self.save_dir.join(&made));
                    self.tops.insert(sent, made.clone());
                    made
                }
            };
            let folder = self.save_dir.join(&top);
            self.first.get_or_insert_with(|| folder.clone());
            let mut dest = folder;
            for p in &parts[1..] {
                dest.push(p);
            }
            if let Some(parent) = dest.parent() {
                fs::create_dir_all(parent)
                    .with_context(|| format!("creating {}", parent.display()))?;
            }
            dest
        };
        let part = self
            .save_dir
            .join(PARTIAL_DIR)
            .join(format!("web-{:016x}.part", unique_number()));
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&part)
            .with_context(|| format!("creating {}", part.display()))?;
        Ok(WebFile {
            file,
            part,
            dest,
            size,
            written: 0,
        })
    }

    /// Notes where a finished file went (see [`WebFile::close`]).
    pub fn saved(&mut self, at: &Path) {
        self.first.get_or_insert_with(|| at.to_path_buf());
    }

    /// Where the transfer went: its first file, or its first folder.
    pub fn finish(self) -> Option<PathBuf> {
        self.first
    }
}

/// A number for a partial file's name; `create_new` catches a clash.
fn unique_number() -> u64 {
    use std::hash::{BuildHasher, Hasher};
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNT: AtomicU64 = AtomicU64::new(0);
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u64(COUNT.fetch_add(1, Ordering::Relaxed));
    h.finish()
}

/// The partial-download folder's name is taken.
fn not_partial(name: &str) -> &str {
    if name.eq_ignore_ascii_case(PARTIAL_DIR) {
        &name[1..]
    } else {
        name
    }
}

impl WebFile {
    pub fn write(&mut self, data: &[u8]) -> Result<()> {
        ensure!(
            self.written + data.len() as u64 <= self.size,
            "the sender sent more than the file's size"
        );
        self.file
            .write_all(data)
            .with_context(|| format!("writing {}", self.dest.display()))?;
        self.written += data.len() as u64;
        Ok(())
    }

    /// All of it arrived: gives it its name and returns where it went.
    pub fn close(self) -> Result<PathBuf> {
        if self.written != self.size {
            let _ = fs::remove_file(&self.part);
            return Err(anyhow!("the sender stopped in the middle of a file"));
        }
        self.file.sync_all().context("saving the file")?;
        drop(self.file);
        let at = rename_unique(&self.part, &self.dest)
            .with_context(|| format!("saving {}", self.dest.display()))?;
        mark_downloaded(&at);
        Ok(at)
    }

    /// Stopped: removes what was written.
    pub fn abort(self) {
        drop(self.file);
        let _ = fs::remove_file(&self.part);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(inbox: &mut WebInbox, rel: &str, data: &[u8]) -> Result<PathBuf> {
        let mut f = inbox.file(rel, data.len() as u64)?;
        f.write(data)?;
        let at = f.close()?;
        inbox.saved(&at);
        Ok(at)
    }

    #[test]
    fn files_and_folders_land_inside_and_never_replace() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a.txt"), b"mine").unwrap();
        fs::create_dir(dir.path().join("Photos")).unwrap();
        fs::write(dir.path().join("Photos/old.jpg"), b"old").unwrap();

        let mut inbox = WebInbox::new(dir.path(), 1 << 20).unwrap();
        let a = write(&mut inbox, "a.txt", b"theirs").unwrap();
        assert_eq!(a, dir.path().join("a (1).txt"));
        assert_eq!(fs::read(dir.path().join("a.txt")).unwrap(), b"mine");

        let p = write(&mut inbox, "Photos/x/1.jpg", b"one").unwrap();
        let q = write(&mut inbox, "Photos/2.jpg", b"two").unwrap();
        assert_eq!(p, dir.path().join("Photos (1)/x/1.jpg"));
        assert_eq!(q, dir.path().join("Photos (1)/2.jpg"));
        assert_eq!(inbox.finish(), Some(dir.path().join("a (1).txt")));
        // The user's own folder is untouched.
        assert_eq!(fs::read_dir(dir.path().join("Photos")).unwrap().count(), 1);
    }

    #[test]
    fn bad_paths_and_sizes_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let mut inbox = WebInbox::new(dir.path(), 1 << 20).unwrap();
        for rel in ["../x", "/etc/passwd", "a/../../b", "", "C:\\x", "a//b"] {
            assert!(inbox.file(rel, 1).is_err(), "{rel} should be refused");
        }
        let mut f = inbox.file("big.bin", 3).unwrap();
        assert!(f.write(b"1234").is_err());
        f.write(b"12").unwrap();
        assert!(f.close().is_err());
        assert!(!dir.path().join("big.bin").exists());
        // Only the partial folder is left, and it is empty.
        let left: Vec<_> = fs::read_dir(dir.path().join(PARTIAL_DIR))
            .unwrap()
            .collect();
        assert!(left.is_empty());
    }

    #[test]
    fn the_partial_folder_name_is_not_used() {
        let dir = tempfile::tempdir().unwrap();
        let mut inbox = WebInbox::new(dir.path(), 1 << 20).unwrap();
        let at = write(&mut inbox, ".onedrop-partial/a.txt", b"x").unwrap();
        assert_eq!(at, dir.path().join("onedrop-partial/a.txt"));
    }
}
