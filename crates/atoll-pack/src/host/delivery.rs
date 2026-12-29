//! Build Java pushes from published metadata and a trusted public address.

use std::{net::IpAddr, str::FromStr};

use atoll_store::BlobId;
use atoll_types::ReleaseId;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sha1::{Digest, Sha1};
use url::Url;
use uuid::Uuid;

use super::{HostError, HostedRelease};
use crate::compiler::Target;

/// HTTP(S) origin with an optional reverse-proxy prefix, preceding `/packs/`.
/// Host configuration supplies this value. The one exception is
/// [`PublicBaseUrl::for_player`], which answers a single player with the name
/// that this player typed. Never derive it from request headers.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PublicBaseUrl(String);

impl FromStr for PublicBaseUrl {
    type Err = HostError;

    fn from_str(value: &str) -> Result<Self, HostError> {
        let url = Url::parse(value).map_err(|_| HostError::InvalidBase)?;
        if !matches!(url.scheme(), "http" | "https")
            || !url.has_host()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
            || value.contains(['\\', '\r', '\n', '\t'])
            || url.as_str().len() > 2_048
        {
            return Err(HostError::InvalidBase);
        }
        Ok(Self(url.as_str().trim_end_matches('/').to_owned()))
    }
}

impl Default for PublicBaseUrl {
    fn default() -> Self {
        Self("http://localhost:8080".into())
    }
}

impl PublicBaseUrl {
    /// Where one player finds this machine's pack listener. The name the player
    /// typed to join evidently leads here for them, unlike any name this
    /// machine could guess. A stranger chose it: use the result for that
    /// connection only, and only a DNS name or an IP address is taken from it.
    /// Everything else gets `arrived`, the address the connection came in on.
    /// Behind a router that is an address at home. It would tell a player
    /// outside about this network and lead nowhere from there, so only a
    /// `player` in the same network reads it.
    pub fn for_player(typed: &str, player: IpAddr, arrived: IpAddr, port: u16) -> Self {
        let host = typed_host(typed).unwrap_or_else(|| {
            if at_home(arrived) && !at_home(player) {
                // RFC 2606: no network ever has this name.
                "unknown.invalid".into()
            } else {
                literal(arrived)
            }
        });
        Self(format!("http://{host}:{port}"))
    }

    /// Immutable URL for the full ZIP, independent of release and session.
    pub fn pack_url(&self, digest: BlobId) -> String {
        format!("{}/packs/{digest}.zip", self.0)
    }
}

/// Whether an address means something only on this computer or near it.
fn at_home(address: IpAddr) -> bool {
    match address.to_canonical() {
        IpAddr::V4(v4) => {
            let [first, second, ..] = v4.octets();
            // 100.64.0.0/10 is shared between customers of one provider.
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || (first == 100 && second & 0xc0 == 64)
        }
        IpAddr::V6(v6) => v6.is_loopback() || v6.is_unique_local() || v6.is_unicast_link_local(),
    }
}

/// An IP address as it stands in a URL.
fn literal(address: IpAddr) -> String {
    match address.to_canonical() {
        IpAddr::V4(v4) => v4.to_string(),
        IpAddr::V6(v6) => format!("[{v6}]"),
    }
}

/// The DNS name or IP address in a handshake, ready for a URL.
fn typed_host(typed: &str) -> Option<String> {
    // Mod loaders append their marker after a NUL.
    let name = typed.split('\0').next()?;
    let name = name.strip_suffix('.').unwrap_or(name);
    let bare = name
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
        .unwrap_or(name);
    if let Ok(address) = bare.parse::<IpAddr>() {
        return (!address.is_unspecified()).then(|| literal(address));
    }
    let label = |label: &str| {
        (1..=63).contains(&label.len())
            && label
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
            && !label.starts_with('-')
            && !label.ends_with('-')
    };
    // URL parsers read a name that ends in a number as an IPv4 address, in
    // forms such as 0x7f.1 that are none of the addresses accepted above.
    let last = name.rsplit('.').next()?;
    let number = last.bytes().all(|byte| byte.is_ascii_digit())
        || last
            .strip_prefix("0x")
            .or_else(|| last.strip_prefix("0X"))
            .is_some_and(|hex| hex.bytes().all(|byte| byte.is_ascii_hexdigit()));
    (name.len() <= 253 && name.split('.').all(label) && !number).then(|| name.to_ascii_lowercase())
}

/// One ordered offer for a single connection. Request a fresh one for a retry.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Delivery {
    /// Immutable release to register with the session.
    pub release: ReleaseId,
    /// Compiler profile for the whole stack.
    pub target: Target,
    /// BLAKE3 address of the matching server-side manifest.
    #[schemars(with = "String")]
    pub manifest: BlobId,
    /// Base first, overlays in increasing precedence.
    pub packs: Vec<DeliveryPack>,
}

/// Delivery data for one layer. The URL and hashes are cache keys across pushes.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct DeliveryPack {
    /// Protocol identifier of the first push on a connection. The same layer
    /// always gets the same one, because clients cache downloads under it.
    pub uuid: Uuid,
    /// Layer name unique within this release.
    pub name: String,
    /// Zero-based load position.
    pub order: u32,
    /// Block the content gate until this layer is applied.
    pub required: bool,
    /// Names of preceding layers this one requires.
    pub dependencies: Vec<String>,
    /// Absolute, publicly reachable URL.
    pub url: String,
    /// Lowercase Java SHA-1 of the complete ZIP.
    pub sha1: String,
    /// BLAKE3 of the complete ZIP.
    #[schemars(with = "String")]
    pub digest: BlobId,
    /// Exact ZIP length in bytes.
    pub size: u64,
}

/// Stable identifier of a layer for its `repeat`th push after the first on one
/// connection. A client keeps each download under this ID and the SHA-1, so
/// every join must offer the same one. Its replies carry nothing but the ID, so
/// a second push on the same connection needs another.
pub(crate) fn push_id(name: &str, digest: BlobId, repeat: u32) -> Uuid {
    let hash = Sha1::new()
        .chain_update(b"atoll/pack-push/v1/")
        .chain_update(digest.to_string())
        .chain_update(repeat.to_be_bytes())
        .chain_update(name)
        .finalize();
    let mut bytes = [0; 16];
    bytes.copy_from_slice(&hash[..16]);
    uuid::Builder::from_custom_bytes(bytes).into_uuid()
}

impl HostedRelease {
    /// Resolve the ordered stack with the IDs of a first push. A connection
    /// that has used one already gets another, see `PackSession::renew`.
    pub fn delivery(&self, base: &PublicBaseUrl) -> Delivery {
        Delivery {
            release: self.release,
            target: self.target,
            manifest: self.manifest,
            packs: self
                .packs
                .iter()
                .map(|layer| DeliveryPack {
                    uuid: push_id(&layer.name, layer.pack.blake3, 0),
                    name: layer.name.clone(),
                    order: layer.order,
                    required: layer.required,
                    dependencies: layer.dependencies.clone(),
                    url: base.pack_url(layer.pack.blake3),
                    sha1: layer.sha1.clone(),
                    digest: layer.pack.blake3,
                    size: layer.pack.size,
                })
                .collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_player_is_sent_to_the_name_they_typed_only_if_it_is_one() {
        let arrived: IpAddr = "192.168.1.20".parse().unwrap();
        let near: IpAddr = "192.168.1.31".parse().unwrap();
        let base = |typed: &str| PublicBaseUrl::for_player(typed, near, arrived, 8081).0;
        for (typed, host) in [
            ("play.example.org", "play.example.org"),
            ("Play.Example.org.", "play.example.org"),
            ("localhost", "localhost"),
            ("xn--bcher-kva.example", "xn--bcher-kva.example"),
            ("play.example.org\0FML3\0", "play.example.org"),
            ("play.example.org.\0@evil.example/", "play.example.org"),
            ("203.0.113.7", "203.0.113.7"),
            ("2001:DB8::7", "[2001:db8::7]"),
            ("[2001:db8::7]", "[2001:db8::7]"),
            ("::ffff:203.0.113.7", "203.0.113.7"),
        ] {
            assert_eq!(base(typed), format!("http://{host}:8081"), "{typed:?}");
        }
        let long = format!("{}example.org", "a.".repeat(145));
        assert!(long.len() > 300);
        let label = format!("{}.example.org", "a".repeat(64));
        for typed in [
            "",
            ".",
            "\0play.example.org",
            "play.example.org/other",
            "play.example.org:80",
            "user@evil.example",
            "play.example.org#",
            "play.example.org?x",
            "play.example.org\\evil",
            "play example.org",
            "play\n.example.org",
            "bücher.example",
            "ｐlay.example.org",
            "-play.example.org",
            "play..example.org",
            "play_one.example.org",
            "[play.example.org]",
            "[2001:db8::7",
            "fe80::1%en0",
            "0.0.0.0",
            "::",
            "0x7f.1",
            "2130706433",
            "1.2.3",
            &long,
            &label,
        ] {
            assert_eq!(base(typed), "http://192.168.1.20:8081", "{typed:?}");
        }
        let v6 = PublicBaseUrl::for_player("", near, "2001:db8::9".parse().unwrap(), 8081);
        assert_eq!(v6.0, "http://[2001:db8::9]:8081");
        // What comes out is always a valid base with exactly this host.
        assert_eq!(v6.0.parse::<PublicBaseUrl>().unwrap(), v6);
    }

    #[test]
    fn a_player_outside_does_not_learn_the_address_at_home() {
        let offer = |player: &str, arrived: &str| {
            let [player, arrived] = [player, arrived].map(|ip| ip.parse().unwrap());
            PublicBaseUrl::for_player("a_b.example.org", player, arrived, 8081)
        };
        for player in ["203.0.113.7", "2001:db8::7", "::ffff:203.0.113.7"] {
            for home in [
                "192.168.1.20",
                "10.0.0.4",
                "100.64.3.2",
                "fd00::4",
                "fe80::1",
            ] {
                let base = offer(player, home);
                assert_eq!(base.0, "http://unknown.invalid:8081", "{player} {home}");
                assert_eq!(base.0.parse::<PublicBaseUrl>().unwrap(), base);
            }
            // A public address is no secret, and it works.
            assert_eq!(offer(player, "198.51.100.4").0, "http://198.51.100.4:8081");
        }
        for (player, arrived) in [
            ("192.168.1.31", "192.168.1.20"),
            ("127.0.0.1", "127.0.0.1"),
            ("::ffff:192.168.1.31", "::ffff:192.168.1.20"),
        ] {
            let host = arrived.trim_start_matches("::ffff:");
            assert_eq!(offer(player, arrived).0, format!("http://{host}:8081"));
        }
    }
}
