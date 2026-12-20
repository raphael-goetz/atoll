//! Java 26.4 online login key exchange. Each side gets a distinct AES key and
//! IV for each direction. Enable them only after the options acknowledgement.
//!
//! The transcript and Java IV generation follow the pinned engine in
//! `vendor/pumpkin/crates/pumpkin-core/src/server/session_key_exchange.rs`.

use data_encoding::BASE32HEX_NOPAD;
use hkdf::Hkdf;
use hmac::{Hmac, KeyInit, Mac};
use pumpkin_util::random::{RandomImpl, legacy_rand::LegacyRand};
use sha2::Sha256;
use x25519_dalek::{X25519_BASEPOINT_BYTES, x25519};

use crate::{PROTOCOL_VERSION, WireError};

/// Server ID in the online encryption request and key derivation.
pub const SERVER_NAME: &str = "server";

// SubjectPublicKeyInfo for X25519 with a 32-byte public point.
const X509_HEADER: &[u8] = &[0x30, 42, 0x30, 5, 6, 3, 43, 101, 110, 3, 33, 0];
const SALT_SUFFIX: [i64; 3] = [
    3_195_254_534_265_565_831,
    8_302_438_179_253_405_948,
    6_794_457_759_077_931_664,
];

/// Local AES/CFB8 stream parameters and the value used to verify this login.
pub struct SessionKeys {
    /// Key for incoming bytes.
    pub inbound_key: [u8; 16],
    /// Initialization vector for incoming bytes.
    pub inbound_iv: [u8; 16],
    /// Key for outgoing bytes.
    pub outbound_key: [u8; 16],
    /// Initialization vector for outgoing bytes.
    pub outbound_iv: [u8; 16],
    /// Mojang session server `serverId` for this exchange.
    pub server_hash: String,
}

/// A single pending online encryption request, consumed by the client's reply.
pub struct SessionExchange {
    salt: i64,
    private: [u8; 32],
    public: [u8; 44],
}

impl Default for SessionExchange {
    fn default() -> Self {
        Self::new()
    }
}

impl SessionExchange {
    /// Generate a fresh salt and ephemeral server key.
    pub fn new() -> Self {
        let private = rand::random();
        Self {
            salt: rand::random(),
            private,
            public: public_key(private),
        }
    }

    /// Salt for this request.
    pub fn salt(&self) -> i64 {
        self.salt
    }

    /// DER-encoded server public key for this request.
    pub fn public_key(&self) -> &[u8] {
        &self.public
    }

    /// Verify the response against the actual login name and recover the server's keys.
    pub fn finish(
        self,
        username: &str,
        client_key: &[u8],
        signature: &[u8],
    ) -> Result<SessionKeys, WireError> {
        let transcript = Transcript {
            protocol: PROTOCOL_VERSION,
            salt: self.salt,
            username,
            server_key: &self.public,
            client_key,
        };
        let shared = shared_secret(self.private, client_key)?;
        let (_, keys) = transcript.derive(shared, Some(signature))?;
        Ok(keys)
    }
}

/// Bot-side reply to an authenticated Java 26.4 encryption request.
pub struct ClientResponse {
    /// DER-encoded client public key to send in the response.
    pub public_key: [u8; 44],
    /// Transcript authentication code to send alongside the public key.
    pub signature: [u8; 32],
    /// Stream parameters from the client's perspective.
    pub keys: SessionKeys,
}

/// Answer an online request using the pinned protocol and [`SERVER_NAME`].
pub fn client_response(
    username: &str,
    salt: i64,
    server_key: &[u8],
) -> Result<ClientResponse, WireError> {
    let private = rand::random();
    let public_key = public_key(private);
    let transcript = Transcript {
        protocol: PROTOCOL_VERSION,
        salt,
        username,
        server_key,
        client_key: &public_key,
    };
    let (signature, mut keys) = transcript.derive(shared_secret(private, server_key)?, None)?;
    std::mem::swap(&mut keys.inbound_key, &mut keys.outbound_key);
    std::mem::swap(&mut keys.inbound_iv, &mut keys.outbound_iv);
    Ok(ClientResponse {
        public_key,
        signature,
        keys,
    })
}

fn public_key(private: [u8; 32]) -> [u8; 44] {
    let mut der = [0; 44];
    der[..X509_HEADER.len()].copy_from_slice(X509_HEADER);
    der[X509_HEADER.len()..].copy_from_slice(&x25519(private, X25519_BASEPOINT_BYTES));
    der
}

fn shared_secret(private: [u8; 32], peer: &[u8]) -> Result<[u8; 32], WireError> {
    let point = peer
        .strip_prefix(X509_HEADER)
        .and_then(|bytes| bytes.try_into().ok())
        .ok_or(WireError::Invalid("invalid X25519 public key"))?;
    let shared = x25519(private, point);
    if shared == [0; 32] {
        return Err(WireError::Invalid("invalid X25519 shared secret"));
    }
    Ok(shared)
}

struct Transcript<'a> {
    protocol: i32,
    salt: i64,
    username: &'a str,
    server_key: &'a [u8],
    client_key: &'a [u8],
}

impl Transcript<'_> {
    /// Derive in server order. A server must check the supplied client MAC.
    fn derive(
        &self,
        shared: [u8; 32],
        received: Option<&[u8]>,
    ) -> Result<([u8; 32], SessionKeys), WireError> {
        let mut salt = [0; 32];
        salt[..8].copy_from_slice(&self.salt.to_be_bytes());
        for (part, bytes) in SALT_SUFFIX.iter().zip(salt[8..].as_chunks_mut::<8>().0) {
            bytes.copy_from_slice(&part.to_be_bytes());
        }
        let hkdf = Hkdf::<Sha256>::new(Some(&salt), &shared);
        let auth = format!("a={SERVER_NAME};b={}", self.username);
        let stream = format!("{auth};protocol={}", self.protocol);
        let mac = |label: &str| {
            let key: [u8; 32] = expand(&hkdf, label, &auth)?;
            Hmac::<Sha256>::new_from_slice(&key)
                .map_err(|_| WireError::Invalid("invalid session MAC key"))
        };

        // '+' separates the fields. 1 denotes an authenticated connection.
        let mut verify = mac("verify")?;
        verify.update(&self.protocol.to_be_bytes());
        verify.update(b"+");
        verify.update(&self.salt.to_be_bytes());
        verify.update(b"+\x01+");
        verify.update(SERVER_NAME.as_bytes());
        for field in [self.server_key, self.username.as_bytes(), self.client_key] {
            verify.update(b"+");
            verify.update(field);
        }
        let signature: [u8; 32] = if let Some(received) = received {
            let invalid = || WireError::Invalid("invalid key exchange signature");
            verify.verify_slice(received).map_err(|_| invalid())?;
            received.try_into().map_err(|_| invalid())?
        } else {
            verify.finalize().into_bytes().into()
        };
        let mut authenticate = mac("authenticate")?;
        authenticate.update(self.server_key);
        authenticate.update(b"+");
        authenticate.update(self.client_key);
        let digest = authenticate.finalize().into_bytes();

        // Java Arrays.hashCode(byte[]) widens signed bytes, then Random.nextBytes
        // emits its 32-bit values in little-endian order, server direction first.
        let seed = signature.iter().fold(1_i32, |hash, &byte| {
            hash.wrapping_mul(31).wrapping_add(i32::from(byte as i8))
        });
        let mut random = LegacyRand::from_seed(seed as u64);
        let mut iv = || {
            let mut out = [0; 16];
            for chunk in out.as_chunks_mut::<4>().0 {
                chunk.copy_from_slice(&random.next_i32().to_le_bytes());
            }
            out
        };
        let keys = SessionKeys {
            outbound_key: expand(&hkdf, "a_to_b", &stream)?,
            outbound_iv: iv(),
            inbound_key: expand(&hkdf, "b_to_a", &stream)?,
            inbound_iv: iv(),
            server_hash: BASE32HEX_NOPAD.encode(&digest[..25]),
        };
        Ok((signature, keys))
    }
}

fn expand<const N: usize>(
    hkdf: &Hkdf<Sha256>,
    label: &str,
    params: &str,
) -> Result<[u8; N], WireError> {
    let mut bytes = [0; N];
    hkdf.expand(format!("{label};{params}").as_bytes(), &mut bytes)
        .map_err(|_| WireError::Invalid("invalid session key length"))?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_peers_agree_on_direction_and_digest() -> Result<(), WireError> {
        let server = SessionExchange::new();
        let reply = client_response("WireBot", server.salt(), server.public_key())?;
        let accepted = server.finish("WireBot", &reply.public_key, &reply.signature)?;
        assert_eq!(accepted.server_hash, reply.keys.server_hash);
        assert_eq!(accepted.inbound_key, reply.keys.outbound_key);
        assert_eq!(accepted.inbound_iv, reply.keys.outbound_iv);
        assert_eq!(accepted.outbound_key, reply.keys.inbound_key);
        assert_eq!(accepted.outbound_iv, reply.keys.inbound_iv);
        Ok(())
    }

    #[test]
    fn rejects_invalid_points_and_mismatched_transcripts() -> Result<(), WireError> {
        let mut zero = [0; 44];
        assert!(client_response("WireBot", 0, &zero).is_err());
        zero[..X509_HEADER.len()].copy_from_slice(X509_HEADER);
        assert!(client_response("WireBot", 0, &zero).is_err());
        let server = SessionExchange::new();
        let reply = client_response("WireBot", server.salt(), server.public_key())?;
        assert!(
            server
                .finish("OtherBot", &reply.public_key, &reply.signature)
                .is_err()
        );
        Ok(())
    }

    // Vanilla interop fixture from the pinned engine's session_key_exchange tests.
    #[test]
    fn matches_vanilla_transcript() -> Result<(), WireError> {
        let scalar = |start: u8| std::array::from_fn(|i| start.wrapping_add(7 * i as u8));
        let server = public_key(scalar(1));
        let client = public_key(scalar(100));
        let transcript = Transcript {
            protocol: 1_073_742_172,
            salt: -1_234_567_890_123_456_789,
            username: "Notch",
            server_key: &server,
            client_key: &client,
        };
        let (signature, keys) = transcript.derive(shared_secret(scalar(1), &client)?, None)?;
        assert_eq!(
            hex::encode(signature),
            "82ea16ffafb1811ca20f4b538fb4ed09e5ecd670eaccbf41f3b7eb474e229804"
        );
        assert_eq!(keys.server_hash, "TF46N7AVRJ5PNOUJONAKO5PN3BP7JGB3UTQMBK7S");
        assert_eq!(
            hex::encode(keys.outbound_key),
            "2d1ba8e8b5360180709f60ba95ccf2ef"
        );
        assert_eq!(
            hex::encode(keys.inbound_key),
            "6287334e78899d73f835d1c415e7d96d"
        );
        assert_eq!(
            hex::encode(keys.outbound_iv),
            "fdd517036241fcab3999c85e81ece9ab"
        );
        assert_eq!(
            hex::encode(keys.inbound_iv),
            "5f804ddd27d3711f2c67bae3439469e8"
        );
        Ok(())
    }
}
