//! Staff observation: spectate or teleport to a player with a restore
//! guarantee. The control plane owns this state machine and persists it, so
//! the snapshot survives a server switch and a reconnect of the staff
//! character. Hosts feed it trusted [Signal]s and carry out the [Effect]s it
//! returns. See `docs/architecture/staff-console.md`.
//!
//! Invariants, checked by the tests:
//! - No camera change and no success notice before the destination server
//!   acknowledged readiness for the exact target session.
//! - Nothing moves the staff character before the snapshot exists.
//! - Every exit after the snapshot (stop, timeout, failure, rejection,
//!   disconnect, target moved) restores that snapshot, and a reconnect
//!   repeats an unconfirmed restore.

use std::time::Duration;

use atoll_store::{ReadTransaction, Table, WriteTransaction};
use atoll_types::{
    ApiError, InstanceId, NetworkId, PlayerId, Timestamp,
    players::{PlayerRef, SessionEpoch},
};
use serde::{Deserialize, Serialize};

/// One observation per staff character, keyed by its network reference.
/// Holds only the staff character's own state and the target's epoch.
const OBSERVATIONS: Table<(NetworkId, PlayerRef), Observation> =
    Table::new("moderation.observations", 1);

/// Name of the observation table, for the privacy coverage check.
pub const TABLE: &str = OBSERVATIONS.name;

/// Every observation in the store, for retention.
pub fn all(
    tx: &impl ReadTransaction,
) -> Result<Vec<(NetworkId, PlayerRef, Observation)>, ApiError> {
    let mut found = Vec::new();
    tx.visit(OBSERVATIONS, |(network, staff), row| {
        found.push((network, staff, row.value));
        Ok(())
    })?;
    Ok(found)
}

/// Forget a staff character's observation, finished or not.
pub fn erase(
    tx: &mut impl WriteTransaction,
    network: NetworkId,
    staff: PlayerRef,
) -> Result<(), ApiError> {
    tx.delete(OBSERVATIONS, &(network, staff), None)?;
    Ok(())
}

/// The staff character's current observation, finished ones included.
pub fn load(
    tx: &impl ReadTransaction,
    network: NetworkId,
    staff: PlayerRef,
) -> Result<Option<Observation>, ApiError> {
    Ok(tx
        .get(OBSERVATIONS, &(network, staff))?
        .map(|row| row.value))
}

/// Every unfinished observation of a network.
pub fn running(
    tx: &impl ReadTransaction,
    network: NetworkId,
) -> Result<Vec<(PlayerRef, Observation)>, ApiError> {
    let mut found = Vec::new();
    tx.visit(OBSERVATIONS, |(at, staff), row| {
        if at == network && !row.value.closed() {
            found.push((staff, row.value));
        }
        Ok(())
    })?;
    Ok(found)
}

/// Persist the observation in the caller's transaction.
pub fn save(
    tx: &mut impl WriteTransaction,
    network: NetworkId,
    staff: PlayerRef,
    observation: &Observation,
) -> Result<(), ApiError> {
    tx.put(OBSERVATIONS, &(network, staff), observation, None)?;
    Ok(())
}

/// How long one handoff stage may take before the observation fails.
pub const STAGE_TIMEOUT: Duration = Duration::from_secs(15);
/// How long a restore waits for a previous server that accepts nobody.
pub const HOME_TIMEOUT: Duration = Duration::from_secs(60);
/// Longest observation before the control plane ends it.
pub const MAX_OBSERVATION: Duration = Duration::from_secs(30 * 60);

/// What the staff member asked for.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    /// Invisible spectator camera attached to the target.
    Spectate,
    /// Move the staff character next to the target, hidden from players.
    Teleport,
}

/// Game mode names as the server reports them.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum GameMode {
    /// Survival.
    Survival,
    /// Creative.
    Creative,
    /// Adventure.
    Adventure,
    /// Spectator.
    Spectator,
}

/// The staff character's state before the observation started, reported by
/// the server it was on. Restore uses only this record.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct Snapshot {
    /// Server the staff character was on.
    pub server: InstanceId,
    /// World on that server.
    pub world: String,
    /// Block position, x y z.
    pub position: [f64; 3],
    /// Yaw and pitch in degrees.
    pub rotation: [f32; 2],
    /// Previous game mode.
    pub game_mode: GameMode,
    /// The camera followed the staff character itself.
    pub own_camera: bool,
    /// Other players could see the staff character.
    pub visible: bool,
}

/// Why an observation ended.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    /// The staff member stopped it.
    Ended,
    /// The destination refused the teleport or spectate.
    Rejected,
    /// A stage did not finish in time.
    TimedOut,
    /// Transfer, snapshot or server failure.
    Failed,
    /// The staff character disconnected.
    Disconnected,
    /// The target's session changed during the handoff or the observation.
    TargetMoved,
}

/// Where the observation is.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    /// Waiting for the staff character's server to report the snapshot.
    Snapshotting,
    /// Waiting for the approved transfer of the staff character.
    Transferring,
    /// Waiting for the destination to confirm it is ready.
    AwaitingReady,
    /// Camera and visibility changed after the acknowledgement.
    Active,
    /// Waiting for the server to confirm the snapshot is restored.
    Restoring {
        /// Reason for ending.
        outcome: Outcome,
    },
    /// Finished. Restored is false when nothing had changed yet, or when the
    /// snapshot's server no longer exists.
    Closed {
        /// Reason for ending.
        outcome: Outcome,
        /// The snapshot was restored and confirmed.
        restored: bool,
    },
}

/// Trusted inputs from servers, the proxy and the control plane's clock.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Signal {
    /// The staff character's current server captured its state.
    Snapshot(Snapshot),
    /// Control approved and the proxy completed the staff transfer.
    Transferred {
        /// Server the staff character arrived on.
        server: InstanceId,
    },
    /// The transfer was refused or failed.
    TransferFailed,
    /// The destination prepared the observation for this target session.
    Ready {
        /// Acknowledging server.
        server: InstanceId,
        /// Target session the destination saw.
        target: SessionEpoch,
    },
    /// The destination refused.
    Rejected,
    /// The target's session changed.
    TargetMoved,
    /// The staff member stopped the observation.
    Stop,
    /// The staff character disconnected.
    Disconnected,
    /// The staff character is back online on this server.
    Reconnected {
        /// Server it joined.
        server: InstanceId,
    },
    /// The server restored the snapshot.
    Restored,
    /// The snapshot's server is gone or did not take the character in time.
    /// The character is a normal player on its current server, at its own
    /// place there or at the spawn.
    HomeLost,
    /// Control clock tick.
    Tick,
}

/// Work for the host. Effects run in order.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Effect {
    /// Ask the staff character's server for a [Snapshot].
    CaptureSnapshot {
        /// Server holding the staff character.
        server: InstanceId,
    },
    /// Move the staff character to the target's server.
    Transfer {
        /// Destination.
        server: InstanceId,
    },
    /// Ask the destination to prepare, without changing the camera yet.
    Prepare {
        /// Destination.
        server: InstanceId,
    },
    /// Apply the spectator camera or teleport. Only after `Ready`.
    Apply {
        /// Destination.
        server: InstanceId,
    },
    /// Put the staff character back as the snapshot says, transferring
    /// back first when it is elsewhere.
    Restore(Snapshot),
    /// Tell the staff member. Success only after `Apply`.
    Notify(Notice),
}

/// Staff-facing message.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Notice {
    /// Observation running.
    Started,
    /// Observation over, state restored.
    Restored(Outcome),
    /// Observation never changed anything.
    Cancelled(Outcome),
    /// Observation over, but the previous place is not available.
    HomeLost,
}

/// One step a game server carries out at its tick boundary. Sent only over
/// the authenticated staff channel between the proxy and a managed server.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HostCommand {
    /// Record the staff character's state. Changes nothing.
    Snapshot {
        /// Staff character.
        staff: PlayerId,
    },
    /// The staff character's next login here is an observation, so it starts
    /// as a hidden spectator. False takes that back.
    Expect {
        /// Staff character.
        staff: PlayerId,
        /// Whether the login is still coming.
        expected: bool,
    },
    /// Confirm that both players are loaded here, and record the staff
    /// character's own place. Changes nothing the players can see.
    Ready {
        /// Staff character.
        staff: PlayerId,
        /// Observed player.
        target: PlayerId,
    },
    /// Make the staff character a hidden spectator at the target. Spectate
    /// also attaches the camera.
    Apply {
        /// Staff character.
        staff: PlayerId,
        /// Observed player.
        target: PlayerId,
        /// Spectate or teleport.
        mode: Mode,
    },
    /// Give the staff character its own camera back before it moves away.
    Release {
        /// Staff character.
        staff: PlayerId,
    },
    /// Put the staff character back as the snapshot says.
    Restore {
        /// Staff character.
        staff: PlayerId,
        /// Recorded state.
        snapshot: Snapshot,
        /// False when the recorded place is given up: make the character a
        /// normal player of this server, at its own place or at the spawn.
        place: bool,
    },
}

/// Answer to a [HostCommand].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HostReply {
    /// Recorded state, or none while the character is not loaded here.
    Snapshot(Option<Snapshot>),
    /// Whether the step was carried out. False means nothing changed.
    Done(bool),
}

/// Persisted observation. Keyed by the staff account.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct Observation {
    /// Spectate or teleport.
    pub mode: Mode,
    /// Observed player.
    pub player: PlayerRef,
    /// Target session selected by the staff member.
    pub target: SessionEpoch,
    /// Server of that session.
    pub destination: InstanceId,
    /// Server the staff character was on at the start.
    pub origin: InstanceId,
    /// State before the start. Present from the first change on.
    pub snapshot: Option<Snapshot>,
    /// Current stage.
    pub stage: Stage,
    /// When the current stage started.
    pub since: Timestamp,
    /// When the observation started.
    pub started: Timestamp,
    /// The staff character's server changed during the handoff.
    pub moved: bool,
    /// When restoring could begin: the end of the observation, or a later
    /// reconnect. A repeated restore does not move it.
    #[serde(default)]
    pub ended: Option<Timestamp>,
}

impl Observation {
    /// A requested observation. Returns the first effect.
    pub fn start(
        mode: Mode,
        player: PlayerRef,
        origin: InstanceId,
        target: SessionEpoch,
        destination: InstanceId,
        now: Timestamp,
    ) -> (Self, Vec<Effect>) {
        let observation = Self {
            mode,
            player,
            target,
            destination,
            origin,
            snapshot: None,
            stage: Stage::Snapshotting,
            since: now,
            started: now,
            moved: false,
            ended: None,
        };
        (
            observation,
            vec![Effect::CaptureSnapshot { server: origin }],
        )
    }

    /// Outstanding work for the current stage. A host that restarts, or a
    /// server that missed a request, derives its next step from this alone.
    pub fn pending(&self) -> Option<Effect> {
        match &self.stage {
            Stage::Snapshotting => Some(Effect::CaptureSnapshot {
                server: self.origin,
            }),
            Stage::Transferring => Some(Effect::Transfer {
                server: self.destination,
            }),
            Stage::AwaitingReady => Some(Effect::Prepare {
                server: self.destination,
            }),
            Stage::Restoring { .. } => self.snapshot.clone().map(Effect::Restore),
            Stage::Active | Stage::Closed { .. } => None,
        }
    }

    /// Finished observations accept no further signals.
    pub fn closed(&self) -> bool {
        matches!(self.stage, Stage::Closed { .. })
    }

    /// The camera or position currently differs from the snapshot.
    pub fn applied(&self) -> bool {
        matches!(self.stage, Stage::Active)
    }

    fn enter(&mut self, stage: Stage, now: Timestamp) {
        self.stage = stage;
        self.since = now;
    }

    /// Restoring has waited so long that the recorded server may be given up
    /// if it still accepts nobody.
    pub fn stranded(&self, now: Timestamp) -> bool {
        self.ended
            .and_then(|at| now.duration_since(at))
            .is_some_and(|age| age >= HOME_TIMEOUT)
    }

    /// The current stage has used up its time.
    pub fn expired(&self, now: Timestamp) -> bool {
        let limit = match self.stage {
            Stage::Active => MAX_OBSERVATION,
            _ => STAGE_TIMEOUT,
        };
        now.duration_since(self.since)
            .is_some_and(|elapsed| elapsed >= limit)
    }

    // End the observation. Restore whenever the staff character may have
    // changed: after the snapshot, any transfer or prepare can have moved it.
    fn finish(&mut self, outcome: Outcome, now: Timestamp) -> Vec<Effect> {
        self.ended = Some(now);
        match self.snapshot.clone() {
            Some(snapshot) => {
                self.enter(Stage::Restoring { outcome }, now);
                vec![Effect::Restore(snapshot)]
            }
            None => {
                self.enter(
                    Stage::Closed {
                        outcome,
                        restored: false,
                    },
                    now,
                );
                vec![Effect::Notify(Notice::Cancelled(outcome))]
            }
        }
    }

    /// Apply one trusted signal. Unexpected signals change nothing.
    pub fn step(&mut self, signal: Signal, now: Timestamp) -> Vec<Effect> {
        if self.closed() {
            return Vec::new();
        }
        if let Stage::Restoring { outcome } = self.stage {
            return match signal {
                Signal::Restored => {
                    self.enter(
                        Stage::Closed {
                            outcome,
                            restored: true,
                        },
                        now,
                    );
                    vec![Effect::Notify(Notice::Restored(outcome))]
                }
                Signal::HomeLost => {
                    self.enter(
                        Stage::Closed {
                            outcome,
                            restored: false,
                        },
                        now,
                    );
                    vec![Effect::Notify(Notice::HomeLost)]
                }
                // A reconnect or a lost restore repeats it from the snapshot.
                // While the character was offline nothing could be tried.
                Signal::Reconnected { .. } => {
                    self.ended = Some(now);
                    self.snapshot
                        .clone()
                        .map_or_else(Vec::new, |snapshot| vec![Effect::Restore(snapshot)])
                }
                Signal::Tick if self.expired(now) => {
                    self.since = now;
                    self.snapshot
                        .clone()
                        .map_or_else(Vec::new, |snapshot| vec![Effect::Restore(snapshot)])
                }
                _ => Vec::new(),
            };
        }
        match signal {
            Signal::Stop => self.finish(Outcome::Ended, now),
            Signal::Disconnected => self.finish(Outcome::Disconnected, now),
            Signal::TargetMoved => self.finish(Outcome::TargetMoved, now),
            Signal::Rejected => self.finish(Outcome::Rejected, now),
            Signal::TransferFailed => self.finish(Outcome::Failed, now),
            Signal::Tick if self.expired(now) => {
                let outcome = if self.applied() {
                    Outcome::Ended
                } else {
                    Outcome::TimedOut
                };
                self.finish(outcome, now)
            }
            // A reconnect during the handoff ends it: the camera never moved
            // and the staff character goes back to the snapshot.
            Signal::Reconnected { .. } => self.finish(Outcome::Disconnected, now),
            Signal::Snapshot(snapshot) if self.stage == Stage::Snapshotting => {
                if snapshot.server != self.origin {
                    return self.finish(Outcome::Failed, now);
                }
                self.snapshot = Some(snapshot);
                if self.origin == self.destination {
                    self.enter(Stage::AwaitingReady, now);
                    vec![Effect::Prepare {
                        server: self.destination,
                    }]
                } else {
                    self.enter(Stage::Transferring, now);
                    vec![Effect::Transfer {
                        server: self.destination,
                    }]
                }
            }
            Signal::Transferred { server } if self.stage == Stage::Transferring => {
                if server != self.destination {
                    self.moved = true;
                    return self.finish(Outcome::Failed, now);
                }
                self.moved = true;
                self.enter(Stage::AwaitingReady, now);
                vec![Effect::Prepare { server }]
            }
            Signal::Ready { server, target } if self.stage == Stage::AwaitingReady => {
                if server != self.destination {
                    return self.finish(Outcome::Failed, now);
                }
                if target != self.target {
                    return self.finish(Outcome::TargetMoved, now);
                }
                self.enter(Stage::Active, now);
                vec![Effect::Apply { server }, Effect::Notify(Notice::Started)]
            }
            _ => Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(seconds: u64) -> Timestamp {
        "2026-01-01T00:00:00Z"
            .parse::<Timestamp>()
            .unwrap()
            .checked_add(Duration::from_secs(seconds))
            .unwrap()
    }

    fn snapshot(server: InstanceId) -> Snapshot {
        Snapshot {
            server,
            world: "lobby".into(),
            position: [1.5, 64.0, -3.5],
            rotation: [90.0, 10.0],
            game_mode: GameMode::Adventure,
            own_camera: true,
            visible: true,
        }
    }

    struct Run {
        observation: Observation,
        effects: Vec<Effect>,
        origin: InstanceId,
        destination: InstanceId,
        target: SessionEpoch,
    }

    impl Run {
        fn new(cross: bool) -> Self {
            let origin = InstanceId::generate();
            let destination = if cross {
                InstanceId::generate()
            } else {
                origin
            };
            let target = SessionEpoch::generate();
            let (observation, effects) = Observation::start(
                Mode::Spectate,
                PlayerRef::generate(),
                origin,
                target,
                destination,
                at(0),
            );
            Self {
                observation,
                effects,
                origin,
                destination,
                target,
            }
        }

        fn send(&mut self, signal: Signal, seconds: u64) -> Vec<Effect> {
            let effects = self.observation.step(signal, at(seconds));
            self.effects.extend(effects.clone());
            effects
        }

        fn premature(&self) -> bool {
            // Any camera change or success notice before the acknowledgement.
            let ready = self
                .effects
                .iter()
                .position(|e| matches!(e, Effect::Apply { .. }));
            let notice = self
                .effects
                .iter()
                .position(|e| *e == Effect::Notify(Notice::Started));
            notice.is_some() && (ready.is_none() || notice < ready)
        }
    }

    #[test]
    fn a_cross_server_spectate_applies_only_after_the_destination_acknowledged() {
        let mut run = Run::new(true);
        assert_eq!(
            run.effects,
            [Effect::CaptureSnapshot { server: run.origin }]
        );
        assert_eq!(
            run.send(
                Signal::Ready {
                    server: run.destination,
                    target: run.target
                },
                1
            ),
            []
        );
        let taken = snapshot(run.origin);
        assert_eq!(
            run.send(Signal::Snapshot(taken.clone()), 1),
            [Effect::Transfer {
                server: run.destination
            }]
        );
        assert_eq!(
            run.send(
                Signal::Transferred {
                    server: run.destination
                },
                2
            ),
            [Effect::Prepare {
                server: run.destination
            }]
        );
        assert!(!run.observation.applied());
        let ready = Signal::Ready {
            server: run.destination,
            target: run.target,
        };
        assert_eq!(
            run.send(ready, 3),
            [
                Effect::Apply {
                    server: run.destination
                },
                Effect::Notify(Notice::Started)
            ]
        );
        assert!(!run.premature());
        assert_eq!(run.send(Signal::Stop, 10), [Effect::Restore(taken)]);
        assert_eq!(
            run.send(Signal::Restored, 11),
            [Effect::Notify(Notice::Restored(Outcome::Ended))]
        );
        assert_eq!(
            run.observation.stage,
            Stage::Closed {
                outcome: Outcome::Ended,
                restored: true
            }
        );
        assert_eq!(run.send(Signal::Stop, 12), []);
    }

    #[test]
    fn every_interruption_after_the_snapshot_restores_it_and_never_shows_success() {
        type Interrupt = fn(&Run) -> Signal;
        let interrupts: [(&str, Interrupt, Outcome); 6] = [
            (
                "disconnect",
                |_| Signal::Disconnected,
                Outcome::Disconnected,
            ),
            ("reject", |_| Signal::Rejected, Outcome::Rejected),
            (
                "target moved",
                |_| Signal::TargetMoved,
                Outcome::TargetMoved,
            ),
            (
                "transfer failure",
                |_| Signal::TransferFailed,
                Outcome::Failed,
            ),
            ("stop", |_| Signal::Stop, Outcome::Ended),
            (
                "reconnect",
                |run| Signal::Reconnected { server: run.origin },
                Outcome::Disconnected,
            ),
        ];
        // Stage reached before the interruption: snapshot taken, then transferred and preparing.
        for stage in 0..2 {
            for (name, interrupt, outcome) in interrupts {
                let mut run = Run::new(true);
                let taken = snapshot(run.origin);
                run.send(Signal::Snapshot(taken.clone()), 1);
                if stage >= 1 {
                    run.send(
                        Signal::Transferred {
                            server: run.destination,
                        },
                        2,
                    );
                }
                let signal = interrupt(&run);
                assert_eq!(
                    run.send(signal, 3),
                    [Effect::Restore(taken.clone())],
                    "{name} at stage {stage}"
                );
                assert_eq!(run.observation.stage, Stage::Restoring { outcome });
                // A late acknowledgement cannot apply the camera any more.
                let late = Signal::Ready {
                    server: run.destination,
                    target: run.target,
                };
                assert_eq!(run.send(late, 4), []);
                // A reconnect while restoring repeats the restore.
                assert_eq!(
                    run.send(
                        Signal::Reconnected {
                            server: run.destination
                        },
                        5
                    ),
                    [Effect::Restore(taken.clone())]
                );
                run.send(Signal::Restored, 6);
                assert_eq!(
                    run.observation.stage,
                    Stage::Closed {
                        outcome,
                        restored: true
                    }
                );
                assert!(
                    !run.effects
                        .iter()
                        .any(|e| matches!(e, Effect::Apply { .. }))
                );
                assert!(!run.premature());
            }
        }
    }

    #[test]
    fn timeouts_and_wrong_acknowledgements_end_the_handoff_without_a_camera_change() {
        // Before the snapshot there is nothing to restore.
        let mut run = Run::new(true);
        assert_eq!(run.send(Signal::Tick, 5), []);
        assert_eq!(
            run.send(Signal::Tick, 15),
            [Effect::Notify(Notice::Cancelled(Outcome::TimedOut))]
        );
        assert_eq!(
            run.observation.stage,
            Stage::Closed {
                outcome: Outcome::TimedOut,
                restored: false
            }
        );

        // A delayed destination times out and restores.
        let mut run = Run::new(true);
        let taken = snapshot(run.origin);
        run.send(Signal::Snapshot(taken.clone()), 1);
        run.send(
            Signal::Transferred {
                server: run.destination,
            },
            2,
        );
        assert_eq!(run.send(Signal::Tick, 16), []);
        assert_eq!(run.send(Signal::Tick, 17), [Effect::Restore(taken.clone())]);
        // An unconfirmed restore is repeated on the clock.
        assert_eq!(run.send(Signal::Tick, 40), [Effect::Restore(taken.clone())]);

        // A target transfer during the handoff shows up as a stale epoch.
        let mut run = Run::new(true);
        run.send(Signal::Snapshot(snapshot(run.origin)), 1);
        run.send(
            Signal::Transferred {
                server: run.destination,
            },
            2,
        );
        let stale = Signal::Ready {
            server: run.destination,
            target: SessionEpoch::generate(),
        };
        run.send(stale, 3);
        assert_eq!(
            run.observation.stage,
            Stage::Restoring {
                outcome: Outcome::TargetMoved
            }
        );

        // Acknowledgement from the wrong server, or a snapshot from elsewhere.
        let mut run = Run::new(true);
        run.send(Signal::Snapshot(snapshot(run.origin)), 1);
        run.send(
            Signal::Transferred {
                server: run.destination,
            },
            2,
        );
        run.send(
            Signal::Ready {
                server: run.origin,
                target: run.target,
            },
            3,
        );
        assert_eq!(
            run.observation.stage,
            Stage::Restoring {
                outcome: Outcome::Failed
            }
        );
        let mut run = Run::new(false);
        run.send(Signal::Snapshot(snapshot(InstanceId::generate())), 1);
        assert!(run.observation.closed());
        assert!(
            !run.effects
                .iter()
                .any(|e| matches!(e, Effect::Apply { .. }))
        );
    }

    #[test]
    fn the_way_home_gets_its_full_time_after_a_long_absence() {
        let mut run = Run::new(true);
        run.send(Signal::Snapshot(snapshot(run.origin)), 1);
        run.send(Signal::Disconnected, 10);
        run.send(
            Signal::Reconnected {
                server: run.destination,
            },
            310,
        );
        assert!(!run.observation.stranded(at(311)));
        // A repeated restore does not extend it.
        run.send(Signal::Tick, 340);
        assert!(!run.observation.stranded(at(369)));
        assert!(run.observation.stranded(at(370)));

        // Without an absence it counts from the end.
        let mut run = Run::new(true);
        run.send(Signal::Snapshot(snapshot(run.origin)), 1);
        run.send(Signal::Stop, 10);
        assert!(!run.observation.stranded(at(69)));
        assert!(run.observation.stranded(at(70)));
    }

    #[test]
    fn a_same_server_teleport_skips_the_transfer_and_survives_persistence() {
        let mut run = Run::new(false);
        run.send(Signal::Snapshot(snapshot(run.origin)), 1);
        assert_eq!(run.observation.stage, Stage::AwaitingReady);
        assert_eq!(
            run.observation.pending(),
            Some(Effect::Prepare { server: run.origin })
        );
        let stored = serde_json::to_vec(&run.observation).unwrap();
        let mut restored: Observation = serde_json::from_slice(&stored).unwrap();
        assert_eq!(restored, run.observation);
        let effects = restored.step(
            Signal::Ready {
                server: run.destination,
                target: run.target,
            },
            at(2),
        );
        assert_eq!(effects[0], Effect::Apply { server: run.origin });
        // The observation itself is bounded.
        assert_eq!(restored.step(Signal::Tick, at(2 + 30 * 60)).len(), 1);
        assert_eq!(
            restored.stage,
            Stage::Restoring {
                outcome: Outcome::Ended
            }
        );
    }
}
