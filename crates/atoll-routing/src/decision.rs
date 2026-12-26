use std::{cmp::Ordering, collections::BTreeSet};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{CompiledPolicy, Purpose, Replica, RouteRequest, Rule, Selection, seats::Role};

/// Stable identity, independent of directory iteration order or endpoint.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize, JsonSchema)]
pub struct Target {
    /// Replica ID.
    pub replica: String,
    /// Exact replica lifetime.
    pub generation: u64,
}

/// Inputs and result of the two-limit seat calculation.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Capacity {
    /// Total connection cap.
    pub limit: u32,
    /// Occupied connections.
    pub connections: Option<u32>,
    /// Optional participant cap.
    pub participant_limit: Option<u32>,
    /// Occupied participants.
    pub participants: Option<u32>,
    /// Spectator cap, independent of the participant cap.
    pub spectator_limit: Option<u32>,
    /// Pending participant seats.
    pub pending: u32,
    /// Pending spectator seats.
    pub spectator_pending: u32,
    /// Role checked against the connection limit and its own limit.
    pub role: Role,
    /// Seats requested together.
    pub requested: u32,
    /// Minimum remaining seats after pending, before this request.
    pub available: Option<u32>,
    /// Lobby weight, with zero meaning blocked.
    pub weight: u32,
}

impl Replica {
    /// Identity of this replica lifetime, independent of occupancy.
    pub fn target(&self) -> Target {
        Target {
            replica: self.replica.clone(),
            generation: self.generation,
        }
    }

    fn seats(&self, request: &RouteRequest) -> Capacity {
        let role = request.role();
        let available = self.connections.and_then(|occupied| {
            let free = self
                .capacity
                .saturating_sub(occupied)
                .saturating_sub(self.pending)
                .saturating_sub(self.spectator_pending);
            Some(match (role, self.participant_limit, self.spectator_limit) {
                (Role::Participant, Some(limit), _) => free.min(
                    limit
                        .saturating_sub(self.participants?)
                        .saturating_sub(self.pending),
                ),
                (Role::Spectator, _, Some(limit)) => free.min(
                    limit
                        .saturating_sub(occupied.checked_sub(self.participants?)?)
                        .saturating_sub(self.spectator_pending),
                ),
                _ => free,
            })
        });
        Capacity {
            limit: self.capacity,
            connections: self.connections,
            participant_limit: self.participant_limit,
            participants: self.participants,
            spectator_limit: self.spectator_limit,
            pending: self.pending,
            spectator_pending: self.spectator_pending,
            role,
            requested: request.party_size,
            available,
            weight: self.weight,
        }
    }
}

/// First failing eligibility check, in a fixed order.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Rejection {
    /// No policy clause matched.
    NoRule,
    /// Policy explicitly denies this request.
    Denied,
    /// Not the requested or permitted group.
    Group,
    /// Not the requested or permitted replica.
    Instance,
    /// Already attempted, or the current source.
    Excluded,
    /// Wrong destination class.
    Kind,
    /// Lease is no longer live.
    Expired,
    /// Admissions closed.
    Draining,
    /// Failed runtime or process.
    Failed,
    /// Operator, maintenance or access block.
    Blocked,
    /// Offline node or generation.
    Offline,
    /// Not ready for play.
    Unready,
    /// Incompatible Java protocol.
    Protocol,
    /// Incompatible content release.
    Release,
    /// Incompatible game phase.
    Phase,
    /// Missing a required count.
    UnknownOccupancy,
    /// Insufficient capacity for this whole request.
    Full,
}

/// One excluded candidate and its seat calculation.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Rejected {
    /// Candidate lifetime.
    pub target: Target,
    /// First reason it could not be used.
    pub reason: Rejection,
    /// Capacity at evaluation time.
    pub capacity: Capacity,
}

/// Exact utilization fraction used to compare eligible replicas.
/// Lobby ratios sort ascending, game ratios descending, then by stable ID.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Rank {
    /// Lobbies sort before games when both classes are allowed.
    pub lobby: bool,
    /// Occupied plus pending seats for the relevant limit.
    pub used: u64,
    /// Relevant limit multiplied by the lobby weight, or the game limit.
    pub denominator: u64,
}

/// An eligible candidate outranked by the selected target.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Alternative {
    /// Exact replica lifetime.
    pub target: Target,
    /// Seat calculation for this alternative.
    pub capacity: Capacity,
    /// Comparison against the selected target.
    pub rank: Rank,
}

/// A local selection is advisory until admission succeeds.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    /// Eligible destination found.
    Selected,
    /// No admission. An authorized client may wait in limbo.
    NoDestination,
}

/// Explanation returned by both the live evaluator and the simulator.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Decision {
    /// Active publication.
    pub revision: u64,
    /// First matching clause, if any.
    pub matched_rule: Option<String>,
    /// Selection or explicit failure.
    pub outcome: Outcome,
    /// Destination to prepare.
    pub selected: Option<Target>,
    /// Seat calculation for the selected destination.
    pub capacity: Option<Capacity>,
    /// Selected utilization fraction, before admitting this request.
    pub rank: Option<Rank>,
    /// Other eligible targets in selection order, distinct from lobby recovery.
    pub alternatives: Vec<Alternative>,
    /// Every ineligible candidate, in stable ID order.
    pub rejected: Vec<Rejected>,
    /// Rule used for recovery if the selected destination fails.
    pub fallback_rule: Option<String>,
    /// Eligible lobbies in retry order, excluding the selected replica.
    pub fallback_order: Vec<Target>,
}

fn mismatch(request: &Option<String>, rule: &Option<String>, actual: Option<&str>) -> bool {
    [request, rule]
        .into_iter()
        .any(|constraint| constraint.is_some() && constraint.as_deref() != actual)
}

fn reject(
    r: &RouteRequest,
    rule: Option<&Rule>,
    b: &Replica,
    seats: Capacity,
    now: u64,
    excluded: &BTreeSet<&str>,
) -> Option<Rejection> {
    use Rejection::*;
    let Some(rule) = rule else {
        return Some(NoRule);
    };
    let phase = |value: &str| {
        b.phase
            .as_deref()
            .is_some_and(|p| p.eq_ignore_ascii_case(value))
    };
    Some(if rule.selection == Selection::Deny || !r.role_allowed() {
        Denied
    } else if mismatch(&r.group, &rule.group, Some(&b.group)) {
        Group
    } else if mismatch(&r.instance, &rule.instance, Some(&b.replica)) {
        Instance
    } else if excluded.contains(b.replica.as_str()) {
        Excluded
    } else if ((r.purpose == Purpose::Fallback || rule.selection == Selection::Lobby) && !b.lobby)
        || (rule.selection == Selection::Game && b.lobby)
    {
        Kind
    } else if !b.lobby
        && (b.phase.is_none() || b.exclusive)
        && rule.selection == Selection::Auto
        && r.group.is_none()
        && r.instance.is_none()
        && rule.group.is_none()
        && rule.instance.is_none()
    {
        // Unclassified destinations (for example build servers) and servers
        // that belong to one round require an explicit target. Never spill ordinary lobby traffic into them.
        Phase
    } else if b.lease_until.is_some_and(|expiry| now >= expiry) {
        Expired
    } else if b.draining || phase("draining") {
        Draining
    } else if b.failed || phase("failed") {
        Failed
    } else if b.blocked || b.weight == 0 || phase("blocked") || phase("maintenance") {
        Blocked
    } else if !b.online || phase("offline") || phase("stopped") {
        Offline
    } else if !b.ready || phase("unready") || phase("preparing") || phase("saving") {
        Unready
    } else if r.protocol != b.protocol {
        Protocol
    } else if mismatch(&r.release, &rule.release, b.release.as_deref()) {
        Release
    } else if mismatch(&r.phase, &rule.phase, b.phase.as_deref())
        || (!b.lobby
            && (rule.selection == Selection::Game || b.phase.is_some())
            && rule.phase.is_none()
            && !phase("waiting"))
    {
        Phase
    } else if seats.available.is_none() {
        UnknownOccupancy
    } else if seats.requested == 0 || seats.available.is_some_and(|n| n < seats.requested) {
        Full
    } else {
        return None;
    })
}

struct Candidate<'a> {
    backend: &'a Replica,
    seats: Capacity,
    rank: Rank,
}

impl<'a> Candidate<'a> {
    fn new(backend: &'a Replica, seats: Capacity) -> Self {
        // Eligibility guarantees both denominators are positive and that
        // occupied + pending fits in u32. Compare exact ratios, even for
        // full-width capacities and weights.
        let connections = seats.connections.unwrap_or_default();
        let mut used =
            u64::from(connections) + u64::from(seats.pending) + u64::from(seats.spectator_pending);
        let mut limit = u64::from(seats.limit);
        let (cap, count, pending) = match seats.role {
            Role::Participant => (seats.participant_limit, seats.participants, seats.pending),
            Role::Spectator => (
                seats.spectator_limit,
                seats.participants.and_then(|n| connections.checked_sub(n)),
                seats.spectator_pending,
            ),
        };
        if let (Some(cap), Some(count)) = (cap, count) {
            let taken = u64::from(count) + u64::from(pending);
            if !backend.lobby || taken * limit > used * u64::from(cap) {
                used = taken;
                limit = u64::from(cap);
            }
        }
        let denominator = if backend.lobby {
            limit * u64::from(seats.weight)
        } else {
            limit
        };
        Self {
            backend,
            seats,
            rank: Rank {
                lobby: backend.lobby,
                used,
                denominator,
            },
        }
    }

    fn compare(&self, other: &Self) -> Ordering {
        let a = self.backend;
        let b = other.backend;
        b.lobby
            .cmp(&a.lobby)
            .then_with(|| {
                let left = u128::from(self.rank.used) * u128::from(other.rank.denominator);
                let right = u128::from(other.rank.used) * u128::from(self.rank.denominator);
                if a.lobby {
                    left.cmp(&right)
                } else {
                    right.cmp(&left)
                }
            })
            .then_with(|| a.replica.cmp(&b.replica))
            .then_with(|| a.generation.cmp(&b.generation))
    }
}

impl CompiledPolicy {
    /// Recheck a hold against the latest eligibility facts. A heartbeat can
    /// already include this arrival, so a full count is expected. Unknown
    /// occupancy, policy changes and every other refusal still close the gate.
    pub fn allows_held(&self, request: &RouteRequest, replica: &Replica, now: u64) -> bool {
        let excluded = request.excluded.iter().map(String::as_str).collect();
        let seats = replica.seats(request);
        request.party_size > 0
            && matches!(
                reject(
                    request,
                    self.matched(request),
                    replica,
                    seats,
                    now,
                    &excluded
                ),
                None | Some(Rejection::Full)
            )
    }

    /// Evaluate a complete captured directory at a fixed Unix second.
    /// No clock reads, I/O, metrics, mutations, tickets or reservations.
    pub fn evaluate(&self, request: &RouteRequest, replicas: &[Replica], now: u64) -> Decision {
        let rule = self.matched(request);
        let excluded = request.excluded.iter().map(String::as_str).collect();
        let mut rejected = Vec::new();
        let mut eligible: Vec<_> = replicas
            .iter()
            .filter_map(|b| {
                let capacity = b.seats(request);
                if let Some(reason) = reject(request, rule, b, capacity, now, &excluded) {
                    rejected.push(Rejected {
                        target: b.target(),
                        reason,
                        capacity,
                    });
                    None
                } else {
                    Some(Candidate::new(b, capacity))
                }
            })
            .collect();
        eligible.sort_unstable_by(Candidate::compare);
        rejected.sort_unstable_by(|a, b| a.target.cmp(&b.target));
        let mut decision = Decision {
            revision: self.revision(),
            matched_rule: rule.map(|rule| rule.name.clone()),
            outcome: Outcome::NoDestination,
            selected: None,
            capacity: None,
            rank: None,
            alternatives: Vec::new(),
            rejected,
            fallback_rule: None,
            fallback_order: Vec::new(),
        };
        if let Some((best, rest)) = eligible.split_first() {
            decision.outcome = Outcome::Selected;
            decision.selected = Some(best.backend.target());
            decision.capacity = Some(best.seats);
            decision.rank = Some(best.rank);
            decision.alternatives = rest
                .iter()
                .map(|other| Alternative {
                    target: other.backend.target(),
                    capacity: other.seats,
                    rank: other.rank,
                })
                .collect();
            let recovery = request.fallback();
            if let Some(fallback) = self.matched(&recovery) {
                decision.fallback_rule = Some(fallback.name.clone());
                let mut candidates: Vec<_> = replicas
                    .iter()
                    .filter(|b| b.lobby && b.replica != best.backend.replica)
                    .filter_map(|b| {
                        let seats = b.seats(&recovery);
                        reject(&recovery, Some(fallback), b, seats, now, &excluded)
                            .is_none()
                            .then(|| Candidate::new(b, seats))
                    })
                    .collect();
                candidates.sort_unstable_by(Candidate::compare);
                decision.fallback_order =
                    candidates.into_iter().map(|c| c.backend.target()).collect();
            }
        }
        decision
    }
}
