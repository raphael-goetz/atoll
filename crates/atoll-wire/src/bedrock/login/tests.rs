use std::io::Write;

use data_encoding::{BASE64, BASE64URL_NOPAD};
use flate2::{Compression, write::DeflateEncoder};
use pumpkin_auth::p384::{
    ecdsa::{SigningKey, signature::Signer},
    pkcs8::EncodePublicKey,
};
use pumpkin_protocol::{
    MAX_PACKET_DATA_SIZE,
    codec::{var_int::VarInt, var_uint::VarUInt},
    serial::{PacketRead, PacketWrite},
};
use serde_json::{Value, json};

use super::*;

type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

#[test]
fn version_rejections_are_readable_before_and_after_settings() -> Result {
    let request = |protocol: i32| {
        let mut batch = vec![6, 0xc1, 1];
        batch.extend(protocol.to_be_bytes());
        batch
    };
    assert_eq!(PROTOCOL, 2259);
    assert_eq!(
        settings(&request(PROTOCOL))?,
        [13, 0x8f, 1, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 1],
    );
    for (version, reason) in [(2258, LoginError::Older), (2260, LoginError::Newer)] {
        assert_eq!(settings(&request(version)), Err(reason));
        let mut body = vec![1];
        body.extend(version.to_be_bytes());
        assert!(matches!(
            framing::login(&encode(&body)?),
            Err(error) if error == reason
        ));
    }
    let reason = LoginError::Newer.to_string();
    for negotiated in [false, true] {
        let batch = disconnect(&reason, negotiated)?;
        let packet = if negotiated {
            decode(&batch)?.remove(0)
        } else {
            let mut input = batch.as_slice();
            assert_eq!(VarUInt::read(&mut input)?.0 as usize, input.len());
            input.to_vec()
        };
        let mut input = packet.as_slice();
        assert_eq!(VarUInt::read(&mut input)?.0, 5);
        assert_eq!(VarInt::read(&mut input)?.0, 55);
        assert!(!bool::read(&mut input)?);
        assert_eq!(String::read(&mut input)?, reason);
        assert!(String::read(&mut input)?.is_empty());
        assert!(input.is_empty());
    }
    Ok(())
}

#[test]
fn rejects_partial_overlong_or_multiplexed_batches() -> Result {
    let packet = vec![1; 16_384];
    let mut batch = encode(&packet)?;
    assert_eq!(decode(&batch)?, vec![packet]);
    assert!(decode(&batch[..batch.len() - 1]).is_err());
    batch.push(0);
    assert!(decode(&batch).is_err());
    let mut compressed = DeflateEncoder::new(vec![0], Compression::fast());
    compressed.write_all(&vec![1; MAX_PACKET_DATA_SIZE + 1])?;
    assert!(decode(&compressed.finish()?).is_err());
    let mut too_many = vec![0xff];
    too_many.extend([1, 5].repeat(513));
    assert!(decode(&too_many).is_err());
    for bytes in [
        &[][..],
        &[0xff],
        &[0xff, 1, 1, 0],
        &[0xff, 2, 1],
        &[0xff, 1, 0x80, 1, 2],
        &[0xff, 2, 0x81, 0],
        &[0xff, 2, 0x81, 8],
        &[0xff, 1, 1, 2, 0x81, 32],
        &[0xff, 0xff, 0xff, 0xff, 0xff, 0x7f],
        &[1, 1, 1],
    ] {
        assert_eq!(decode(bytes), Err(LoginError::Malformed));
    }
    assert_eq!(decode(&[0xff, 1, 1, 2, 2, 3])?, [vec![1], vec![2, 3]]);
    let mut login = vec![1];
    login.extend(PROTOCOL.to_be_bytes());
    // A short body cannot authorize an allocation based on the nested size.
    login.extend([0xff, 0xff, 0xff, 3, 0xff, 0xff, 0xff, 0]);
    assert!(matches!(
        framing::login(&encode(&login)?),
        Err(LoginError::Malformed)
    ));
    Ok(())
}

fn signed(key: &SigningKey, claims: &Value) -> Result<String> {
    let header = BASE64URL_NOPAD.encode(br#"{"alg":"ES384","kid":"fixture"}"#);
    let payload = BASE64URL_NOPAD.encode(&serde_json::to_vec(claims)?);
    let input = format!("{header}.{payload}");
    let signature: Signature = key.sign(input.as_bytes());
    let encoded = BASE64URL_NOPAD.encode(&signature.to_bytes());
    Ok(format!("{input}.{encoded}"))
}

fn jwk(key: &SigningKey) -> Value {
    let encoded = key.verifying_key().to_sec1_bytes();
    json!({
        "kid": "fixture",
        "kty": "EC",
        "crv": "P-384",
        "x": BASE64URL_NOPAD.encode(&encoded[1..49]),
        "y": BASE64URL_NOPAD.encode(&encoded[49..]),
    })
}

fn authority(key: &SigningKey) -> Result<XboxKeys> {
    Ok(XboxKeys(Arc::new((
        "https://issuer.example".into(),
        serde_json::from_value(json!({"keys": [jwk(key)]}))?,
    ))))
}

fn claims(key: &SigningKey) -> Result<Value> {
    let der = key.verifying_key().to_public_key_der()?;
    Ok(json!({
        "iss": "https://issuer.example",
        "aud": jwt::OIDC_AUDIENCE,
        "exp": u32::MAX,
        "xid": "42",
        "xname": "Blue Island",
        "cpk": BASE64.encode(der.as_bytes()),
    }))
}

fn request(kind: u8, token: &str, client: &SigningKey) -> Result<Vec<u8>> {
    let auth = serde_json::to_vec(&json!({"AuthenticationType": kind, "Token": token}))?;
    let data = signed(
        client,
        &json!({
            "ClientRandomId": 4,
            "DeviceOS": 1,
            "DeviceId": "",
            "GameVersion": VERSION,
            "LanguageCode": "en_US",
            "CurrentInputMode": 1,
            "DefaultInputMode": 1,
            "UIProfile": 0,
            "ServerAddress": "lobby.example:19132",
            "MaxViewDistance": 8,
            "ThirdPartyName": "DoNotTrust",
        }),
    )?;
    let mut login = vec![1];
    login.extend(PROTOCOL.to_be_bytes());
    VarUInt((8 + auth.len() + data.len()) as u32).write(&mut login)?;
    login.extend((auth.len() as u32).to_le_bytes());
    login.extend(auth);
    login.extend((data.len() as u32).to_le_bytes());
    login.extend(data.as_bytes());
    Ok(encode(&login)?)
}

#[test]
fn login_can_share_a_batch_with_one_cache_status() -> Result {
    let issuer = SigningKey::from_slice(&[11; 48])?;
    let client = SigningKey::from_slice(&[12; 48])?;
    let keys = authority(&issuer)?;
    let token = signed(&issuer, &claims(&client)?)?;
    let peer = keys.verify_offer(&token)?;
    let login = decode(&request(0, &token, &client)?)?.remove(0);
    let mut batch = vec![0xff];
    VarUInt(login.len() as u32).write(&mut batch)?;
    batch.extend_from_slice(&login);
    let extra = |suffix: &[u8]| {
        let mut combined = batch.clone();
        combined.extend_from_slice(suffix);
        authenticate(&combined, Some(&keys), Some(&peer), ".")
    };
    for enabled in [0, 1] {
        let player = extra(&[3, 0x81, 1, enabled])?;
        assert_eq!(player.player, xbox_id(42));
        assert!(player.verified);
    }
    for invalid in [
        &[2, 0x81, 1][..],               // missing flag
        &[3, 0x81, 1, 2],                // invalid boolean
        &[4, 0x81, 1, 1, 0],             // trailing data
        &[3, 0x81, 9, 1],                // second local player
        &[3, 0x81, 1, 1, 3, 0x81, 1, 0], // second status
        &[1, 1],                         // second login
        &[1, 9],                         // early chat
    ] {
        assert!(matches!(extra(invalid), Err(LoginError::Malformed)));
    }
    Ok(())
}

#[test]
fn binds_the_issuer_transport_and_client_data_to_the_same_key() -> Result {
    let issuer = SigningKey::from_slice(&[11; 48])?;
    let client = SigningKey::from_slice(&[12; 48])?;
    let other = SigningKey::from_slice(&[13; 48])?;
    let keys = authority(&issuer)?;
    let mut claims = claims(&client)?;
    let token = signed(&issuer, &claims)?;
    let peer = keys.verify_offer(&token)?;
    let login = request(0, &token, &client)?;
    let identity = authenticate(&login, Some(&keys), Some(&peer), ".")?;
    assert_eq!(identity.name, ".Blue_Island");
    assert_eq!(identity.language, "en_US");
    assert_eq!(identity.device, 1);
    assert_eq!(identity.xuid, 42);
    assert!(identity.verified);
    assert_eq!(identity.player, xbox_id(42));
    assert!(
        identity
            .player
            .to_string()
            .starts_with("61746f6c-6c00-8001-")
    );
    assert!(!serde_json::to_string(&identity)?.contains(&token));
    assert!(authenticate(&login, Some(&keys), None, ".").is_err());
    let other_peer = other.verifying_key().to_sec1_bytes();
    assert!(authenticate(&login, Some(&keys), Some(&other_peer), ".").is_err());
    let wrong = request(0, &token, &other)?;
    assert!(authenticate(&wrong, Some(&keys), Some(&peer), ".").is_err());
    assert!(keys.verify_offer(&signed(&other, &claims)?).is_err());
    assert!(keys.verify_offer(&format!("{token}.extra")).is_err());
    claims["xname"] = json!("NewName");
    claims["cpk"] = jwk(&other);
    let next = signed(&issuer, &claims)?;
    let login = request(0, &next, &other)?;
    let peer = keys.verify_offer(&next)?;
    let renamed = authenticate(&login, Some(&keys), Some(&peer), "+")?;
    assert_eq!(renamed.name, "+NewName");
    assert_eq!(identity.player, renamed.player);
    Ok(())
}

#[test]
fn an_unverified_name_or_id_cannot_claim_a_verified_account() -> Result {
    let key = SigningKey::from_slice(&[14; 48])?;
    let keys = authority(&key)?;
    let claims = claims(&key)?;
    let token = signed(&key, &claims)?;
    let peer = offline_offer_key(&token)?;
    let offline = request(2, &token, &key)?;
    assert!(authenticate(&offline, Some(&keys), Some(&peer), ".").is_err());
    let local = authenticate(&offline, None, Some(&peer), ".")?;
    assert!(!local.verified);
    assert_eq!(local.xuid, 0);
    assert_ne!(local.player, xbox_id(42));
    assert!(local.player.to_string().starts_with("61746f6c-6c00-8002-"));
    let mut anonymous = claims.clone();
    anonymous["xid"] = json!("99");
    anonymous["xname"] = json!("BLUE_island");
    let duplicate = request(2, &signed(&key, &anonymous)?, &key)?;
    assert_eq!(
        authenticate(&duplicate, None, None, ".")?.player,
        local.player
    );
    anonymous["xid"] = json!("");
    anonymous["xname"] = json!("");
    let login = request(2, &signed(&key, &anonymous)?, &key)?;
    let guest = authenticate(&login, None, None, ".")?;
    assert_eq!(guest.name, ".DoNotTrust");
    assert_eq!(guest.xuid, 0);
    assert_ne!(guest.player, local.player);
    assert_eq!(guest.player, authenticate(&login, None, None, "~")?.player);
    let name = "島".repeat(15);
    assert_eq!(username(".", &name)?, format!(".{name}"));
    for prefix in ["", "B", "_", "/", "§", "two"] {
        assert!(!valid_prefix(prefix));
    }
    for bad in ["", " ", "name\n", "@a", "bad/name", "abcdefghijklmnop"] {
        assert_eq!(username(".", bad), Err(LoginError::Name));
    }
    for (field, value) in [
        ("xid", json!("0")),
        ("xid", json!("042")),
        ("xname", json!("")),
        ("exp", json!(1)),
        ("nbf", json!(u32::MAX)),
        ("aud", json!("another-service")),
        ("iss", json!("https://untrusted.example")),
    ] {
        let mut changed = claims.clone();
        changed[field] = value;
        assert!(keys.verify_offer(&signed(&key, &changed)?).is_err());
    }
    Ok(())
}
