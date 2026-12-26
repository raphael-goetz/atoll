use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Java gameplay pin from docs/adr/0003-minecraft-versions.md.
pub const PROTOCOL_VERSION: i32 = 779;

/// Reason for consulting routing. All paths share the same eligibility checks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Purpose {
    /// Fresh login.
    #[default]
    Join,
    /// Returning session.
    Reconnect,
    /// Recovery or automatic placement from limbo, restricted to lobbies.
    Fallback,
    /// Directed transfer.
    StaffMove,
    /// Player requested a mode.
    QuickJoin,
    /// Transfer the whole party.
    PartyMove,
    /// Follow a visible player to an already resolved destination.
    Follow,
}

/// An identity-free capture of the inputs known to the edge. For live calls,
/// only the virtual host and protocol come from the handshake.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct RouteRequest {
    /// Virtual host, never a connection endpoint.
    pub host: String,
    /// Reason for this decision.
    pub purpose: Purpose,
    /// Advertised Java protocol.
    pub protocol: i32,
    /// Explicit group constraint.
    pub group: Option<String>,
    /// Explicit replica constraint, also used after a visible follow lookup.
    pub instance: Option<String>,
    /// Compatible content release required by the session.
    pub release: Option<String>,
    /// Effective grants from a trusted source.
    pub permissions: Vec<String>,
    /// Opaque state tag, such as returning or spectating.
    pub player_state: Option<String>,
    /// Opaque membership tag, such as leader or member.
    pub party_state: Option<String>,
    /// Required seats, including the requester.
    pub party_size: u32,
    /// Requested game phase.
    pub phase: Option<String>,
    /// Current source and failed destinations for this attempt.
    pub excluded: Vec<String>,
}

impl Default for RouteRequest {
    fn default() -> Self {
        Self {
            host: String::new(),
            purpose: Purpose::Join,
            protocol: PROTOCOL_VERSION,
            group: None,
            instance: None,
            release: None,
            permissions: Vec::new(),
            player_state: None,
            party_state: None,
            party_size: 1,
            phase: None,
            excluded: Vec::new(),
        }
    }
}

impl RouteRequest {
    /// Preserve access facts and compatibility pins when recovering to a lobby.
    pub fn fallback(&self) -> Self {
        Self {
            purpose: Purpose::Fallback,
            group: None,
            instance: None,
            phase: None,
            ..self.clone()
        }
    }
}

/// All supplied conditions must match. A missing request fact never matches a
/// condition that requires it.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Conditions {
    /// Exact host or a wildcard suffix such as `*.example.invalid`.
    pub host: Option<String>,
    /// Requested group.
    pub group: Option<String>,
    /// Requested replica.
    pub instance: Option<String>,
    /// Java protocol number.
    pub protocol: Option<i32>,
    /// Session release pin.
    pub release: Option<String>,
    /// All of these grants must be present.
    pub permissions: Vec<String>,
    /// Required player state tag.
    pub player_state: Option<String>,
    /// Required party state tag.
    pub party_state: Option<String>,
    /// Inclusive lower bound on seats.
    pub min_party_size: Option<u32>,
    /// Inclusive upper bound on seats.
    pub max_party_size: Option<u32>,
    /// Which routing path to match.
    pub purpose: Option<Purpose>,
    /// Requested game phase.
    pub phase: Option<String>,
}

/// Destination class for the first matching rule.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Selection {
    /// Prefer lobbies, then other eligible replicas.
    #[default]
    Auto,
    /// Spread over eligible lobbies by weighted utilization.
    Lobby,
    /// Fill compatible waiting games first.
    Game,
    /// Close this route, including direct requests.
    Deny,
}

/// An ordered policy clause. Target constraints intersect explicit requests.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Rule {
    /// Unique name shown to authorized operators in explanations.
    pub name: String,
    /// Request conditions. Omit for a catch-all.
    #[serde(default)]
    pub when: Conditions,
    /// Mode of selection for this clause.
    #[serde(default)]
    pub selection: Selection,
    /// Restrict eligible replicas to this group.
    pub group: Option<String>,
    /// Restrict eligible replicas to this exact instance.
    pub instance: Option<String>,
    /// Require this release on the destination, even for an unpinned request.
    pub release: Option<String>,
    /// Require this game phase on the destination.
    pub phase: Option<String>,
}

/// Ordered source for a publication. An unmatched request fails closed.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RuleSet {
    /// First match wins, including denial or exhaustion.
    pub rules: Vec<Rule>,
}

impl Default for RuleSet {
    fn default() -> Self {
        Self {
            rules: vec![Rule {
                name: "default".into(),
                ..Rule::default()
            }],
        }
    }
}

/// One directory lifetime. Endpoint details are deliberately absent.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Replica {
    /// Unique directory ID.
    pub replica: String,
    /// Fences replacements.
    pub generation: u64,
    /// Group ID.
    pub group: String,
    /// Eligible for lobby fallback.
    pub lobby: bool,
    /// Live node and process.
    pub online: bool,
    /// Runtime and forwarding readiness.
    pub ready: bool,
    /// Existing players may stay, new arrivals may not.
    pub draining: bool,
    /// Maintenance, access or operator block.
    pub blocked: bool,
    /// Failed generation.
    pub failed: bool,
    /// Unix seconds, exclusive. Static backends may have no expiry.
    pub lease_until: Option<u64>,
    /// Supported Java protocol.
    pub protocol: i32,
    /// Actual content release.
    pub release: Option<String>,
    /// Observed gameplay phase.
    pub phase: Option<String>,
    /// The whole process belongs to one round. Only a request that names the
    /// server or its group gets in.
    pub exclusive: bool,
    /// Connection limit.
    pub capacity: u32,
    /// Occupied connections. Unknown counts are ineligible.
    pub connections: Option<u32>,
    /// Optional second limit for active participants.
    pub participant_limit: Option<u32>,
    /// Occupied participant seats.
    pub participants: Option<u32>,
    /// Optional maximum number of spectators.
    pub spectator_limit: Option<u32>,
    /// Pending participants, charged against both participants and connections.
    pub pending: u32,
    /// Pending spectators, charged against both spectators and connections.
    pub spectator_pending: u32,
    /// Positive relative lobby weight. Zero disables admission.
    pub weight: u32,
}

impl Default for Replica {
    fn default() -> Self {
        Self {
            replica: String::new(),
            generation: 1,
            group: String::new(),
            lobby: true,
            online: true,
            ready: false,
            draining: false,
            blocked: false,
            failed: false,
            lease_until: None,
            protocol: PROTOCOL_VERSION,
            release: None,
            phase: None,
            exclusive: false,
            capacity: 0,
            connections: None,
            participant_limit: None,
            participants: None,
            spectator_limit: None,
            pending: 0,
            spectator_pending: 0,
            weight: 1,
        }
    }
}
