//! Chunk math, hashing and the completed-chunk bitmap used for resume.

use serde::{Deserialize, Serialize};

use crate::{MAX_CHUNK_SIZE, MIN_CHUNK_SIZE};

const ROOT_DOMAIN: &[u8] = b"onedrop/root/v1";

/// Half-open range of chunk indexes: `start..end`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ChunkRange {
    pub start: u64,
    pub end: u64,
}

impl ChunkRange {
    /// Number of chunks in the range.
    pub fn len(&self) -> u64 {
        self.end.saturating_sub(self.start)
    }

    /// True if the range holds no chunk.
    pub fn is_empty(&self) -> bool {
        self.end <= self.start
    }
}

/// True for a power of two between [`MIN_CHUNK_SIZE`] and [`MAX_CHUNK_SIZE`].
pub fn is_valid_chunk_size(chunk_size: u32) -> bool {
    chunk_size.is_power_of_two() && (MIN_CHUNK_SIZE..=MAX_CHUNK_SIZE).contains(&chunk_size)
}

/// Number of chunks in a file of `size` bytes. An empty file has none.
///
/// `chunk_size` must be non-zero (see [`is_valid_chunk_size`]).
pub fn chunk_count(size: u64, chunk_size: u32) -> u64 {
    debug_assert!(chunk_size > 0);
    size.div_ceil(u64::from(chunk_size))
}

/// Byte offset of chunk `index`.
pub fn chunk_offset(index: u64, chunk_size: u32) -> u64 {
    index * u64::from(chunk_size)
}

/// Length of chunk `index`, or `None` if the file has no such chunk.
pub fn chunk_len(size: u64, chunk_size: u32, index: u64) -> Option<u32> {
    let start = index.checked_mul(u64::from(chunk_size))?;
    if start >= size {
        return None;
    }
    let len = (size - start).min(u64::from(chunk_size));
    // `len <= chunk_size`, which is a u32.
    Some(len as u32)
}

/// BLAKE3 hash of one chunk's bytes.
pub fn chunk_hash(data: &[u8]) -> [u8; 32] {
    *blake3::hash(data).as_bytes()
}

/// Builds a file's root hash from its chunk hashes, in index order:
/// `BLAKE3("onedrop/root/v1" || hash_0 || hash_1 || ...)`.
#[derive(Debug, Clone)]
pub struct RootHasher(blake3::Hasher);

impl RootHasher {
    pub fn new() -> Self {
        let mut hasher = blake3::Hasher::new();
        hasher.update(ROOT_DOMAIN);
        Self(hasher)
    }

    /// Adds the next chunk hash. Call in chunk index order.
    pub fn push(&mut self, chunk_hash: &[u8; 32]) {
        self.0.update(chunk_hash);
    }

    pub fn finalize(&self) -> [u8; 32] {
        *self.0.finalize().as_bytes()
    }
}

impl Default for RootHasher {
    fn default() -> Self {
        Self::new()
    }
}

/// Root hash of a file from all its chunk hashes, in index order.
pub fn root_hash<'a>(chunk_hashes: impl IntoIterator<Item = &'a [u8; 32]>) -> [u8; 32] {
    let mut hasher = RootHasher::new();
    for h in chunk_hashes {
        hasher.push(h);
    }
    hasher.finalize()
}

/// A range or a stored bitmap did not fit the file's chunk count.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RangeError {
    #[error("chunk range {start}..{end} is empty or past the end ({len} chunks)")]
    OutOfBounds { start: u64, end: u64, len: u64 },
    #[error("stored bitmap does not match a file of {len} chunks")]
    BadBytes { len: u64 },
    #[error("chunk ranges overlap or are out of order")]
    Unordered,
}

/// Which chunks of a file are complete. Used by the receiver's resume
/// journal and sent on the wire as a list of [`ChunkRange`]s.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChunkBitmap {
    words: Vec<u64>,
    len: u64,
    done: u64,
}

impl ChunkBitmap {
    /// A bitmap of `len` chunks, none complete.
    pub fn new(len: u64) -> Self {
        Self {
            words: vec![0; words_for(len)],
            len,
            done: 0,
        }
    }

    /// Total number of chunks.
    pub fn len(&self) -> u64 {
        self.len
    }

    /// True for a file with no chunks (an empty file).
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Number of complete chunks.
    pub fn done(&self) -> u64 {
        self.done
    }

    /// True once every chunk is complete.
    pub fn is_complete(&self) -> bool {
        self.done == self.len
    }

    /// True if chunk `index` is complete. Out-of-range indexes are not.
    pub fn get(&self, index: u64) -> bool {
        index < self.len && self.words[word(index)] & bit(index) != 0
    }

    /// Marks chunk `index` complete. Returns true if it was not already.
    ///
    /// # Panics
    /// If `index >= len()`.
    pub fn set(&mut self, index: u64) -> bool {
        assert!(
            index < self.len,
            "chunk index {index} out of range ({} chunks)",
            self.len
        );
        let w = &mut self.words[word(index)];
        if *w & bit(index) != 0 {
            return false;
        }
        *w |= bit(index);
        self.done += 1;
        true
    }

    /// Marks chunk `index` incomplete. Returns true if it was complete.
    ///
    /// # Panics
    /// If `index >= len()`.
    pub fn clear(&mut self, index: u64) -> bool {
        assert!(
            index < self.len,
            "chunk index {index} out of range ({} chunks)",
            self.len
        );
        let w = &mut self.words[word(index)];
        if *w & bit(index) == 0 {
            return false;
        }
        *w &= !bit(index);
        self.done -= 1;
        true
    }

    /// Indexes of incomplete chunks, ascending.
    pub fn missing(&self) -> impl Iterator<Item = u64> + '_ {
        (0..self.len).filter(move |&i| !self.get(i))
    }

    /// Complete chunks as sorted, non-overlapping, non-adjacent ranges.
    pub fn to_ranges(&self) -> Vec<ChunkRange> {
        let mut out = Vec::new();
        let mut i = 0;
        while i < self.len {
            if self.get(i) {
                let start = i;
                while i < self.len && self.get(i) {
                    i += 1;
                }
                out.push(ChunkRange { start, end: i });
            } else {
                i += 1;
            }
        }
        out
    }

    /// Builds a bitmap of `len` chunks with `ranges` complete. Each range
    /// must be non-empty and inside `0..len`, and they must be sorted without
    /// overlap (as [`Self::to_ranges`] makes them), so the work is bounded by
    /// `len` whatever a peer sends.
    pub fn from_ranges(len: u64, ranges: &[ChunkRange]) -> Result<Self, RangeError> {
        let mut map = Self::new(len);
        let mut prev_end = 0;
        for r in ranges {
            if r.is_empty() || r.end > len {
                return Err(RangeError::OutOfBounds {
                    start: r.start,
                    end: r.end,
                    len,
                });
            }
            if r.start < prev_end {
                return Err(RangeError::Unordered);
            }
            prev_end = r.end;
            for i in r.start..r.end {
                map.set(i);
            }
        }
        Ok(map)
    }

    /// Compact form for storage: little-endian 64-bit words.
    pub fn to_bytes(&self) -> Vec<u8> {
        self.words.iter().flat_map(|w| w.to_le_bytes()).collect()
    }

    /// Reads the form written by [`Self::to_bytes`].
    pub fn from_bytes(len: u64, bytes: &[u8]) -> Result<Self, RangeError> {
        let bad = || RangeError::BadBytes { len };
        if bytes.len() != words_for(len) * 8 {
            return Err(bad());
        }
        let words: Vec<u64> = bytes
            .as_chunks::<8>()
            .0
            .iter()
            .map(|c| u64::from_le_bytes(*c))
            .collect();
        let tail_bits = len % 64;
        if tail_bits != 0 && words.last().is_some_and(|w| w >> tail_bits != 0) {
            return Err(bad());
        }
        let done = words.iter().map(|w| u64::from(w.count_ones())).sum();
        Ok(Self { words, len, done })
    }
}

fn words_for(len: u64) -> usize {
    usize::try_from(len.div_ceil(64)).expect("chunk count fits in memory")
}

fn word(index: u64) -> usize {
    (index / 64) as usize
}

fn bit(index: u64) -> u64 {
    1u64 << (index % 64)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIB: u32 = 1 << 20;

    #[test]
    fn chunk_sizes() {
        assert!(is_valid_chunk_size(crate::DEFAULT_CHUNK_SIZE));
        assert!(is_valid_chunk_size(MIN_CHUNK_SIZE));
        assert!(is_valid_chunk_size(MAX_CHUNK_SIZE));
        assert!(!is_valid_chunk_size(0));
        assert!(!is_valid_chunk_size(MIN_CHUNK_SIZE / 2));
        assert!(!is_valid_chunk_size(MAX_CHUNK_SIZE * 2));
        assert!(!is_valid_chunk_size(3 * MIB));
    }

    #[test]
    fn chunk_math() {
        let cs = 4 * MIB;
        assert_eq!(chunk_count(0, cs), 0);
        assert_eq!(chunk_count(1, cs), 1);
        assert_eq!(chunk_count(u64::from(cs), cs), 1);
        assert_eq!(chunk_count(u64::from(cs) + 1, cs), 2);

        let size = 10 * u64::from(MIB);
        assert_eq!(chunk_count(size, cs), 3);
        assert_eq!(chunk_len(size, cs, 0), Some(cs));
        assert_eq!(chunk_len(size, cs, 1), Some(cs));
        assert_eq!(chunk_len(size, cs, 2), Some(2 * MIB));
        assert_eq!(chunk_len(size, cs, 3), None);
        assert_eq!(chunk_len(0, cs, 0), None);
        assert_eq!(chunk_len(size, cs, u64::MAX), None);
        assert_eq!(chunk_offset(2, cs), 8 * u64::from(MIB));
    }

    #[test]
    fn huge_file_chunk_count() {
        // 100 GiB with 4 MiB chunks.
        let size = 100 * (1u64 << 30);
        assert_eq!(chunk_count(size, 4 * MIB), 25_600);
    }

    #[test]
    fn root_hash_depends_on_order() {
        let a = chunk_hash(b"first");
        let b = chunk_hash(b"second");
        assert_ne!(root_hash([&a, &b]), root_hash([&b, &a]));
        assert_eq!(root_hash([&a, &b]), {
            let mut h = RootHasher::new();
            h.push(&a);
            h.push(&b);
            h.finalize()
        });
        // An empty file still has a well-defined root.
        assert_eq!(
            root_hash(std::iter::empty::<&[u8; 32]>()),
            RootHasher::new().finalize()
        );
    }

    #[test]
    fn bitmap_set_get_clear() {
        let mut m = ChunkBitmap::new(130);
        assert_eq!(m.len(), 130);
        assert!(!m.is_complete());
        assert!(m.set(0));
        assert!(!m.set(0));
        assert!(m.set(64));
        assert!(m.set(129));
        assert_eq!(m.done(), 3);
        assert!(m.get(129));
        assert!(!m.get(130));
        assert!(m.clear(64));
        assert!(!m.clear(64));
        assert_eq!(m.done(), 2);
        assert_eq!(m.missing().count(), 128);
    }

    #[test]
    fn empty_bitmap_is_complete() {
        let m = ChunkBitmap::new(0);
        assert!(m.is_empty());
        assert!(m.is_complete());
        assert!(m.to_ranges().is_empty());
        assert!(m.to_bytes().is_empty());
    }

    #[test]
    #[should_panic(expected = "out of range")]
    fn bitmap_set_out_of_range_panics() {
        ChunkBitmap::new(5).set(5);
    }

    #[test]
    fn ranges_roundtrip() {
        let mut m = ChunkBitmap::new(200);
        for i in (0..10).chain(63..66).chain([100]).chain(190..200) {
            m.set(i);
        }
        let ranges = m.to_ranges();
        assert_eq!(
            ranges,
            vec![
                ChunkRange { start: 0, end: 10 },
                ChunkRange { start: 63, end: 66 },
                ChunkRange {
                    start: 100,
                    end: 101
                },
                ChunkRange {
                    start: 190,
                    end: 200
                },
            ]
        );
        assert_eq!(ChunkBitmap::from_ranges(200, &ranges).unwrap(), m);
    }

    #[test]
    fn from_ranges_rejects_bad_ranges() {
        assert!(ChunkBitmap::from_ranges(10, &[ChunkRange { start: 5, end: 11 }]).is_err());
        assert!(ChunkBitmap::from_ranges(10, &[ChunkRange { start: 5, end: 5 }]).is_err());
        assert!(ChunkBitmap::from_ranges(10, &[ChunkRange { start: 6, end: 5 }]).is_err());
        let overlap = [
            ChunkRange { start: 0, end: 5 },
            ChunkRange { start: 4, end: 6 },
        ];
        assert_eq!(
            ChunkBitmap::from_ranges(10, &overlap),
            Err(RangeError::Unordered)
        );
        let backwards = [
            ChunkRange { start: 6, end: 8 },
            ChunkRange { start: 0, end: 2 },
        ];
        assert_eq!(
            ChunkBitmap::from_ranges(10, &backwards),
            Err(RangeError::Unordered)
        );
        // Ranges that touch are fine.
        let m = ChunkBitmap::from_ranges(
            10,
            &[
                ChunkRange { start: 0, end: 4 },
                ChunkRange { start: 4, end: 8 },
            ],
        )
        .unwrap();
        assert_eq!(m.done(), 8);
    }

    #[test]
    fn bytes_roundtrip() {
        let mut m = ChunkBitmap::new(70);
        m.set(1);
        m.set(69);
        let bytes = m.to_bytes();
        assert_eq!(bytes.len(), 16);
        assert_eq!(ChunkBitmap::from_bytes(70, &bytes).unwrap(), m);
    }

    #[test]
    fn from_bytes_rejects_bad_input() {
        assert!(ChunkBitmap::from_bytes(70, &[0; 8]).is_err());
        // A bit set past the last chunk.
        let mut bytes = ChunkBitmap::new(70).to_bytes();
        bytes[15] = 0x80;
        assert!(ChunkBitmap::from_bytes(70, &bytes).is_err());
    }
}
