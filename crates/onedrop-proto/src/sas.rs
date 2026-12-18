//! Short verification code shown on both screens during first pairing.
//!
//! The code must not be something a machine in the middle can steer. Each
//! connection therefore mixes in a fresh random nonce from both sides, and
//! the sender commits to its nonce before it sees the receiver's:
//!
//! 1. sender → receiver: `PairCommit(commitment(sender_nonce))`
//! 2. receiver → sender: `PairNonce(receiver_nonce)`
//! 3. sender → receiver: `PairReveal(sender_nonce)`; the receiver checks it
//!    against the commitment.
//!
//! Neither side can pick its nonce after seeing the other's, so an attacker
//! who relays between two devices gets two independent random codes, which
//! match with a chance of one in a million.

use crate::ids::Fingerprint;

const SAS_DOMAIN: &[u8] = b"onedrop/sas/v2";
const COMMIT_DOMAIN: &[u8] = b"onedrop/sas-commit/v2";

/// Length of a pairing nonce.
pub const NONCE_LEN: usize = 32;

/// TLS exporter label that binds the code to one QUIC connection.
pub const EXPORTER_LABEL: &[u8] = b"EXPORTER-onedrop-sas";

/// What both sides feed into the code, beyond the two fingerprints.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Transcript {
    pub sender_nonce: [u8; NONCE_LEN],
    pub receiver_nonce: [u8; NONCE_LEN],
    /// TLS keying material exported with [`EXPORTER_LABEL`].
    pub channel: [u8; 32],
}

/// The commitment the sender sends before it learns the receiver's nonce.
pub fn commitment(nonce: &[u8; NONCE_LEN]) -> [u8; 32] {
    let mut h = blake3::Hasher::new();
    h.update(COMMIT_DOMAIN);
    h.update(nonce);
    *h.finalize().as_bytes()
}

/// 6-digit code (0..=999_999) for one connection between two devices. The
/// same on both sides, whatever the fingerprint order.
pub fn verification_code(a: &Fingerprint, b: &Fingerprint, t: &Transcript) -> u32 {
    let (lo, hi) = if a.0 <= b.0 { (a, b) } else { (b, a) };
    let mut h = blake3::Hasher::new();
    h.update(SAS_DOMAIN);
    h.update(&lo.0);
    h.update(&hi.0);
    h.update(&t.sender_nonce);
    h.update(&t.receiver_nonce);
    h.update(&t.channel);
    let digest = h.finalize();
    let first: [u8; 8] = digest.as_bytes()[..8]
        .try_into()
        .expect("digest has 32 bytes");
    // 64 bits reduced mod 10^6: the bias is below 10^-13.
    (u64::from_be_bytes(first) % 1_000_000) as u32
}

/// Formats a code for display: `"042 917"`.
pub fn format_code(code: u32) -> String {
    let digits = format!("{:06}", code % 1_000_000);
    format!("{} {}", &digits[..3], &digits[3..])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn transcript(seed: u8) -> Transcript {
        Transcript {
            sender_nonce: [seed; NONCE_LEN],
            receiver_nonce: [seed.wrapping_add(1); NONCE_LEN],
            channel: [seed.wrapping_add(2); 32],
        }
    }

    #[test]
    fn symmetric_and_in_range() {
        let a = Fingerprint([1; 32]);
        let b = Fingerprint([2; 32]);
        let t = transcript(9);
        let code = verification_code(&a, &b, &t);
        assert_eq!(code, verification_code(&b, &a, &t));
        assert!(code < 1_000_000);
        assert_ne!(code, verification_code(&a, &Fingerprint([3; 32]), &t));
    }

    #[test]
    fn every_input_changes_the_code() {
        let (a, b) = (Fingerprint([1; 32]), Fingerprint([2; 32]));
        let base = transcript(9);
        let code = verification_code(&a, &b, &base);
        let mut t = base.clone();
        t.sender_nonce[0] ^= 1;
        assert_ne!(code, verification_code(&a, &b, &t));
        let mut t = base.clone();
        t.receiver_nonce[0] ^= 1;
        assert_ne!(code, verification_code(&a, &b, &t));
        let mut t = base;
        t.channel[0] ^= 1;
        assert_ne!(code, verification_code(&a, &b, &t));
    }

    #[test]
    fn commitment_binds_the_nonce() {
        let n = [5; NONCE_LEN];
        let mut m = n;
        m[31] ^= 1;
        assert_eq!(commitment(&n), commitment(&n));
        assert_ne!(commitment(&n), commitment(&m));
        assert_ne!(commitment(&n), n);
    }

    #[test]
    fn formatting() {
        assert_eq!(format_code(42_917), "042 917");
        assert_eq!(format_code(0), "000 000");
        assert_eq!(format_code(999_999), "999 999");
    }
}
