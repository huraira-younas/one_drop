//! Positional file IO and output-path helpers.

use std::fs::{self, File};
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;

/// Longest file name most disks allow, in bytes.
const MAX_NAME_BYTES: usize = 255;

/// Writes all of `buf` at `offset` without moving a shared cursor, so
/// several threads can write different chunks of one file at once.
pub(crate) fn write_all_at(file: &File, buf: &[u8], offset: u64) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileExt;
        file.write_all_at(buf, offset)
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::FileExt;
        let (mut buf, mut offset) = (buf, offset);
        while !buf.is_empty() {
            let n = file.seek_write(buf, offset)?;
            if n == 0 {
                return Err(io::ErrorKind::WriteZero.into());
            }
            buf = &buf[n..];
            offset += n as u64;
        }
        Ok(())
    }
}

/// Fills `buf` from `offset`.
pub(crate) fn read_exact_at(file: &File, buf: &mut [u8], offset: u64) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileExt;
        file.read_exact_at(buf, offset)
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::FileExt;
        let (mut buf, mut offset) = (buf, offset);
        while !buf.is_empty() {
            let n = file.seek_read(buf, offset)?;
            if n == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            buf = &mut buf[n..];
            offset += n as u64;
        }
        Ok(())
    }
}

/// `target` with ` (n)` before its extension: `photo (2).jpg`. The stem is
/// cut so the name stays within 255 bytes.
pub(crate) fn numbered(target: &Path, n: u32) -> PathBuf {
    let name = target
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    target.with_file_name(with_number(&name, true, n))
}

/// `name (n)` or `stem (n).ext`, never longer than [`MAX_NAME_BYTES`]: the
/// stem is cut to make room. An extension too long to keep whole is treated
/// as part of the stem.
fn with_number(name: &str, keep_ext: bool, n: u32) -> String {
    let suffix = format!(" ({n})");
    let (stem, ext) = match name.rfind('.') {
        Some(i) if keep_ext && i > 0 && name.len() - i <= 64 => name.split_at(i),
        _ => (name, ""),
    };
    let room = MAX_NAME_BYTES.saturating_sub(suffix.len() + ext.len());
    let mut cut = stem.len().min(room);
    while !stem.is_char_boundary(cut) {
        cut -= 1;
    }
    format!("{}{suffix}{ext}", &stem[..cut])
}

/// `target` if nothing exists there, else `name (1).ext`, `name (2).ext`, ...
#[cfg(test)]
pub(crate) fn unique_path(target: &Path) -> PathBuf {
    if !exists(target) {
        return target.to_path_buf();
    }
    (1..)
        .map(|n| numbered(target, n))
        .find(|candidate| !exists(candidate))
        .expect("a free numbered name")
}

/// Serializes "pick a free name, then move onto it" within this process,
/// so two files of one transfer that end on the same name cannot replace
/// each other.
static RENAME_LOCK: Mutex<()> = Mutex::new(());

/// Moves `from` to `target`, or to a numbered name next to it if `target`
/// is taken, and returns where it went. Never replaces an existing file,
/// even one another program creates at that moment: the new name is made
/// as a hard link, which fails if the name exists. Disks without hard links
/// (FAT, exFAT) fall back to a rename right after the check.
pub(crate) fn rename_unique(from: &Path, target: &Path) -> io::Result<PathBuf> {
    let _guard = RENAME_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    for n in 0..10_000u32 {
        let candidate = if n == 0 {
            target.to_path_buf()
        } else {
            numbered(target, n)
        };
        if exists(&candidate) {
            continue;
        }
        match fs::hard_link(from, &candidate) {
            Ok(()) => {
                // Left over at worst, and cleaned up with stale partials.
                let _ = fs::remove_file(from);
                return Ok(candidate);
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(_) => {
                fs::rename(from, &candidate)?;
                return Ok(candidate);
            }
        }
    }
    Err(io::Error::other(format!(
        "no free name for {}",
        target.display()
    )))
}

/// Makes the folders from `base` down to `dir`, which must lie inside it,
/// and marks each new one as downloaded. Fails if anything on the way is a
/// file or a link, so received files only ever land in real folders inside
/// `base`.
pub(crate) fn make_dirs(base: &Path, dir: &Path) -> io::Result<()> {
    let rel = dir
        .strip_prefix(base)
        .map_err(|_| io::Error::other("a folder outside the save folder"))?;
    let mut path = base.to_path_buf();
    for part in rel.components() {
        let Component::Normal(part) = part else {
            return Err(io::Error::other("an unexpected part in a path"));
        };
        path.push(part);
        let is_dir = |p: &Path| p.symlink_metadata().is_ok_and(|m| m.is_dir());
        match path.symlink_metadata() {
            Ok(m) if m.is_dir() => {}
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    format!("{} is in the way and is not a folder", path.display()),
                ));
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => match fs::create_dir(&path) {
                Ok(()) => mark_downloaded(&path),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists && is_dir(&path) => {}
                Err(e) => return Err(e),
            },
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// Something that tells a folder apart from a later one with the same
/// name: device and inode on Unix, creation time on Windows.
pub(crate) fn dir_identity(meta: &fs::Metadata) -> Option<String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Some(format!("{}:{}", meta.dev(), meta.ino()))
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        Some(meta.creation_time().to_string())
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = meta;
        None
    }
}

/// Creates a new, empty folder `name` in `parent`, or `name (1)`,
/// `name (2)`, ... if taken, and returns the name it used. Never reuses a
/// folder that already exists, so a sender cannot add files to it.
pub(crate) fn create_unique_dir(parent: &Path, name: &str) -> io::Result<String> {
    for n in 0..10_000u32 {
        let candidate = if n == 0 {
            name.to_owned()
        } else {
            with_number(name, false, n)
        };
        match fs::create_dir(parent.join(&candidate)) {
            Ok(()) => return Ok(candidate),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::other(format!("no free folder name for {name}")))
}

/// Marks a received file or folder as downloaded from elsewhere, so the
/// system checks it before it runs: Gatekeeper on macOS, SmartScreen and
/// Office Protected View on Windows. Best effort: some disks cannot hold
/// the mark.
pub(crate) fn mark_downloaded(path: &Path) {
    #[cfg(target_os = "macos")]
    {
        use std::time::{SystemTime, UNIX_EPOCH};
        let secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let value = format!("0081;{secs:08x};One Drop;");
        if let Err(err) = xattr::set(path, "com.apple.quarantine", value.as_bytes()) {
            tracing::debug!(path = %path.display(), "cannot set quarantine: {err}");
        }
    }
    #[cfg(windows)]
    {
        if path.is_file() {
            let mut stream = path.as_os_str().to_owned();
            stream.push(":Zone.Identifier");
            if let Err(err) = fs::write(PathBuf::from(stream), "[ZoneTransfer]\r\nZoneId=3\r\n") {
                tracing::debug!(path = %path.display(), "cannot set Zone.Identifier: {err}");
            }
        }
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    let _ = path;
}

fn exists(path: &Path) -> bool {
    // A dangling symlink still occupies the name.
    path.symlink_metadata().is_ok()
}

/// Lowercase hex of a byte string.
pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn positional_io() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("f");
        let file = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(&path)
            .unwrap();
        file.set_len(10).unwrap();
        write_all_at(&file, b"world", 5).unwrap();
        write_all_at(&file, b"hello", 0).unwrap();
        let mut buf = [0u8; 10];
        read_exact_at(&file, &mut buf, 0).unwrap();
        assert_eq!(&buf, b"helloworld");
        assert!(read_exact_at(&file, &mut buf, 5).is_err());
    }

    #[test]
    fn numbered_names_stay_short() {
        let long_ext = format!("a.{}", "e".repeat(200));
        let name = with_number(&long_ext, true, 7);
        assert!(name.len() <= MAX_NAME_BYTES && name.contains(" (7)"));
        let long_dir = "d".repeat(255);
        let name = with_number(&long_dir, false, 12);
        assert!(name.len() <= MAX_NAME_BYTES && name.ends_with(" (12)"));
        assert_eq!(with_number("photo.jpg", true, 2), "photo (2).jpg");
        assert_eq!(with_number("My.Album", false, 1), "My.Album (1)");
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join(&long_dir)).unwrap();
        let made = create_unique_dir(dir.path(), &long_dir).unwrap();
        assert!(made.len() <= MAX_NAME_BYTES && made.ends_with(" (1)"));
    }

    #[test]
    fn numbered_names() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("photo.jpg");
        assert_eq!(unique_path(&a), a);
        std::fs::write(&a, b"").unwrap();
        assert_eq!(unique_path(&a), dir.path().join("photo (1).jpg"));
        std::fs::write(dir.path().join("photo (1).jpg"), b"").unwrap();
        assert_eq!(unique_path(&a), dir.path().join("photo (2).jpg"));

        let b = dir.path().join("README");
        std::fs::write(&b, b"").unwrap();
        assert_eq!(unique_path(&b), dir.path().join("README (1)"));
    }

    #[test]
    fn renames_never_replace() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("a.txt");
        std::fs::write(&target, b"first").unwrap();
        let part = dir.path().join("x.part");
        std::fs::write(&part, b"second").unwrap();
        let got = rename_unique(&part, &target).unwrap();
        assert_eq!(got, dir.path().join("a (1).txt"));
        assert_eq!(std::fs::read(&target).unwrap(), b"first");
        assert_eq!(std::fs::read(&got).unwrap(), b"second");
    }

    #[test]
    fn long_names_stay_valid() {
        let long = format!("{}.txt", "é".repeat(125));
        assert!(long.len() <= 255);
        let got = numbered(Path::new(&long), 12);
        let name = got.file_name().unwrap().to_str().unwrap();
        assert!(name.len() <= 255, "{} bytes", name.len());
        assert!(name.ends_with(" (12).txt"));
    }

    #[cfg(unix)]
    #[test]
    fn folders_never_follow_links() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let base = dir.path();
        std::os::unix::fs::symlink(outside.path(), base.join("link")).unwrap();
        assert!(make_dirs(base, &base.join("link/sub")).is_err());
        std::fs::write(base.join("file"), b"").unwrap();
        assert!(make_dirs(base, &base.join("file/sub")).is_err());
        make_dirs(base, &base.join("a/b/c")).unwrap();
        assert!(base.join("a/b/c").is_dir());
        assert!(std::fs::read_dir(outside.path()).unwrap().next().is_none());
    }

    #[test]
    fn new_folders_only() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            create_unique_dir(dir.path(), "my.album").unwrap(),
            "my.album"
        );
        assert_eq!(
            create_unique_dir(dir.path(), "my.album").unwrap(),
            "my.album (1)"
        );
        std::fs::write(dir.path().join("Docs"), b"").unwrap();
        assert_eq!(create_unique_dir(dir.path(), "Docs").unwrap(), "Docs (1)");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn marks_quarantine() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("x.command");
        std::fs::write(&f, b"echo hi").unwrap();
        mark_downloaded(&f);
        let value = xattr::get(&f, "com.apple.quarantine").unwrap().unwrap();
        assert!(value.starts_with(b"0081;"));
    }
}
