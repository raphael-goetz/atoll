//! Native Java transfer and the proxy-owned login cookie. A cookie is an opaque
//! reference only. Neither its presence nor the transfer handshake proves identity.

use pumpkin_data::packet::{PacketId, clientbound};
use pumpkin_protocol::{
    VarInt,
    java::{
        client::{
            login::CLoginCookieRequest,
            play::{CStoreCookie, CTransfer},
        },
        server::login::SLoginCookieResponse,
    },
    ser::NetworkReadSliceExt,
};

use crate::{WireError, decode, encode, read_varint};

/// Reserved across login, configuration and play. Backends may use other keys.
pub const KEY: &str = "atoll:handoff";
/// Maximum cookie size accepted by the pinned Java client.
pub const MAX_COOKIE: usize = 5120;

/// An opaque reference. Exclude its contents from debug output and logs.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Cookie(pub [u8; 32]);

impl std::fmt::Debug for Cookie {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Cookie(<private>)")
    }
}

fn invalid() -> WireError {
    WireError::Invalid("invalid transfer or cookie")
}

/// Accept only a concrete endpoint hostname or a numeric address, without
/// paths, wildcard names, control characters or an embedded port.
pub fn valid_host(host: &str) -> bool {
    if let Ok(ip) = host.parse::<std::net::IpAddr>() {
        return !ip.is_unspecified() && !ip.is_multicast();
    }
    !host.is_empty()
        && host.len() <= 253
        && host.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

/// Store the opaque reference on the current client before sending Transfer.
pub fn store(cookie: Cookie) -> Result<Vec<u8>, WireError> {
    encode(&CStoreCookie::new(&KEY.into(), &cookie.0))
}

/// Encode the pinned Java Transfer packet, including the 26.4 option count.
pub fn transfer(host: &str, port: u16) -> Result<Vec<u8>, WireError> {
    if port == 0 || !valid_host(host) {
        return Err(invalid());
    }
    encode(&CTransfer::new(host, VarInt(port.into())))
}

/// Request the reserved cookie after connection authentication.
pub fn request() -> Result<Vec<u8>, WireError> {
    encode(&CLoginCookieRequest::new(&KEY.into()))
}

/// Answer a login cookie request. Absence explicitly selects ordinary login.
pub fn response(cookie: Option<Cookie>) -> Result<Vec<u8>, WireError> {
    encode(&SLoginCookieResponse {
        key: KEY,
        payload: cookie.as_ref().map(|c| c.0.as_slice()),
    })
}

/// Validate the reserved key, exact opaque size, packet phase and frame tail.
/// Pumpkin bounds the variable-length payload at 5 KiB before borrowing it.
pub fn decode_response(bytes: &[u8]) -> Result<Option<Cookie>, WireError> {
    let reply = decode::<SLoginCookieResponse>(bytes)?;
    if reply.key != KEY {
        return Err(invalid());
    }
    let cookie = reply
        .payload
        .map(|payload| payload.try_into().map(Cookie).map_err(|_| invalid()))
        .transpose()?;
    // Only canonical boolean and length encodings are valid for this key.
    if response(cookie)? != bytes {
        return Err(invalid());
    }
    Ok(cookie)
}

/// Client-side observations for testing an intentional transfer.
#[derive(Debug, PartialEq, Eq)]
pub enum Notice<'a> {
    /// Only the reserved store packet creates a handoff.
    Store(Cookie),
    /// The client must authenticate at this destination.
    Transfer(&'a str, u16),
}

/// Read only proxy migration packets. Leave unrelated Java play traffic alone.
pub fn observe(mut bytes: &[u8]) -> Result<Option<Notice<'_>>, WireError> {
    let id = PacketId(read_varint(&mut bytes)?);
    let notice = match id {
        clientbound::play::STORE_COOKIE => {
            if bytes.get_str_borrowed().map_err(WireError::codec)? != KEY {
                return Ok(None);
            }
            if read_varint(&mut bytes)? != 32 {
                return Err(invalid());
            }
            Notice::Store(Cookie(bytes.try_into().map_err(|_| invalid())?))
        }
        clientbound::play::TRANSFER => {
            let host = bytes.get_str_borrowed().map_err(WireError::codec)?;
            let port = u16::try_from(read_varint(&mut bytes)?).map_err(|_| invalid())?;
            if !valid_host(host) || port == 0 || read_varint(&mut bytes)? != 0 || !bytes.is_empty()
            {
                return Err(invalid());
            }
            Notice::Transfer(host, port)
        }
        _ => return Ok(None),
    };
    Ok(Some(notice))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn native_packets_round_trip_only_the_reserved_bounded_reference() -> Result<(), WireError> {
        let cookie = Cookie([3; 32]);
        assert_eq!(decode_response(&response(Some(cookie))?)?, Some(cookie));
        assert_eq!(decode_response(&response(None)?)?, None);
        assert_eq!(observe(&store(cookie)?)?, Some(Notice::Store(cookie)));
        assert_eq!(
            observe(&transfer("hub.example.invalid", 25565)?)?,
            Some(Notice::Transfer("hub.example.invalid", 25565))
        );
        for size in [0, 31, 33, MAX_COOKIE, MAX_COOKIE + 1] {
            let frame = encode(&SLoginCookieResponse {
                key: KEY,
                payload: Some(&vec![1; size]),
            })?;
            assert!(decode_response(&frame).is_err());
        }
        let mut frame = response(Some(cookie))?;
        frame.push(0);
        assert!(decode_response(&frame).is_err());
        let other = encode(&SLoginCookieResponse {
            key: "other:key",
            payload: Some(&cookie.0),
        })?;
        assert!(decode_response(&other).is_err());
        for target in [
            "",
            "*.invalid",
            "x:25565",
            "https://host",
            "bad\0host",
            "0.0.0.0",
        ] {
            assert!(transfer(target, 25565).is_err());
        }
        assert!(transfer("localhost", 0).is_err());
        Ok(())
    }

    #[test]
    fn backends_cannot_redirect_clients_or_read_and_overwrite_the_handoff() -> Result<(), WireError>
    {
        use crate::switch::backend;
        use pumpkin_protocol::java::client::{config, play};
        let key = KEY.to_string();
        let data = [0; 32];
        for packet in [
            store(Cookie(data))?,
            transfer("example.invalid", 25565)?,
            encode(&play::CPlayCookieRequest::new(&key))?,
        ] {
            assert!(backend(&packet, true).is_err());
        }
        for packet in [
            encode(&config::CStoreCookie::new(&key, &data))?,
            encode(&config::CTransfer::new("example.invalid", &VarInt(25565)))?,
            encode(&config::CCookieRequest::new(&key))?,
        ] {
            assert!(backend(&packet, false).is_err());
        }
        let unrelated = encode(&CStoreCookie::new(&"other:key".into(), &data))?;
        assert!(backend(&unrelated, true).is_ok());
        Ok(())
    }
}
