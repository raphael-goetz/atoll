//! Node-local sealing keys for secrets stored in the embedded database.
//!
//! Each purpose has its own owner-only key file next to the database, such
//! as `webhooks.key` or `assistant.key`. Only ciphertext enters redb. A
//! database copy without the key file reveals nothing, and a damaged or
//! missing file on a configured installation fails closed instead of being
//! replaced.

use std::{
    fs::File,
    io::{ErrorKind, Read, Write},
    path::Path,
};

use ring::aead;
use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;
use zeroize::Zeroizing;

pub(crate) const KEY_SIZE: usize = 32;

/// The key file is unusable or the ciphertext does not authenticate.
#[derive(Debug)]
pub(crate) struct Unavailable;

/// Open the key, creating it on first use.
pub(crate) fn open_or_create(
    data_dir: &Path,
    file: &str,
) -> Result<aead::LessSafeKey, Unavailable> {
    let path = data_dir.join(file);
    if !path.try_exists().map_err(|_| Unavailable)? {
        // Publish a complete, synced, owner-only file without replacing a
        // key created concurrently or exposing a partial key after a crash.
        let mut bytes = Zeroizing::new([0; KEY_SIZE]);
        getrandom::fill(&mut bytes[..]).map_err(|_| Unavailable)?;
        let mut tmp = NamedTempFile::new_in(data_dir).map_err(|_| Unavailable)?;
        tmp.write_all(&bytes[..]).map_err(|_| Unavailable)?;
        tmp.as_file().sync_all().map_err(|_| Unavailable)?;
        if let Err(error) = tmp.persist_noclobber(&path)
            && error.error.kind() != ErrorKind::AlreadyExists
        {
            return Err(Unavailable);
        }
        #[cfg(unix)]
        File::open(data_dir)
            .and_then(|dir| dir.sync_all())
            .map_err(|_| Unavailable)?;
    }
    existing(data_dir, file)
}

/// Open an existing owner-only key file.
pub(crate) fn existing(data_dir: &Path, file: &str) -> Result<aead::LessSafeKey, Unavailable> {
    let bytes = existing_bytes(data_dir, file)?;
    let key =
        aead::UnboundKey::new(&aead::CHACHA20_POLY1305, &bytes[..]).map_err(|_| Unavailable)?;
    Ok(aead::LessSafeKey::new(key))
}

/// The raw bytes of a key file, creating it on first use, for keys that feed
/// a derivation instead of a cipher.
pub(crate) fn raw_key(
    data_dir: &Path,
    file: &str,
) -> Result<Zeroizing<[u8; KEY_SIZE]>, Unavailable> {
    open_or_create(data_dir, file)?;
    existing_bytes(data_dir, file)
}

fn existing_bytes(data_dir: &Path, file: &str) -> Result<Zeroizing<[u8; KEY_SIZE]>, Unavailable> {
    let path = data_dir.join(file);
    let mut bytes = Zeroizing::new([0; KEY_SIZE]);
    let metadata = path.symlink_metadata().map_err(|_| Unavailable)?;
    if !metadata.is_file() || metadata.len() != KEY_SIZE as u64 {
        return Err(Unavailable);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o077 != 0 {
            return Err(Unavailable);
        }
    }
    File::open(path)
        .and_then(|mut file| file.read_exact(&mut bytes[..]))
        .map_err(|_| Unavailable)?;
    Ok(bytes)
}

/// A secret sealed with ChaCha20-Poly1305 under a node key. The associated
/// data binds it to one purpose and owner, so a database edit cannot move
/// it to another record.
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Sealed {
    nonce: [u8; aead::NONCE_LEN],
    ciphertext: Vec<u8>,
}

impl std::fmt::Debug for Sealed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Sealed").finish_non_exhaustive()
    }
}

pub(crate) fn seal(
    key: &aead::LessSafeKey,
    aad: &str,
    secret: &[u8],
) -> Result<Sealed, Unavailable> {
    let mut nonce = [0; aead::NONCE_LEN];
    getrandom::fill(&mut nonce).map_err(|_| Unavailable)?;
    let mut ciphertext = secret.to_vec();
    key.seal_in_place_append_tag(
        aead::Nonce::assume_unique_for_key(nonce),
        aead::Aad::from(aad.as_bytes()),
        &mut ciphertext,
    )
    .map_err(|_| Unavailable)?;
    Ok(Sealed { nonce, ciphertext })
}

pub(crate) fn open(
    key: &aead::LessSafeKey,
    aad: &str,
    sealed: &Sealed,
) -> Result<Zeroizing<Vec<u8>>, Unavailable> {
    let mut bytes = Zeroizing::new(sealed.ciphertext.clone());
    let len = key
        .open_in_place(
            aead::Nonce::assume_unique_for_key(sealed.nonce),
            aead::Aad::from(aad.as_bytes()),
            &mut bytes,
        )
        .map_err(|_| Unavailable)?
        .len();
    bytes.truncate(len);
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sealed_secrets_are_bound_to_their_purpose() {
        let dir = tempfile::tempdir().unwrap();
        let key = open_or_create(dir.path(), "test.key").unwrap();
        let sealed = seal(&key, "a", b"secret").unwrap();
        assert_eq!(&open(&key, "a", &sealed).unwrap()[..], b"secret");
        assert!(open(&key, "b", &sealed).is_err());
        assert!(!format!("{sealed:?}").contains("secret"));
        let other = tempfile::tempdir().unwrap();
        let replacement = open_or_create(other.path(), "test.key").unwrap();
        assert!(open(&replacement, "a", &sealed).is_err());
    }
}
