//! Network-scoped player wire types. Only identity readers receive a UUID,
//! profile, external account subjects or name and skin history.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{AccountId, InstanceId, PlayerId, Timestamp, TokenId, define_id};

define_id!(PlayerRef, "pref");
define_id!(SessionEpoch, "epoch");
define_id!(LinkId, "link");

/// Every ID in a text that leads to a person: a player, session, link,
/// account or access token, or a UUID without dashes. Other names may
/// surround it. IDs of operations or content and digests are not among them.
pub fn personal_ids(text: &str) -> impl Iterator<Item = &str> {
    let uuids = text
        .split(|ch: char| !ch.is_ascii_alphanumeric())
        .filter(|word| word.len() == 32 && word.bytes().all(|byte| byte.is_ascii_hexdigit()));
    let references = text.match_indices('_').filter_map(move |(at, _)| {
        // The prefixes have three to five letters. 26 digits follow.
        (3..=5)
            .filter_map(|prefix| text.get(at.checked_sub(prefix)?..at + 27))
            .find(|id| {
                id.parse::<PlayerRef>().is_ok()
                    || id.parse::<SessionEpoch>().is_ok()
                    || id.parse::<LinkId>().is_ok()
                    || id.parse::<AccountId>().is_ok()
                    || id.parse::<TokenId>().is_ok()
            })
    });
    uuids.chain(references)
}

/// Where the first UUID with dashes begins in a text.
pub fn find_uuid(text: &str) -> Option<usize> {
    text.as_bytes().windows(36).position(|window| {
        window.iter().enumerate().all(|(at, byte)| match at {
            8 | 13 | 18 | 23 => *byte == b'-',
            _ => byte.is_ascii_hexdigit(),
        })
    })
}

/// Edition of a live connection. A later login can use another edition.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Edition {
    /// Also used by older proxies that only accepted Java connections.
    #[default]
    Java,
    /// Native Bedrock connection through the proxy.
    Bedrock,
}

/// Current Minecraft identity as observed by an authenticated proxy.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    /// Current game name, preserving case.
    pub name: String,
    /// Skin asset identifier, absent when using the default skin.
    pub skin: Option<String>,
}

/// A half-open interval of observed identity, with an open end for current data.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Period<T> {
    /// Value observed during this interval.
    pub value: T,
    /// First observation, inclusive.
    pub valid_from: Timestamp,
    /// First observation of its replacement, exclusive.
    pub valid_until: Option<Timestamp>,
}

/// Names and skins change independently.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct IdentityHistory {
    /// Oldest retained name through the current one.
    pub names: Vec<Period<String>>,
    /// Oldest retained skin through the current one.
    pub skins: Vec<Period<Option<String>>>,
}

/// Canonical provider namespace and provider-issued account identifier.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ExternalAccount {
    /// Provider namespace.
    pub provider: String,
    /// Stable provider identifier, independent of display name.
    pub subject: String,
}

/// A verified link. Re-linking always creates a new generation.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AccountLink {
    /// Account controlled by this player.
    pub account: ExternalAccount,
    /// Identifies this particular binding.
    pub generation: LinkId,
    /// Confirmation time.
    pub linked_at: Timestamp,
    /// Whether the player confirmed that this character also acts for the
    /// staff account and builds with its rights. Older links never asked.
    #[serde(default)]
    pub acts: bool,
}

/// Privileged lookup result.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Identity {
    /// Network-local, random public reference.
    pub reference: PlayerRef,
    /// Minecraft UUID.
    pub player: PlayerId,
    /// Latest profile.
    pub profile: Profile,
    /// Currently verified accounts.
    pub links: Vec<AccountLink>,
}

/// The exact route a staff action targets.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Destination {
    /// Owning proxy instance.
    pub proxy: InstanceId,
    /// Game server instance.
    pub backend: InstanceId,
    /// World on that server.
    pub world: String,
}

/// Required target for an action on a live player. The network comes from
/// the authenticated staff request. No UUID or name is needed to act.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SessionTarget {
    /// Opaque player reference in the staff member's network.
    pub reference: PlayerRef,
    /// Generation selected when the staff member reviewed the action.
    pub epoch: SessionEpoch,
    /// Expected proxy, backend and world.
    pub destination: Destination,
}

/// Presence for one generation. An epoch is a concurrency guard, never a credential.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Session {
    /// Replaced on every login or move.
    pub epoch: SessionEpoch,
    /// Route confirmed for this generation.
    pub destination: Destination,
    /// Last confirmed proxy ownership.
    pub proxy_confirmed_at: Timestamp,
    /// Last confirmed server attachment.
    pub backend_confirmed_at: Timestamp,
    /// Last confirmed world.
    pub world_confirmed_at: Timestamp,
    /// Start of this generation.
    pub started_at: Timestamp,
    /// Transfer, replacement or disconnection time.
    pub ended_at: Option<Timestamp>,
}
