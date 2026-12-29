use atoll_store::{ReadTransaction, Store, Table, WriteTransaction, WriteTx};
use atoll_types::{ApiError, GroupId, Impact, NetworkId, Timestamp};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{Book, MatchInputs, MatchPhase, QueuePolicy, QueueSettings, QueueView, RoomPolicy};
use crate::{
    Boundary, Change, GroupKind, Prepared, Query, conflict, invalid, repository::Snapshot,
    routing::authorize,
};

const SETTINGS: Table<NetworkId, QueueSettings> = Table::new("control.queue_settings", 1);
pub(crate) const BOOK: Table<NetworkId, Book> = Table::new("control.queues", 1);

pub(crate) fn load(tx: &impl ReadTransaction, network: NetworkId) -> atoll_store::Result<Book> {
    Ok(tx
        .get(BOOK, &network)?
        .map(|row| row.value)
        .unwrap_or_default())
}

pub(crate) fn settings(
    tx: &impl ReadTransaction,
    network: NetworkId,
) -> atoll_store::Result<QueueSettings> {
    Ok(tx
        .get(SETTINGS, &network)?
        .map(|row| row.value)
        .unwrap_or_default())
}

pub(crate) fn save(tx: &mut WriteTx, network: NetworkId, book: &Book) -> atoll_store::Result<()> {
    tx.put(BOOK, &network, book, None)?;
    Ok(())
}

// The queue table is the authoritative player-demand snapshot. Reading it in
// the forecast transaction keeps unrelated match-allocator tickets intact.
pub(crate) fn demand(
    tx: &impl ReadTransaction,
    network: NetworkId,
    group: GroupId,
    now: Timestamp,
    unit: &str,
) -> Result<u64, ApiError> {
    let rules = settings(tx, network)?.policy;
    if rules.lobby != Some(group) && !rules.rooms.iter().any(|room| room.group == group) {
        return Ok(0);
    }
    let book = load(tx, network)?;
    let players = book.demand(group, rules.lobby, now);
    if unit == "players" {
        return Ok(players);
    }
    let Some(mode) = rules
        .rooms
        .iter()
        .find(|r| r.group == group)
        .and_then(|r| r.matchmaking.as_ref())
    else {
        return Ok(0);
    };
    Ok(book.queued_rounds(group, players, mode.seats()))
}

/// Inspect outstanding admissions, grace tickets and frozen rosters.
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InspectQueues {
    /// Owning network.
    pub network_id: NetworkId,
}

impl Query for InspectQueues {
    type Output = QueueView;

    fn query(&self, tx: &impl ReadTransaction, scope: Boundary) -> Result<QueueView, ApiError> {
        authorize(tx, scope, self.network_id)?;
        Ok(load(tx, self.network_id)?.inspect(Timestamp::now()))
    }
}

/// Read the active queue policy and its revision.
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GetQueueSettings {
    /// Owning network.
    pub network_id: NetworkId,
}

impl Query for GetQueueSettings {
    type Output = QueueSettings;

    fn query(&self, tx: &impl ReadTransaction, scope: Boundary) -> Result<QueueSettings, ApiError> {
        authorize(tx, scope, self.network_id)?;
        Ok(settings(tx, self.network_id)?)
    }
}

/// Publish a complete queue policy after reviewing the current revision.
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetQueueSettings {
    /// Owning network.
    pub network_id: NetworkId,
    /// Revision from queue.settings.get.
    pub expected_revision: u64,
    /// Admission limits, priority grants and room clocks.
    pub policy: QueuePolicy,
}

pub(crate) struct PendingSettings {
    version: u64,
    next: QueueSettings,
    previous_lobby: Option<GroupId>,
    at: Timestamp,
    reset: Option<GroupId>,
}

fn replace_room(policy: &mut QueuePolicy, room: RoomPolicy) {
    if let Some(old) = policy.rooms.iter_mut().find(|r| r.group == room.group) {
        *old = room;
    } else {
        policy.rooms.push(room);
    }
}

impl PendingSettings {
    /// Only the launch's own room changes. Keep later edits to other lines
    /// and the place of every player who joined during the rollout.
    pub(crate) fn activate_room(
        tx: &impl ReadTransaction,
        network: NetworkId,
        room: RoomPolicy,
        at: Timestamp,
    ) -> Result<Self, ApiError> {
        let (version, mut next) = tx
            .get(SETTINGS, &network)?
            .map(|r| (r.version, r.value))
            .unwrap_or_default();
        let reset = Some(room.group);
        replace_room(&mut next.policy, room);
        next.policy.validate()?;
        next.revision = next
            .revision
            .checked_add(1)
            .ok_or_else(|| conflict("Queue revisions exhausted"))?;
        Ok(Self {
            version,
            previous_lobby: next.policy.lobby,
            next,
            at,
            reset,
        })
    }

    pub(crate) fn commit(&self, tx: &mut WriteTx, network: NetworkId) -> Result<(), ApiError> {
        if self.previous_lobby != self.next.policy.lobby || self.reset.is_some() {
            // A drained queue may still contain expired grace tickets.
            // Count them against the lobby to which they belonged.
            let original = load(tx, network)?;
            let mut book = original.clone();
            book.expire(self.at);
            if let Some(group) = self.reset {
                book.reset_room(group);
            }
            book.commit(tx, network, &original, self.previous_lobby, self.at, None)?;
        }
        tx.put(SETTINGS, &network, &self.next, Some(self.version))?;
        Ok(())
    }
}

impl QueueView {
    /// Check a proposed change before its new destinations are created.
    /// Waiting players keep their exact room, including during reconnect
    /// grace. Running rounds already own their roster and deadline, but
    /// still need their managed room to drive completion and cleanup.
    pub fn check_destinations(
        &self,
        before: &QueuePolicy,
        after: &QueuePolicy,
    ) -> Result<(), ApiError> {
        let changed: std::collections::BTreeSet<_> = before
            .rooms
            .iter()
            .filter(|room| !after.rooms.contains(room))
            .map(|room| room.group)
            .collect();
        if (before.lobby != after.lobby && (!self.tickets.is_empty() || !self.matches.is_empty()))
            || self
                .tickets
                .iter()
                .any(|ticket| ticket.room.is_some_and(|id| changed.contains(&id)))
            || self.matches.iter().any(|lease| {
                changed.contains(&lease.group)
                    && (!matches!(lease.phase, MatchPhase::Running | MatchPhase::Closing)
                        || !before.rooms.iter().any(|room| {
                            room.group == lease.group
                                && after.room(&room.host).is_some_and(|next| {
                                    next.group == room.group && next.matchmaking.is_some()
                                })
                        }))
            })
        {
            return Err(conflict(
                "Drain outstanding queue tickets before changing destinations",
            ));
        }
        Ok(())
    }
}

impl Change for SetQueueSettings {
    type Output = QueueSettings;

    fn preview(
        &self,
        tx: &impl ReadTransaction,
        _: &Store,
        scope: Boundary,
        now: Timestamp,
    ) -> Result<Prepared<Self::Output>, ApiError> {
        self.preview_with_inputs(tx, scope, now, MatchInputs::default())
    }
}

impl SetQueueSettings {
    /// For hosts that supply measurements through a custom proxy. These
    /// capabilities belong to the host and never come from request JSON.
    pub fn preview_with_inputs(
        &self,
        tx: &impl ReadTransaction,
        scope: Boundary,
        now: Timestamp,
        inputs: MatchInputs,
    ) -> Result<Prepared<QueueSettings>, ApiError> {
        scope.network(self.network_id)?;
        self.policy.validate()?;
        for room in &self.policy.rooms {
            inputs.check(room)?;
        }
        let state = Snapshot::load(tx, self.network_id)?;
        let (version, current) = tx
            .get(SETTINGS, &self.network_id)?
            .map(|r| (r.version, r.value))
            .unwrap_or_default();
        if self.expected_revision != current.revision {
            return Err(conflict("Queue policy changed. Refresh its revision"));
        }
        if current.policy.rooms != self.policy.rooms || current.policy.lobby != self.policy.lobby {
            // A launch already reviewed its target. Protect that room and
            // reserve its name and slot without freezing unrelated settings.
            let mut eventual = self.policy.clone();
            for (id, launch) in &state.desired.arena_launches {
                if current.policy.rooms.iter().find(|r| r.group == *id)
                    != self.policy.rooms.iter().find(|r| r.group == *id)
                {
                    return Err(conflict(
                        "Wait for the arena rollout before editing its room",
                    ));
                }
                if let Some(room) = &launch.room {
                    replace_room(&mut eventual, room.clone());
                }
            }
            eventual.validate()?;
            load(tx, self.network_id)?
                .inspect(now)
                .check_destinations(&current.policy, &self.policy)?;
        }
        let targets = self
            .policy
            .lobby
            .into_iter()
            .map(|id| (id, true))
            .chain(self.policy.rooms.iter().map(|room| (room.group, false)));
        for (id, lobby) in targets {
            let group = state.desired.group(id)?;
            let mode = self
                .policy
                .rooms
                .iter()
                .find(|r| r.group == id)
                .and_then(|r| r.matchmaking.as_ref());
            if mode.is_some_and(|r| r.seats() > group.capacity.participant_seats()) {
                return Err(invalid(
                    "policy",
                    "The full roster must fit the group's connection and participant limits",
                ));
            }
            if (lobby && group.kind != GroupKind::Lobby)
                || (!lobby
                    && !matches!(
                        group.kind,
                        GroupKind::Game | GroupKind::Arena | GroupKind::Dev
                    ))
                || !self.policy.accepts_counter(group)
                || (mode.is_some()
                    && matches!(group.kind, GroupKind::Arena | GroupKind::Dev)
                    && group.capacity.matches == 0)
                || group.capacity.players == 0
            {
                return Err(invalid(
                    "policy",
                    "Choose a player-counted lobby for admission and game or arena groups for modes",
                ));
            }
        }
        let next = QueueSettings {
            revision: current
                .revision
                .checked_add(1)
                .ok_or_else(|| conflict("Queue revisions exhausted"))?,
            policy: self.policy.clone(),
        };
        let mut impact = Impact {
            resources: vec![self.network_id.to_string()],
            changes: json!({"previous": current, "next": next}),
            recovery: vec!["Publish the preceding policy against the new revision.".into()],
            ..Default::default()
        };
        if state
            .desired
            .environments
            .values()
            .any(|env| env.production)
        {
            impact.approvals.push("ops.production".into());
        }
        let mut prepared = state.prepare(next.clone(), impact);
        prepared.observed = json!({"queue_revision":current.revision});
        prepared.queues = Some(Box::new(PendingSettings {
            version,
            next,
            previous_lobby: current.policy.lobby,
            at: now,
            reset: None,
        }));
        Ok(prepared)
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use atoll_routing::seats::Member;
    use atoll_store::{Storage, insights::activity};
    use atoll_types::{PlayerId, insights::Range, players::SessionEpoch};

    use super::*;

    #[test]
    fn a_launch_keeps_other_lines_and_the_room_that_finishes_a_round() {
        use crate::queues::{MatchView, RoomPolicy};
        use atoll_routing::seats::ReservationId;

        let group = GroupId::generate();
        let now = Timestamp::now();
        let room = RoomPolicy {
            host: "play-example.localhost".into(),
            group,
            minimum: 1,
            capacity: 2,
            shorten_at: 2,
            countdown_seconds: 2,
            short_seconds: 0,
            matchmaking: Some(
                serde_json::from_value(json!({
                    "revision":1, "teams":1, "team_size":2,
                    "prepare_seconds":90, "round_seconds":1800
                }))
                .unwrap(),
            ),
        };
        let before = QueuePolicy {
            rooms: vec![room.clone()],
            ..Default::default()
        };
        let mut book = Book::default();
        let member = Member {
            player: PlayerId(Default::default()),
            epoch: SessionEpoch::generate(),
            reference: None,
        };
        book.join(&before, now, member, &room.host, &[]).unwrap();
        let waiting = book.inspect(now);
        let mut added = before.clone();
        added.rooms.push(RoomPolicy {
            host: "play-another.localhost".into(),
            group: GroupId::generate(),
            ..room
        });
        waiting.check_destinations(&before, &added).unwrap();
        added.rooms[0].minimum = 2;
        assert!(waiting.check_destinations(&before, &added).is_err());
        let mut running = QueueView::default();
        running.matches.push(MatchView {
            id: ReservationId::generate(),
            group,
            instance: atoll_types::InstanceId::generate(),
            generation: 1,
            slot: Some(1),
            phase: MatchPhase::Starting,
            deadline: now,
            players: 1,
            reason: None,
        });
        assert!(running.check_destinations(&before, &added).is_err());
        running.matches[0].phase = MatchPhase::Running;
        running.check_destinations(&before, &added).unwrap();
        assert!(
            running
                .check_destinations(&before, &QueuePolicy::default())
                .is_err()
        );
    }

    #[test]
    fn expired_tickets_stay_with_their_original_lobby() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let network = NetworkId::generate();
        let old = Some(GroupId::generate());
        let new = Some(GroupId::generate());
        let now = Timestamp::now();
        let arrival = now.checked_sub(Duration::from_secs(120)).unwrap();
        let member = Member {
            player: PlayerId(Default::default()),
            epoch: SessionEpoch::generate(),
            reference: None,
        };
        let policy = |lobby| QueuePolicy {
            lobby,
            ..QueuePolicy::default()
        };
        let mut book = Book::default();
        book.join(&policy(old), arrival, member, "play.example", &[])
            .unwrap();
        store
            .write(|tx| {
                save(tx, network, &book)?;
                let version = tx.put(
                    SETTINGS,
                    &network,
                    &QueueSettings {
                        revision: 1,
                        policy: policy(old),
                    },
                    None,
                )?;
                PendingSettings {
                    version,
                    next: QueueSettings {
                        revision: 2,
                        policy: policy(new),
                    },
                    previous_lobby: old,
                    at: now,
                    reset: None,
                }
                .commit(tx, network)?;
                Ok(())
            })
            .unwrap();
        let abandoned = |group| {
            store
                .read(|tx| activity(tx, network, group, Range::Hours24, now))
                .unwrap()
                .abandoned
        };
        assert_eq!((abandoned(old), abandoned(new), abandoned(None)), (1, 0, 1));
    }
}
