//! Resume keys: how a receiver finds a partial download again.

use crate::ids::DeviceId;

const RESUME_DOMAIN: &[u8] = b"onedrop/resume/v1";

/// Key of a partial file in the receiver's resume journal.
///
/// Includes the sender's authenticated device id, so one device can never
/// write into another device's partial file, and the file's size, modified
/// time and chunk size, so a changed source file starts fresh.
pub fn resume_key(
    peer: &DeviceId,
    rel_path: &str,
    size: u64,
    modified_unix_ms: Option<i64>,
    chunk_size: u32,
) -> [u8; 16] {
    let mut h = blake3::Hasher::new();
    h.update(RESUME_DOMAIN);
    h.update(&peer.0);
    h.update(&(rel_path.len() as u64).to_le_bytes());
    h.update(rel_path.as_bytes());
    h.update(&size.to_le_bytes());
    match modified_unix_ms {
        Some(ms) => {
            h.update(&[1u8]);
            h.update(&ms.to_le_bytes());
        }
        None => {
            h.update(&[0u8]);
        }
    }
    h.update(&chunk_size.to_le_bytes());
    let mut key = [0u8; 16];
    key.copy_from_slice(&h.finalize().as_bytes()[..16]);
    key
}

#[cfg(test)]
mod tests {
    use super::*;

    const CS: u32 = 1 << 22;

    #[test]
    fn same_inputs_same_key() {
        let p = DeviceId([1; 16]);
        assert_eq!(
            resume_key(&p, "a/b.mp4", 10, Some(5), CS),
            resume_key(&p, "a/b.mp4", 10, Some(5), CS)
        );
    }

    #[test]
    fn every_input_changes_the_key() {
        let p = DeviceId([1; 16]);
        let base = resume_key(&p, "a/b.mp4", 10, Some(5), CS);
        assert_ne!(
            base,
            resume_key(&DeviceId([2; 16]), "a/b.mp4", 10, Some(5), CS)
        );
        assert_ne!(base, resume_key(&p, "a/c.mp4", 10, Some(5), CS));
        assert_ne!(base, resume_key(&p, "a/b.mp4", 11, Some(5), CS));
        assert_ne!(base, resume_key(&p, "a/b.mp4", 10, Some(6), CS));
        assert_ne!(base, resume_key(&p, "a/b.mp4", 10, None, CS));
        assert_ne!(base, resume_key(&p, "a/b.mp4", 10, Some(5), CS * 2));
    }
}
