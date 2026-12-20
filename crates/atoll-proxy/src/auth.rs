//! Account verification and the opt-in legacy RSA exchange.

use std::{future::Future, pin::Pin, sync::Arc, time::Duration};

use atoll_wire::exchange::SessionKeys;
use num_bigint::BigInt;
use reqwest::{Client, StatusCode, Url, redirect};
use rsa::{Pkcs1v15Encrypt, PrivateKey, pkcs8::EncodePublicKey, traits::PublicKeyParts};
use serde::Deserialize;
use sha1::{Digest, Sha1};
use subtle::ConstantTimeEq;
use tokio::{sync::Semaphore, task::spawn_blocking};
use uuid::Uuid;

const HAS_JOINED: &str = "https://sessionserver.mojang.com/session/minecraft/hasJoined";
const MAX_PROFILE_BYTES: usize = 64 * 1024;

/// Authentication outcomes safe to log without usernames, tokens or request URLs.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum AuthError {
    /// The session was not verified or the profile is ineligible.
    #[error("session rejected")]
    Rejected,
    /// The session provider failed to supply a usable response.
    #[error("session verification unavailable")]
    Unavailable,
    /// All rejected encryption responses have the same externally visible outcome.
    #[error("encryption exchange failed")]
    Encryption,
}

/// An account property returned by the session verifier, including any signature.
#[derive(Clone, Deserialize)]
pub struct Property {
    /// Property identifier, for example `textures`.
    pub name: String,
    /// Unmodified property payload.
    pub value: String,
    /// Signature from the account service, if present.
    pub signature: Option<String>,
}

/// The identity forwarded to the backend. A client-supplied UUID is never authoritative.
#[derive(Clone, Deserialize)]
pub struct Profile {
    /// UUID assigned by the verifier or derived for local offline development.
    pub id: Uuid,
    /// Canonical username.
    pub name: String,
    /// Properties to forward under the shared-secret signature.
    pub properties: Vec<Property>,
}

impl Profile {
    /// Vanilla offline ID for local development. This does not establish account ownership.
    pub fn offline(username: &str) -> Self {
        let hash = md5::compute(format!("OfflinePlayer:{username}"));
        Self {
            id: uuid::Builder::from_md5_bytes(hash.0).into_uuid(),
            name: username.to_owned(),
            properties: Vec::new(),
        }
    }

    pub(crate) fn validate(&self, username: &str) -> Result<(), AuthError> {
        if self.id.is_nil()
            || !self.name.eq_ignore_ascii_case(username)
            || !(1..=16).contains(&self.name.len())
            || !self
                .name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_')
            || self.properties.len() > 16
        {
            return Err(AuthError::Rejected);
        }
        let mut budget = MAX_PROFILE_BYTES;
        for property in &self.properties {
            for field in [&property.name, &property.value]
                .into_iter()
                .chain(&property.signature)
            {
                if field.len() > 32_767 || field.len() > budget {
                    return Err(AuthError::Rejected);
                }
                budget -= field.len();
            }
        }
        Ok(())
    }
}

/// A cancellable verification request. The proxy also enforces an overall login deadline.
pub type Verification<'a> = Pin<Box<dyn Future<Output = Result<Profile, AuthError>> + Send + 'a>>;

/// Verify a Java account against this connection's negotiated session hash.
///
/// Providers must use asynchronous I/O and avoid recording the arguments in logs.
pub trait SessionVerifier: Send + Sync {
    /// Return the authenticated profile, or fail closed.
    fn verify<'a>(&'a self, username: &'a str, server_hash: &'a str) -> Verification<'a>;
}

/// HTTPS session verification. Only online logins contact Mojang's session server.
pub struct MojangVerifier {
    client: Client,
}

impl MojangVerifier {
    /// Build a reusable rustls client. Does not perform a network request.
    pub fn new() -> Result<Self, AuthError> {
        let client = Client::builder()
            .tls_backend_rustls()
            .https_only(true)
            .no_proxy()
            .redirect(redirect::Policy::none())
            .connect_timeout(Duration::from_secs(3))
            .timeout(Duration::from_secs(8))
            .build()
            .map_err(|_| AuthError::Unavailable)?;
        Ok(Self { client })
    }

    async fn has_joined(&self, username: &str, server_hash: &str) -> Result<Profile, AuthError> {
        let url = Url::parse_with_params(
            HAS_JOINED,
            [("username", username), ("serverId", server_hash)],
        )
        .map_err(|_| AuthError::Unavailable)?;
        let mut response = self
            .client
            .get(url)
            .send()
            .await
            .map_err(|_| AuthError::Unavailable)?;
        match response.status() {
            StatusCode::OK => {}
            StatusCode::NO_CONTENT | StatusCode::FORBIDDEN => return Err(AuthError::Rejected),
            _ => return Err(AuthError::Unavailable),
        }

        // Bound chunked responses too. Never retain a reqwest error with an embedded URL.
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| AuthError::Unavailable)? {
            if chunk.len() > MAX_PROFILE_BYTES - body.len() {
                return Err(AuthError::Unavailable);
            }
            body.extend_from_slice(&chunk);
        }
        parse_session(&body, username)
    }
}

impl SessionVerifier for MojangVerifier {
    fn verify<'a>(&'a self, username: &'a str, server_hash: &'a str) -> Verification<'a> {
        Box::pin(self.has_joined(username, server_hash))
    }
}

fn parse_session(body: &[u8], username: &str) -> Result<Profile, AuthError> {
    #[derive(Deserialize)]
    struct Response {
        #[serde(flatten)]
        profile: Profile,
        #[serde(rename = "profileActions")]
        actions: Option<Vec<String>>,
    }

    let response: Response = serde_json::from_slice(body).map_err(|_| AuthError::Unavailable)?;
    if response.actions.is_some_and(|actions| !actions.is_empty()) {
        return Err(AuthError::Rejected);
    }
    response.profile.validate(username)?;
    Ok(response.profile)
}

/// Explicit RSA compatibility mode only. Pinned Java clients use SessionExchange.
pub(crate) struct RsaKeys {
    private: Arc<PrivateKey>,
    public_der: Vec<u8>,
    workers: Arc<Semaphore>,
}

impl RsaKeys {
    pub(crate) async fn generate() -> Result<Self, AuthError> {
        spawn_blocking(|| {
            let private =
                PrivateKey::new(&mut rand::rng(), 2048).map_err(|_| AuthError::Encryption)?;
            let public_der = private
                .to_public_key()
                .to_public_key_der()
                .map_err(|_| AuthError::Encryption)?
                .into_vec();
            Ok(Self {
                private: Arc::new(private),
                public_der,
                workers: Arc::new(Semaphore::new(2)),
            })
        })
        .await
        .map_err(|_| AuthError::Encryption)?
    }

    pub(crate) fn public_key(&self) -> &[u8] {
        &self.public_der
    }

    pub(crate) fn challenge() -> [u8; 4] {
        rand::random()
    }

    pub(crate) async fn finish(
        &self,
        challenge: [u8; 4],
        encrypted_secret: &[u8],
        encrypted_token: &[u8],
    ) -> Result<SessionKeys, AuthError> {
        if encrypted_secret.len() != self.private.size()
            || encrypted_token.len() != self.private.size()
        {
            return Err(AuthError::Encryption);
        }

        // Hold the permit in the blocking task even if the login times out.
        let permit = self
            .workers
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| AuthError::Encryption)?;
        let key = self.private.clone();
        let token = encrypted_token.to_vec();
        let secret = encrypted_secret.to_vec();
        let secret: [u8; 16] = spawn_blocking(move || {
            let _permit = permit;
            let mut rng = rand::rng();
            let token = key.decrypt_blinded(&mut rng, Pkcs1v15Encrypt, &token);
            let secret = key.decrypt_blinded(&mut rng, Pkcs1v15Encrypt, &secret);
            let token = token.map_err(|_| AuthError::Encryption)?;
            if !bool::from(token.as_slice().ct_eq(&challenge)) {
                return Err(AuthError::Encryption);
            }
            secret
                .map_err(|_| AuthError::Encryption)?
                .try_into()
                .map_err(|_| AuthError::Encryption)
        })
        .await
        .map_err(|_| AuthError::Encryption)??;
        Ok(SessionKeys {
            inbound_key: secret,
            inbound_iv: secret,
            outbound_key: secret,
            outbound_iv: secret,
            server_hash: rsa_session_hash(&secret, &self.public_der),
        })
    }
}

// Java uses signed BigInteger hexadecimal with no leading zeroes. The server ID is empty.
fn rsa_session_hash(secret: &[u8; 16], public_key: &[u8]) -> String {
    let digest = Sha1::new()
        .chain_update(secret)
        .chain_update(public_key)
        .finalize();
    BigInt::from_signed_bytes_be(&digest).to_str_radix(16)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rsa::{PublicKey, pkcs8::DecodePublicKey};

    #[test]
    fn offline_profile_uses_java_name_uuid() {
        let profile = Profile::offline("WireBot");
        assert_eq!(
            profile.id.to_string(),
            "c407f51e-1c76-373e-8c32-1b3c8523f684"
        );
        assert!(profile.properties.is_empty());
    }

    #[test]
    fn verifies_canonical_profile_and_preserves_properties() -> Result<(), AuthError> {
        let body = br#"{
            "name": "WireBot", "id": "00000000000000000000000000000001",
            "properties": [{"name": "textures", "value": "payload", "signature": "signed"}],
            "profileActions": []
        }"#;
        let profile = parse_session(body, "wirebot")?;
        assert_eq!(profile.id, Uuid::from_u128(1));
        assert_eq!(profile.name, "WireBot");
        assert_eq!(profile.properties[0].signature.as_deref(), Some("signed"));
        assert!(matches!(
            parse_session(body, "OtherBot"),
            Err(AuthError::Rejected)
        ));
        Ok(())
    }

    #[test]
    fn rejects_ineligible_invalid_and_oversized_profiles() {
        let body = br#"{
            "name": "WireBot", "id": "00000000000000000000000000000001",
            "properties": [], "profileActions": ["FORCED_NAME_CHANGE"]
        }"#;
        assert!(matches!(
            parse_session(body, "WireBot"),
            Err(AuthError::Rejected)
        ));
        assert!(matches!(
            parse_session(b"{}", "WireBot"),
            Err(AuthError::Unavailable)
        ));
        let mut profile = Profile::offline("WireBot");
        profile.properties.push(Property {
            name: "textures".into(),
            value: "x".repeat(32_768),
            signature: None,
        });
        assert_eq!(profile.validate("WireBot"), Err(AuthError::Rejected));
        profile.properties.clear();
        profile.id = Uuid::nil();
        assert_eq!(profile.validate("WireBot"), Err(AuthError::Rejected));
    }

    #[test]
    fn legacy_session_hash_uses_signed_java_hexadecimal() {
        assert_eq!(
            rsa_session_hash(b"0000000000000000", b"edge"),
            "-4ae5dc928b92ec765064a36e1463b1ecd2a3ad44"
        );
        assert_eq!(
            rsa_session_hash(b"0000000000000000", b"wire"),
            "58abf96b24bd7cb3e77f050c75ae3413645ee1d6"
        );
    }

    #[tokio::test]
    async fn rsa_exchange_checks_token_and_secret_length() -> Result<(), Box<dyn std::error::Error>>
    {
        let server = RsaKeys::generate().await?;
        let key = PublicKey::from_public_key_der(server.public_key())?;
        let challenge = RsaKeys::challenge();
        let token = key.encrypt(&mut rand::rng(), Pkcs1v15Encrypt, &challenge)?;
        let secret: [u8; 16] = rand::random();
        let encrypted = key.encrypt(&mut rand::rng(), Pkcs1v15Encrypt, &secret)?;
        let keys = server.finish(challenge, &encrypted, &token).await?;
        assert_eq!(keys.inbound_key, secret);
        assert_eq!(keys.outbound_iv, secret);
        assert_eq!(
            keys.server_hash,
            rsa_session_hash(&secret, server.public_key())
        );

        let mut wrong = challenge;
        wrong[0] ^= 1;
        let short = key.encrypt(&mut rand::rng(), Pkcs1v15Encrypt, &secret[..15])?;
        for (challenge, payload) in [
            (wrong, &encrypted[..]),
            (challenge, &short[..]),
            (challenge, &[]),
        ] {
            assert!(matches!(
                server.finish(challenge, payload, &token).await,
                Err(AuthError::Encryption)
            ));
        }
        Ok(())
    }
}
