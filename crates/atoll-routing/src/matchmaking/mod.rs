//! Deterministic roster selection. Only trusted, revision-checked parties enter
//! the search. A proposed roster still needs an atomic slot and seat allocation.

use std::collections::{BTreeMap, BTreeSet};

use atoll_types::GroupId;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::seats::ReservationId;

pub mod private;

#[cfg(test)]
mod tests;

/// Rating points permitted above or below the oldest candidate's rating.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RatingWindow {
    /// Initial margin.
    pub initial: u32,
    /// Margin added per complete interval.
    pub increment: u32,
    /// Interval on the authority clock.
    pub every_seconds: u32,
    /// Maximum margin.
    pub maximum: u32,
}

impl RatingWindow {
    /// Saturating margin after a particular waiting time.
    pub fn margin(&self, seconds: u64) -> u32 {
        let steps = seconds
            .checked_div(self.every_seconds.into())
            .unwrap_or_default();
        let delta = steps.saturating_mul(self.increment.into());
        delta
            .saturating_add(self.initial.into())
            .min(self.maximum.into()) as u32
    }
}

/// One published mode revision. Teams and players are bounded by the seat
/// authority's atomic roster limit. Team numbers start at one.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Rules {
    /// Monotonic host-selected revision of this mode.
    pub revision: u64,
    /// Number of teams.
    pub teams: u8,
    /// Seats on each team.
    pub team_size: u8,
    /// Tie breaker for equivalent team assignments.
    #[serde(default)]
    pub seed: u64,
    /// Gameplay policy pinned to the roster.
    #[serde(default)]
    pub friendly_fire: bool,
    /// Gameplay capabilities required on the serving runtime.
    #[serde(default)]
    pub capabilities: BTreeSet<String>,
    /// Optional widening rating filter.
    #[serde(default)]
    pub rating: Option<RatingWindow>,
    /// Optional upper bound for every member's measured latency.
    #[serde(default)]
    pub max_latency_ms: Option<u32>,
    /// Exclusive deadline offset for runtime preparation.
    pub prepare_seconds: u32,
    /// Maximum round duration after confirmed arrivals.
    pub round_seconds: u32,
}

impl Rules {
    /// Seats required for a complete match.
    pub fn seats(&self) -> u32 {
        u32::from(self.teams) * u32::from(self.team_size)
    }

    /// Check bounds before creating any search or allocation state.
    pub fn valid(&self) -> bool {
        self.revision != 0
            && (1..=16).contains(&self.seats())
            && (1..=300).contains(&self.prepare_seconds)
            && (1..=86400).contains(&self.round_seconds)
            && self.max_latency_ms != Some(0)
            && self
                .rating
                .is_none_or(|r| r.every_seconds > 0 && r.initial <= r.maximum)
            && self.capabilities.len() <= 32
            && self.capabilities.iter().all(|s| {
                !s.is_empty()
                    && s.len() <= 64
                    && s.bytes().all(|c| {
                        c.is_ascii_lowercase() || c.is_ascii_digit() || b"._-".contains(&c)
                    })
            })
    }
}

/// Optional facts from a trusted host snapshot. Missing required measurements
/// defer the player and cannot be supplied by a Java handshake.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Facts {
    /// Explicit one-based team choice, when requested.
    pub team: Option<u8>,
    /// Rating from the selected ladder.
    pub rating: Option<i32>,
    /// Host-measured round-trip latency.
    pub latency_ms: Option<u32>,
}

/// One verified waiting member, identified by opaque queue ticket.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Player {
    /// Queue ticket.
    pub id: ReservationId,
    /// Trusted selection inputs.
    pub facts: Facts,
}

/// An indivisible party or one solo entry.
pub struct Entry<'a> {
    /// Mode group.
    pub group: GroupId,
    /// Rules captured at enqueue.
    pub rules: &'a Rules,
    /// Unique earliest arrival sequence in the party.
    pub sequence: u64,
    /// Age of that arrival.
    pub age_seconds: u64,
    /// Full membership after checking revision, readiness and eligibility.
    pub players: Vec<Player>,
}

/// Coarse reasons safe to expose without a social graph or ratings.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Deferred {
    /// Invalid mode, shape, duplicate ticket or unbounded input.
    Invalid,
    /// No complete party at the requested revision.
    Party,
    /// Manual team or party size cannot fit.
    Team,
    /// Waiting for an appropriate rating window.
    Rating,
    /// Missing or excessive measured latency.
    Latency,
    /// Additional compatible players are needed.
    Population,
    /// Search budget exhausted without proving a fit.
    Budget,
    /// No eligible process or slot currently available.
    Capacity,
    /// Runtime rejected the allocation or missed its deadline.
    Preparation,
}

/// Result of a successful selection. No seat has been charged yet.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Roster {
    /// One-based team number by ticket.
    pub teams: BTreeMap<ReservationId, u8>,
    /// Tickets excluded by their own party or measurement constraints.
    pub deferred: BTreeMap<ReservationId, Deferred>,
    /// Friendly-fire setting at this revision.
    pub friendly_fire: bool,
}

impl Entry<'_> {
    fn team(&self, rules: &Rules) -> Result<Option<u8>, Deferred> {
        if self.players.is_empty() || self.players.len() > usize::from(rules.team_size) {
            return Err(Deferred::Team);
        }
        let mut selected = None;
        for player in &self.players {
            if let Some(team) = player.facts.team {
                if team == 0 || team > rules.teams || selected.is_some_and(|s| s != team) {
                    return Err(Deferred::Team);
                }
                selected = Some(team);
            }
            if rules
                .max_latency_ms
                .is_some_and(|max| player.facts.latency_ms.is_none_or(|n| n > max))
            {
                return Err(Deferred::Latency);
            }
            if rules.rating.is_some() && player.facts.rating.is_none() {
                return Err(Deferred::Rating);
            }
        }
        Ok(selected)
    }
}

struct Search<'a> {
    entries: Vec<(&'a Entry<'a>, Option<u8>)>,
    // Bit n means the remaining whole parties can supply n players.
    suffix: Vec<u32>,
    used: Vec<u8>,
    remaining: u32,
    budget: usize,
    chosen: BTreeMap<ReservationId, u8>,
    deferred: Deferred,
}

impl Search<'_> {
    // Enumerate candidate subsets in ticket order independently of team
    // permutations. A tie between teams must never displace an older party.
    fn fill(
        &mut self,
        from: usize,
        window: Option<(i32, u32)>,
        subset: &mut Vec<usize>,
    ) -> Result<bool, Deferred> {
        if self.remaining == 0 {
            let mut packing = subset.clone();
            packing.sort_by_key(|&index| {
                let (entry, requested) = self.entries[index];
                (requested.is_none(), std::cmp::Reverse(entry.players.len()))
            });
            if self.pack(&packing)? {
                return Ok(true);
            }
            self.deferred = Deferred::Team;
            return Ok(false);
        }
        for index in from..self.entries.len() {
            self.budget = self.budget.checked_sub(1).ok_or(Deferred::Budget)?;
            let (entry, _) = self.entries[index];
            let count = entry.players.len() as u32;
            if count > self.remaining
                || self.suffix[index + 1] & (1 << (self.remaining - count)) == 0
            {
                continue;
            }
            let window = window.or_else(|| {
                Some((
                    entry.players.first()?.facts.rating?,
                    entry.rules.rating?.margin(entry.age_seconds),
                ))
            });
            if let Some((rating, margin)) = window
                && entry
                    .players
                    .iter()
                    .any(|p| p.facts.rating.is_none_or(|r| r.abs_diff(rating) > margin))
            {
                self.deferred = Deferred::Rating;
                continue;
            }
            self.remaining -= count;
            subset.push(index);
            if self.fill(index + 1, window, subset)? {
                return Ok(true);
            }
            subset.pop();
            self.remaining += count;
        }
        Ok(false)
    }

    fn pack(&mut self, subset: &[usize]) -> Result<bool, Deferred> {
        let Some((&index, rest)) = subset.split_first() else {
            return Ok(true);
        };
        self.budget = self.budget.checked_sub(1).ok_or(Deferred::Budget)?;
        let (entry, requested) = self.entries[index];
        let count = entry.players.len() as u8;
        let mut teams: Vec<_> = (0..entry.rules.teams)
            .filter(|t| {
                requested.is_none_or(|choice| choice == t + 1)
                    && self.used[usize::from(*t)] + count <= entry.rules.team_size
            })
            .collect();
        let offset = ((entry.sequence ^ entry.rules.seed) % u64::from(entry.rules.teams)) as u8;
        teams.sort_by_key(|t| (self.used[usize::from(*t)], (t + offset) % entry.rules.teams));
        let mut last = None;
        for team in teams {
            let slot = usize::from(team);
            // After fixed choices are placed, equally occupied teams are
            // interchangeable for every remaining party.
            if last == Some(self.used[slot]) {
                continue;
            }
            last = Some(self.used[slot]);
            self.used[slot] += count;
            if self.pack(rest)? {
                for player in &entry.players {
                    self.chosen.insert(player.id, team + 1);
                }
                return Ok(true);
            }
            self.used[slot] -= count;
        }
        Ok(false)
    }
}

/// Select the oldest feasible roster for a single mode. Filter incompatible
/// rules and capabilities first. Search bounds cannot cause a partial roster.
pub fn select(group: GroupId, rules: &Rules, entries: &[Entry<'_>]) -> Result<Roster, Deferred> {
    select_ready(group, rules, entries, rules.seats())
}

/// Select the largest feasible ready group down to the room's minimum.
/// Only a single team can flex. Parties stay whole, and every attempted
/// size shares the same bounded search budget.
pub fn select_ready(
    group: GroupId,
    rules: &Rules,
    entries: &[Entry<'_>],
    minimum: u32,
) -> Result<Roster, Deferred> {
    if !rules.valid()
        || entries.len() > 4096
        || !(1..=rules.seats()).contains(&minimum)
        || (rules.teams != 1 && minimum != rules.seats())
    {
        return Err(Deferred::Invalid);
    }
    let mut tickets = BTreeSet::new();
    let mut deferred = BTreeMap::new();
    let mut search = Search {
        entries: Vec::new(),
        suffix: Vec::new(),
        used: vec![0; usize::from(rules.teams)],
        remaining: rules.seats(),
        budget: 65_536,
        chosen: BTreeMap::new(),
        deferred: Deferred::Population,
    };
    for entry in entries
        .iter()
        .filter(|e| e.group == group && e.rules == rules)
    {
        if entry.players.iter().any(|p| !tickets.insert(p.id)) {
            return Err(Deferred::Invalid);
        }
        let team = match entry.team(rules) {
            Ok(team) => team,
            Err(reason) => {
                search.deferred = reason;
                deferred.extend(entry.players.iter().map(|p| (p.id, reason)));
                continue;
            }
        };
        search.entries.push((entry, team));
    }
    let maximum = rules.seats().min((tickets.len() - deferred.len()) as u32);
    search.entries.sort_by_key(|(e, _)| e.sequence);
    // The roster has at most 16 seats. Prune impossible sizes without
    // changing ticket order, rating windows or the search budget.
    search.suffix.resize(search.entries.len() + 1, 1);
    for (index, (entry, _)) in search.entries.iter().enumerate().rev() {
        let next = search.suffix[index + 1];
        search.suffix[index] = next | (next << entry.players.len());
    }
    let mut subset = Vec::new();
    for size in (minimum..=maximum).rev() {
        search.remaining = size;
        if search.fill(0, None, &mut subset)? {
            return Ok(Roster {
                teams: search.chosen,
                deferred,
                friendly_fire: rules.friendly_fire,
            });
        }
    }
    Err(search.deferred)
}
