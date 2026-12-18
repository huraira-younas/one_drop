//! Fixed-size identifiers: device ids, cert fingerprints and transfer ids.

use core::fmt;

use serde::{Deserialize, Serialize};

/// A hex string had the wrong length or a non-hex character.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("invalid hex id: expected {expected} hex characters")]
pub struct ParseIdError {
    pub expected: usize,
}

macro_rules! byte_id {
    ($(#[$meta:meta])* $name:ident, $len:expr) => {
        $(#[$meta])*
        #[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        pub struct $name(pub [u8; $len]);

        impl $name {
            /// Length in bytes.
            pub const LEN: usize = $len;

            /// Lowercase hex form.
            pub fn to_hex(&self) -> String {
                hex_encode(&self.0)
            }

            /// Parses the hex form (either case).
            pub fn from_hex(s: &str) -> Result<Self, ParseIdError> {
                let mut out = [0u8; $len];
                hex_decode(s, &mut out).ok_or(ParseIdError { expected: $len * 2 })?;
                Ok(Self(out))
            }
        }

        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, concat!(stringify!($name), "({})"), self.to_hex())
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.to_hex())
            }
        }
    };
}

byte_id!(
    /// SHA-256 of a device certificate's SubjectPublicKeyInfo (DER).
    Fingerprint,
    32
);

byte_id!(
    /// Stable device identity: the first 16 bytes of its [`Fingerprint`].
    DeviceId,
    16
);

byte_id!(
    /// Random id of one transfer, chosen by the sender.
    TransferId,
    16
);

impl DeviceId {
    /// Derives the device id from its certificate fingerprint.
    pub fn from_fingerprint(fp: &Fingerprint) -> Self {
        let mut id = [0u8; 16];
        id.copy_from_slice(&fp.0[..16]);
        Self(id)
    }
}

impl Fingerprint {
    /// The device id this fingerprint belongs to.
    pub fn device_id(&self) -> DeviceId {
        DeviceId::from_fingerprint(self)
    }
}

pub(crate) fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        s.push(HEX[usize::from(b >> 4)] as char);
        s.push(HEX[usize::from(b & 0x0f)] as char);
    }
    s
}

fn hex_decode(s: &str, out: &mut [u8]) -> Option<()> {
    let bytes = s.as_bytes();
    if bytes.len() != out.len() * 2 {
        return None;
    }
    for (slot, pair) in out.iter_mut().zip(bytes.as_chunks::<2>().0) {
        *slot = (nibble(pair[0])? << 4) | nibble(pair[1])?;
    }
    Some(())
}

fn nibble(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_roundtrip() {
        let id = TransferId([
            0x00, 0x01, 0x7f, 0x80, 0xff, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 0xab,
        ]);
        let hex = id.to_hex();
        assert_eq!(hex, "00017f80ff090a0b0c0d0e0f101112ab");
        assert_eq!(TransferId::from_hex(&hex).unwrap(), id);
        assert_eq!(TransferId::from_hex(&hex.to_uppercase()).unwrap(), id);
    }

    #[test]
    fn hex_rejects_bad_input() {
        assert!(DeviceId::from_hex("abc").is_err());
        assert!(DeviceId::from_hex(&"zz".repeat(16)).is_err());
        assert!(DeviceId::from_hex(&"00".repeat(17)).is_err());
    }

    #[test]
    fn device_id_is_fingerprint_prefix() {
        let mut fp = [0u8; 32];
        for (i, b) in fp.iter_mut().enumerate() {
            *b = i as u8;
        }
        let fp = Fingerprint(fp);
        assert_eq!(
            fp.device_id().0,
            core::array::from_fn::<u8, 16, _>(|i| i as u8)
        );
    }

    #[test]
    fn debug_shows_hex() {
        let id = DeviceId([0xaa; 16]);
        assert_eq!(format!("{id:?}"), format!("DeviceId({})", "aa".repeat(16)));
    }
}
