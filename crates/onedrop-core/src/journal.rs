//! The resume journal: a sidecar file next to each partial download.
//!
//! ```text
//! header (32 bytes):  "ODJ1" | resume_key [16] | size u64 LE | chunk_size u32 LE
//! record (40 bytes):  chunk index u64 LE | chunk BLAKE3 [32]
//! ```
//!
//! One record is appended per stored chunk, after its bytes are written, so
//! a 100 GB file never rewrites a large bitmap. Records are not fsynced: on
//! resume every claimed chunk is re-read and re-hashed, and only chunks that
//! still match are kept.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::Path;

use onedrop_proto::ChunkBitmap;

const MAGIC: &[u8; 4] = b"ODJ1";
const HEADER_LEN: usize = 32;
const RECORD_LEN: usize = 40;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Header {
    pub key: [u8; 16],
    pub size: u64,
    pub chunk_size: u32,
}

impl Header {
    fn encode(&self) -> [u8; HEADER_LEN] {
        let mut out = [0u8; HEADER_LEN];
        out[..4].copy_from_slice(MAGIC);
        out[4..20].copy_from_slice(&self.key);
        out[20..28].copy_from_slice(&self.size.to_le_bytes());
        out[28..32].copy_from_slice(&self.chunk_size.to_le_bytes());
        out
    }

    fn matches(&self, bytes: &[u8]) -> bool {
        bytes.len() >= HEADER_LEN && bytes[..HEADER_LEN] == self.encode()
    }
}

/// Chunks a journal claims are stored, and their hashes. `None` if there is
/// no journal or it belongs to a different file. Trailing garbage (a record
/// cut short by a crash) is ignored.
pub(crate) fn load(
    path: &Path,
    header: &Header,
    chunk_count: u64,
) -> io::Result<Option<(ChunkBitmap, Vec<[u8; 32]>)>> {
    let mut bytes = Vec::new();
    match File::open(path) {
        Ok(mut f) => f.read_to_end(&mut bytes)?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    if !header.matches(&bytes) {
        return Ok(None);
    }
    let mut bitmap = ChunkBitmap::new(chunk_count);
    let mut hashes = vec![[0u8; 32]; usize::try_from(chunk_count).map_err(io::Error::other)?];
    for record in bytes[HEADER_LEN..].as_chunks::<RECORD_LEN>().0 {
        let index = u64::from_le_bytes(record[..8].try_into().expect("8 bytes"));
        if index >= chunk_count {
            return Ok(None);
        }
        hashes[index as usize].copy_from_slice(&record[8..]);
        bitmap.set(index);
    }
    Ok(Some((bitmap, hashes)))
}

/// Replaces the journal with `header` plus the given records.
pub(crate) fn rewrite<'a>(
    path: &Path,
    header: &Header,
    records: impl Iterator<Item = (u64, &'a [u8; 32])>,
) -> io::Result<()> {
    let tmp = path.with_extension("journal-tmp");
    {
        let mut f = File::create(&tmp)?;
        let mut buf = header.encode().to_vec();
        for (index, hash) in records {
            buf.extend_from_slice(&index.to_le_bytes());
            buf.extend_from_slice(hash);
        }
        f.write_all(&buf)?;
        f.sync_all()?;
    }
    fs::rename(&tmp, path)
}

/// Opens the journal for appending, creating it with `header` if missing.
pub(crate) fn open_append(path: &Path, header: &Header) -> io::Result<File> {
    match OpenOptions::new().append(true).open(path) {
        Ok(f) => Ok(f),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            let mut f = OpenOptions::new()
                .append(true)
                .create_new(true)
                .open(path)?;
            f.write_all(&header.encode())?;
            Ok(f)
        }
        Err(e) => Err(e),
    }
}

/// Appends one record in a single write.
pub(crate) fn append(file: &mut File, index: u64, hash: &[u8; 32]) -> io::Result<()> {
    let mut record = [0u8; RECORD_LEN];
    record[..8].copy_from_slice(&index.to_le_bytes());
    record[8..].copy_from_slice(hash);
    file.write_all(&record)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header() -> Header {
        Header {
            key: [7; 16],
            size: 1000,
            chunk_size: 1 << 16,
        }
    }

    #[test]
    fn append_then_load() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("x.journal");
        assert!(load(&path, &header(), 4).unwrap().is_none());

        let mut f = open_append(&path, &header()).unwrap();
        append(&mut f, 2, &[2; 32]).unwrap();
        append(&mut f, 0, &[9; 32]).unwrap();
        drop(f);
        // Reopening appends after the existing records.
        let mut f = open_append(&path, &header()).unwrap();
        append(&mut f, 3, &[3; 32]).unwrap();
        // A torn write at the end is ignored.
        f.write_all(&[1, 2, 3]).unwrap();
        drop(f);

        let (bitmap, hashes) = load(&path, &header(), 4).unwrap().unwrap();
        assert_eq!(bitmap.done(), 3);
        assert!(!bitmap.get(1));
        assert_eq!(hashes[0], [9; 32]);
        assert_eq!(hashes[2], [2; 32]);
        assert_eq!(hashes[3], [3; 32]);
    }

    #[test]
    fn other_file_or_bad_index_is_ignored() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("x.journal");
        let mut f = open_append(&path, &header()).unwrap();
        append(&mut f, 9, &[1; 32]).unwrap();
        drop(f);
        let other = Header {
            size: 999,
            ..header()
        };
        assert!(load(&path, &other, 4).unwrap().is_none());
        // Index 9 is past a 4-chunk file.
        assert!(load(&path, &header(), 4).unwrap().is_none());
    }

    #[test]
    fn rewrite_keeps_only_given_records() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("x.journal");
        let mut f = open_append(&path, &header()).unwrap();
        append(&mut f, 0, &[1; 32]).unwrap();
        append(&mut f, 1, &[2; 32]).unwrap();
        drop(f);
        let keep = [5u8; 32];
        rewrite(&path, &header(), [(3u64, &keep)].into_iter()).unwrap();
        let (bitmap, hashes) = load(&path, &header(), 4).unwrap().unwrap();
        assert_eq!(bitmap.to_ranges().len(), 1);
        assert!(bitmap.get(3));
        assert_eq!(hashes[3], keep);
    }
}
