//! Recovery keys and the sealing of per-generation data keys.
//!
//! The construction follows the X25519 recipient of the age file format: an
//! ephemeral X25519 key agrees a secret with the recipient's public key, a
//! key derivation (BLAKE3 in its key derivation mode, over the shared
//! secret and both public keys) gives a one-time wrapping key, and
//! ChaCha20-Poly1305 seals the random data key under it. The host only needs
//! the public recipient key to take backups; the secret recovery key is only
//! needed to restore and never lives beside the backups.

use std::fmt;

use ring::aead;
use x25519_dalek::{PublicKey, StaticSecret};
use zeroize::Zeroizing;

use super::BackupError;

const SECRET_PREFIX: &str = "atoll-recovery-v1-";
const PUBLIC_PREFIX: &str = "atoll-recipient-v1-";
const WRAP_CONTEXT: &str = "atoll backup v1 data key wrap";

/// Size of every symmetric key in the backup format.
pub const KEY_LEN: usize = 32;

/// A symmetric key that is erased when dropped.
pub(crate) type SecretKey = Zeroizing<[u8; KEY_LEN]>;

pub(crate) fn random_key() -> Result<SecretKey, BackupError> {
    let mut key = Zeroizing::new([0; KEY_LEN]);
    getrandom::fill(&mut key[..]).map_err(|_| BackupError::Random)?;
    Ok(key)
}

/// The secret half. Keep it offline, outside the data directory and away from
/// the backup repository. Losing it makes every backup unreadable.
pub struct RecoveryKey(StaticSecret);

impl fmt::Debug for RecoveryKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("RecoveryKey(..)")
    }
}

impl RecoveryKey {
    /// Generate a new random recovery key.
    pub fn generate() -> Result<Self, BackupError> {
        Ok(Self(StaticSecret::from(*random_key()?)))
    }

    /// Parse the text form written by [`Self::encode`], ignoring surrounding
    /// whitespace.
    pub fn parse(text: &str) -> Result<Self, BackupError> {
        let hex = text
            .trim()
            .strip_prefix(SECRET_PREFIX)
            .ok_or(BackupError::InvalidRecoveryKey)?;
        let bytes = decode_hex(hex).ok_or(BackupError::InvalidRecoveryKey)?;
        Ok(Self(StaticSecret::from(*bytes)))
    }

    /// Text form for the operator's file, followed by a newline.
    pub fn encode(&self) -> Zeroizing<String> {
        let bytes = Zeroizing::new(self.0.to_bytes());
        Zeroizing::new(format!("{SECRET_PREFIX}{}\n", encode_hex(&bytes[..])))
    }

    /// The public recipient that backups are sealed to.
    pub fn recipient(&self) -> Recipient {
        Recipient(PublicKey::from(&self.0))
    }
}

/// The public half, safe to store in the configuration and the repository.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Recipient(PublicKey);

impl fmt::Debug for Recipient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

impl fmt::Display for Recipient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{PUBLIC_PREFIX}{}", encode_hex(self.0.as_bytes()))
    }
}

impl std::str::FromStr for Recipient {
    type Err = BackupError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let hex = text
            .trim()
            .strip_prefix(PUBLIC_PREFIX)
            .ok_or(BackupError::InvalidRecipient)?;
        let bytes = decode_hex(hex).ok_or(BackupError::InvalidRecipient)?;
        Ok(Self(PublicKey::from(*bytes)))
    }
}

/// A data key sealed to a recipient.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub(crate) struct WrappedKey {
    /// Ephemeral public key, hexadecimal.
    pub ephemeral: String,
    /// Sealed data key and tag, hexadecimal.
    pub sealed: String,
}

fn wrapping_key(shared: &[u8; 32], ephemeral: &PublicKey, recipient: &PublicKey) -> SecretKey {
    let mut hasher = blake3::Hasher::new_derive_key(WRAP_CONTEXT);
    hasher.update(shared);
    hasher.update(ephemeral.as_bytes());
    hasher.update(recipient.as_bytes());
    Zeroizing::new(*hasher.finalize().as_bytes())
}

impl Recipient {
    pub(crate) fn wrap(&self, data_key: &[u8; KEY_LEN]) -> Result<WrappedKey, BackupError> {
        let ephemeral = StaticSecret::from(*random_key()?);
        let ephemeral_public = PublicKey::from(&ephemeral);
        let shared = ephemeral.diffie_hellman(&self.0);
        if !shared.was_contributory() {
            return Err(BackupError::InvalidRecipient);
        }
        let key = wrapping_key(shared.as_bytes(), &ephemeral_public, &self.0);
        // The wrapping key is used exactly once, so a zero nonce is safe.
        let sealed = seal(&key, [0; aead::NONCE_LEN], b"atoll.backup.wrap", data_key)?;
        Ok(WrappedKey {
            ephemeral: encode_hex(ephemeral_public.as_bytes()),
            sealed: encode_hex(&sealed),
        })
    }
}

impl RecoveryKey {
    pub(crate) fn unwrap_key(&self, wrapped: &WrappedKey) -> Result<SecretKey, BackupError> {
        let ephemeral = decode_hex(&wrapped.ephemeral).ok_or(BackupError::WrongRecoveryKey)?;
        let ephemeral = PublicKey::from(*ephemeral);
        let shared = self.0.diffie_hellman(&ephemeral);
        let key = wrapping_key(shared.as_bytes(), &ephemeral, self.recipient().public());
        let sealed = decode_bytes(&wrapped.sealed).ok_or(BackupError::WrongRecoveryKey)?;
        let plain = open(&key, [0; aead::NONCE_LEN], b"atoll.backup.wrap", sealed)
            .map_err(|_| BackupError::WrongRecoveryKey)?;
        let bytes: [u8; KEY_LEN] = plain
            .as_slice()
            .try_into()
            .map_err(|_| BackupError::WrongRecoveryKey)?;
        Ok(Zeroizing::new(bytes))
    }
}

impl Recipient {
    fn public(&self) -> &PublicKey {
        &self.0
    }
}

/// Seal with ChaCha20-Poly1305. Every key passed here encrypts one message.
pub(crate) fn seal(
    key: &[u8; KEY_LEN],
    nonce: [u8; aead::NONCE_LEN],
    aad: &[u8],
    plain: &[u8],
) -> Result<Vec<u8>, BackupError> {
    let key = aead::LessSafeKey::new(
        aead::UnboundKey::new(&aead::CHACHA20_POLY1305, key).map_err(|_| BackupError::Crypto)?,
    );
    let mut buffer = plain.to_vec();
    key.seal_in_place_append_tag(
        aead::Nonce::assume_unique_for_key(nonce),
        aead::Aad::from(aad),
        &mut buffer,
    )
    .map_err(|_| BackupError::Crypto)?;
    Ok(buffer)
}

/// Open a ChaCha20-Poly1305 message, failing on any modification.
pub(crate) fn open(
    key: &[u8; KEY_LEN],
    nonce: [u8; aead::NONCE_LEN],
    aad: &[u8],
    mut sealed: Vec<u8>,
) -> Result<Zeroizing<Vec<u8>>, BackupError> {
    let key = aead::LessSafeKey::new(
        aead::UnboundKey::new(&aead::CHACHA20_POLY1305, key).map_err(|_| BackupError::Crypto)?,
    );
    let len = key
        .open_in_place(
            aead::Nonce::assume_unique_for_key(nonce),
            aead::Aad::from(aad),
            &mut sealed,
        )
        .map_err(|_| BackupError::Crypto)?
        .len();
    sealed.truncate(len);
    Ok(Zeroizing::new(sealed))
}

pub(crate) fn encode_hex(bytes: &[u8]) -> String {
    use fmt::Write;
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

pub(crate) fn decode_bytes(hex: &str) -> Option<Vec<u8>> {
    if !hex.len().is_multiple_of(2) {
        return None;
    }
    (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(hex.get(i..i + 2)?, 16).ok())
        .collect()
}

fn decode_hex(hex: &str) -> Option<SecretKey> {
    let bytes = Zeroizing::new(decode_bytes(hex)?);
    let array: [u8; KEY_LEN] = bytes.as_slice().try_into().ok()?;
    Some(Zeroizing::new(array))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrapped_keys_open_only_with_the_matching_recovery_key() -> Result<(), BackupError> {
        let recovery = RecoveryKey::generate()?;
        let parsed = RecoveryKey::parse(&recovery.encode())?;
        let recipient: Recipient = recovery.recipient().to_string().parse()?;
        assert_eq!(parsed.recipient(), recipient);
        let data = random_key()?;
        let wrapped = recipient.wrap(&data)?;
        assert_eq!(&*parsed.unwrap_key(&wrapped)?, &*data);
        let other = RecoveryKey::generate()?;
        assert!(matches!(
            other.unwrap_key(&wrapped),
            Err(BackupError::WrongRecoveryKey)
        ));
        assert!(format!("{recovery:?}").contains(".."));
        assert!(RecoveryKey::parse("atoll-recovery-v1-00").is_err());
        Ok(())
    }
}
