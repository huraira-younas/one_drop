//! Messages sent on the control stream, the data-stream chunk header and the
//! multicast announce.
//!
//! Wire-stability rule: never reorder fields or variants here; append only.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use crate::chunk::{ChunkRange, chunk_count, is_valid_chunk_size};
use crate::ids::{DeviceId, Fingerprint, TransferId};
use crate::path::{PathError, sanitize_rel_path};
use crate::text::{MAX_NAME_CHARS, MAX_VERSION_CHARS, clean_label};
use crate::{MAX_CHUNKS_PER_OFFER, MAX_INLINE_TEXT, MAX_MIME_LEN, MAX_OFFER_ENTRIES};

/// What kind of device a peer is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DeviceKind {
    Desktop,
    Mobile,
    Web,
    Cli,
}

/// A peer's operating system.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Os {
    MacOs,
    Windows,
    Linux,
    Android,
    Ios,
    Other,
}

/// How a peer describes itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceInfo {
    pub id: DeviceId,
    pub name: String,
    pub kind: DeviceKind,
    pub os: Os,
    pub app_version: String,
}

impl DeviceInfo {
    /// Makes a peer's self-description safe to show: the name and version
    /// lose control and invisible characters and are cut to a sane length.
    pub fn sanitize(&mut self) {
        self.name = clean_label(&self.name, MAX_NAME_CHARS);
        if self.name.is_empty() {
            self.name = "Unnamed device".into();
        }
        self.app_version = clean_label(&self.app_version, MAX_VERSION_CHARS);
    }
}

/// First message on the control stream, sent by both sides.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hello {
    pub protocol_version: u16,
    pub device: DeviceInfo,
}

/// A sender's proposal to the receiver.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Offer {
    pub transfer_id: TransferId,
    pub payload: OfferPayload,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum OfferPayload {
    /// Short text, delivered inline.
    Text { text: String },
    /// Files and folders.
    Files {
        entries: Vec<OfferEntry>,
        total_bytes: u64,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum EntryKind {
    File,
    /// A folder; sent so empty folders survive the transfer.
    Dir,
}

/// One file or folder in an offer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OfferEntry {
    pub file_id: u32,
    /// Path relative to what the user picked, `/`-separated. Untrusted:
    /// receivers must pass it through [`sanitize_rel_path`].
    pub rel_path: String,
    pub kind: EntryKind,
    /// Bytes; always 0 for [`EntryKind::Dir`].
    pub size: u64,
    pub modified_unix_ms: Option<i64>,
    pub mime: Option<String>,
    pub chunk_size: u32,
}

/// The receiver's answer: the files it wants and the chunks it already has.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Accept {
    pub transfer_id: TransferId,
    /// Files not listed are skipped.
    pub files: Vec<AcceptFile>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcceptFile {
    pub file_id: u32,
    /// Chunks the receiver already holds (resume). Empty for a fresh file.
    pub have: Vec<ChunkRange>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DeclineReason {
    UserDeclined,
    Busy,
    NoSpace,
    Unsupported,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Decline {
    pub transfer_id: TransferId,
    pub reason: DeclineReason,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CancelReason {
    User,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cancel {
    pub transfer_id: TransferId,
    pub reason: CancelReason,
}

/// A chunk failed its hash check; the sender must send it again.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChunkNack {
    pub transfer_id: TransferId,
    pub file_id: u32,
    pub index: u64,
}

/// The sender has sent every requested chunk of a file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileDone {
    pub transfer_id: TransferId,
    pub file_id: u32,
    /// Root hash over all chunk hashes of the file.
    pub root: [u8; 32],
}

/// Whether the receiver verified and saved a file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileResult {
    pub transfer_id: TransferId,
    pub file_id: u32,
    pub ok: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ErrorCode {
    IncompatibleVersion,
    BadMessage,
    UnknownTransfer,
    NoSpace,
    IoError,
    Internal,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorMsg {
    pub code: ErrorCode,
    pub message: String,
}

/// Everything that travels on the control stream.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Control {
    Hello(Hello),
    Offer(Offer),
    Accept(Accept),
    Decline(Decline),
    Pause(TransferId),
    Resume(TransferId),
    Cancel(Cancel),
    ChunkNack(ChunkNack),
    FileDone(FileDone),
    FileResult(FileResult),
    TransferDone(TransferId),
    Error(ErrorMsg),
    /// Sender → receiver, right after `Hello`: the commitment to the
    /// sender's pairing nonce. See [`crate::sas`].
    PairCommit([u8; 32]),
    /// Receiver → sender, after its `Hello`: the receiver's pairing nonce.
    PairNonce([u8; 32]),
    /// Sender → receiver: the sender's pairing nonce, which must match the
    /// commitment.
    PairReveal([u8; 32]),
}

/// Precedes every chunk's bytes on a data stream.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChunkHeader {
    pub transfer_id: TransferId,
    pub file_id: u32,
    pub index: u64,
    pub len: u32,
    /// BLAKE3 of the chunk's bytes.
    pub hash: [u8; 32],
}

/// A device's details in a LAN beacon answer: what its mDNS record says.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Announce {
    pub device: DeviceInfo,
    /// The device's QUIC port.
    pub port: u16,
    pub fingerprint: Fingerprint,
    /// Asks devices that do not trust this one to leave it out of their
    /// lists (a courtesy, like the mDNS `vis` key).
    pub trusted_only: bool,
}

/// A LAN beacon packet, on UDP port [`crate::ANNOUNCE_PORT`]. See
/// `frame::encode_beacon`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Beacon {
    /// "Who is here?", padded to [`crate::frame::BEACON_QUERY_LEN`] bytes.
    Query,
    /// "Here I am": the answer, sent back to the asker only.
    Here(Announce),
    /// "I am leaving", sent to recent askers when a device hides or quits.
    Bye(DeviceId),
}

/// Why an offer is malformed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum OfferError {
    #[error("offer has no entries")]
    Empty,
    #[error("inline text is longer than {max} bytes")]
    TextTooLarge { max: usize },
    #[error("file_id {0} appears more than once")]
    DuplicateFileId(u32),
    #[error("file_id {file_id} has invalid chunk size {chunk_size}")]
    BadChunkSize { file_id: u32, chunk_size: u32 },
    #[error("folder entry {0} has a non-zero size")]
    DirWithSize(u32),
    #[error("total_bytes does not match the sum of file sizes")]
    TotalMismatch,
    #[error("file_id {file_id} has an unsafe path: {source}")]
    BadPath { file_id: u32, source: PathError },
    #[error("offer lists more than {max} entries")]
    TooManyEntries { max: usize },
    #[error("file_id {0} is too large")]
    FileTooLarge(u32),
    #[error("offer has more chunks than one transfer allows")]
    TooManyChunks,
    #[error("file_id {0} has an overlong MIME type")]
    BadMime(u32),
}

impl Offer {
    /// Checks an incoming offer before showing it to the user.
    pub fn validate(&self) -> Result<(), OfferError> {
        match &self.payload {
            OfferPayload::Text { text } => {
                if text.len() > MAX_INLINE_TEXT {
                    return Err(OfferError::TextTooLarge {
                        max: MAX_INLINE_TEXT,
                    });
                }
                Ok(())
            }
            OfferPayload::Files {
                entries,
                total_bytes,
            } => {
                if entries.is_empty() {
                    return Err(OfferError::Empty);
                }
                if entries.len() > MAX_OFFER_ENTRIES {
                    return Err(OfferError::TooManyEntries {
                        max: MAX_OFFER_ENTRIES,
                    });
                }
                let mut seen = HashSet::with_capacity(entries.len());
                let mut sum: u64 = 0;
                let mut chunks: u64 = 0;
                for e in entries {
                    if !seen.insert(e.file_id) {
                        return Err(OfferError::DuplicateFileId(e.file_id));
                    }
                    // Entries on the same path (older senders sent two
                    // same-named files that way) or that only end up on the
                    // same name (`A.txt` and `a.txt` on a disk that ignores
                    // case) are allowed: the receiver saves the later one
                    // under a numbered name.
                    sanitize_rel_path(&e.rel_path).map_err(|source| OfferError::BadPath {
                        file_id: e.file_id,
                        source,
                    })?;
                    if e.mime.as_ref().is_some_and(|m| m.len() > MAX_MIME_LEN) {
                        return Err(OfferError::BadMime(e.file_id));
                    }
                    match e.kind {
                        EntryKind::Dir => {
                            if e.size != 0 {
                                return Err(OfferError::DirWithSize(e.file_id));
                            }
                        }
                        EntryKind::File => {
                            if !is_valid_chunk_size(e.chunk_size) {
                                return Err(OfferError::BadChunkSize {
                                    file_id: e.file_id,
                                    chunk_size: e.chunk_size,
                                });
                            }
                            let count = chunk_count(e.size, e.chunk_size);
                            if count > MAX_CHUNKS_PER_OFFER {
                                return Err(OfferError::FileTooLarge(e.file_id));
                            }
                            chunks += count;
                            if chunks > MAX_CHUNKS_PER_OFFER {
                                return Err(OfferError::TooManyChunks);
                            }
                            sum = sum.checked_add(e.size).ok_or(OfferError::TotalMismatch)?;
                        }
                    }
                }
                if sum != *total_bytes {
                    return Err(OfferError::TotalMismatch);
                }
                Ok(())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::DEFAULT_CHUNK_SIZE;

    fn tid() -> TransferId {
        TransferId([7; 16])
    }

    fn file(file_id: u32, rel_path: &str, size: u64) -> OfferEntry {
        OfferEntry {
            file_id,
            rel_path: rel_path.into(),
            kind: EntryKind::File,
            size,
            modified_unix_ms: Some(1_766_000_000_000),
            mime: None,
            chunk_size: DEFAULT_CHUNK_SIZE,
        }
    }

    fn files(entries: Vec<OfferEntry>) -> Offer {
        let total_bytes = entries.iter().map(|e| e.size).sum();
        Offer {
            transfer_id: tid(),
            payload: OfferPayload::Files {
                entries,
                total_bytes,
            },
        }
    }

    #[test]
    fn valid_offers() {
        let text = Offer {
            transfer_id: tid(),
            payload: OfferPayload::Text {
                text: "hello".into(),
            },
        };
        assert_eq!(text.validate(), Ok(()));

        let mut dir = file(1, "album", 0);
        dir.kind = EntryKind::Dir;
        let offer = files(vec![
            dir,
            file(2, "album/a.jpg", 5_000_000),
            file(3, "empty.txt", 0),
        ]);
        assert_eq!(offer.validate(), Ok(()));
    }

    #[test]
    fn invalid_offers() {
        let big = Offer {
            transfer_id: tid(),
            payload: OfferPayload::Text {
                text: "x".repeat(MAX_INLINE_TEXT + 1),
            },
        };
        assert!(matches!(
            big.validate(),
            Err(OfferError::TextTooLarge { .. })
        ));

        assert_eq!(files(vec![]).validate(), Err(OfferError::Empty));

        let dup = files(vec![file(1, "a", 1), file(1, "b", 1)]);
        assert_eq!(dup.validate(), Err(OfferError::DuplicateFileId(1)));

        let twice = files(vec![file(1, "a/b", 1), file(2, "a/b", 1)]);
        assert_eq!(twice.validate(), Ok(()));

        let evil = files(vec![file(1, "../../.ssh/authorized_keys", 1)]);
        assert!(matches!(
            evil.validate(),
            Err(OfferError::BadPath { file_id: 1, .. })
        ));

        let mut odd = file(1, "a", 1);
        odd.chunk_size = 1000;
        assert!(matches!(
            files(vec![odd]).validate(),
            Err(OfferError::BadChunkSize { .. })
        ));

        let mut dir = file(1, "d", 10);
        dir.kind = EntryKind::Dir;
        assert_eq!(files(vec![dir]).validate(), Err(OfferError::DirWithSize(1)));

        let mut wrong_total = files(vec![file(1, "a", 10)]);
        if let OfferPayload::Files { total_bytes, .. } = &mut wrong_total.payload {
            *total_bytes = 11;
        }
        assert_eq!(wrong_total.validate(), Err(OfferError::TotalMismatch));

        let overflow = Offer {
            transfer_id: tid(),
            payload: OfferPayload::Files {
                entries: vec![file(1, "a", u64::MAX), file(2, "b", 1)],
                total_bytes: 0,
            },
        };
        // Per-file limits keep the sum far from overflowing.
        assert_eq!(overflow.validate(), Err(OfferError::FileTooLarge(1)));

        let mut huge = file(1, "a", u64::MAX / 2);
        huge.chunk_size = crate::MIN_CHUNK_SIZE;
        assert_eq!(
            files(vec![huge]).validate(),
            Err(OfferError::FileTooLarge(1))
        );

        // Case-only twins are fine; the receiver numbers the later one.
        let same = files(vec![file(1, "Photo.JPG", 1), file(2, "photo.jpg", 1)]);
        assert_eq!(same.validate(), Ok(()));

        let big = 4 * (crate::DEFAULT_CHUNK_SIZE as u64) * MAX_CHUNKS_PER_OFFER / 6;
        let two = files(vec![file(1, "a", big), file(2, "b", big)]);
        assert_eq!(two.validate(), Err(OfferError::TooManyChunks));

        let mut odd_mime = file(1, "a", 1);
        odd_mime.mime = Some("x".repeat(MAX_MIME_LEN + 1));
        assert_eq!(
            files(vec![odd_mime]).validate(),
            Err(OfferError::BadMime(1))
        );

        let many: Vec<OfferEntry> = (0..=MAX_OFFER_ENTRIES as u32)
            .map(|i| file(i, &format!("f{i}"), 0))
            .collect();
        assert!(matches!(
            files(many).validate(),
            Err(OfferError::TooManyEntries { .. })
        ));
    }

    #[test]
    fn device_info_is_cleaned() {
        let mut d = DeviceInfo {
            id: DeviceId([1; 16]),
            name: format!("Evil\u{202E}\n{}", "x".repeat(10_000)),
            kind: DeviceKind::Desktop,
            os: Os::MacOs,
            app_version: "9".repeat(1000),
        };
        d.sanitize();
        assert!(d.name.starts_with("Evil x"));
        assert_eq!(d.name.chars().count(), crate::text::MAX_NAME_CHARS);
        assert_eq!(d.app_version.len(), crate::text::MAX_VERSION_CHARS);
        d.name = "\u{200B}".into();
        d.sanitize();
        assert_eq!(d.name, "Unnamed device");
    }

    /// Variant indexes are the wire format. If this test fails, a variant was
    /// inserted or reordered: move it to the end instead.
    #[test]
    fn control_variant_indexes_are_stable() {
        let tag = |c: &Control| postcard::to_allocvec(c).unwrap()[0];
        let t = tid();
        assert_eq!(tag(&Control::Pause(t)), 4);
        assert_eq!(tag(&Control::Resume(t)), 5);
        assert_eq!(tag(&Control::TransferDone(t)), 10);
        assert_eq!(
            tag(&Control::Error(ErrorMsg {
                code: ErrorCode::Internal,
                message: String::new()
            })),
            11
        );
        assert_eq!(
            tag(&Control::FileResult(FileResult {
                transfer_id: t,
                file_id: 0,
                ok: true
            })),
            9
        );
        assert_eq!(tag(&Control::PairCommit([0; 32])), 12);
        assert_eq!(tag(&Control::PairNonce([0; 32])), 13);
        assert_eq!(tag(&Control::PairReveal([0; 32])), 14);
    }

    #[test]
    fn control_roundtrip() {
        let msgs = vec![
            Control::Hello(Hello {
                protocol_version: crate::PROTOCOL_VERSION,
                device: DeviceInfo {
                    id: DeviceId([1; 16]),
                    name: "Blue Fox".into(),
                    kind: DeviceKind::Desktop,
                    os: Os::MacOs,
                    app_version: "0.1.0".into(),
                },
            }),
            Control::Offer(files(vec![file(1, "a.bin", 123)])),
            Control::Accept(Accept {
                transfer_id: tid(),
                files: vec![AcceptFile {
                    file_id: 1,
                    have: vec![ChunkRange { start: 0, end: 3 }],
                }],
            }),
            Control::FileDone(FileDone {
                transfer_id: tid(),
                file_id: 1,
                root: [9; 32],
            }),
        ];
        for m in msgs {
            let bytes = postcard::to_allocvec(&m).unwrap();
            let back: Control = postcard::from_bytes(&bytes).unwrap();
            assert_eq!(back, m);
        }
    }
}
