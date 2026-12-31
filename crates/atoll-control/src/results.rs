//! Durable round results of arena games.
//!
//! The game host seals one immutable record per round. The arena server writes
//! it to its instance's `results` outbox, the owning node submits it with
//! `node.results`, and control stores it once per key: a retry after a lost
//! response or a crash never creates a second result. `game.results.list`
//! reads them back.

mod delivery;
pub(crate) mod starts;

pub use delivery::{ConfirmedRound, ROUND_CONFIRMED, RoundNotice, round_deliveries, verify_round};

use std::collections::{BTreeMap, BTreeSet};

use atoll_store::{BlobId, ReadTransaction, Storage, Store, Table, WriteTransaction, WriteTx};
use atoll_types::{ApiError, ErrorCode, GroupId, Impact, InstanceId, NetworkId, NodeId, Timestamp};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::{Boundary, Change, Prepared, Query, invalid, repository::Snapshot};

const RESULTS: Table<(NetworkId, String), StoredResult> = Table::new("control.game_results", 1);
// A lost acknowledgement must not resurrect expired statistics. Keep a
// digest of the host's idempotency key only, with no roster or game text.
const RETIRED: Table<(NetworkId, BlobId), ()> = Table::new("control.retired_rounds", 1);

fn retired(tx: &impl ReadTransaction, network: NetworkId, key: &str) -> atoll_store::Result<bool> {
    Ok(tx
        .get(RETIRED, &(network, BlobId::digest(key.as_bytes())))?
        .is_some())
}
/// Records accepted in one submission.
pub const RESULTS_PER_REPORT: usize = 32;
/// Bytes of records in one submission. The API refuses request bodies above
/// 256 KiB; the rest is room for the request around the records.
pub const RESULTS_REPORT_BYTES: usize = 176 * 1024;
/// Most places in one record, as in the game host.
pub const RESULT_PLACEMENTS: usize = 256;
/// Most statistic changes in one record, as in the game host. A record with
/// this many and [`RESULT_PLACEMENTS`] places stays below
/// [`RESULTS_REPORT_BYTES`].
pub const RESULT_STATS: usize = 768;
/// Records returned by one listing, newest first.
const LISTED: usize = 256;

/// How a round ended.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RoundEnd {
    /// The game decided the round.
    Finished,
    /// The host or an operator stopped the round.
    Aborted,
}

/// A player's final place.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GamePlacement {
    /// Player UUID, hyphenated.
    pub player: String,
    /// 1 is first. Equal ranks are ties.
    pub rank: u32,
    /// Final score.
    pub score: i32,
}

/// A statistic change during the round.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GameStat {
    /// Start of this roster session. Absent on legacy reports.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<Timestamp>,
    /// Player UUID, hyphenated.
    pub player: String,
    /// Statistic name.
    pub stat: String,
    /// Change during the round.
    pub delta: i64,
}

/// One sealed round as the game host wrote it.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GameRecord {
    /// Idempotency key: arena instance, generation, game, build digest,
    /// match and round, joined by `/`.
    pub key: String,
    /// Arena match number on the generation that played it.
    pub match_id: u32,
    /// Game identifier.
    pub game: String,
    /// Build label.
    pub version: String,
    /// Component digest of the build.
    pub digest: String,
    /// Round number within the match.
    pub round: u32,
    /// How the round ended.
    pub outcome: RoundEnd,
    /// Winning team or player label; none for a draw, no contest or abort.
    pub winner: Option<String>,
    /// Host-verified roster identity for an individual winner, if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub winner_player: Option<atoll_types::PlayerId>,
    /// Time the roster committed its places and winner, before sealing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result_at: Option<Timestamp>,
    /// Time of sealing on the source server. Absent on legacy reports.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sealed_at: Option<Timestamp>,
    /// Short summary from the game.
    pub summary: String,
    /// Places by player.
    pub placements: Vec<GamePlacement>,
    /// Statistic changes by player.
    pub stats: Vec<GameStat>,
}

impl GameRecord {
    // Both preview and commit apply privacy fences. Decide whether this
    // start was empty before either can discard evidence of play.
    fn for_storage(&self, network: NetworkId, fences: &privacy::Fences) -> (Self, bool) {
        // The SDK reserves this exact committed draw for Outcome::failed_start.
        // Legacy guests legitimately finish without committing a result.
        let empty_start = self.outcome == RoundEnd::Finished
            && self.result_at.is_some()
            && self.winner.is_none()
            && self.summary == "Could not start. Return players to the queue."
            && self.placements.is_empty()
            && self.stats.is_empty();
        let mut record = self.clone();
        fences.scrub(network, &mut record);
        (record, empty_start)
    }

    /// The key of a round. Match numbers start again in every server process,
    /// so the instance and its generation are part of it; without them a
    /// second replica or a restarted arena would repeat earlier keys. The
    /// arena seals the key: a file left over from an earlier generation keeps
    /// it across submissions. No result was stored under another form of key,
    /// so nothing needs a migration.
    pub fn key_of(
        instance: InstanceId,
        generation: u64,
        game: &str,
        digest: &str,
        match_id: u32,
        round: u32,
    ) -> String {
        format!("{instance}/{generation}/{game}/{digest}/{match_id}/{round}")
    }

    /// Everybody whom the record names: identities, and the label of a winner
    /// without one, which can be a player's name or a team.
    pub fn people(&self) -> impl Iterator<Item = String> + '_ {
        let ids = self.placements.iter().map(|p| p.player.clone());
        let ids = ids.chain(self.stats.iter().map(|s| s.player.clone()));
        let winner = match self.winner_player {
            Some(id) => Some(id.to_string()),
            None => self.winner.clone(),
        };
        ids.chain(winner)
    }

    /// Leave hidden people out of a copy for a reader. `hidden` has an entry
    /// for each of [Self::people] who is hidden. Returns how many left.
    pub fn conceal(&mut self, hidden: &BTreeMap<String, ConcealedPlayer>) -> u32 {
        let found: BTreeMap<_, _> = self
            .people()
            .filter_map(|label| hidden.get(&label))
            .map(|person| (person.player, person))
            .collect();
        let won = match self.winner_player {
            Some(id) => found.contains_key(&id),
            None => self
                .winner
                .as_ref()
                .is_some_and(|label| hidden.contains_key(label)),
        };
        let summary = self.summary.to_ascii_lowercase();
        let mentioned = |person: &&ConcealedPlayer| {
            summary.contains(&person.player.to_string())
                || person
                    .names
                    .iter()
                    .any(|name| !name.is_empty() && summary.contains(&name.to_ascii_lowercase()))
        };
        if found.values().any(mentioned) {
            self.summary.clear();
        }
        if won {
            // Not a draw, so say that somebody won.
            self.winner = Some("Hidden player".into());
            self.winner_player = None;
        }
        self.placements.retain(|p| !hidden.contains_key(&p.player));
        self.stats.retain(|s| !hidden.contains_key(&s.player));
        u32::try_from(found.len()).unwrap_or(u32::MAX)
    }

    /// Instance and generation that sealed the record, if the key names them
    /// and agrees with the record's other fields.
    pub fn origin(&self) -> Option<(InstanceId, u64)> {
        let mut parts = self.key.split('/');
        let instance = parts.next()?.parse().ok()?;
        let generation = parts.next()?.parse().ok()?;
        let expected = Self::key_of(
            instance,
            generation,
            &self.game,
            &self.digest,
            self.match_id,
            self.round,
        );
        (expected == self.key).then_some((instance, generation))
    }

    /// Classify a future seal as a problem with this record. The node splits
    /// invalid batches, whereas an unavailable service delays the whole batch.
    pub fn check_seal(&self, now: Timestamp) -> Result<(), ApiError> {
        if self.sealed_at.is_some_and(|at| at > now) {
            return Err(invalid(
                "records.sealed_at",
                "The round is newer than the control clock. Check the server clock",
            ));
        }
        Ok(())
    }

    fn check(&self) -> Result<(), &'static str> {
        let text = |value: &str, max: usize| {
            !value.is_empty() && value.len() <= max && !value.chars().any(char::is_control)
        };
        let player = |value: &str| value.len() == 36 && value.parse::<uuid::Uuid>().is_ok();
        if self.round == 0
            || self.match_id == 0
            || !text(&self.key, 256)
            || !text(&self.game, 64)
            || !text(&self.version, 64)
            || self.digest.len() != 64
            || !self.digest.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err("Report the key, game, version and digest the host sealed");
        }
        if self.result_at > self.sealed_at
            || self.stats.iter().any(|stat| stat.since > self.sealed_at)
        {
            return Err("Report only contributions made before the round was sealed");
        }
        if self.summary.len() > 256
            || self.winner_player.is_some() && self.winner.is_none()
            || self.winner.as_deref().is_some_and(|w| !text(w, 32))
            || self.placements.len() > RESULT_PLACEMENTS
            || self.stats.len() > RESULT_STATS
            || !self
                .placements
                .iter()
                .all(|p| player(&p.player) && p.rank > 0)
            || !self
                .stats
                .iter()
                .all(|s| player(&s.player) && text(&s.stat, 32))
        {
            return Err("Report bounded placements and statistics of known players");
        }
        Ok(())
    }
}

/// A stored round result.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct StoredResult {
    /// Played on a development server and excluded from released game bests.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub development: bool,
    /// Group of the arena that played the round.
    pub group_id: GroupId,
    /// Arena replica.
    pub instance_id: InstanceId,
    /// Process generation that played the round.
    pub generation: u64,
    /// When control accepted the record.
    pub recorded_at: Timestamp,
    /// The sealed record.
    pub record: GameRecord,
    /// People of this round whom the reader may not see. Only in an answer,
    /// never in the store.
    #[serde(default, skip_serializing_if = "no_one")]
    pub concealed: u32,
}

#[allow(clippy::trivially_copy_pass_by_ref)] // The signature serde calls.
fn no_one(count: &u32) -> bool {
    *count == 0
}

/// Somebody whom staff have hidden from ordinary lists.
#[derive(Clone, Debug)]
pub struct ConcealedPlayer {
    /// Game identity in places and statistics.
    pub player: atoll_types::PlayerId,
    /// Known names, because a game may name a player as the winner.
    pub names: Vec<String>,
}

/// Submit sealed round records from an assignment of this node.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReportResults {
    /// Owning network.
    pub network_id: NetworkId,
    /// Must match the caller's registered identity.
    pub node_id: NodeId,
    /// Arena replica assigned to this node.
    pub instance_id: InstanceId,
    /// The node's current generation of the instance. Each record's key names
    /// the generation that played it, which may be an earlier one.
    pub generation: u64,
    /// Up to 32 records.
    pub records: Vec<GameRecord>,
}

/// Receipt of a submission.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ResultsReceipt {
    /// Records stored by this submission.
    pub stored: u32,
    /// Records whose key was stored before and were left unchanged.
    pub duplicates: u32,
}

pub(crate) struct PendingResults {
    network: NetworkId,
    // The reported row, whether its start was empty and the arena it proves.
    rows: Vec<(StoredResult, bool, Option<starts::ArenaPin>)>,
}

impl PendingResults {
    pub(crate) fn commit(&self, tx: &mut WriteTx) -> Result<(), ApiError> {
        let erasures = privacy::Fences::load(tx, self.network)?;
        let original = crate::queues::load(tx, self.network)?;
        let mut book = original.clone();
        let mut changed = false;
        for (reported, empty_start, arena) in &self.rows {
            if retired(tx, self.network, &reported.record.key)?
                || erasures.expired(&reported.record)
            {
                continue;
            }
            changed |= book.finish_game(tx, self.network, reported, *empty_start)?;
            let mut row = reported.clone();
            erasures.scrub(self.network, &mut row.record);
            // Some(0) requires absence: a concurrent duplicate cannot overwrite.
            tx.put(
                RESULTS,
                &(self.network, row.record.key.clone()),
                &row,
                Some(0),
            )?;
            if let Some(arena) = arena
                && reported.record.winner == row.record.winner
            {
                delivery::capture(tx, self.network, &row, *arena)?;
            }
            starts::retire_queue(
                tx,
                (
                    self.network,
                    row.instance_id,
                    row.generation,
                    row.record.match_id,
                ),
            )?;
        }
        if changed {
            // An early result can close the original wait before the first
            // running heartbeat. Count it just as a successful start would.
            let lobby = crate::queues::settings(tx, self.network)?.policy.lobby;
            book.commit(tx, self.network, &original, lobby, Timestamp::now(), None)?;
        }
        Ok(())
    }
}

fn pinned(store: &Store, manifest: BlobId, record: &GameRecord) -> Result<bool, ApiError> {
    #[derive(Deserialize)]
    struct Named {
        game: String,
        version: String,
    }
    let bytes = store.blobs().get(manifest).map_err(|_| {
        ApiError::new(
            ErrorCode::Unavailable,
            "The pinned game manifest is unavailable",
        )
    })?;
    Ok(serde_json::from_slice::<Named>(&bytes)
        .is_ok_and(|named| named.game == record.game && named.version == record.version))
}

impl Change for ReportResults {
    type Output = ResultsReceipt;

    fn preview(
        &self,
        tx: &impl ReadTransaction,
        store: &Store,
        scope: Boundary,
        now: Timestamp,
    ) -> Result<Prepared<ResultsReceipt>, ApiError> {
        let state = Snapshot::for_node(tx, scope, self.network_id, self.node_id)?;
        // A restored outbox can postdate the assignment snapshot. The node
        // is authenticated, but this report can never belong to it. Do not
        // distinguish a missing instance from another node's assignment.
        let assignment = state
            .desired
            .assignments
            .get(&self.instance_id)
            .filter(|a| a.node_id == self.node_id)
            .ok_or_else(|| invalid("instance_id", "No matching assignment on this node"))?;
        if self.generation == 0 || self.generation > assignment.generation {
            return Err(invalid(
                "generation",
                "Report results of a known generation",
            ));
        }
        if self.records.is_empty() || self.records.len() > RESULTS_PER_REPORT {
            return Err(invalid("records", "Report 1 to 32 records"));
        }
        let mut keys = BTreeSet::new();
        let mut rows = Vec::new();
        let mut duplicates = 0;
        let erasures = privacy::Fences::load(tx, self.network_id)?;
        for record in &self.records {
            record
                .check()
                .map_err(|message| invalid("records", message))?;
            let Some((instance, generation)) = record.origin() else {
                return Err(invalid(
                    "records",
                    "Report the key the arena sealed: instance, generation, game, digest, match and round",
                ));
            };
            if instance != self.instance_id {
                return Err(invalid(
                    "records",
                    "Report only results of the reporting instance",
                ));
            }
            if generation == 0 || generation > assignment.generation {
                return Err(invalid(
                    "records",
                    "Report results of a known generation of the instance",
                ));
            }
            if !keys.insert(record.key.as_str()) {
                return Err(invalid("records", "Report each key once"));
            }
            record.check_seal(now)?;
            if erasures.requires_seal() && record.sealed_at.is_none() {
                return Err(invalid(
                    "records",
                    "This network requires the time each game round was sealed",
                ));
            }
            if retired(tx, self.network_id, &record.key)? || erasures.expired(record) {
                duplicates += 1;
                continue;
            }
            let contributions = record.placements.len() + record.stats.len();
            let had_winner = record.winner.is_some();
            let (mut record, empty_start) = record.for_storage(self.network_id, &erasures);
            if let Some(stored) = tx.get(RESULTS, &(self.network_id, record.key.clone()))? {
                // Compare under today's privacy fences. Explicit erasure of
                // any contributor also removed the stored winner text.
                let mut previous = stored.value.record;
                erasures.scrub(self.network_id, &mut previous);
                if previous.winner.is_none()
                    && record.placements.len() + record.stats.len() < contributions
                {
                    record.winner = None;
                    record.winner_player = None;
                }
                if previous != record {
                    return Err(invalid(
                        "records",
                        "This round already has a different result",
                    ));
                }
                duplicates += 1;
                continue;
            }
            let (pin, arena) = starts::check(
                tx,
                (self.network_id, instance, generation, record.match_id),
                self.node_id,
                &record,
                now,
            )?;
            if !pinned(store, pin, &record)? {
                return Err(invalid(
                    "records",
                    "Report the name and version of the assigned game",
                ));
            }
            // Erasure of a winning player must not become evidence of a draw.
            let arena = arena.filter(|_| record.winner.is_some() == had_winner);
            rows.push((
                StoredResult {
                    development: state.desired.group(assignment.group_id)?.kind
                        == crate::GroupKind::Dev,
                    group_id: assignment.group_id,
                    instance_id: self.instance_id,
                    generation,
                    recorded_at: now,
                    record,
                    concealed: 0,
                },
                empty_start,
                arena,
            ));
        }
        let receipt = ResultsReceipt {
            stored: u32::try_from(rows.len()).unwrap_or(u32::MAX),
            duplicates,
        };
        let impact = Impact {
            resources: vec![self.instance_id.to_string()],
            changes: json!({"stored": receipt.stored, "duplicates": receipt.duplicates}),
            ..Impact::default()
        };
        let mut prepared = state.prepare(receipt, impact);
        prepared.observed = json!({"keys": keys});
        prepared.results = Some(Box::new(PendingResults {
            network: self.network_id,
            rows,
        }));
        Ok(prepared)
    }
}

/// List stored round results of a network, newest first (at most 256).
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ListGameResults {
    /// Owning network.
    pub network_id: NetworkId,
    /// Only results of this group.
    #[serde(default)]
    pub group_id: Option<GroupId>,
    /// Only results of this game identifier.
    #[serde(default)]
    pub game: Option<String>,
}

impl Query for ListGameResults {
    type Output = Vec<StoredResult>;

    fn query(&self, tx: &impl ReadTransaction, scope: Boundary) -> Result<Self::Output, ApiError> {
        scope.network(self.network_id)?;
        let mut rows = BTreeMap::new();
        tx.visit_group(RESULTS, &self.network_id, |key, row| {
            let row = row.value;
            if self.group_id.is_none_or(|group| group == row.group_id)
                && self
                    .game
                    .as_ref()
                    .is_none_or(|game| *game == row.record.game)
            {
                rows.insert((std::cmp::Reverse(row.recorded_at), key), row);
                if rows.len() > LISTED {
                    rows.pop_last();
                }
            }
            Ok(())
        })?;
        Ok(rows.into_values().collect())
    }
}

/// Which end of a statistic is best.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum BestOrder {
    /// The lowest round total is best, for example a run time.
    #[default]
    Lowest,
    /// The highest round total is best, for example a score.
    Highest,
}

/// Each player's best round total of one statistic of a game, over all stored
/// rounds that finished, ordered best first (at most 256 players).
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ListGameBests {
    /// Owning network.
    pub network_id: NetworkId,
    /// Game identifier.
    pub game: String,
    /// Statistic name.
    pub stat: String,
    /// Lowest (default) or highest total is best.
    #[serde(default)]
    pub order: BestOrder,
}

/// A player's best round total of a statistic.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct GameBest {
    /// Player UUID, hyphenated.
    pub player: String,
    /// The player's total of the statistic in that round.
    pub value: i64,
    /// Key of the round record that holds it; the earliest on a tie.
    pub key: String,
    /// When control accepted that record.
    pub recorded_at: Timestamp,
}

impl Query for ListGameBests {
    type Output = Vec<GameBest>;

    fn query(&self, tx: &impl ReadTransaction, scope: Boundary) -> Result<Self::Output, ApiError> {
        let mut rows = self.ranking(tx, scope)?;
        rows.truncate(Self::LIMIT);
        Ok(rows)
    }
}

impl ListGameBests {
    /// Most players in one answer.
    pub const LIMIT: usize = LISTED;

    /// Every player with a total, best first.
    pub fn ranking(
        &self,
        tx: &impl ReadTransaction,
        scope: Boundary,
    ) -> Result<Vec<GameBest>, ApiError> {
        scope.network(self.network_id)?;
        let better = |value: i64, than: i64| match self.order {
            BestOrder::Lowest => value < than,
            BestOrder::Highest => value > than,
        };
        let mut best = std::collections::BTreeMap::<String, GameBest>::new();
        tx.visit(RESULTS, |(network, _), row| {
            let row = row.value;
            // An aborted round holds partial totals, which would win `lowest`.
            if network != self.network_id
                || row.development
                || row.record.game != self.game
                || row.record.outcome != RoundEnd::Finished
            {
                return Ok(());
            }
            let mut totals = std::collections::BTreeMap::<String, i64>::new();
            for stat in row.record.stats.iter().filter(|s| s.stat == self.stat) {
                let total = totals.entry(stat.player.to_ascii_lowercase()).or_default();
                *total = total.saturating_add(stat.delta);
            }
            for (player, value) in totals {
                let candidate = GameBest {
                    player: player.to_owned(),
                    value,
                    key: row.record.key.clone(),
                    recorded_at: row.recorded_at,
                };
                match best.get(&player) {
                    Some(held)
                        if !better(value, held.value)
                            && !(value == held.value && row.recorded_at < held.recorded_at) => {}
                    _ => {
                        best.insert(player, candidate);
                    }
                }
            }
            Ok(())
        })?;
        let mut rows: Vec<GameBest> = best.into_values().collect();
        rows.sort_by(|a, b| {
            let order = a.value.cmp(&b.value);
            match self.order {
                BestOrder::Lowest => order,
                BestOrder::Highest => order.reverse(),
            }
            .then_with(|| a.recorded_at.cmp(&b.recorded_at))
            .then_with(|| a.player.cmp(&b.player))
        });
        Ok(rows)
    }
}

/// Privacy callbacks of the result store. The host's registry installs them.
pub mod privacy {
    use std::collections::HashMap;

    use atoll_store::{BlobId, ReadTransaction, Table, WriteTransaction, WriteTx};
    use atoll_types::{ApiError, NetworkId, PlayerId, Timestamp};
    use serde::{Deserialize, Serialize};
    use serde_json::{Value, json};

    use super::{GameRecord, RESULTS, RETIRED};

    /// All tables that hold players of game rounds.
    pub const TABLES: &[&str] = &[
        RESULTS.name,
        RETIRED.name,
        ERASURES.name,
        super::starts::TABLE,
        super::delivery::TABLE,
    ];

    const ERASURES: Table<NetworkId, Fences> = Table::new("control.round_erasures", 1);

    // A disconnected node may still have the original round. Keep only the
    // network-scoped digests needed to clean that report. Once they expire,
    // the network's monotonic floor rejects older, now expired, reports.
    #[derive(Default, Serialize, Deserialize)]
    pub(crate) struct Fences {
        erased: HashMap<BlobId, Timestamp>,
        floor: Option<Timestamp>,
    }

    pub(super) fn identity(network: NetworkId, player: PlayerId) -> BlobId {
        BlobId::digest(format!("round/player/{network}/{player}").as_bytes())
    }

    fn name(network: NetworkId, label: &str) -> BlobId {
        BlobId::digest(format!("round/name/{network}/{}", label.to_ascii_lowercase()).as_bytes())
    }

    impl Fences {
        pub(crate) fn load(
            tx: &impl ReadTransaction,
            network: NetworkId,
        ) -> atoll_store::Result<Self> {
            Ok(tx
                .get(ERASURES, &network)?
                .map(|r| r.value)
                .unwrap_or_default())
        }

        pub(super) fn requires_seal(&self) -> bool {
            self.floor.is_some()
        }

        pub(crate) fn expired(&self, record: &GameRecord) -> bool {
            self.floor
                .is_some_and(|floor| record.sealed_at.is_none_or(|at| at <= floor))
        }

        pub(crate) fn scrub(&self, network: NetworkId, record: &mut GameRecord) {
            // The seal can be much later than a player's departure. Only
            // membership in a new session proves a contribution is newer.
            let expired = |at: Option<Timestamp>| {
                self.floor
                    .is_some_and(|floor| at.is_none_or(|t| t <= floor))
            };
            let erased = |key, at: Option<Timestamp>| {
                expired(at)
                    || self
                        .erased
                        .get(&key)
                        .is_some_and(|end| at.is_none_or(|t| t <= *end))
            };
            let remove =
                |id: &str, at| id.parse().is_ok_and(|id| erased(identity(network, id), at));
            let at = record.result_at;
            record.placements.retain(|p| !remove(&p.player, at));
            record.stats.retain(|s| !remove(&s.player, s.since));
            let winner_erased = match record.winner_player {
                Some(id) => erased(identity(network, id), at),
                None => record
                    .winner
                    .as_deref()
                    .is_some_and(|label| erased(name(network, label), at)),
            };
            if winner_erased {
                record.winner = None;
                record.winner_player = None;
            }
            if expired(at) || self.erased.values().any(|end| at.is_none_or(|t| t <= *end)) {
                record.summary.clear();
            }
        }

        fn remember(&mut self, keys: &[BlobId], at: Timestamp) {
            for &key in keys {
                let entry = self.erased.entry(key).or_insert(at);
                *entry = (*entry).max(at);
            }
        }

        fn prune(&mut self, cutoff: Timestamp) -> usize {
            let before = self.erased.len();
            self.erased.retain(|_, at| *at > cutoff);
            let count = before - self.erased.len();
            if count > 0 {
                self.floor = Some(self.floor.map_or(cutoff, |prior| prior.max(cutoff)));
            }
            count
        }
    }

    /// A player as round results name them.
    pub struct Subject<'a> {
        /// Network that played the rounds.
        pub network: NetworkId,
        /// Game identity in places and statistics.
        pub player: PlayerId,
        /// Known names, because a game may name a player as the winner.
        pub names: &'a [String],
    }

    impl Subject<'_> {
        /// Network-scoped selectors for a sealed recovery decision. Include
        /// identity even when no placement was recorded under a winner name.
        pub fn selectors(&self) -> Vec<BlobId> {
            std::iter::once(identity(self.network, self.player))
                .chain(self.names.iter().map(|n| name(self.network, n)))
                .collect()
        }

        fn is(&self, player: &str) -> bool {
            // Records keep the identity as text of any accepted spelling.
            player.parse::<PlayerId>().is_ok_and(|id| id == self.player)
        }

        fn won(&self, record: &GameRecord) -> bool {
            if let Some(player) = record.winner_player {
                return player == self.player;
            }
            record.winner.as_deref().is_some_and(|winner| {
                self.names
                    .iter()
                    .any(|name| name.eq_ignore_ascii_case(winner))
            })
        }

        /// Match a queued or accepted round within the subject's network.
        pub fn played(&self, record: &GameRecord) -> bool {
            record.placements.iter().any(|p| self.is(&p.player))
                || record.stats.iter().any(|s| self.is(&s.player))
                || self.won(record)
        }

        /// Discovery includes mentions even when the subject did not play.
        pub fn mentioned(&self, record: &GameRecord) -> bool {
            let summary = record.summary.to_ascii_lowercase();
            self.played(record)
                || self
                    .names
                    .iter()
                    .any(|name| !name.is_empty() && summary.contains(&name.to_ascii_lowercase()))
                || summary.contains(&self.player.to_string())
        }

        /// The player's own result without the rest of the roster or any game prose.
        pub fn export(&self, record: &GameRecord) -> Option<Value> {
            if !self.played(record) {
                return None;
            }
            let place = record.placements.iter().find(|p| self.is(&p.player));
            let stats: Vec<_> = record
                .stats
                .iter()
                .filter(|s| self.is(&s.player))
                .map(|s| json!({"stat": s.stat, "delta": s.delta}))
                .collect();
            Some(json!({
                "game": record.game, "version": record.version,
                "outcome": record.outcome, "named_winner": self.won(record),
                "rank": place.map(|p| p.rank), "score": place.map(|p| p.score), "stats": stats,
            }))
        }

        /// Scrub a stored round or a node's pending copy. Even a player
        /// without a place can be named in the game's free-form summary.
        pub fn erase(&self, record: &mut GameRecord) -> bool {
            if !self.mentioned(record) {
                return false;
            }
            if !self.played(record) {
                record.summary.clear();
                return true;
            }
            record.placements.retain(|p| !self.is(&p.player));
            record.stats.retain(|s| !self.is(&s.player));
            record.winner = None;
            record.winner_player = None;
            record.summary.clear();
            true
        }
    }

    /// Whether any stored round names the player.
    pub fn discover(tx: &impl ReadTransaction, who: &Subject<'_>) -> Result<bool, ApiError> {
        let mut found = super::starts::contains(tx, who.network, who.player)?;
        tx.visit(RESULTS, |(network, _), row| {
            found |= network == who.network && who.mentioned(&row.value.record);
            Ok(())
        })?;
        Ok(found)
    }

    /// The player's own places and statistics of every round, without other
    /// players, arenas and the texts of the game.
    pub fn export(
        tx: &impl ReadTransaction,
        who: &Subject<'_>,
        cutoff: Timestamp,
    ) -> Result<Vec<Value>, ApiError> {
        let mut rounds = Vec::new();
        tx.visit(RESULTS, |(network, _), row| {
            let row = row.value;
            if network == who.network
                && row.record.sealed_at.unwrap_or(row.recorded_at) > cutoff
                && let Some(mut item) = who.export(&row.record)
            {
                item["recorded_at"] = json!(row.recorded_at);
                rounds.push(item);
            }
            Ok(())
        })?;
        Ok(rounds)
    }

    /// Number of rounds past their configured lifetime.
    pub fn expired(tx: &impl ReadTransaction, cutoff: Timestamp) -> Result<usize, ApiError> {
        let mut count = super::starts::expired(tx, cutoff)?.len();
        tx.visit(RESULTS, |_, row| {
            count +=
                usize::from(row.value.record.sealed_at.unwrap_or(row.value.recorded_at) <= cutoff);
            Ok(())
        })?;
        tx.visit(ERASURES, |_, mut row| {
            count += row.value.prune(cutoff);
            Ok(())
        })?;
        Ok(count)
    }

    /// Expire rounds and the best scores derived from them, fencing retries
    /// in the same writer. No personal data is needed to refuse an old key.
    pub fn retain(tx: &mut WriteTx, cutoff: Timestamp) -> Result<usize, ApiError> {
        let mut expired = Vec::new();
        tx.visit(RESULTS, |key, row| {
            if row.value.record.sealed_at.unwrap_or(row.value.recorded_at) <= cutoff {
                expired.push((key, row.version));
            }
            Ok(())
        })?;
        for (key, version) in &expired {
            tx.put(
                RETIRED,
                &(key.0, BlobId::digest(key.1.as_bytes())),
                &(),
                None,
            )?;
            tx.delete(RESULTS, key, Some(*version))?;
            super::delivery::retire(tx, key.0, &key.1)?;
        }
        let mut count = expired.len() + super::starts::retain(tx, cutoff)?;
        for (network, mut row) in tx.scan(ERASURES)? {
            let pruned = row.value.prune(cutoff);
            if pruned > 0 {
                tx.put(ERASURES, &network, &row.value, Some(row.version))?;
                count += pruned;
            }
        }
        Ok(count)
    }

    /// Merge the approval's selectors with those in an older directory.
    /// Queued reports can name a player whose profile was not yet backed up.
    pub fn restore_selectors(
        tx: &mut WriteTx,
        network: NetworkId,
        selectors: &[BlobId],
        at: Timestamp,
    ) -> Result<(), ApiError> {
        let mut fences = Fences::load(tx, network)?;
        fences.remember(selectors, at);
        super::starts::erase(tx, network, selectors)?;
        tx.put(ERASURES, &network, &fences, None)?;
        let mut rows = Vec::new();
        tx.visit(RESULTS, |key, mut row| {
            let record = &mut row.value.record;
            if key.0 == network
                && record.winner_player.is_none()
                && record
                    .winner
                    .as_deref()
                    .is_some_and(|label| selectors.contains(&name(network, label)))
            {
                record.winner = None;
                record.summary.clear();
                rows.push((key, row));
            }
            Ok(())
        })?;
        for (key, row) in rows {
            tx.put(RESULTS, &key, &row.value, Some(row.version))?;
        }
        Ok(())
    }

    /// Remove the player from every round. The round stays with the other
    /// players' places and statistics. Winner and summary are texts of the
    /// game that can name the player, so they go too. The key stays, so a
    /// repeated report cannot bring the record back.
    pub fn erase(tx: &mut WriteTx, who: &Subject<'_>, now: Timestamp) -> Result<(), ApiError> {
        let mut fences = Fences::load(tx, who.network)?;
        fences.remember(&who.selectors(), now);
        super::starts::erase(tx, who.network, &who.selectors())?;
        tx.put(ERASURES, &who.network, &fences, None)?;
        let mut rows = Vec::new();
        tx.visit(RESULTS, |key, mut row| {
            if key.0 == who.network && who.erase(&mut row.value.record) {
                rows.push((key, row));
            }
            Ok(())
        })?;
        for (key, row) in rows {
            tx.put(RESULTS, &key, &row.value, Some(row.version))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) fn example(now: Timestamp) -> StoredResult {
        let instance_id = InstanceId::generate();
        let digest = "f".repeat(64);
        StoredResult {
            development: false,
            group_id: GroupId::generate(),
            instance_id,
            generation: 1,
            recorded_at: now,
            record: GameRecord {
                key: GameRecord::key_of(instance_id, 1, "arena", &digest, 1, 1),
                match_id: 1,
                game: "arena".into(),
                version: "1".into(),
                digest,
                round: 1,
                outcome: RoundEnd::Finished,
                winner: Some("subject".into()),
                winner_player: None,
                result_at: None,
                sealed_at: None,
                summary: "subject won".into(),
                placements: Vec::new(),
                stats: vec![GameStat {
                    since: None,
                    player: uuid::Uuid::from_u128(2).to_string(),
                    stat: "ticks".into(),
                    delta: 9,
                }],
            },
            concealed: 0,
        }
    }

    #[test]
    fn erasing_the_last_score_does_not_send_other_players_back_to_the_queue()
    -> atoll_store::Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Store::open(dir.path())?;
        let network = NetworkId::generate();
        let now = Timestamp::now();
        let mut played = example(now).record;
        played.sealed_at = Some(now);
        played.winner = None;
        played.summary.clear();
        let who = privacy::Subject {
            network,
            player: played.stats[0].player.parse().unwrap(),
            names: &[],
        };
        store.write(|tx| {
            privacy::erase(tx, &who, now)?;
            let fences = privacy::Fences::load(tx, network)?;
            let (mut blank, empty_start) = played.for_storage(network, &fences);
            assert!(blank.stats.is_empty());
            assert!(!empty_start);
            assert!(!blank.for_storage(network, &fences).1);
            blank.result_at = Some(now);
            assert!(!blank.for_storage(network, &fences).1);
            blank.summary = "Could not start. Return players to the queue.".into();
            assert!(blank.for_storage(network, &fences).1);
            played.result_at = Some(now);
            played.summary.clone_from(&blank.summary);
            assert!(!played.for_storage(network, &fences).1);
            blank.outcome = RoundEnd::Aborted;
            assert!(!blank.for_storage(network, &fences).1);
            Ok(())
        })
    }

    #[test]
    fn listing_keeps_only_the_newest_page() -> atoll_store::Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Store::open(dir.path())?;
        let network_id = NetworkId::generate();
        let now = Timestamp::now();
        let latest = example(now.checked_add(std::time::Duration::from_secs(1)).unwrap());
        let mut keys = Vec::new();
        store.write(|tx| {
            for _ in 0..=LISTED {
                let row = example(now);
                let key = row.record.key.clone();
                keys.push(key.clone());
                tx.put(RESULTS, &(network_id, key), &row, None)?;
            }
            tx.put(
                RESULTS,
                &(network_id, latest.record.key.clone()),
                &latest,
                None,
            )?;
            Ok(())
        })?;
        keys.sort();
        keys.insert(0, latest.record.key);
        let query = ListGameResults {
            network_id,
            group_id: None,
            game: None,
        };
        let rows = store.read(|tx| Ok(query.query(tx, Boundary::Installation)?))?;
        assert_eq!(rows.len(), LISTED);
        assert!(rows.capacity() <= LISTED);
        assert!(
            rows.iter()
                .map(|r| &r.record.key)
                .eq(keys.iter().take(LISTED))
        );
        Ok(())
    }

    #[test]
    fn exact_cutoff_hides_results_and_a_late_retry_cannot_restore_them() -> atoll_store::Result<()>
    {
        let temp = tempfile::tempdir()?;
        let store = Store::open(temp.path())?;
        let now = Timestamp::now();
        let row = example(now);
        let network = NetworkId::generate();
        let pending = PendingResults {
            network,
            rows: vec![(row.clone(), false, None)],
        };
        let who = privacy::Subject {
            network,
            player: atoll_types::PlayerId(uuid::Uuid::from_u128(1)),
            names: &["subject".into()],
        };
        store.write(|tx| {
            pending.commit(tx)?;
            assert!(privacy::discover(tx, &who)?);
            assert!(privacy::export(tx, &who, now)?.is_empty());
            assert_eq!(privacy::expired(tx, now)?, 1);
            assert_eq!(privacy::retain(tx, now)?, 1);
            assert_eq!(privacy::retain(tx, now)?, 0);
            assert!(retired(tx, network, &row.record.key)?);
            pending.commit(tx)?;
            assert!(tx.scan(RESULTS)?.is_empty());
            assert!(!privacy::discover(tx, &who)?);
            Ok(())
        })
    }

    #[test]
    fn erase_summary_mentions_without_exporting_another_players_result() {
        let mut round = example(Timestamp::now()).record;
        round.winner = Some("team".into());
        let who = privacy::Subject {
            network: NetworkId::generate(),
            player: atoll_types::PlayerId(uuid::Uuid::from_u128(1)),
            names: &["subject".into()],
        };
        assert!(who.mentioned(&round));
        assert!(who.export(&round).is_none());
        assert!(who.erase(&mut round));
        assert!(round.summary.is_empty());
        assert_eq!(round.winner.as_deref(), Some("team"));
        assert_eq!(round.stats.len(), 1);
        assert!(!who.erase(&mut round));
    }

    #[test]
    fn a_name_only_winner_matches_the_snapshot_or_the_later_approval() -> atoll_store::Result<()> {
        let temp = tempfile::tempdir()?;
        let store = Store::open(temp.path())?;
        let network = NetworkId::generate();
        let now = Timestamp::now();
        let who = privacy::Subject {
            network,
            player: atoll_types::PlayerId(uuid::Uuid::from_u128(1)),
            names: &["Before".into()],
        };
        let approved = privacy::Subject {
            names: &["Later".into()],
            ..who
        };
        let mut stored = example(now);
        stored.record.winner = Some("later".into());
        store.write(|tx| {
            PendingResults {
                network,
                rows: vec![(stored.clone(), false, None)],
            }
            .commit(tx)?;
            privacy::restore_selectors(tx, network, &approved.selectors(), now)?;
            privacy::erase(tx, &who, now)?;
            for label in ["Before", "LATER"] {
                let mut pending = example(now);
                pending.record.winner = Some(label.into());
                PendingResults {
                    network,
                    rows: vec![(pending, false, None)],
                }
                .commit(tx)?;
            }
            let rows = tx.scan(RESULTS)?;
            assert_eq!(rows.len(), 3);
            for (_, row) in rows {
                assert!(row.value.record.winner.is_none());
                assert!(row.value.record.summary.is_empty());
                assert_eq!(row.value.record.stats, stored.record.stats);
            }
            Ok(())
        })
    }

    #[test]
    fn a_delayed_report_forgets_an_erased_player_but_not_the_rest_of_the_roster()
    -> atoll_store::Result<()> {
        let temp = tempfile::tempdir()?;
        let store = Store::open(temp.path())?;
        let network = NetworkId::generate();
        let erased = Timestamp::now();
        let after = erased
            .checked_add(std::time::Duration::from_secs(1))
            .unwrap();
        let who = privacy::Subject {
            network,
            player: atoll_types::PlayerId(uuid::Uuid::from_u128(1)),
            names: &["renamed".into()],
        };
        let report = |at| {
            let mut row = example(after);
            row.record.sealed_at = Some(at);
            row.record.result_at = Some(at);
            row.record.winner_player = Some(who.player);
            row.record.placements.push(GamePlacement {
                player: who.player.to_string(),
                rank: 1,
                score: 42,
            });
            row
        };
        let mut old = report(erased);
        // The player left, requested erasure and returned in the same round.
        // The earlier contribution and result predate the seal.
        old.record.sealed_at = Some(after);
        old.record
            .stats
            .extend(
                [(Some(erased), 40), (None, 42), (Some(after), 2)].map(|(since, delta)| GameStat {
                    player: who.player.to_string(),
                    since,
                    delta,
                    stat: "ticks".into(),
                }),
            );
        let new = report(after);
        store.write(|tx| {
            privacy::erase(tx, &who, erased)?;
            PendingResults {
                network,
                rows: vec![(old.clone(), false, None), (new.clone(), false, None)],
            }
            .commit(tx)?;
            let scrubbed = tx
                .get(RESULTS, &(network, old.record.key.clone()))?
                .unwrap()
                .value;
            assert!(scrubbed.record.winner.is_none());
            assert!(scrubbed.record.winner_player.is_none());
            assert!(scrubbed.record.summary.is_empty());
            assert!(scrubbed.record.placements.is_empty());
            assert_eq!(
                scrubbed.record.stats,
                vec![old.record.stats[0].clone(), old.record.stats[3].clone()]
            );
            assert_eq!(
                tx.get(RESULTS, &(network, new.record.key.clone()))?
                    .unwrap()
                    .value,
                new
            );

            // Age out the digests. Even an unseen old key cannot reintroduce
            // this player and an unrelated network has no such cutoff.
            let due = privacy::expired(tx, erased)?;
            assert_eq!(privacy::retain(tx, erased)?, due);
            assert_eq!(privacy::expired(tx, erased)?, 0);
            let late = report(erased);
            let other = NetworkId::generate();
            for scope in [network, other] {
                PendingResults {
                    network: scope,
                    rows: vec![(late.clone(), false, None)],
                }
                .commit(tx)?;
            }
            assert!(
                tx.get(RESULTS, &(network, late.record.key.clone()))?
                    .is_none()
            );
            assert!(
                tx.get(RESULTS, &(other, late.record.key.clone()))?
                    .is_some()
            );
            Ok(())
        })
    }

    #[test]
    fn a_verified_winner_is_independent_of_reused_names() {
        let mut record = example(Timestamp::now()).record;
        let original = atoll_types::PlayerId(uuid::Uuid::from_u128(1));
        record.winner_player = Some(original);
        let player = privacy::Subject {
            network: NetworkId::generate(),
            player: original,
            names: &[],
        };
        assert_eq!(player.export(&record).unwrap()["named_winner"], true);
        let other = privacy::Subject {
            network: player.network,
            player: atoll_types::PlayerId(uuid::Uuid::from_u128(3)),
            names: &["subject".into()],
        };
        assert!(other.export(&record).is_none());
        assert!(other.erase(&mut record));
        assert_eq!(record.winner_player, Some(original));
        assert!(player.erase(&mut record));
        assert_eq!(record.winner_player, None);
    }

    #[test]
    fn the_largest_record_fits_into_one_report() {
        let player = || uuid::Uuid::max().to_string();
        // Every byte of these texts doubles in JSON.
        let text = |len| "\"".repeat(len);
        let (game, digest) = (text(64), "f".repeat(64));
        let at = "2026-01-01T00:00:00.123456789Z".parse().unwrap();
        let record = GameRecord {
            key: GameRecord::key_of(
                InstanceId::generate(),
                u64::MAX,
                &game,
                &digest,
                u32::MAX,
                u32::MAX,
            ),
            match_id: u32::MAX,
            game,
            version: text(64),
            digest,
            round: u32::MAX,
            outcome: RoundEnd::Finished,
            winner: Some(text(32)),
            winner_player: Some(atoll_types::PlayerId(uuid::Uuid::max())),
            result_at: Some(at),
            sealed_at: Some(at),
            summary: text(256),
            placements: vec![
                GamePlacement {
                    player: player(),
                    rank: u32::MAX,
                    score: i32::MIN,
                };
                RESULT_PLACEMENTS
            ],
            stats: vec![
                GameStat {
                    since: Some(at),
                    player: player(),
                    stat: text(32),
                    delta: i64::MIN,
                };
                RESULT_STATS
            ],
        };
        assert_eq!(record.check(), Ok(()));
        let bytes = serde_json::to_vec(&record).unwrap().len();
        assert!(bytes <= RESULTS_REPORT_BYTES, "{bytes} bytes");
    }
}
