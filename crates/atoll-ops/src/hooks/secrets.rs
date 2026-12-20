//! The node's `webhooks.key` lives alongside the embedded database. Only the
//! encrypted signing keys and the authenticated rotation deadline enter redb.

use std::{
    fs::File,
    io::{ErrorKind, Read, Write},
    path::Path,
    time::Duration,
};

use atoll_types::{ApiError, ErrorCode, Timestamp};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use ring::{aead, hmac};
use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;
use zeroize::Zeroizing;

const KEY_FILE: &str = "webhooks.key";
const KEY_SIZE: usize = 32;
const OVERLAP: Duration = Duration::from_secs(15 * 60);

#[derive(Clone)]
pub(super) struct Key(aead::LessSafeKey);

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Secrets {
    nonce: [u8; aead::NONCE_LEN],
    ciphertext: Vec<u8>,
    overlap_until: Option<Timestamp>,
}

impl std::fmt::Debug for Secrets {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Secrets").finish_non_exhaustive()
    }
}

impl Secrets {
    pub(super) fn overlap_until(&self) -> Option<Timestamp> {
        self.overlap_until
    }
}

fn unavailable() -> ApiError {
    ApiError::new(ErrorCode::Unavailable, "Webhook signing key unavailable")
}

pub(super) fn timestamp(now: Timestamp) -> String {
    now.into_jiff().as_second().to_string()
}

fn aad(destination: &str, until: Option<Timestamp>) -> aead::Aad<String> {
    let deadline = until.map(|t| t.to_string()).unwrap_or_default();
    aead::Aad::from(format!("atoll.webhooks.v1\0{destination}\0{deadline}"))
}

impl Key {
    pub(super) fn open(data_dir: &Path) -> Result<Self, ApiError> {
        let path = data_dir.join(KEY_FILE);
        if !path.try_exists().map_err(|_| unavailable())? {
            // Publish a complete, synced, owner-only file without replacing a
            // key created concurrently or exposing a partial key after a crash.
            let mut bytes = Zeroizing::new([0; KEY_SIZE]);
            getrandom::fill(&mut bytes[..]).map_err(|_| unavailable())?;
            let mut tmp = NamedTempFile::new_in(data_dir).map_err(|_| unavailable())?;
            tmp.write_all(&bytes[..]).map_err(|_| unavailable())?;
            tmp.as_file().sync_all().map_err(|_| unavailable())?;
            if let Err(error) = tmp.persist_noclobber(&path)
                && error.error.kind() != ErrorKind::AlreadyExists
            {
                return Err(unavailable());
            }
            #[cfg(unix)]
            File::open(data_dir)
                .and_then(|dir| dir.sync_all())
                .map_err(|_| unavailable())?;
        }
        Self::existing(data_dir)
    }

    // A missing file on a configured installation requires restore. Never
    // silently encrypt new destinations under a replacement node key.
    pub(super) fn existing(data_dir: &Path) -> Result<Self, ApiError> {
        let path = data_dir.join(KEY_FILE);
        let mut bytes = Zeroizing::new([0; KEY_SIZE]);
        let metadata = path.symlink_metadata().map_err(|_| unavailable())?;
        if !metadata.is_file() || metadata.len() != KEY_SIZE as u64 {
            return Err(unavailable());
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if metadata.permissions().mode() & 0o077 != 0 {
                return Err(unavailable());
            }
        }
        File::open(path)
            .and_then(|mut file| file.read_exact(&mut bytes[..]))
            .map_err(|_| unavailable())?;
        let key = aead::UnboundKey::new(&aead::CHACHA20_POLY1305, &bytes[..])
            .map_err(|_| unavailable())?;
        Ok(Self(aead::LessSafeKey::new(key)))
    }

    pub(super) fn generate(&self, destination: &str) -> Result<(Secrets, String), ApiError> {
        self.issue(destination, None)
    }

    pub(super) fn rotate(
        &self,
        destination: &str,
        secrets: &mut Secrets,
        now: Timestamp,
    ) -> Result<String, ApiError> {
        if secrets.overlap_until().is_some_and(|end| now < end) {
            return Err(ApiError::new(
                ErrorCode::Conflict,
                "Wait for the current webhook signing key overlap to end",
            ));
        }
        let until = now.checked_add(OVERLAP).ok_or_else(unavailable)?;
        let old = self.decrypt(destination, secrets)?;
        let (replacement, issued) = self.issue(destination, Some((&old[..KEY_SIZE], until)))?;
        *secrets = replacement;
        Ok(issued)
    }

    fn issue(
        &self,
        destination: &str,
        previous: Option<(&[u8], Timestamp)>,
    ) -> Result<(Secrets, String), ApiError> {
        // Seal both generations together so a database edit cannot substitute
        // a different previous key or extend its deadline.
        let mut plaintext = Zeroizing::new([0; 2 * KEY_SIZE]);
        let (current, old) = plaintext.split_at_mut(KEY_SIZE);
        getrandom::fill(current).map_err(|_| unavailable())?;
        let overlap_until = previous.map(|(key, until)| {
            old.copy_from_slice(key);
            until
        });
        let issued = URL_SAFE_NO_PAD.encode(current);
        let mut nonce = [0; aead::NONCE_LEN];
        getrandom::fill(&mut nonce).map_err(|_| unavailable())?;
        let tag = self
            .0
            .seal_in_place_separate_tag(
                aead::Nonce::assume_unique_for_key(nonce),
                aad(destination, overlap_until),
                &mut plaintext[..],
            )
            .map_err(|_| unavailable())?;
        let mut ciphertext = plaintext.to_vec();
        ciphertext.extend_from_slice(tag.as_ref());
        Ok((
            Secrets {
                nonce,
                ciphertext,
                overlap_until,
            },
            issued,
        ))
    }

    fn decrypt(
        &self,
        destination: &str,
        secrets: &Secrets,
    ) -> Result<Zeroizing<Vec<u8>>, ApiError> {
        let mut bytes = Zeroizing::new(secrets.ciphertext.clone());
        let plaintext = self
            .0
            .open_in_place(
                aead::Nonce::assume_unique_for_key(secrets.nonce),
                aad(destination, secrets.overlap_until()),
                &mut bytes,
            )
            .map_err(|_| unavailable())?;
        if plaintext.len() != 2 * KEY_SIZE {
            return Err(unavailable());
        }
        bytes.truncate(2 * KEY_SIZE);
        Ok(bytes)
    }

    pub(super) fn sign(
        &self,
        destination: &str,
        secrets: &Secrets,
        now: Timestamp,
        body: &[u8],
    ) -> Result<String, ApiError> {
        let keys = self.decrypt(destination, secrets)?;
        let (current, previous) = keys.split_at(KEY_SIZE);
        let ts = timestamp(now);
        let signature = |raw: &[u8]| {
            // The receiver uses the exact string issued at creation or rotation.
            let secret = Zeroizing::new(URL_SAFE_NO_PAD.encode(raw));
            let key = hmac::Key::new(hmac::HMAC_SHA256, secret.as_bytes());
            let mut mac = hmac::Context::with_key(&key);
            mac.update(ts.as_bytes());
            mac.update(b".");
            mac.update(body);
            format!("v1={}", URL_SAFE_NO_PAD.encode(mac.sign()))
        };
        let mut header = signature(current);
        if secrets.overlap_until().is_some_and(|end| now < end) {
            header.push(',');
            header.push_str(&signature(previous));
        }
        Ok(header)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DESTINATION: &str = "synthetic";
    const BODY: &[u8] = br#"{"version":1}"#;

    fn verifies(secret: &str, now: Timestamp, body: &[u8], header: &str) -> bool {
        let key = hmac::Key::new(hmac::HMAC_SHA256, secret.as_bytes());
        let message = [timestamp(now).as_bytes(), b".", body].concat();
        header
            .split(',')
            .filter_map(|s| s.strip_prefix("v1="))
            .filter_map(|v| URL_SAFE_NO_PAD.decode(v).ok())
            .any(|tag| hmac::verify(&key, &message, &tag).is_ok())
    }

    #[test]
    fn rotation_signs_with_both_keys_until_deadline() {
        let dir = tempfile::tempdir().unwrap();
        let key = Key::open(dir.path()).unwrap();
        let now = Timestamp::now();
        let (mut secrets, first) = key.generate(DESTINATION).unwrap();
        let original = key.sign(DESTINATION, &secrets, now, BODY).unwrap();
        assert!(verifies(&first, now, BODY, &original));
        assert!(!verifies(&first, now, b"changed", &original));
        let second = key.rotate(DESTINATION, &mut secrets, now).unwrap();
        assert!(first != second);
        let end = now.checked_add(OVERLAP).unwrap();
        assert_eq!(secrets.overlap_until(), Some(end));
        assert_eq!(
            key.rotate(DESTINATION, &mut secrets, now).unwrap_err().code,
            ErrorCode::Conflict
        );
        let header = key.sign(DESTINATION, &secrets, now, BODY).unwrap();
        assert_eq!(header.split(',').count(), 2);
        assert!(verifies(&first, now, BODY, &header));
        assert!(verifies(&second, now, BODY, &header));
        assert!(!verifies(&second, end, BODY, &header));
        let header = key.sign(DESTINATION, &secrets, end, BODY).unwrap();
        assert!(!verifies(&first, end, BODY, &header));
        assert!(verifies(&second, end, BODY, &header));
        key.rotate(DESTINATION, &mut secrets, end).unwrap();
    }

    #[test]
    fn ciphertext_survives_restart_and_authenticates_destination_and_deadline() {
        let dir = tempfile::tempdir().unwrap();
        let key = Key::open(dir.path()).unwrap();
        let now = Timestamp::now();
        let (secrets, issued) = key.generate(DESTINATION).unwrap();
        let stored = serde_json::to_string(&secrets).unwrap();
        assert!(!stored.contains(&issued));
        let mut restored: Secrets = serde_json::from_str(&stored).unwrap();
        let key = Key::open(dir.path()).unwrap();
        let header = key.sign(DESTINATION, &restored, now, BODY).unwrap();
        assert!(verifies(&issued, now, BODY, &header));
        assert!(key.sign("another", &restored, now, BODY).is_err());
        let other_dir = tempfile::tempdir().unwrap();
        let other = Key::open(other_dir.path()).unwrap();
        assert!(other.sign(DESTINATION, &restored, now, BODY).is_err());
        restored.overlap_until = Some(now);
        assert!(key.sign(DESTINATION, &restored, now, BODY).is_err());
        restored.overlap_until = None;
        restored.ciphertext[0] ^= 1;
        assert!(key.sign(DESTINATION, &restored, now, BODY).is_err());
    }

    #[test]
    fn refuses_damaged_node_key_without_replacing_it() {
        let dir = tempfile::tempdir().unwrap();
        Key::open(dir.path()).unwrap();
        let path = dir.path().join(KEY_FILE);
        std::fs::write(&path, []).unwrap();
        assert!(Key::open(dir.path()).is_err());
        assert_eq!(path.metadata().unwrap().len(), 0);
    }

    #[cfg(unix)]
    #[test]
    fn requires_owner_only_key_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        Key::open(dir.path()).unwrap();
        let path = dir.path().join(KEY_FILE);
        let mut permissions = path.metadata().unwrap().permissions();
        assert_eq!(permissions.mode() & 0o077, 0);
        permissions.set_mode(0o644);
        std::fs::set_permissions(path, permissions).unwrap();
        assert!(Key::open(dir.path()).is_err());
    }
}
