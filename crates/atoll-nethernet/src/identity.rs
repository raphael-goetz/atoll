//! Adapted from Pumpkin-MC/Pumpkin net/bedrock/nethernet/identity.rs (GPL-3.0-only).
//! The server assertion follows the JWK form in Mojang's NetherNet onboarding
//! guide, §5.2. The signed fingerprints cover every DTLS certificate in order.

use std::{
    fs::{self, File},
    io::{self, Read, Write},
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD as URL},
};
use p384::{
    PublicKey,
    ecdsa::{
        Signature, SigningKey, VerifyingKey,
        signature::{Signer, Verifier},
    },
    pkcs8::{DecodePrivateKey, EncodePrivateKey, EncodePublicKey},
};
use serde_json::{Value, json};
use tempfile::NamedTempFile;

use super::{OfferError, VerifyToken};

/// Publish a complete key without replacing a concurrent creator's key.
/// An unreadable or damaged key must never silently change the player's pin.
pub(super) fn load_key(path: &Path) -> io::Result<SigningKey> {
    let read = || {
        let mut bytes = Vec::new();
        File::open(path)?.take(4096).read_to_end(&mut bytes)?;
        SigningKey::from_pkcs8_der(&bytes)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "Invalid Bedrock identity key"))
    };
    match read() {
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        other => return other,
    }
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(dir)?;
    let key = loop {
        let mut seed = [0; 48];
        getrandom::fill(&mut seed)
            .map_err(|_| io::Error::other("Cannot create a Bedrock identity key"))?;
        if let Ok(key) = SigningKey::from_slice(&seed) {
            break key;
        }
    };
    let mut tmp = NamedTempFile::new_in(dir)?;
    let der = key
        .to_pkcs8_der()
        .map_err(|_| io::Error::other("Cannot encode the Bedrock identity key"))?;
    tmp.write_all(der.as_bytes())?;
    tmp.as_file().sync_all()?;
    match tmp.persist_noclobber(path) {
        Ok(_) => {
            #[cfg(unix)]
            File::open(dir)?.sync_all()?;
            Ok(key)
        }
        Err(err) if err.error.kind() == io::ErrorKind::AlreadyExists => read(),
        Err(err) => Err(err.error),
    }
}

pub(super) fn authenticate(
    sdp: &str,
    online: bool,
    verifier: &VerifyToken,
) -> Result<(String, Option<Vec<u8>>), OfferError> {
    use OfferError::Identity;

    let mut identity = None;
    let mut stripped = String::with_capacity(sdp.len());
    let mut media = false;
    let mut candidates = 0;
    for line in sdp.lines() {
        // Accept a single application section. The peer must see the exact
        // fingerprint lines covered by the detached signature.
        if line.starts_with(char::is_whitespace) || line.contains(['\r', '\0']) {
            return Err(OfferError::Description);
        }
        if line.starts_with("m=") {
            if media || !line.starts_with("m=application ") {
                return Err(OfferError::Description);
            }
            media = true;
        }
        if line.starts_with("a=candidate:") {
            candidates += 1;
            if candidates > 64 {
                return Err(OfferError::Description);
            }
        }
        if let Some(value) = line.strip_prefix("a=identity:") {
            if identity.replace(value).is_some() {
                return Err(Identity);
            }
            continue;
        }
        stripped.push_str(line);
        stripped.push_str("\r\n");
    }
    if !media {
        return Err(OfferError::Description);
    }
    let Some(encoded) = identity else {
        return if online {
            Err(Identity)
        } else {
            Ok((stripped, None))
        };
    };
    let data = STANDARD.decode(encoded).map_err(|_| Identity)?;
    let envelope: Value = serde_json::from_slice(&data).map_err(|_| Identity)?;
    if online
        && (envelope["idp"]["protocol"] != "default"
            || envelope["idp"]["domain"].as_str().is_none_or(str::is_empty))
    {
        return Err(Identity);
    }
    let assertion: Value = serde_json::from_str(envelope["assertion"].as_str().ok_or(Identity)?)
        .map_err(|_| Identity)?;
    let key = verifier(assertion["token"].as_str().ok_or(Identity)?).ok_or(Identity)?;
    let public = VerifyingKey::from_sec1_bytes(&key).map_err(|_| Identity)?;
    let detached = assertion["fingerprints"].as_str().ok_or(Identity)?;
    let (header, signature) = detached.split_once("..").ok_or(Identity)?;
    let decoded = URL.decode(header).map_err(|_| Identity)?;
    let fields: Value = serde_json::from_slice(&decoded).map_err(|_| Identity)?;
    if fields["alg"] != "ES384" {
        return Err(Identity);
    }
    let signature = URL.decode(signature).map_err(|_| Identity)?;
    let signature = Signature::from_slice(&signature).map_err(|_| Identity)?;
    let input = format!("{header}.{}", fingerprints(&stripped)?);
    public
        .verify(input.as_bytes(), &signature)
        .map_err(|_| Identity)?;
    Ok((stripped, Some(key)))
}

fn fingerprints(sdp: &str) -> Result<String, OfferError> {
    let mut values = Vec::new();
    for value in sdp
        .lines()
        .filter_map(|line| line.strip_prefix("a=fingerprint:"))
    {
        let (algorithm, digest) = value.split_once(' ').ok_or(OfferError::Description)?;
        values.push(json!({"algorithm": algorithm, "digest": digest}));
    }
    if values.is_empty() {
        return Err(OfferError::Description);
    }
    Ok(URL.encode(json!({"fingerprint": values}).to_string()))
}

pub(super) fn signed_answer(sdp: &str, key: &SigningKey) -> Result<String, OfferError> {
    let public = key.verifying_key().to_sec1_point(false);
    let jwk = json!({
        "kty": "EC",
        "crv": "P-384",
        "x": URL.encode(public.x().ok_or(OfferError::Sign)?),
        "y": URL.encode(public.y().ok_or(OfferError::Sign)?),
    });
    let der = PublicKey::from(key.verifying_key())
        .to_public_key_der()
        .map_err(|_| OfferError::Sign)?;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| OfferError::Sign)?
        .as_secs();
    let header =
        URL.encode(json!({"alg": "ES384", "x5u": STANDARD.encode(der.as_bytes())}).to_string());
    let payload = URL.encode(json!({"iat": now, "exp": now + 60, "cpk": jwk}).to_string());
    let token = format!("{header}.{payload}");
    let sign = |input: &str| -> Result<String, OfferError> {
        let signature: Signature = key
            .try_sign(input.as_bytes())
            .map_err(|_| OfferError::Sign)?;
        Ok(URL.encode(signature.to_bytes()))
    };
    let header = URL.encode(br#"{"alg":"ES384"}"#);
    let detached = sign(&format!("{header}.{}", fingerprints(sdp)?))?;
    let assertion = json!({
        "token": format!("{token}.{}", sign(&token)?),
        "fingerprints": format!("{header}..{detached}"),
    });
    let envelope = json!({
        "idp": {"domain": "self", "protocol": "default"},
        "assertion": assertion.to_string(),
    });
    let (before, media) = sdp
        .split_once("\r\nm=application ")
        .ok_or(OfferError::Description)?;
    Ok(format!(
        "{before}\r\na=identity:{}\r\nm=application {media}",
        STANDARD.encode(envelope.to_string())
    ))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    const OFFER: &str = "v=0\r\na=fingerprint:sha-256 AA:BB\r\nm=application 9 UDP/DTLS/SCTP webrtc-datachannel\r\na=fingerprint:sha-384 CC:DD\r\n";

    #[test]
    fn concurrent_first_joins_pin_the_same_key_and_bad_keys_are_preserved() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("key");
        std::thread::scope(|scope| {
            let other = scope.spawn(|| load_key(&path).unwrap());
            let key = load_key(&path).unwrap();
            assert_eq!(key.verifying_key(), other.join().unwrap().verifying_key());
            assert_eq!(
                key.verifying_key(),
                load_key(&path).unwrap().verifying_key()
            );
        });
        fs::write(&path, b"incomplete").unwrap();
        assert_eq!(
            load_key(&path).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        assert_eq!(fs::read(path).unwrap(), b"incomplete");
    }

    #[test]
    fn require_a_trusted_key_and_a_signature_on_every_fingerprint() {
        let key = SigningKey::from_slice(&[7; 48]).unwrap();
        let answer = signed_answer(OFFER, &key).unwrap();
        let verify = move |token: &str| {
            let (input, sig) = token.rsplit_once('.')?;
            let signature = Signature::from_slice(&URL.decode(sig).ok()?).ok()?;
            key.verifying_key()
                .verify(input.as_bytes(), &signature)
                .ok()?;
            let (_, payload) = input.split_once('.')?;
            let claims: Value = serde_json::from_slice(&URL.decode(payload).ok()?).ok()?;
            let jwk = &claims["cpk"];
            assert_eq!(jwk["crv"], "P-384");
            let mut point = vec![4];
            point.extend(URL.decode(jwk["x"].as_str()?).ok()?);
            point.extend(URL.decode(jwk["y"].as_str()?).ok()?);
            Some(point)
        };
        let (stripped, identity) = authenticate(&answer, true, &verify).unwrap();
        assert_eq!(stripped, OFFER);
        assert!(identity.is_some());
        assert!(authenticate(&answer, true, &|_| None).is_err());
        assert!(authenticate(&answer.replace("CC:DD", "CC:EE"), true, &verify).is_err());
        assert!(authenticate(OFFER, true, &verify).is_err());
        assert!(authenticate(OFFER, false, &verify).unwrap().1.is_none());
    }
}
