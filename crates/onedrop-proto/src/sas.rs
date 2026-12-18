//! Short verification code shown on both screens during first pairing.

use crate::ids::Fingerprint;

const SAS_DOMAIN: &[u8] = b"onedrop/sas/v1";

/// 6-digit code (0..=999_999) for a pair of devices. The same on both sides,
/// whatever the argument order.
pub fn verification_code(a: &Fingerprint, b: &Fingerprint) -> u32 {
    let (lo, hi) = if a.0 <= b.0 { (a, b) } else { (b, a) };
    let mut h = blake3::Hasher::new();
    h.update(SAS_DOMAIN);
    h.update(&lo.0);
    h.update(&hi.0);
    let digest = h.finalize();
    let first: [u8; 4] = digest.as_bytes()[..4]
        .try_into()
        .expect("digest has 32 bytes");
    u32::from_be_bytes(first) % 1_000_000
}

/// Formats a code for display: `"042 917"`.
pub fn format_code(code: u32) -> String {
    let digits = format!("{:06}", code % 1_000_000);
    format!("{} {}", &digits[..3], &digits[3..])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn symmetric_and_in_range() {
        let a = Fingerprint([1; 32]);
        let b = Fingerprint([2; 32]);
        let code = verification_code(&a, &b);
        assert_eq!(code, verification_code(&b, &a));
        assert!(code < 1_000_000);
        assert_ne!(code, verification_code(&a, &Fingerprint([3; 32])));
    }

    #[test]
    fn formatting() {
        assert_eq!(format_code(42_917), "042 917");
        assert_eq!(format_code(0), "000 000");
        assert_eq!(format_code(999_999), "999 999");
    }
}
