//! Bedrock sign-in at the public edge. No token, private key or provider
//! error belongs on the private game stream or in a log.

mod framing;

use std::{
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

use atoll_types::PlayerId;
use pumpkin_auth::{
    jwt::{self, Jwks},
    p384::{
        PublicKey,
        ecdsa::{Signature, VerifyingKey, signature::Verifier},
    },
};
use pumpkin_protocol::bedrock::server::login::ClientData;
use pumpkin_util::version::BedrockMinecraftVersion;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub use framing::{decode, disconnect, encode, requested_protocol, settings, settings_for};

/// Bedrock 1.26.70 and 1.26.71 share this wire format.
pub const PROTOCOL: i32 = BedrockMinecraftVersion::V_1_26_70.protocol_version();
/// Most recent stable Bedrock build for the pinned packet set.
pub const VERSION: &str = "1.26.71";

// Bound the decoded JSON before verification and before forwarding. This is
// a multiple of three, so the longest base64url representation is exact.
const CLIENT_DATA_LIMIT: usize = 3 * 1024 * 1024;

/// Public sign-in diagnostics. None of the underlying errors expose user data.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum LoginError {
    /// The client uses another packet set.
    #[error("Please use Minecraft Bedrock 26.70 or 26.71 to join this server.")]
    Version,
    /// The client uses an earlier packet set.
    #[error("Update Minecraft Bedrock to 26.70 or 26.71 to join this server.")]
    Older,
    /// The client uses a later packet set.
    #[error("Your Minecraft Bedrock is newer than this server, which supports 26.70 and 26.71.")]
    Newer,
    /// The packet sequence, framing or client data is invalid.
    #[error("The server could not read the Bedrock connection.")]
    Malformed,
    /// No authenticated player could be established on this connection.
    #[error("Please sign in to Xbox and try again.")]
    Rejected,
    /// The key service was unavailable.
    #[error("Xbox sign-in is unavailable right now.")]
    Unavailable,
    /// The marked name cannot be used for a player in a mixed world.
    #[error("This player name cannot be used on this server.")]
    Name,
}

/// Information needed by the destination. Deliberately excludes both JWTs.
/// Treat all presentation data as player input, even on a verified session.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Identity {
    /// Stable Atoll account identifier derived at the edge.
    pub player: PlayerId,
    /// Server-visible name with the configured mark.
    pub name: String,
    /// Claimed Xbox ID. Zero denotes an offline session without an Xbox ID.
    pub xuid: u64,
    /// Whether Minecraft's issuer vouched for this XUID and client key.
    pub verified: bool,
    /// Requested language.
    pub language: String,
    /// Bedrock device family.
    pub device: i32,
    /// The verified client-data payload, including skin and input settings.
    pub client_data: String,
    /// Client-provided virtual host for routing. Never use as a dial address.
    pub server_address: String,
}

/// A trusted Minecraft signing key set shared by signaling and sign-in.
#[derive(Clone)]
pub struct XboxKeys(Arc<(String, Jwks)>);

impl XboxKeys {
    /// Retrieve the public keys through Minecraft's own discovery service.
    /// A failed fetch must never select offline mode.
    pub async fn fetch() -> Result<Self, LoginError> {
        let keys = jwt::fetch_oidc_jwks(None, 3_000, 5_000)
            .await
            .map_err(|_| LoginError::Unavailable)?;
        if !keys.0.starts_with("https://") || keys.1.keys.is_empty() {
            return Err(LoginError::Unavailable);
        }
        Ok(Self(Arc::new(keys)))
    }

    /// Check the offer's GameServerToken and return the SEC1 key that must
    /// verify the detached signature over the advertised DTLS fingerprints.
    pub fn verify_offer(&self, token: &str) -> Result<Vec<u8>, LoginError> {
        let (key, _) = credentials(token, Some(self))?;
        Ok(key.to_sec1_bytes().into_vec())
    }
}

/// Read the offer key for an explicitly offline listener only.
/// This does not confer any authenticated identity.
pub fn offline_offer_key(token: &str) -> Result<Vec<u8>, LoginError> {
    let (key, _) = credentials(token, None)?;
    Ok(key.to_sec1_bytes().into_vec())
}

#[derive(Deserialize)]
struct Credential {
    cpk: ClientKey,
    #[serde(default)]
    exp: Option<u64>,
    #[serde(default)]
    nbf: Option<u64>,
    #[serde(default)]
    xid: String,
    #[serde(default)]
    xname: String,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum ClientKey {
    Encoded(String),
    WebKey {
        kty: String,
        crv: String,
        x: String,
        y: String,
    },
}

impl ClientKey {
    fn parse(&self) -> Result<PublicKey, LoginError> {
        match self {
            Self::Encoded(value) => jwt::build_public_key_from_b64(value),
            Self::WebKey { kty, crv, x, y } => jwt::Jwk {
                kid: String::new(),
                kty: kty.clone(),
                crv: Some(crv.clone()),
                x: Some(x.clone()),
                y: Some(y.clone()),
                alg: None,
                n: None,
                e: None,
            }
            .to_ec_public_key(),
        }
        .map_err(|_| LoginError::Rejected)
    }
}

fn credentials(
    token: &str,
    keys: Option<&XboxKeys>,
) -> Result<(PublicKey, Credential), LoginError> {
    if token.len() > 64 * 1024 {
        return Err(LoginError::Rejected);
    }
    let mut parts = token.split('.');
    let (Some(_), Some(payload), Some(_), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(LoginError::Rejected);
    };
    if let Some(keys) = keys {
        // The pinned verifier checks algorithm, issuer, audience, signature
        // and expiry. Parse claims separately to reject duplicate fields.
        let (issuer, jwks) = keys.0.as_ref();
        jwt::verify_oidc_token(token, issuer, jwks).map_err(|_| LoginError::Rejected)?;
    }
    let raw = jwt::decode_b64_url_nopad(payload).map_err(|_| LoginError::Rejected)?;
    let claims: Credential = serde_json::from_slice(&raw).map_err(|_| LoginError::Rejected)?;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| LoginError::Unavailable)?
        .as_secs();
    if claims.exp.is_some_and(|exp| exp <= now)
        || claims.nbf.is_some_and(|start| start > now)
        || (keys.is_some() && (claims.xname.is_empty() || xuid(&claims.xid)? == 0))
    {
        return Err(LoginError::Rejected);
    }
    Ok((claims.cpk.parse()?, claims))
}

fn xuid(value: &str) -> Result<u64, LoginError> {
    if value.is_empty() {
        return Ok(0);
    }
    let number: u64 = value.parse().map_err(|_| LoginError::Rejected)?;
    if number.to_string() != value {
        return Err(LoginError::Rejected);
    }
    Ok(number)
}

fn client_payload(raw: &[u8], key: &PublicKey) -> Result<String, LoginError> {
    #[derive(Deserialize)]
    struct Header {
        alg: String,
    }
    let jwt = std::str::from_utf8(raw).map_err(|_| LoginError::Malformed)?;
    let (signed, sig) = jwt.rsplit_once('.').ok_or(LoginError::Rejected)?;
    let (header, payload) = signed.split_once('.').ok_or(LoginError::Rejected)?;
    if header.len() > 4096
        || sig.len() != 128
        || payload.len() > CLIENT_DATA_LIMIT / 3 * 4
        || payload.contains('.')
    {
        return Err(LoginError::Rejected);
    }
    let bytes = jwt::decode_b64_url_nopad(header).map_err(|_| LoginError::Rejected)?;
    let header: Header = serde_json::from_slice(&bytes).map_err(|_| LoginError::Rejected)?;
    if header.alg != "ES384" {
        return Err(LoginError::Rejected);
    }
    let bytes = jwt::decode_b64_url_nopad(sig).map_err(|_| LoginError::Rejected)?;
    let signature = Signature::from_slice(&bytes).map_err(|_| LoginError::Rejected)?;
    VerifyingKey::from(key)
        .verify(signed.as_bytes(), &signature)
        .map_err(|_| LoginError::Rejected)?;
    let raw = jwt::decode_b64_url_nopad(payload).map_err(|_| LoginError::Malformed)?;
    String::from_utf8(raw).map_err(|_| LoginError::Malformed)
}

/// A one-character command-safe mark outside the Java username alphabet.
pub fn valid_prefix(prefix: &str) -> bool {
    matches!(prefix, "." | "!" | "~" | "+" | "-")
}

fn username(prefix: &str, name: &str) -> Result<String, LoginError> {
    if !valid_prefix(prefix)
        || name.trim().is_empty()
        || name.trim() != name
        || name.chars().nth(15).is_some()
        || !name
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, ' ' | '_' | '#'))
    {
        return Err(LoginError::Name);
    }
    Ok(format!("{prefix}{}", name.replace(' ', "_")))
}

/// Derive the stable Atoll ID for a verified, nonzero Xbox ID.
/// A rename, prefix change or new device does not change this identifier.
pub fn xbox_id(xuid: u64) -> PlayerId {
    account(0x6174_6f6c_6c00_8001, &xuid.to_be_bytes())
}

fn account(namespace: u64, subject: &[u8]) -> PlayerId {
    let mut bytes = [0; 16];
    bytes[..8].copy_from_slice(&namespace.to_be_bytes());
    bytes[8..].copy_from_slice(&Sha256::digest(subject)[..8]);
    PlayerId(uuid::Builder::from_custom_bytes(bytes).into_uuid())
}

/// Check the login after network settings. Supply the verified signaling
/// key in SEC1 form. Pass no Xbox keys only in explicit Java offline mode.
/// Perform this synchronous signature and decompression work on a bounded worker.
pub fn authenticate(
    batch: &[u8],
    keys: Option<&XboxKeys>,
    peer_key: Option<&[u8]>,
    prefix: &str,
) -> Result<Identity, LoginError> {
    #[derive(Deserialize)]
    #[serde(rename_all = "PascalCase")]
    struct Auth {
        authentication_type: u8,
        token: String,
    }
    let login = framing::login(batch)?;
    if login.jwt.len() > 128 * 1024 {
        return Err(LoginError::Malformed);
    }
    let auth: Auth = serde_json::from_slice(&login.jwt).map_err(|_| LoginError::Malformed)?;
    let verified = keys.is_some();
    match auth.authentication_type {
        0 => {}
        2 if !verified => {}
        _ => return Err(LoginError::Rejected),
    }
    let (key, claims) = credentials(&auth.token, keys)?;
    match peer_key {
        Some(peer) if key.to_sec1_bytes().as_ref() != peer => return Err(LoginError::Rejected),
        None if verified => return Err(LoginError::Rejected),
        _ => {}
    }
    let client_data = client_payload(&login.raw_token, &key)?;
    let data: ClientData = serde_json::from_str(&client_data).map_err(|_| LoginError::Malformed)?;
    if data.language_code.len() > 32
        || data.language_code.chars().any(char::is_control)
        || data.server_address.len() > 320
        || data.server_address.chars().any(char::is_control)
    {
        return Err(LoginError::Malformed);
    }
    let display = if claims.xname.is_empty() {
        &data.third_party_name
    } else {
        &claims.xname
    };
    let name = username(prefix, display)?;
    let xuid = if verified { xuid(&claims.xid)? } else { 0 };
    let player = if verified {
        xbox_id(xuid)
    } else {
        // A loopback client chooses all its own claims. Use the same name
        // normalization as the player registry and ignore any claimed XUID.
        let local = display.replace(' ', "_").to_ascii_lowercase();
        account(0x6174_6f6c_6c00_8002, local.as_bytes())
    };
    Ok(Identity {
        player,
        name,
        xuid,
        verified,
        language: data.language_code,
        device: data.device_os,
        client_data,
        server_address: data.server_address,
    })
}

#[cfg(test)]
mod tests;
