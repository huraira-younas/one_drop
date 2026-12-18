//! One Drop wire protocol.
//!
//! Types, framing and pure logic shared by every One Drop peer (desktop,
//! mobile, CLI and, through WASM, the browser). This crate does no network or
//! disk IO. See `docs/PROTOCOL.md` for the specification.
//!
//! Wire-stability rule: never reorder fields or enum variants of a type that
//! goes on the wire. postcard identifies enum variants by their index, so new
//! variants may only be appended.

#![forbid(unsafe_code)]

pub mod chunk;
pub mod frame;
pub mod ids;
pub mod messages;
pub mod path;
pub mod resume;
pub mod sas;

pub use chunk::{ChunkBitmap, ChunkRange, RootHasher};
pub use frame::{FrameDecoder, FrameError};
pub use ids::{DeviceId, Fingerprint, TransferId};
pub use messages::*;

/// Current protocol version, sent in [`Hello`].
pub const PROTOCOL_VERSION: u16 = 1;

/// QUIC ALPN identifier.
pub const ALPN: &[u8] = b"onedrop/1";

/// Preferred QUIC (UDP) port. If it is busy the OS picks one and discovery
/// advertises the real port.
pub const DEFAULT_PORT: u16 = 47820;

/// UDP port for multicast announces.
pub const ANNOUNCE_PORT: u16 = 47821;

/// IPv4 multicast group for announces (organization-local scope).
pub const ANNOUNCE_GROUP_V4: [u8; 4] = [239, 255, 77, 77];

/// mDNS / DNS-SD service type.
pub const MDNS_SERVICE: &str = "_onedrop._udp.local.";

/// Default chunk size: 4 MiB.
pub const DEFAULT_CHUNK_SIZE: u32 = 1 << 22;

/// Smallest allowed chunk size: 64 KiB.
pub const MIN_CHUNK_SIZE: u32 = 1 << 16;

/// Largest allowed chunk size: 16 MiB.
pub const MAX_CHUNK_SIZE: u32 = 1 << 24;

/// Largest control frame payload: 16 MiB (enough for an offer of a folder
/// with tens of thousands of files).
pub const MAX_CONTROL_FRAME: usize = 16 << 20;

/// Largest data-stream header frame payload.
pub const MAX_CHUNK_HEADER_FRAME: usize = 256;

/// Largest text sent inline in an [`Offer`]; longer text is sent as a file.
pub const MAX_INLINE_TEXT: usize = 256 * 1024;

/// First byte of every data (uni) stream.
pub const STREAM_KIND_DATA: u8 = 0x01;
