//! Loadouts, statistics and round results: what a match hands to durable storage.
//!
//! Guests never write progress themselves. The `kits`, `stats` and `results`
//! capabilities only record validated values in the match. When a round ends
//! the host seals one immutable [`RoundRecord`] (result and statistics
//! together) and hands it to the host's [`ProgressSink`]. A record the sink
//! refuses stays in the match's outbox, in order, until a later attempt
//! succeeds.

use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::{Arc, Mutex, PoisonError},
};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::RoundOutcome;

/// Most places in one round result.
pub const MAX_PLACEMENTS: usize = 256;
/// Most statistic changes in one round, counted by player and statistic. Together
/// with [`MAX_PLACEMENTS`] it keeps one record below the control plane's
/// request limit.
pub const MAX_ROUND_STATS: usize = 768;

// Keep only the presence of positive changes, never values, names of
// players or a copy of the result. Snapshots share immutable rows.
pub(crate) type Increases = Arc<BTreeSet<(Uuid, String)>>;

#[derive(Default)]
pub(crate) struct RecentStats(Mutex<VecDeque<(String, Increases)>>);

impl RecentStats {
    pub(crate) fn snapshot(&self, game: &str) -> Vec<Increases> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .filter(|(name, _)| name == game)
            .take(16)
            .map(|(_, row)| Arc::clone(row))
            .collect()
    }

    pub(crate) fn remember(&self, record: &RoundRecord) {
        if record.outcome != RoundOutcome::Finished || record.stats.is_empty() {
            return;
        }
        let mut increased = BTreeSet::new();
        for (&player, stats) in &record.stats {
            for (name, &delta) in stats {
                if delta > 0 {
                    increased.insert((player, name.clone()));
                }
            }
        }
        let mut recent = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        recent.push_front((record.game.clone(), Arc::new(increased)));
        recent.truncate(64);
    }
}

/// One filled inventory slot of an equipped kit.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct KitSlot {
    /// Inventory slot: 0 to 8 hotbar, 9 to 35 main, 36 to 39 armor, 40 offhand.
    pub slot: u8,
    /// Namespaced item ID.
    pub item: String,
    /// Stack size from 1 to 99.
    pub count: u8,
}

/// The kit a player of the match currently has equipped.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Loadout {
    /// Kit identifier from the game definition.
    pub kit: String,
    /// Filled slots in slot order.
    pub slots: Vec<KitSlot>,
}

/// A player's final place in a round.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Placement {
    /// Engine identity of the player.
    pub player: Uuid,
    /// 1 is first. Equal ranks are ties.
    pub rank: u32,
    /// Final score.
    pub score: i32,
}

/// The result a game committed for a round.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct RoundResult {
    /// Winning team or player label, none for a draw or no contest.
    pub winner: Option<String>,
    /// Host-verified identity for an individual winner. A team has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub winner_player: Option<Uuid>,
    /// Places by player.
    pub placements: Vec<Placement>,
    /// Short human-readable summary.
    pub summary: String,
}

/// Changes from one uninterrupted roster membership. A returning player
/// has another handle, even if they return during the same round.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StatSession {
    /// Engine identity.
    pub player: Uuid,
    /// Host clock when the membership began, independent of the guest clock.
    /// An erasure accepted since then covers these changes.
    pub since: std::time::SystemTime,
    /// Changes made with this handle.
    pub changes: BTreeMap<String, i64>,
}

/// One sealed round: written once, never changed.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RoundRecord {
    /// Host clock at round end, before any storage attempt. A full disk can
    /// keep this record in memory across a later erasure or retention cutoff.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sealed_at: Option<std::time::SystemTime>,
    /// Host clock when the game committed its result.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result_at: Option<std::time::SystemTime>,
    /// Session contributions underlying the round totals.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sessions: Vec<StatSession>,
    /// Host-local match number.
    pub match_id: u32,
    /// Game identifier.
    pub game: String,
    /// Build label.
    pub version: String,
    /// Component digest of the build that played the round.
    pub digest: String,
    /// Round number within the match.
    pub round: u32,
    /// How the round ended.
    pub outcome: RoundOutcome,
    /// The committed result of a finished round. Aborted rounds have none.
    pub result: Option<RoundResult>,
    /// Statistic changes during the round, by player and statistic.
    pub stats: BTreeMap<Uuid, BTreeMap<String, i64>>,
}

impl RoundRecord {
    /// The round's name within this process: retries of the same record use
    /// the same key. Match numbers start again in every process, so storage
    /// shared by several processes must add which one played the round.
    pub fn key(&self) -> String {
        format!(
            "{}/{}/{}/{}",
            self.game, self.digest, self.match_id, self.round
        )
    }
}

/// Accept sealed rounds for storage. A buffering sink owns accepted records
/// until their writes are durable, even after the match is gone.
///
/// `commit` must be idempotent per [`RoundRecord::key`]: after a crash or an
/// error the host offers the same record again.
pub trait ProgressSink: Send + Sync {
    /// Store a record. An error keeps the record in the match outbox.
    fn commit(&self, record: &RoundRecord) -> Result<(), String>;
}
