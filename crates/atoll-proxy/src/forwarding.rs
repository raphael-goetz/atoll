use std::net::IpAddr;

use atoll_wire::{edge, write_varint};
use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;

use crate::{Profile, ProxyError};

fn string(out: &mut Vec<u8>, value: &str) -> Result<(), ProxyError> {
    let len = i32::try_from(value.len()).map_err(|_| ProxyError::Backend)?;
    write_varint(out, len)?;
    out.extend_from_slice(value.as_bytes());
    Ok(())
}

// The pinned Java login does not carry the old player key required by v2/v3.
// Negotiate v1 for those peers and lazy chat sessions (v4) when available.
fn payload(
    maximum: u8,
    profile: &Profile,
    ip: IpAddr,
    secret: &[u8],
    compression: Option<u32>,
) -> Result<Vec<u8>, ProxyError> {
    let version = if maximum >= 4 { 4 } else { 1 };
    let mut bytes = vec![0; 32];
    write_varint(&mut bytes, version)?;
    string(&mut bytes, &ip.to_string())?;
    bytes.extend_from_slice(profile.id.as_bytes());
    string(&mut bytes, &profile.name)?;
    write_varint(&mut bytes, profile.properties.len() as i32)?;
    for prop in &profile.properties {
        string(&mut bytes, &prop.name)?;
        string(&mut bytes, &prop.value)?;
        bytes.push(u8::from(prop.signature.is_some()));
        if let Some(signature) = &prop.signature {
            string(&mut bytes, signature)?;
        }
    }

    // P029 is opt-in. The ordinary v1 and v4 layouts remain byte-identical.
    if version == 4
        && let Some(threshold) = compression
    {
        bytes.extend_from_slice(b"atoll:zlib/v1\0");
        bytes.extend_from_slice(&threshold.to_be_bytes());
    }

    // Velocity signs the profile payload. The enclosing plugin response
    // echoes the unique query ID, which Pumpkin consumes once on this socket.
    let mut mac = Hmac::<Sha256>::new_from_slice(secret).map_err(|_| ProxyError::Backend)?;
    mac.update(&bytes[32..]);
    bytes[..32].copy_from_slice(&mac.finalize().into_bytes());
    Ok(bytes)
}

pub(crate) fn answer(
    query: &[u8],
    profile: &Profile,
    ip: IpAddr,
    secret: &[u8],
    compression: Option<u32>,
) -> Result<Vec<u8>, ProxyError> {
    let (id, version) = edge::forwarding_query(query)?;
    Ok(edge::plugin_response(
        id,
        Some(payload(version, profile, ip, secret, compression)?),
    )?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Property;
    use std::net::Ipv6Addr;

    #[test]
    fn signs_profile_and_negotiates_only_supported_layouts()
    -> Result<(), Box<dyn std::error::Error>> {
        let ip = IpAddr::V6(Ipv6Addr::LOCALHOST);
        let mut profile = Profile::offline("Example");
        profile.properties.push(Property {
            name: "textures".into(),
            value: "skin".into(),
            signature: Some("signed".into()),
        });
        let secret: [u8; 32] = rand::random();
        for (maximum, expected) in [(1, 1), (2, 1), (3, 1), (4, 4), (5, 4)] {
            let bytes = payload(maximum, &profile, ip, &secret, None)?;
            let (signature, body) = bytes.split_at(32);
            let mut mac = Hmac::<Sha256>::new_from_slice(&secret)?;
            mac.update(body);
            mac.verify_slice(signature)?;
            assert_eq!(body[0], expected);
            let requested = payload(maximum, &profile, ip, &secret, Some(256))?;
            if expected == 4 {
                assert!(requested[32..].starts_with(body));
                assert!(requested.ends_with(b"atoll:zlib/v1\0\x00\x00\x01\x00"));
                let mut check = Hmac::<Sha256>::new_from_slice(&secret)?;
                check.update(&requested[32..]);
                check.verify_slice(&requested[..32])?;
            } else {
                assert_eq!(requested, bytes);
            }
            assert!(body.ends_with(b"\x01\x08textures\x04skin\x01\x06signed"));
        }
        Ok(())
    }
}
