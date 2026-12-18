//! Positional file IO and output-path helpers.

use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};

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

/// `target` if nothing exists there, else `name (1).ext`, `name (2).ext`, ...
pub(crate) fn unique_path(target: &Path) -> PathBuf {
    if !exists(target) {
        return target.to_path_buf();
    }
    let stem = target
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let ext = target.extension().map(|e| e.to_string_lossy().into_owned());
    for n in 1.. {
        let name = match &ext {
            Some(ext) => format!("{stem} ({n}).{ext}"),
            None => format!("{stem} ({n})"),
        };
        let candidate = target.with_file_name(name);
        if !exists(&candidate) {
            return candidate;
        }
    }
    unreachable!("ran out of numbered names")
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
}
