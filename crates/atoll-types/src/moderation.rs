//! Network-local sanction terms and the final policy check shared by edges,
//! servers and staff previews. These DTOs contain no staff notes or raw addresses.

use std::collections::{BTreeMap, BTreeSet};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{
    GroupId, InstanceId, Timestamp, define_id,
    players::{PlayerRef, SessionEpoch},
};

define_id!(SanctionId, "san");

/// Keyed, network-specific address selector. A full-width prefix selects one
/// address. The same key and network are needed to match a connection.
#[derive(Clone, Copy, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AddressRange {
    /// Native IPv6, after converting mapped IPv4 addresses to IPv4.
    pub ipv6: bool,
    /// Number of leading address bits in the selector.
    pub prefix: u8,
    /// Opaque keyed digest of the masked prefix, family, length and network.
    pub token: [u8; 32],
}

impl std::fmt::Debug for AddressRange {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AddressRange")
            .field("ipv6", &self.ipv6)
            .field("prefix", &self.prefix)
            .finish_non_exhaustive()
    }
}

/// A snapshot of Kraken message markup, with placeholders already resolved.
/// The packaged variant must remain available without a CMS connection.
#[derive(Clone, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Explanation {
    /// Locale used when neither the requested locale nor its language matches.
    pub network_default: String,
    /// Canonical locale tags mapped to their reviewed markup.
    #[serde(default)]
    pub translations: BTreeMap<String, String>,
    /// Last resort, even when no translation exists for the network default.
    pub packaged: String,
}

impl std::fmt::Debug for Explanation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Explanation").finish_non_exhaustive()
    }
}

impl Explanation {
    /// A single literal explanation with no markup or locale overrides.
    pub fn plain(text: impl Into<String>) -> Self {
        Self {
            network_default: "en".into(),
            translations: BTreeMap::new(),
            packaged: text
                .into()
                .replace('\\', "\\\\")
                .replace('<', "\\<")
                .replace('>', "\\>"),
        }
    }
}

/// A location or communication boundary inside the authenticated network.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum SanctionScope {
    /// Every destination.
    Network,
    /// Backends in one group.
    Group(GroupId),
    /// A single server instance.
    Server(InstanceId),
    /// A mute limited to one canonical dispatch channel.
    Channel(String),
}

/// The channel name that stands for every chat in [`SanctionKind::Mute`],
/// including the channels that an owner registers later. Programs from before
/// it was reserved read it as one more channel name. Name the usual channels
/// beside it for them.
pub const EVERY_CHANNEL: &str = "atoll:all";

/// The action as authorized, including all parameters needed at the edge.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum SanctionKind {
    /// One notification without a denial.
    Warn,
    /// One disconnect of an exact session generation.
    Kick {
        /// Target generation, never a wildcard.
        epoch: SessionEpoch,
    },
    /// Refuse access in scope.
    Ban,
    /// Refuse dispatch on each of the named channels.
    Mute {
        /// Canonical channel names, including registered custom channels.
        /// `atoll:all` stands for every chat of the network.
        channels: BTreeSet<String>,
    },
    /// Limit play to a designated destination and retain access to help.
    Confine {
        /// The only permitted backend.
        destination: InstanceId,
    },
}

/// Enforcement projection of one decision. Revoke by removing only this ID
/// from the projection. Keep the original terms in the authority's history.
#[derive(Clone, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Restriction {
    /// Stable decision reference, also used to deduplicate one-shot actions.
    pub id: SanctionId,
    /// Opaque player reference from this network's player registry.
    pub subject: PlayerRef,
    /// Additional selector. Matches other players connecting from this range.
    pub address: Option<AddressRange>,
    /// Staff protected from secondary address matches at issue. The authority
    /// supplies this set, never the player or sanction request.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub address_exemptions: BTreeSet<PlayerRef>,
    /// Authorized action.
    pub kind: SanctionKind,
    /// Where this action applies.
    pub scope: SanctionScope,
    /// Immutable, player-visible explanation.
    pub explanation: Explanation,
    /// Inclusive start.
    pub starts_at: Timestamp,
    /// Exclusive end. Absent for permanent or one-shot actions.
    pub expires_at: Option<Timestamp>,
}

impl std::fmt::Debug for Restriction {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Restriction")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

/// Final action after routing, alias resolution and mutable handlers.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Check {
    /// Initial admission.
    Login,
    /// Admission after reconnect.
    Reconnect,
    /// Destination change, including direct requests from limbo.
    Transfer,
    /// Recovery destination.
    Fallback,
    /// Quick join.
    QuickJoin,
    /// Move with a party.
    PartyMove,
    /// Follow another player.
    Follow,
    /// Staff-initiated move.
    StaffTransfer,
    /// Re-evaluate the attached session on a policy change.
    Live,
    /// Chat, including programmatic delivery.
    Chat {
        /// Final dispatch channel, e.g. `public`, `direct`, `party` or `clan`.
        channel: String,
    },
    /// A command after resolving aliases and determining its final effect.
    Command {
        /// Set for every chat-producing command, including custom dispatch.
        /// Omit only for a verified non-chat command.
        channel: Option<String>,
    },
    /// Explicitly authorized help, support or appeal route.
    Help,
    /// Movement in the current world.
    Move,
    /// World or entity interaction.
    Interact,
    /// Protected inventory action.
    Inventory,
}

impl Check {
    /// New admissions and all moves require fresh verification at the edge.
    pub fn is_admission(&self) -> bool {
        matches!(
            self,
            Self::Login
                | Self::Reconnect
                | Self::Transfer
                | Self::Fallback
                | Self::QuickJoin
                | Self::PartyMove
                | Self::Follow
                | Self::StaffTransfer
        )
    }
}

/// Host-authenticated facts about a player and the proposed action. At an
/// enforcement boundary these must come from the connection and directory.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CheckContext {
    /// Network-local authenticated subject.
    pub subject: PlayerRef,
    /// Complete keyed prefix set derived once from the verified peer.
    #[serde(default)]
    pub addresses: BTreeSet<AddressRange>,
    /// Proposed destination group, or the attached group during play.
    pub group: Option<GroupId>,
    /// Proposed destination, or the attached backend during play.
    pub server: Option<InstanceId>,
    /// Current authenticated session generation for live kicks.
    pub epoch: Option<SessionEpoch>,
    /// Viewer locale, including Java client spellings.
    #[serde(default)]
    pub locale: String,
    /// The action being finalized.
    pub check: Check,
}

impl CheckContext {
    /// Start a check with only the target and action. Supply the route, peer
    /// and session facts before enforcement. Missing facts can cause denial.
    pub fn new(subject: PlayerRef, check: Check) -> Self {
        Self {
            subject,
            addresses: BTreeSet::new(),
            group: None,
            server: None,
            epoch: None,
            locale: String::new(),
            check,
        }
    }
}

/// One applicable effect. Overlapping effects retain separate identities.
#[derive(Clone, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Effect {
    /// Decision that produced this effect.
    pub id: SanctionId,
    /// Action, including the permitted destination for confinement.
    pub kind: SanctionKind,
    /// Localized, rendered plain text safe to send as a literal component.
    pub message: String,
    /// Whether this effect independently denies the action being checked.
    pub blocks: bool,
}

impl std::fmt::Debug for Effect {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Effect")
            .field("id", &self.id)
            .field("blocks", &self.blocks)
            .finish_non_exhaustive()
    }
}

/// Combined result for one action. Always use `allowed` for the final gate.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PolicyDecision {
    /// Every applicable restriction and verification check permits the action.
    pub allowed: bool,
    /// A missing or invalid fact prevented a safe allow decision.
    pub incomplete: bool,
    /// All applicable effects in deterministic sanction ID order.
    pub effects: Vec<Effect>,
}
