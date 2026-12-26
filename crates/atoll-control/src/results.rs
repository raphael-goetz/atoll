//! Durable round results of arena games.
//!
//! The game host seals one immutable record per round. The arena server writes
//! it to its instance's `results` outbox, the owning node submits it with
//! `node.results`, and control stores it once per key: a retry after a lost
//! response or a crash never creates a second result. `game.results.list`
//! reads them back.

use std::collections::BTreeSet;

use atoll_store::{BlobId, ReadTransaction, Storage, Store, Table, WriteTransaction, WriteTx};
use atoll_types::{ApiError, ErrorCode, GroupId, Impact, InstanceId, NetworkId, NodeId, Timestamp};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::{Boundary, Change, Prepared, Query, forbidden, invalid, repository::Snapshot};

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
pub const RESULTS_REPORT_BYTES: usize = 160 * 1024;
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
    /// Short summary from the game.
    pub summary: String,
    /// Places by player.
    pub placements: Vec<GamePlacement>,
    /// Statistic changes by player.
    pub stats: Vec<GameStat>,
}

impl GameRecord {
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

    /// Instance and generation that sealed the record, if the key names them
    /// and agrees with the record's other fields.
    fn origin(&self) -> Option<(InstanceId, u64)> {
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

    fn check(&self) -> Result<(), &'static str> {
        let text = |value: &str, max: usize| {
            !value.is_empty() && value.len() <= max && !value.chars().any(char::is_control)
        };
        let player = |value: &str| value.len() == 36 && value.parse::<uuid::Uuid>().is_ok();
        if !text(&self.key, 256)
            || !text(&self.game, 64)
            || !text(&self.version, 64)
            || self.digest.len() != 64
            || !self.digest.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err("Report the key, game, version and digest the host sealed");
        }
        if self.summary.len() > 256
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
    rows: Vec<StoredResult>,
}

impl PendingResults {
    pub(crate) fn commit(&self, tx: &mut WriteTx) -> Result<(), ApiError> {
        for row in &self.rows {
            if retired(tx, self.network, &row.record.key)? {
                continue;
            }
            // Some(0) requires absence: a concurrent duplicate cannot overwrite.
            match tx.put(
                RESULTS,
                &(self.network, row.record.key.clone()),
                row,
                Some(0),
            ) {
                Ok(_) | Err(atoll_store::Error::Conflict { .. }) => {}
                Err(error) => return Err(error.into()),
            }
        }
        Ok(())
    }
}

/// Whether a revision pins the record's build under the record's game name.
/// Best values are selected by that name, so a node must not choose it.
fn pinned(
    store: &Store,
    games: &[(String, BlobId)],
    record: &GameRecord,
) -> Result<bool, ApiError> {
    /// The one field of the game host's manifest that control needs.
    #[derive(Deserialize)]
    struct Named {
        game: String,
    }
    for (_, manifest) in games.iter().filter(|(digest, _)| *digest == record.digest) {
        // Not the record's fault: the node keeps it and tries again.
        let bytes = store.blobs().get(*manifest).map_err(|_| {
            ApiError::new(
                ErrorCode::Unavailable,
                "The pinned game manifest is unavailable",
            )
        })?;
        if serde_json::from_slice::<Named>(&bytes).is_ok_and(|named| named.game == record.game) {
            return Ok(true);
        }
    }
    Ok(false)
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
        let assignment = state
            .desired
            .assignments
            .get(&self.instance_id)
            .filter(|a| a.node_id == self.node_id)
            .ok_or_else(forbidden)?;
        if self.generation == 0 || self.generation > assignment.generation {
            return Err(invalid(
                "generation",
                "Report results of a known generation",
            ));
        }
        if self.records.is_empty() || self.records.len() > RESULTS_PER_REPORT {
            return Err(invalid("records", "Report 1 to 32 records"));
        }
        // Any revision counts: a file can wait on the node across an update.
        let mut games: Vec<(String, BlobId)> = state
            .desired
            .templates
            .get(&assignment.template_id)
            .into_iter()
            .flat_map(|template| template.revisions.values())
            .filter_map(|manifest| Some((manifest.game?.to_string(), manifest.game_manifest?)))
            .collect();
        games.dedup();
        if games.is_empty() {
            return Err(invalid(
                "instance_id",
                "The template of this instance pins no game",
            ));
        }
        let mut keys = BTreeSet::new();
        let mut rows = Vec::new();
        let mut duplicates = 0;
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
            if !pinned(store, &games, record)? {
                return Err(invalid(
                    "records",
                    "Report only results of a game the instance's template pins",
                ));
            }
            if !keys.insert(record.key.as_str()) {
                return Err(invalid("records", "Report each key once"));
            }
            if retired(tx, self.network_id, &record.key)?
                || tx
                    .get(RESULTS, &(self.network_id, record.key.clone()))?
                    .is_some()
            {
                duplicates += 1;
                continue;
            }
            rows.push(StoredResult {
                group_id: assignment.group_id,
                instance_id: self.instance_id,
                generation,
                recorded_at: now,
                record: record.clone(),
            });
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
        let mut rows = Vec::new();
        tx.visit(RESULTS, |(network, _), row| {
            let row = row.value;
            if network == self.network_id
                && self.group_id.is_none_or(|group| group == row.group_id)
                && self
                    .game
                    .as_ref()
                    .is_none_or(|game| *game == row.record.game)
            {
                rows.push(row);
            }
            Ok(())
        })?;
        rows.sort_by(|a, b| {
            b.recorded_at
                .cmp(&a.recorded_at)
                .then_with(|| a.record.key.cmp(&b.record.key))
        });
        rows.truncate(LISTED);
        Ok(rows)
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
                || row.record.game != self.game
                || row.record.outcome != RoundEnd::Finished
            {
                return Ok(());
            }
            let mut totals = std::collections::BTreeMap::<&str, i64>::new();
            for stat in row.record.stats.iter().filter(|s| s.stat == self.stat) {
                let total = totals.entry(&stat.player).or_default();
                *total = total.saturating_add(stat.delta);
            }
            for (player, value) in totals {
                let candidate = GameBest {
                    player: player.to_owned(),
                    value,
                    key: row.record.key.clone(),
                    recorded_at: row.recorded_at,
                };
                match best.get(player) {
                    Some(held)
                        if !better(value, held.value)
                            && !(value == held.value && row.recorded_at < held.recorded_at) => {}
                    _ => {
                        best.insert(player.to_owned(), candidate);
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
        rows.truncate(LISTED);
        Ok(rows)
    }
}

/// Privacy callbacks of the result store. The host's registry installs them.
pub mod privacy {
    use atoll_store::{BlobId, ReadTransaction, WriteTransaction, WriteTx};
    use atoll_types::{ApiError, NetworkId, PlayerId, Timestamp};
    use serde_json::{Value, json};

    use super::{GameRecord, RESULTS, RETIRED};

    /// All tables that hold players of game rounds.
    pub const TABLES: &[&str] = &[RESULTS.name, RETIRED.name];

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
        fn is(&self, player: &str) -> bool {
            // Records keep the identity as text of any accepted spelling.
            player.parse::<PlayerId>().is_ok_and(|id| id == self.player)
        }

        fn won(&self, record: &GameRecord) -> bool {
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
            record.summary.clear();
            true
        }
    }

    /// Whether any stored round names the player.
    pub fn discover(tx: &impl ReadTransaction, who: &Subject<'_>) -> Result<bool, ApiError> {
        let mut found = false;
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
                && row.recorded_at > cutoff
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
        let mut count = 0;
        tx.visit(RESULTS, |_, row| {
            count += usize::from(row.value.recorded_at <= cutoff);
            Ok(())
        })?;
        Ok(count)
    }

    /// Expire rounds and the best scores derived from them, fencing retries
    /// in the same writer. No personal data is needed to refuse an old key.
    pub fn retain(tx: &mut WriteTx, cutoff: Timestamp) -> Result<usize, ApiError> {
        let mut expired = Vec::new();
        tx.visit(RESULTS, |key, row| {
            if row.value.recorded_at <= cutoff {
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
        }
        Ok(expired.len())
    }

    /// Remove the player from every round. The round stays with the other
    /// players' places and statistics. Winner and summary are texts of the
    /// game that can name the player, so they go too. The key stays, so a
    /// repeated report cannot bring the record back.
    pub fn erase(tx: &mut WriteTx, who: &Subject<'_>) -> Result<(), ApiError> {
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

    fn example(now: Timestamp) -> StoredResult {
        let instance_id = InstanceId::generate();
        let digest = "f".repeat(64);
        StoredResult {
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
                summary: "subject won".into(),
                placements: Vec::new(),
                stats: vec![GameStat {
                    player: uuid::Uuid::from_u128(2).to_string(),
                    stat: "ticks".into(),
                    delta: 9,
                }],
            },
        }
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
            rows: vec![row.clone()],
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
    fn the_largest_record_fits_into_one_report() {
        let player = || uuid::Uuid::max().to_string();
        // Every byte of these texts doubles in JSON.
        let text = |len| "\"".repeat(len);
        let (game, digest) = (text(64), "f".repeat(64));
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
