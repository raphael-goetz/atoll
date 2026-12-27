//! Choose an eligible target, commit a generation-bound arena command and
//! charge the complete roster only after a matching readiness report.

use std::cmp::Reverse;

use atoll_routing::{
    Purpose, Replica, RouteRequest,
    seats::{Allocation, Ledger, MatchPlacement, Member, RequestId, ReservationId},
};
use atoll_store::WriteTx;
use atoll_types::{ApiError, Impact, moderation::Check};

use super::{Book, Lease, Offer, Participant, Round, after};
use crate::{
    ArenaAction, ArenaCommand, GroupKind, Instance, admission, limits,
    queues::{MatchPhase, MatchView},
    repository::Snapshot,
};

impl Round<'_> {
    pub(super) fn accepting(&self, instance: &Instance) -> bool {
        instance.assignment.group_id == self.room.group
            && instance
                .serving_runtime(self.now)
                .is_some_and(|runtime| self.rules.capabilities.is_subset(&runtime.capabilities))
    }

    pub(super) fn start(
        &self,
        tx: &mut WriteTx,
        book: &mut Book,
        ledger: &Ledger,
        roster: Vec<Participant>,
    ) -> Result<Option<Lease>, ApiError> {
        let mut targets = Vec::new();
        let mut unplayable = None;
        let pressure = ledger.pressure(&[], self.now);
        let snapshot = Snapshot::load(tx, self.network)?;
        // A ready replacement can still fail its gates. Allocate only on
        // the revision whose room is serving, including during a rollback.
        let group = snapshot.desired.group(self.room.group)?;
        for instance in self.instances {
            let a = &instance.assignment;
            if instance.retiring
                || !self.accepting(instance)
                || (group.kind == GroupKind::Arena && a.revision != group.revision)
                || book.leases.values().any(|lease| {
                    lease.view.instance == a.id
                        && (!lease.arena() || lease.view.phase != MatchPhase::Running)
                })
            {
                continue;
            }
            let Some(runtime) = instance.serving_runtime(self.now) else {
                continue;
            };
            // Only arena matches have a game host. Say so instead of leaving
            // the players to wait for a match that would run no game.
            if !(matches!(instance.group_kind, Some(GroupKind::Arena | GroupKind::Dev))
                && runtime.capabilities.contains(crate::ARENA_CAPABILITY))
                && let Some(build) = crate::maps::assigned_manifest(tx, &snapshot.desired, a)?.game
            {
                unplayable = Some(format!(
                    "Game build {build} needs an arena: a group of kind arena with distro arena"
                ));
                continue;
            }
            let target = instance.routing_replica(self.now);
            let mut projected = target.clone();
            pressure.apply(&mut projected, true);
            if !self.allowed(tx, &target, &projected, &roster) {
                continue;
            }
            let priority = match instance.group_kind {
                Some(GroupKind::Arena | GroupKind::Dev) => {
                    let Some(arena) = &runtime.arena else {
                        continue;
                    };
                    let manifest = crate::maps::assigned_manifest(tx, &snapshot.desired, a)?;
                    if !runtime.capabilities.contains(crate::ARENA_CAPABILITY)
                        || runtime.map != manifest.map
                        || arena.matches.len() >= manifest.capacity.matches as usize
                        || arena.free_slots() == 0
                        || arena.last_command.map_or(0, |ack| ack.sequence)
                            != snapshot
                                .desired
                                .arena_command(a)
                                .map_or(0, |cmd| cmd.sequence)
                    {
                        continue;
                    }
                    // Compare utilization, even while rolling between two
                    // revisions with different slot capacities.
                    let fullness = arena.matches.len() as u64 * u64::from(u32::MAX)
                        / u64::from(arena.capacity.max(1));
                    (
                        fullness,
                        projected
                            .connections
                            .unwrap_or_default()
                            .saturating_add(projected.pending),
                    )
                }
                Some(GroupKind::Game)
                    if runtime.game_phase.as_deref() == Some("waiting")
                        && runtime.connections == Some(0)
                        && !ledger
                            .claims(self.now)
                            .any(|(c, _)| c.target == target.target()) =>
                {
                    (0, 0)
                }
                _ => continue,
            };
            targets.push((Reverse(priority), a.id, instance));
        }
        targets.sort_by_key(|(priority, id, _)| (*priority, *id));
        let Some((_, _, instance)) = targets.first() else {
            if let Some(reason) = unplayable {
                book.fail(self.room.group, reason, self.now);
            }
            return Ok(None);
        };
        let a = &instance.assignment;
        let sequence = if matches!(instance.group_kind, Some(GroupKind::Arena | GroupKind::Dev)) {
            let Some(seq) = self.submit(
                tx,
                instance,
                ArenaAction::Create {
                    revision: a.revision,
                },
            )?
            else {
                return Ok(None);
            };
            Some(seq)
        } else {
            None
        };
        // An arena whose template pins a game runs it in the new match: the
        // lease assigns the build after the creation acknowledgement and
        // before any seat is handed over.
        let manifest = crate::maps::assigned_manifest(tx, &snapshot.desired, a)?;
        let game = if sequence.is_some() {
            manifest.game
        } else {
            None
        };
        if game.is_none() {
            book.failures.remove(&self.room.group);
        }
        let players = roster.len() as u32;
        Ok(Some(Lease {
            game,
            game_sequence: None,
            finished: false,
            revision: a.revision,
            existing_slots: instance
                .serving_runtime(self.now)
                .and_then(|r| r.arena.as_ref())
                .map(|report| report.matches.iter().map(|m| m.id).collect())
                .unwrap_or_default(),
            map: manifest
                .map
                .map_or_else(|| "empty".to_owned(), |id| id.to_string()),
            roster,
            sequence,
            view: MatchView {
                id: ReservationId::generate(),
                group: self.room.group,
                instance: a.id,
                generation: a.generation,
                slot: None,
                phase: MatchPhase::Preparing,
                deadline: after(self.now, self.rules.prepare_seconds),
                players,
                reason: None,
            },
        }))
    }

    fn route(&self, dest: &Replica, players: usize) -> RouteRequest {
        RouteRequest {
            purpose: Purpose::PartyMove,
            host: self.room.host.clone(),
            group: Some(dest.group.clone()),
            instance: Some(dest.replica.clone()),
            party_size: players as u32,
            ..Default::default()
        }
    }

    fn allowed(
        &self,
        tx: &WriteTx,
        dest: &Replica,
        projected: &Replica,
        roster: &[Participant],
    ) -> bool {
        let seconds = self.now.into_jiff().as_second().max(0) as u64;
        self.policy
            .evaluate(
                &self.route(dest, roster.len()),
                std::slice::from_ref(projected),
                seconds,
            )
            .selected
            .is_some()
            && roster.iter().all(|p| {
                admission::verify_session(
                    tx,
                    self.network,
                    p.member,
                    dest,
                    Check::PartyMove,
                    self.now,
                )
                .is_ok()
            })
    }

    // Lobby and game groups never share a backend. They compete only for
    // the network limits, and only the head can take a lobby seat this tick.
    fn lobby_needs_place(&self, tx: &WriteTx, book: &Book, ledger: &Ledger) -> bool {
        let Some((&player, ticket)) = book
            .entries
            .iter()
            .find(|(_, t)| t.room.is_none() && t.ready && t.rank(self.now) == Some(1))
        else {
            return false;
        };
        if ledger
            .claims(self.now)
            .any(|(c, _)| c.member.player == player)
        {
            // A reconnect grant already counts against the network limit.
            return false;
        }
        let member = Member {
            player,
            epoch: ticket.epoch,
            reference: ticket.reference,
        };
        let route = RouteRequest {
            purpose: Purpose::Fallback,
            group: self.lobby.map(|id| id.to_string()),
            ..Default::default()
        };
        let pressure = ledger.pressure(&[], self.now);
        let seconds = self.now.into_jiff().as_second().max(0) as u64;
        self.replicas.iter().filter(|r| r.lobby).any(|replica| {
            let mut projected = replica.clone();
            pressure.apply(&mut projected, true);
            self.policy
                .evaluate(&route, &[projected], seconds)
                .selected
                .is_some()
                && admission::verify_session(
                    tx,
                    self.network,
                    member,
                    replica,
                    Check::Fallback,
                    self.now,
                )
                .is_ok()
        })
    }

    pub(super) fn seats(
        &self,
        tx: &mut WriteTx,
        book: &mut Book,
        ledger: &mut Ledger,
        lease: &mut Lease,
    ) -> Result<bool, ApiError> {
        let Some(instance) = self.instance(lease) else {
            return Ok(false);
        };
        let dest = instance.routing_replica(self.now);
        if !self.valid(tx, book, lease)
            || (!lease.arena()
                && (dest.phase.as_deref() != Some("waiting")
                    || dest.connections != Some(0)
                    || ledger
                        .claims(self.now)
                        .any(|(c, _)| c.target == dest.target())))
            || !self.allowed(tx, &dest, &dest, &lease.roster)
        {
            return Ok(false);
        }
        let members: Vec<_> = lease.roster.iter().map(|p| p.member).collect();
        let mut limits = limits::load(tx, self.network)?.limits;
        if self.lobby_needs_place(tx, book, ledger) {
            limits.connections = limits.connections.saturating_sub(1);
            limits.participants = limits.participants.saturating_sub(1);
        }
        if dest.release.is_some() {
            limits.hold_seconds = limits
                .hold_seconds
                .saturating_add(admission::MAX_PACK_BUDGET.as_secs() as u32)
                .min(limits.replay_seconds);
        }
        let Ok(mut claims) = ledger.allocate(
            Allocation {
                members: &members,
                route: &self.route(&dest, members.len()),
                policy: self.policy,
                replica: &dest,
                includes_local: true,
                limits,
            },
            self.replicas.iter().map(|r| (r, true)),
            self.now,
        ) else {
            return Ok(false);
        };
        let placements = lease
            .roster
            .iter()
            .map(|p| {
                (
                    p.member.player,
                    MatchPlacement {
                        lease: lease.view.id,
                        slot: lease.view.slot,
                        resets: 0,
                        team: p.team,
                        revision: self.rules.revision,
                        friendly_fire: self.rules.friendly_fire,
                    },
                )
            })
            .collect();
        ledger
            .bind_match(&mut claims, &placements)
            .map_err(|_| crate::conflict("Cannot bind the complete roster"))?;
        for claim in claims {
            if !book.allocated(&claim) {
                return Err(crate::conflict("Roster changed before allocation"));
            }
            let ticket = book
                .entries
                .get_mut(&claim.member.player)
                .ok_or_else(|| crate::conflict("Missing waiting ticket"))?;
            lease.view.deadline = claim.expires_at;
            // The final arrival can take the entire hold window. Reserve
            // enough time for Start to be acknowledged or rolled back.
            ticket.expires = ticket.expires.max(after(
                claim.expires_at,
                self.rules.prepare_seconds + self.grace,
            ));
            ticket.offer = Some(Offer {
                request: RequestId::generate(),
                claim,
            });
        }
        crate::scaling::reset_idle(tx, self.network, lease.view.instance)?;
        lease.view.phase = MatchPhase::Transferring;
        Ok(true)
    }

    pub(super) fn submit(
        &self,
        tx: &mut WriteTx,
        instance: &Instance,
        action: ArenaAction,
    ) -> Result<Option<u64>, ApiError> {
        let mut snapshot = Snapshot::load(tx, self.network)?;
        let Some(arena) = instance
            .serving_runtime(self.now)
            .and_then(|r| r.arena.as_ref())
        else {
            return Ok(None);
        };
        let a = &instance.assignment;
        let previous = snapshot
            .desired
            .arena_command(a)
            .map_or(0, |cmd| cmd.sequence);
        if previous != arena.last_command.map_or(0, |ack| ack.sequence) {
            return Ok(None);
        }
        let sequence = previous
            .checked_add(1)
            .ok_or_else(|| crate::conflict("Arena command sequence exhausted"))?;
        snapshot.desired.arena_commands.insert(
            a.id,
            ArenaCommand {
                instance_id: a.id,
                generation: a.generation,
                sequence,
                action,
            },
        );
        snapshot.dirty = true;
        let mut prepared = snapshot.prepare((), Impact::default());
        prepared.arena_activity = Some(a.id);
        prepared.commit(tx)?;
        Ok(Some(sequence))
    }
}
