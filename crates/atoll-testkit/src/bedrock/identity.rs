//! Ephemeral self-signed player credentials. WebRTC handles DTLS and SCTP.
use super::{BotOptions, Error, Result, codec::WritePacket};
use base64::{
    Engine as _,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD as URL},
};
use p384::{
    PublicKey,
    ecdsa::{
        Signature, SigningKey, VerifyingKey,
        signature::{Signer, Verifier},
    },
    pkcs8::{DecodePublicKey, EncodePublicKey},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    net::SocketAddr,
    time::{SystemTime, UNIX_EPOCH},
};
use uuid::Uuid;

pub(super) struct Identity {
    key: SigningKey,
    token: String,
    pub(super) uuid: Uuid,
}

fn now() -> Result<u64> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .map_err(|_| Error::Invalid("clock before epoch"))
}

fn fingerprints(sdp: &str) -> Result<Value> {
    let mut list = Vec::new();
    for line in sdp.lines().filter_map(|s| s.strip_prefix("a=fingerprint:")) {
        let (algorithm, digest) = line
            .split_once(' ')
            .ok_or(Error::Invalid("invalid fingerprint"))?;
        list.push(json!({"algorithm": algorithm, "digest": digest}));
    }
    if list.is_empty() {
        return Err(Error::Invalid("missing fingerprint"));
    }
    Ok(json!({"fingerprint": list}))
}

fn sign(key: &SigningKey, header: Value, payload: Value, detached: bool) -> Result<String> {
    let h = URL.encode(serde_json::to_vec(&header)?);
    let p = URL.encode(serde_json::to_vec(&payload)?);
    let sig: Signature = key
        .try_sign(format!("{h}.{p}").as_bytes())
        .map_err(|_| Error::Invalid("could not sign test identity"))?;
    Ok(format!(
        "{h}.{}.{}",
        if detached { "" } else { &p },
        URL.encode(sig.to_bytes())
    ))
}

impl BotOptions {
    fn account(&self) -> u64 {
        self.xuid.unwrap_or_else(|| {
            let hash = blake3::hash(self.name.as_bytes());
            let mut first = [0; 8];
            first.copy_from_slice(&hash.as_bytes()[..8]);
            u64::from_be_bytes(first) & i64::MAX as u64
        })
    }

    /// The offline test identity, for placing this player before login.
    pub fn uuid(&self) -> Uuid {
        let xid = self.account();
        uuid::Builder::from_md5_bytes(md5::compute(format!("pocket-auth-1-xuid:{xid}")).0)
            .into_uuid()
    }
}

impl Identity {
    pub(super) fn new(options: &BotOptions) -> Result<Self> {
        let key = SigningKey::from_slice(&rand::random::<[u8; 48]>())
            .map_err(|_| Error::Invalid("invalid test key"))?;
        let der = PublicKey::from(key.verifying_key())
            .to_public_key_der()
            .map_err(|_| Error::Invalid("invalid public key"))?;
        let cpk = STANDARD.encode(der.as_bytes());
        let xid = options.account().to_string();
        let uuid = options.uuid();
        let t = now()?;
        let token = sign(
            &key,
            json!({"alg":"ES384","x5u":cpk}),
            json!({
                "cpk":cpk,"iat":t,"exp":t+300,"xname":options.name,"xid":xid,"leguuid":uuid.to_string()
            }),
            false,
        )?;
        Ok(Self { key, token, uuid })
    }
    pub(super) fn offer(&self, sdp: &str) -> Result<String> {
        let proof = sign(&self.key, json!({"alg":"ES384"}), fingerprints(sdp)?, true)?;
        let identity = json!({
            "idp":{"domain":"self","protocol":"default"},
            "assertion":json!({"token":self.token,"fingerprints":proof}).to_string()
        });
        let (session, media) = sdp
            .split_once("m=application")
            .ok_or(Error::Invalid("no data section in offer"))?;
        Ok(format!(
            "{session}a=identity:{}\r\nm=application{media}",
            STANDARD.encode(serde_json::to_vec(&identity)?)
        ))
    }

    pub(super) fn login(&self, addr: SocketAddr, options: &BotOptions) -> Result<Vec<u8>> {
        let auth = serde_json::to_vec(&json!({"AuthenticationType":2,"Token":self.token}))?;
        let mut data = json!({
            "ClientRandomId":rand::random::<i64>(), "DeviceOS":7, "DeviceId":Uuid::new_v4().to_string(),
            "GameVersion":"1.26.70", "LanguageCode":options.locale, "CurrentInputMode":1,
            "DefaultInputMode":1, "UIProfile":0, "ServerAddress":addr.to_string(),
            "MaxViewDistance":options.view_distance,"ThirdPartyName":options.name,
            "SelfSignedId":self.uuid.to_string()
        });
        if let Some([r, g, b]) = options.skin_color {
            data["SkinId"] = json!("atoll:fixture");
            data["SkinImageWidth"] = json!(64);
            data["SkinImageHeight"] = json!(64);
            data["SkinData"] = json!(STANDARD.encode([r, g, b, 255].repeat(64 * 64)));
            data["ArmSize"] = json!("wide");
        }
        let client = sign(&self.key, json!({"alg":"ES384"}), data, false)?;
        let mut body = options.protocol.to_be_bytes().to_vec();
        body.var((8 + auth.len() + client.len()) as u32);
        for part in [auth.as_slice(), client.as_bytes()] {
            body.extend((part.len() as u32).to_le_bytes());
            body.extend_from_slice(part);
        }
        Ok(body)
    }
}

fn field<'a>(v: &'a Value, key: &str) -> Result<&'a str> {
    v[key]
        .as_str()
        .ok_or(Error::Invalid("missing identity field"))
}

fn split(token: &str) -> Result<(&str, &str, Signature)> {
    let (h, rest) = token
        .split_once('.')
        .ok_or(Error::Invalid("missing header"))?;
    let (p, s) = rest
        .split_once('.')
        .ok_or(Error::Invalid("missing signature"))?;
    if serde_json::from_slice::<Value>(&URL.decode(h)?)?["alg"] != "ES384" {
        return Err(Error::Invalid("unexpected signature algorithm"));
    }
    let sig =
        Signature::from_slice(&URL.decode(s)?).map_err(|_| Error::Invalid("invalid signature"))?;
    Ok((h, p, sig))
}

// Direct engine listeners use base64 DER. The proxy uses the EC JWK form
// of the same P-384 key. Pin the canonical DER in both cases.
fn server_key(cpk: &Value) -> Result<PublicKey> {
    let invalid = || Error::Invalid("invalid server key");
    if let Some(encoded) = cpk.as_str() {
        return PublicKey::from_public_key_der(&STANDARD.decode(encoded)?).map_err(|_| invalid());
    }
    if field(cpk, "kty")? != "EC" || field(cpk, "crv")? != "P-384" {
        return Err(invalid());
    }
    let mut point = [0; 97];
    point[0] = 4;
    let (coordinates, _) = point[1..].as_chunks_mut::<48>();
    for (name, coordinate) in ["x", "y"].into_iter().zip(coordinates) {
        let value = URL.decode(field(cpk, name)?)?;
        if value.len() != coordinate.len() {
            return Err(invalid());
        }
        coordinate.copy_from_slice(&value);
    }
    PublicKey::from_sec1_bytes(&point).map_err(|_| invalid())
}

/// Check both signatures before installing the remote DTLS description.
/// Without a supplied pin this is a self-signed first contact.
pub(super) fn answer(sdp: &str, pin: Option<[u8; 32]>) -> Result<(String, [u8; 32])> {
    let mut clean = String::new();
    let mut identity = None;
    for line in sdp.lines() {
        if let Some(data) = line.strip_prefix("a=identity:") {
            if identity.replace(data).is_some() {
                return Err(Error::Invalid("duplicate server identity"));
            }
        } else {
            clean.push_str(line);
            clean.push_str("\r\n");
        }
    }
    let outer: Value = serde_json::from_slice(
        &STANDARD.decode(identity.ok_or(Error::Invalid("missing server identity"))?)?,
    )?;
    let assertion: Value = serde_json::from_str(field(&outer, "assertion")?)?;
    let (h, p, sig) = split(field(&assertion, "token")?)?;
    let claims: Value = serde_json::from_slice(&URL.decode(p)?)?;
    let public = server_key(&claims["cpk"])?;
    let der = public
        .to_public_key_der()
        .map_err(|_| Error::Invalid("invalid server key"))?;
    let fingerprint: [u8; 32] = Sha256::digest(der.as_bytes()).into();
    if pin.is_some_and(|p| p != fingerprint) {
        return Err(Error::Invalid("server identity changed"));
    }
    let key = VerifyingKey::from(&public);
    key.verify(format!("{h}.{p}").as_bytes(), &sig)
        .map_err(|_| Error::Invalid("invalid server identity signature"))?;
    if claims["exp"].as_u64().unwrap_or_default() <= now()? {
        return Err(Error::Invalid("expired server identity"));
    }
    let (h, empty, sig) = split(field(&assertion, "fingerprints")?)?;
    if !empty.is_empty() {
        return Err(Error::Invalid("expected a detached signature"));
    }
    let payload = URL.encode(serde_json::to_vec(&fingerprints(&clean)?)?);
    key.verify(format!("{h}.{payload}").as_bytes(), &sig)
        .map_err(|_| Error::Invalid("invalid DTLS fingerprint signature"))?;
    Ok((clean, fingerprint))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_proxy_key_keeps_the_same_pin_as_an_engine_key() -> Result<()> {
        let mut identity = Identity::new(&BotOptions::default())?;
        let sdp = "v=0\r\nm=application 9 UDP/DTLS/SCTP webrtc-datachannel\r\na=fingerprint:sha-256 AA:BB\r\n";
        let (_, pin) = answer(&identity.offer(sdp)?, None)?;
        let public = identity.key.verifying_key().to_sec1_point(false);
        let mut jwk = json!({
            "kty":"EC", "crv":"P-384",
            "x":URL.encode(public.x().ok_or(Error::Invalid("missing x"))?),
            "y":URL.encode(public.y().ok_or(Error::Invalid("missing y"))?),
        });
        identity.token = sign(
            &identity.key,
            json!({"alg":"ES384"}),
            json!({"cpk":jwk,"exp":now()?+60}),
            false,
        )?;
        let (clean, verified) = answer(&identity.offer(sdp)?, Some(pin))?;
        assert_eq!((clean.as_str(), verified), (sdp, pin));
        jwk["x"] = json!("AA");
        assert!(server_key(&jwk).is_err());
        Ok(())
    }

    #[test]
    fn only_accept_the_signed_fingerprint_and_pinned_key() -> Result<()> {
        let identity = Identity::new(&BotOptions::default())?;
        let sdp = "v=0\r\nm=application 9 UDP/DTLS/SCTP webrtc-datachannel\r\na=fingerprint:sha-256 AA:BB\r\n";
        let signed = identity.offer(sdp)?;
        let (clean, pin) = answer(&signed, None)?;
        assert_eq!(clean, sdp);
        assert!(answer(&signed, Some(pin)).is_ok());
        assert!(answer(&signed, Some([0; 32])).is_err());
        assert!(answer(&signed.replace("AA:BB", "AA:BC"), None).is_err());
        Ok(())
    }
}
