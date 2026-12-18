//! The device identity: an ECDSA P-256 key and a self-signed certificate.
//! The SHA-256 of the certificate's SubjectPublicKeyInfo is the device's
//! fingerprint, and its first 16 bytes are the device id.

use std::fs;
use std::io::Write;
use std::path::Path;

use anyhow::{Context, Result};
use onedrop_proto::{DeviceId, Fingerprint};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};

const CERT_FILE: &str = "identity.crt.der";
const KEY_FILE: &str = "identity.key.der";
const LOCK_FILE: &str = "identity.lock";

pub struct Identity {
    cert: CertificateDer<'static>,
    key_pkcs8: Vec<u8>,
    fingerprint: Fingerprint,
}

impl std::fmt::Debug for Identity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Never print the private key.
        f.debug_struct("Identity")
            .field("fingerprint", &self.fingerprint)
            .finish_non_exhaustive()
    }
}

impl Identity {
    /// A fresh identity, not saved anywhere.
    pub fn generate() -> Result<Self> {
        let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256)?;
        let mut params = rcgen::CertificateParams::new(vec![crate::net::SERVER_NAME.to_owned()])?;
        params.distinguished_name = rcgen::DistinguishedName::new();
        params
            .distinguished_name
            .push(rcgen::DnType::CommonName, "One Drop device");
        let cert = params.self_signed(&key)?;
        Self::from_parts(cert.der().clone(), key.serialize_der())
    }

    /// Loads the identity saved in `dir`, or creates and saves a new one.
    pub fn load_or_create(dir: &Path) -> Result<Self> {
        let cert_path = dir.join(CERT_FILE);
        let key_path = dir.join(KEY_FILE);
        fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        // One process at a time: two first starts at once must not each
        // write half of a pair. Released when `_lock` is dropped.
        let _lock = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(dir.join(LOCK_FILE))
            .with_context(|| format!("opening the identity lock in {}", dir.display()))?;
        _lock.lock().context("locking the device identity")?;
        if cert_path.exists() && key_path.exists() {
            let cert =
                fs::read(&cert_path).with_context(|| format!("reading {}", cert_path.display()))?;
            let key =
                fs::read(&key_path).with_context(|| format!("reading {}", key_path.display()))?;
            match Self::from_parts(CertificateDer::from(cert), key) {
                Ok(identity) => return Ok(identity),
                // A damaged pair (say, cut short by a power loss) can never
                // load; starting over with a new identity beats failing
                // every start.
                Err(err) => {
                    tracing::warn!("device identity is damaged, making a new one: {err:#}");
                    let _ = fs::remove_file(&key_path);
                    let _ = fs::remove_file(&cert_path);
                }
            }
        }
        let identity = Self::generate()?;
        // The key goes in last, by rename, so a run that stops halfway leaves
        // no lone file that would block the next try.
        let tmp = dir.join(format!("{KEY_FILE}.tmp"));
        let _ = fs::remove_file(&tmp);
        write_private(&tmp, &identity.key_pkcs8)?;
        let mut cert_file = fs::File::create(&cert_path)
            .with_context(|| format!("writing {}", cert_path.display()))?;
        cert_file.write_all(identity.cert.as_ref())?;
        cert_file.sync_all()?;
        drop(cert_file);
        fs::rename(&tmp, &key_path).with_context(|| format!("writing {}", key_path.display()))?;
        Ok(identity)
    }

    fn from_parts(cert: CertificateDer<'static>, key_pkcs8: Vec<u8>) -> Result<Self> {
        let fingerprint = fingerprint_of(&cert).context("device certificate is not valid X.509")?;
        let key =
            rcgen::KeyPair::try_from(key_pkcs8.as_slice()).context("device key is not valid")?;
        let (_, parsed) = x509_parser::parse_x509_certificate(cert.as_ref())
            .map_err(|e| anyhow::anyhow!("device certificate is not valid X.509: {e}"))?;
        anyhow::ensure!(
            parsed.public_key().subject_public_key.data.as_ref() == key.public_key_raw(),
            "device key does not match its certificate"
        );
        Ok(Self {
            cert,
            key_pkcs8,
            fingerprint,
        })
    }

    pub fn fingerprint(&self) -> Fingerprint {
        self.fingerprint
    }

    pub fn device_id(&self) -> DeviceId {
        self.fingerprint.device_id()
    }

    pub(crate) fn cert_chain(&self) -> Vec<CertificateDer<'static>> {
        vec![self.cert.clone()]
    }

    pub(crate) fn private_key(&self) -> PrivateKeyDer<'static> {
        PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(self.key_pkcs8.clone()))
    }
}

/// SHA-256 of a certificate's SubjectPublicKeyInfo, or `None` if the
/// certificate does not parse.
pub fn fingerprint_of(cert: &CertificateDer<'_>) -> Option<Fingerprint> {
    let (_, parsed) = x509_parser::parse_x509_certificate(cert.as_ref()).ok()?;
    let digest = ring::digest::digest(
        &ring::digest::SHA256,
        parsed.tbs_certificate.subject_pki.raw,
    );
    let mut fp = [0u8; 32];
    fp.copy_from_slice(digest.as_ref());
    Some(Fingerprint(fp))
}

fn write_private(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(path)
        .with_context(|| format!("creating {}", path.display()))?;
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_half_written_identity_is_replaced() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join(KEY_FILE), b"left over").unwrap();
        let a = Identity::load_or_create(dir.path()).unwrap();
        let b = Identity::load_or_create(dir.path()).unwrap();
        assert_eq!(a.fingerprint(), b.fingerprint());
    }

    #[test]
    fn starts_at_once_agree_on_one_identity() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_path_buf();
        let fps: Vec<_> = (0..8)
            .map(|_| {
                let p = path.clone();
                std::thread::spawn(move || Identity::load_or_create(&p).unwrap().fingerprint())
            })
            .collect::<Vec<_>>()
            .into_iter()
            .map(|t| t.join().unwrap())
            .collect();
        assert!(fps.iter().all(|f| *f == fps[0]));
        assert_eq!(
            Identity::load_or_create(&path).unwrap().fingerprint(),
            fps[0]
        );
    }

    #[test]
    fn a_damaged_identity_is_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let a = Identity::load_or_create(dir.path()).unwrap();
        let cert = dir.path().join(CERT_FILE);
        let bytes = fs::read(&cert).unwrap();
        fs::write(&cert, &bytes[..bytes.len() / 2]).unwrap();
        let b = Identity::load_or_create(dir.path()).unwrap();
        assert_ne!(a.fingerprint(), b.fingerprint());
        let c = Identity::load_or_create(dir.path()).unwrap();
        assert_eq!(b.fingerprint(), c.fingerprint());
    }

    #[test]
    fn identity_survives_reload() {
        let dir = tempfile::tempdir().unwrap();
        let a = Identity::load_or_create(dir.path()).unwrap();
        let b = Identity::load_or_create(dir.path()).unwrap();
        assert_eq!(a.fingerprint(), b.fingerprint());
        assert_eq!(a.device_id(), a.fingerprint().device_id());
    }

    #[test]
    fn different_devices_differ() {
        let a = Identity::generate().unwrap();
        let b = Identity::generate().unwrap();
        assert_ne!(a.fingerprint(), b.fingerprint());
    }

    #[test]
    fn debug_hides_key() {
        let id = Identity::generate().unwrap();
        let shown = format!("{id:?}");
        assert!(shown.contains("fingerprint"));
        assert!(!shown.contains("key"));
    }
}
