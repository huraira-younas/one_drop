//! Length-prefixed framing (`u32` big-endian length + postcard payload) and
//! the multicast announce packet.

use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::messages::Announce;

/// Magic bytes at the start of every announce packet.
pub const ANNOUNCE_MAGIC: [u8; 4] = *b"ODRP";

/// Announce packet format version.
pub const ANNOUNCE_VERSION: u8 = 1;

#[derive(Debug, thiserror::Error)]
pub enum FrameError {
    #[error("frame of {len} bytes is larger than the {max}-byte limit")]
    TooLarge { len: usize, max: usize },
    #[error("postcard: {0}")]
    Codec(#[from] postcard::Error),
    #[error("not a One Drop announce packet (or an unknown version)")]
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

/// Encodes a multicast announce: `"ODRP" | version | postcard(Announce)`.
pub fn encode_announce(announce: &Announce) -> Result<Vec<u8>, FrameError> {
    let payload = postcard::to_allocvec(announce)?;
    let mut out = Vec::with_capacity(5 + payload.len());
    out.extend_from_slice(&ANNOUNCE_MAGIC);
    out.push(ANNOUNCE_VERSION);
    out.extend_from_slice(&payload);
    Ok(out)
}

/// Decodes a multicast announce packet.
pub fn decode_announce(packet: &[u8]) -> Result<Announce, FrameError> {
    match packet {
        [m0, m1, m2, m3, version, payload @ ..]
            if [*m0, *m1, *m2, *m3] == ANNOUNCE_MAGIC && *version == ANNOUNCE_VERSION =>
        {
            Ok(postcard::from_bytes(payload)?)
        }
        _ => Err(FrameError::BadAnnounce),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::{DeviceId, Fingerprint, TransferId};
    use crate::messages::{ChunkHeader, Control, DeviceInfo, DeviceKind, Os};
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
    fn announce_roundtrip() {
        let a = Announce {
            device: device(),
            port: crate::DEFAULT_PORT,
            fingerprint: Fingerprint([5; 32]),
            want_reply: true,
        };
        let pkt = encode_announce(&a).unwrap();
        assert_eq!(&pkt[..4], b"ODRP");
        assert_eq!(decode_announce(&pkt).unwrap(), a);
    }

    #[test]
    fn announce_rejects_foreign_packets() {
        assert!(matches!(decode_announce(b""), Err(FrameError::BadAnnounce)));
        assert!(matches!(
            decode_announce(b"HTTP/1.1 200"),
            Err(FrameError::BadAnnounce)
        ));
        let mut pkt = encode_announce(&Announce {
            device: device(),
            port: 1,
            fingerprint: Fingerprint([0; 32]),
            want_reply: false,
        })
        .unwrap();
        pkt[4] = 99;
        assert!(matches!(
            decode_announce(&pkt),
            Err(FrameError::BadAnnounce)
        ));
    }
}
