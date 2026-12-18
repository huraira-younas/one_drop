//! Length-prefixed framing (`u32` big-endian length + postcard payload) and
//! the LAN beacon packet.

use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::messages::Beacon;

/// Magic bytes at the start of every beacon packet.
pub const ANNOUNCE_MAGIC: [u8; 4] = *b"ODRP";

/// Beacon packet format version.
pub const ANNOUNCE_VERSION: u8 = 2;

/// A query is padded to this many bytes, and a device answers only queries
/// at least this long. Answers are shorter, so the beacon cannot be used to
/// make traffic larger than what was sent.
pub const BEACON_QUERY_LEN: usize = 512;

#[derive(Debug, thiserror::Error)]
pub enum FrameError {
    #[error("frame of {len} bytes is larger than the {max}-byte limit")]
    TooLarge { len: usize, max: usize },
    #[error("postcard: {0}")]
    Codec(#[from] postcard::Error),
    #[error("not a One Drop beacon packet (or an unknown version)")]
    BadAnnounce,
}

/// Encodes `msg` as one frame: 4-byte big-endian length, then the payload.
pub fn encode_frame<T: Serialize + ?Sized>(msg: &T, max: usize) -> Result<Vec<u8>, FrameError> {
    let payload = postcard::to_allocvec(msg)?;
    if payload.len() > max {
        return Err(FrameError::TooLarge {
            len: payload.len(),
            max,
        });
    }
    let len = u32::try_from(payload.len()).map_err(|_| FrameError::TooLarge {
        len: payload.len(),
        max,
    })?;
    let mut out = Vec::with_capacity(4 + payload.len());
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(&payload);
    Ok(out)
}

/// Reads a frame's length prefix and checks it against `max`.
pub fn frame_len(prefix: [u8; 4], max: usize) -> Result<usize, FrameError> {
    let len = u32::from_be_bytes(prefix) as usize;
    if len > max {
        return Err(FrameError::TooLarge { len, max });
    }
    Ok(len)
}

/// Decodes a frame payload (without its length prefix).
pub fn decode_payload<T: DeserializeOwned>(payload: &[u8]) -> Result<T, FrameError> {
    Ok(postcard::from_bytes(payload)?)
}

/// Incremental decoder for transports that deliver bytes in arbitrary pieces
/// (WebRTC data channels, WebSockets). Native QUIC code can read the length
/// prefix and payload with `read_exact` instead.
#[derive(Debug)]
pub struct FrameDecoder {
    buf: Vec<u8>,
    max: usize,
}

impl FrameDecoder {
    /// A decoder that rejects frames larger than `max` bytes.
    pub fn new(max: usize) -> Self {
        Self {
            buf: Vec::new(),
            max,
        }
    }

    /// Appends received bytes.
    pub fn push(&mut self, bytes: &[u8]) {
        self.buf.extend_from_slice(bytes);
    }

    /// Bytes buffered but not yet consumed.
    pub fn buffered(&self) -> usize {
        self.buf.len()
    }

    /// Decodes the next complete frame, or returns `None` if more bytes are
    /// needed.
    pub fn next_frame<T: DeserializeOwned>(&mut self) -> Result<Option<T>, FrameError> {
        let Some(prefix) = self.buf.first_chunk::<4>() else {
            return Ok(None);
        };
        let len = frame_len(*prefix, self.max)?;
        if self.buf.len() < 4 + len {
            return Ok(None);
        }
        let msg = postcard::from_bytes(&self.buf[4..4 + len])?;
        self.buf.drain(..4 + len);
        Ok(Some(msg))
    }

    /// Takes exactly `n` raw (unframed) bytes, such as a chunk's body after
    /// its header, or `None` if fewer are buffered.
    pub fn take_raw(&mut self, n: usize) -> Option<Vec<u8>> {
        if self.buf.len() < n {
            return None;
        }
        Some(self.buf.drain(..n).collect())
    }
}

/// Encodes a beacon packet: `"ODRP" | version | postcard(Beacon)`, a query
/// padded with zeros to [`BEACON_QUERY_LEN`].
pub fn encode_beacon(beacon: &Beacon) -> Result<Vec<u8>, FrameError> {
    let payload = postcard::to_allocvec(beacon)?;
    let mut out = Vec::with_capacity(BEACON_QUERY_LEN.max(5 + payload.len()));
    out.extend_from_slice(&ANNOUNCE_MAGIC);
    out.push(ANNOUNCE_VERSION);
    out.extend_from_slice(&payload);
    if matches!(beacon, Beacon::Query) {
        out.resize(BEACON_QUERY_LEN, 0);
    }
    Ok(out)
}

/// Decodes a beacon packet. Only a query may carry bytes after its payload
/// (its padding).
pub fn decode_beacon(packet: &[u8]) -> Result<Beacon, FrameError> {
    match packet {
        [m0, m1, m2, m3, version, payload @ ..]
            if [*m0, *m1, *m2, *m3] == ANNOUNCE_MAGIC && *version == ANNOUNCE_VERSION =>
        {
            let (beacon, rest) = postcard::take_from_bytes::<Beacon>(payload)?;
            if !rest.is_empty() && beacon != Beacon::Query {
                return Err(FrameError::BadAnnounce);
            }
            Ok(beacon)
        }
        _ => Err(FrameError::BadAnnounce),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::{DeviceId, Fingerprint, TransferId};
    use crate::messages::{Announce, ChunkHeader, Control, DeviceInfo, DeviceKind, Os};
    use crate::{MAX_CHUNK_HEADER_FRAME, MAX_CONTROL_FRAME};

    fn device() -> DeviceInfo {
        DeviceInfo {
            id: DeviceId([3; 16]),
            name: "Red Panda".into(),
            kind: DeviceKind::Mobile,
            os: Os::Android,
            app_version: "0.1.0".into(),
        }
    }

    #[test]
    fn frame_roundtrip() {
        let msg = Control::Pause(TransferId([1; 16]));
        let frame = encode_frame(&msg, MAX_CONTROL_FRAME).unwrap();
        let len = frame_len(frame[..4].try_into().unwrap(), MAX_CONTROL_FRAME).unwrap();
        assert_eq!(len, frame.len() - 4);
        let back: Control = decode_payload(&frame[4..]).unwrap();
        assert_eq!(back, msg);
    }

    #[test]
    fn frame_limits() {
        let msg = "x".repeat(100);
        assert!(matches!(
            encode_frame(&msg, 50),
            Err(FrameError::TooLarge { .. })
        ));
        assert!(matches!(
            frame_len(1000u32.to_be_bytes(), 999),
            Err(FrameError::TooLarge {
                len: 1000,
                max: 999
            })
        ));
    }

    #[test]
    fn chunk_header_fits_its_limit() {
        let header = ChunkHeader {
            transfer_id: TransferId([0xff; 16]),
            file_id: u32::MAX,
            index: u64::MAX,
            len: u32::MAX,
            hash: [0xff; 32],
        };
        assert!(encode_frame(&header, MAX_CHUNK_HEADER_FRAME).is_ok());
    }

    #[test]
    fn decoder_handles_split_and_joined_frames() {
        let a = Control::Pause(TransferId([1; 16]));
        let b = Control::Resume(TransferId([2; 16]));
        let mut wire = encode_frame(&a, MAX_CONTROL_FRAME).unwrap();
        wire.extend(encode_frame(&b, MAX_CONTROL_FRAME).unwrap());
        wire.extend_from_slice(b"raw!");

        // One byte at a time.
        let mut dec = FrameDecoder::new(MAX_CONTROL_FRAME);
        let mut got = Vec::new();
        for byte in &wire[..wire.len() - 4] {
            dec.push(std::slice::from_ref(byte));
            while let Some(m) = dec.next_frame::<Control>().unwrap() {
                got.push(m);
            }
        }
        assert_eq!(got, vec![a.clone(), b.clone()]);

        // All at once, followed by raw bytes.
        let mut dec = FrameDecoder::new(MAX_CONTROL_FRAME);
        dec.push(&wire);
        assert_eq!(dec.next_frame::<Control>().unwrap(), Some(a));
        assert_eq!(dec.next_frame::<Control>().unwrap(), Some(b));
        assert_eq!(dec.take_raw(5), None);
        assert_eq!(dec.take_raw(4).as_deref(), Some(&b"raw!"[..]));
        assert_eq!(dec.buffered(), 0);
    }

    #[test]
    fn decoder_rejects_oversized_frame() {
        let mut dec = FrameDecoder::new(10);
        dec.push(&11u32.to_be_bytes());
        assert!(matches!(
            dec.next_frame::<Control>(),
            Err(FrameError::TooLarge { .. })
        ));
    }

    #[test]
    fn beacon_roundtrip() {
        let here = Beacon::Here(Announce {
            device: device(),
            port: crate::DEFAULT_PORT,
            fingerprint: Fingerprint([5; 32]),
            trusted_only: true,
        });
        let pkt = encode_beacon(&here).unwrap();
        assert_eq!(&pkt[..4], b"ODRP");
        assert_eq!(decode_beacon(&pkt).unwrap(), here);

        let query = encode_beacon(&Beacon::Query).unwrap();
        assert_eq!(query.len(), BEACON_QUERY_LEN);
        assert_eq!(decode_beacon(&query).unwrap(), Beacon::Query);

        let bye = Beacon::Bye(DeviceId([7; 16]));
        assert_eq!(decode_beacon(&encode_beacon(&bye).unwrap()).unwrap(), bye);
    }

    #[test]
    fn beacon_answer_is_never_longer_than_a_query() {
        let mut d = device();
        d.name = "\u{1F600}".repeat(crate::text::MAX_NAME_CHARS);
        d.app_version = "9".repeat(crate::text::MAX_VERSION_CHARS);
        let here = Beacon::Here(Announce {
            device: d,
            port: u16::MAX,
            fingerprint: Fingerprint([0xff; 32]),
            trusted_only: true,
        });
        assert!(encode_beacon(&here).unwrap().len() <= BEACON_QUERY_LEN);
    }

    #[test]
    fn beacon_rejects_foreign_packets() {
        assert!(matches!(decode_beacon(b""), Err(FrameError::BadAnnounce)));
        assert!(matches!(
            decode_beacon(b"HTTP/1.1 200"),
            Err(FrameError::BadAnnounce)
        ));
        let mut pkt = encode_beacon(&Beacon::Bye(DeviceId([1; 16]))).unwrap();
        pkt.push(0);
        assert!(matches!(decode_beacon(&pkt), Err(FrameError::BadAnnounce)));
        pkt.pop();
        pkt[4] = 99;
        assert!(matches!(decode_beacon(&pkt), Err(FrameError::BadAnnounce)));
    }
}
