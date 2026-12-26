//! One outstanding development command per instance generation. A fresh
//! report confirms completion before the next change can replace it.

use atoll_observe::{MAX_PROFILE_SECONDS, TickProfile};
use atoll_store::{BlobId, ReadTransaction, Store};
use atoll_types::{ApiError, GroupId, Impact, InstanceId, NetworkId, Timestamp};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::{
    Assignment, Boundary, Change, Desired, GroupKind, Intent, ListInstances, Prepared, Query,
    conflict, forbidden, invalid, missing, repository::Snapshot,
};

/// Capability announced by a server that accepts development commands.
pub const DEV_CAPABILITY: &str = "dev_debug";

/// Bound the development viewer list in a runtime sample.
pub const MAX_DEV_VIEWERS: usize = 256;

/// A live guest round. A match number alone survives a reset or restart.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DevRound {
    /// Arena slot on this process.
    pub match_id: u32,
    /// Monotonic round number within this match.
    pub round: u32,
    /// Component currently playing the round.
    #[schemars(with = "String")]
    pub build: BlobId,
}

/// State approved for a destructive restart.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DevRestart {
    /// Live guest reviewed by staff.
    pub guest: DevRound,
    /// Completed resets of the arena slot.
    pub resets: u64,
    /// Occupancy shown in the plan.
    pub players: u32,
}

impl crate::RuntimeReport {
    /// Resolve a live development round and its matching arena observation.
    pub fn dev_restart(&self, id: u32) -> Option<DevRestart> {
        let slot = self
            .arena
            .as_ref()?
            .matches
            .iter()
            .find(|m| m.id == id && m.state == "running")?;
        let guest = self
            .dev
            .as_ref()?
            .rounds
            .iter()
            .find(|g| g.match_id == id)?;
        Some(DevRestart {
            guest: *guest,
            resets: slot.resets,
            players: slot.players,
        })
    }
}

/// Generation-local result. The observed sequence starts at zero.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DevReport {
    /// Last completed command, even when validation refused it.
    pub sequence: u64,
    /// Whether that command succeeded.
    pub accepted: bool,
    /// Component digest in use for new matches.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build: Option<String>,
    /// Active rounds eligible for review. A busy host may omit this sample.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rounds: Vec<DevRound>,
    /// Connection numbers for the current Java logins, visible to debug staff.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub viewers: Vec<i32>,
    /// Current or most recently completed capture, available through dev.profile.get.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<TickProfile>,
}

/// Typed controls. No arbitrary console input, file names or component bytes.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum DevAction {
    /// Change the diagnostics of one connected viewer.
    Overlay {
        /// Entity number of this login on the assigned process.
        connection: i32,
        /// Clear the overlay when false.
        enabled: bool,
    },
    /// Capture completed ticks for at most a minute.
    Start {
        /// Wall-clock duration in seconds.
        seconds: u32,
    },
    /// Finish sampling early and retain the result.
    Stop,
    /// Validate a staged replacement. Only game.reload can submit this action.
    Reload {
        /// Component digest.
        #[schemars(with = "String")]
        build: BlobId,
        /// Game manifest digest.
        #[schemars(with = "String")]
        manifest: BlobId,
        /// Explicitly restart only this reviewed round.
        restart: Option<DevRestart>,
    },
}

/// A committed operation bound to one server lifetime.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DevCommand {
    /// Assigned replica.
    pub instance_id: InstanceId,
    /// Process lifetime.
    pub generation: u64,
    /// One-based command number.
    pub sequence: u64,
    /// Exact requested action.
    pub action: DevAction,
}

/// Keep only a generation and sequence after an overlay has been delivered.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub(crate) enum DevDelivery {
    Pending(DevCommand),
    Acknowledged { generation: u64, sequence: u64 },
}

impl Desired {
    pub(crate) fn dev_command(&self, a: &Assignment) -> Option<DevCommand> {
        match self.dev_commands.get(&a.id)? {
            DevDelivery::Pending(command)
                if a.intent == Intent::Run && command.generation == a.generation =>
            {
                Some(*command)
            }
            _ => None,
        }
    }

    fn dev_sequence(&self, a: &Assignment) -> u64 {
        match self.dev_commands.get(&a.id) {
            Some(DevDelivery::Acknowledged {
                generation,
                sequence,
            }) if *generation == a.generation => *sequence,
            _ => self.dev_command(a).map_or(0, |command| command.sequence),
        }
    }

    pub(crate) fn acknowledge_overlay(&mut self, sample: &crate::InstanceHealth) -> bool {
        let Some(delivery) = self.dev_commands.get_mut(&sample.instance_id) else {
            return false;
        };
        let DevDelivery::Pending(command) = *delivery else {
            return false;
        };
        if matches!(command.action, DevAction::Overlay { .. })
            && sample.generation == command.generation
            && sample
                .runtime
                .as_ref()
                .and_then(|r| r.dev.as_ref())
                .is_some_and(|d| d.sequence == command.sequence)
        {
            *delivery = DevDelivery::Acknowledged {
                generation: command.generation,
                sequence: command.sequence,
            };
            return true;
        }
        false
    }
}

/// A particular lifetime of a dev server.
#[derive(Clone, Copy, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DevTarget {
    /// Network containing the deployment.
    pub network_id: NetworkId,
    /// Development group.
    pub group_id: GroupId,
    /// Instance from instance.list.
    pub instance_id: InstanceId,
    /// Current process generation.
    pub generation: u64,
}

impl DevTarget {
    fn current(
        self,
        tx: &impl ReadTransaction,
        scope: Boundary,
        now: Timestamp,
    ) -> Result<(Snapshot, crate::Instance), ApiError> {
        scope.group(self.network_id, self.group_id)?;
        let s = Snapshot::load(tx, self.network_id)?;
        let group = s.desired.group(self.group_id)?;
        s.desired.check_dev_environment(group)?;
        if group.kind != GroupKind::Dev {
            return Err(forbidden());
        }
        let instance = ListInstances {
            network_id: self.network_id,
            group_id: Some(self.group_id),
        }
        .project_snapshot(tx, &s, now, false, std::convert::identity)?
        .into_iter()
        .find(|i| i.assignment.id == self.instance_id)
        .ok_or_else(|| missing("Unknown development instance"))?;
        if instance.assignment.generation != self.generation || instance.retiring {
            return Err(conflict("Select the current development session"));
        }
        if !instance
            .serving_runtime(now)
            .is_some_and(|r| r.capabilities.contains(DEV_CAPABILITY) && r.dev.is_some())
        {
            return Err(conflict("Wait for a ready development server"));
        }
        Ok((s, instance))
    }

    fn request(self, action: DevAction) -> DevRequest {
        DevRequest {
            network_id: self.network_id,
            group_id: self.group_id,
            instance_id: self.instance_id,
            generation: self.generation,
            action,
        }
    }
}

impl Query for DevTarget {
    type Output = DevReport;

    fn query(&self, tx: &impl ReadTransaction, scope: Boundary) -> Result<DevReport, ApiError> {
        self.current(tx, scope, Timestamp::now())?
            .1
            .runtime
            .and_then(|r| r.dev)
            .ok_or_else(|| conflict("No development report yet"))
    }
}

/// Internal request after the registry has checked the action's own grant.
/// Untrusted callers can never choose between actions by changing a tag.
#[derive(Serialize, Deserialize, JsonSchema)]
pub struct DevRequest {
    /// Owning network.
    pub network_id: NetworkId,
    /// Owning group.
    pub group_id: GroupId,
    /// Assigned server.
    pub instance_id: InstanceId,
    /// Current generation.
    pub generation: u64,
    /// Authorized operation.
    pub action: DevAction,
}

impl Change for DevRequest {
    type Output = DevCommand;

    fn preview(
        &self,
        tx: &impl ReadTransaction,
        _: &Store,
        scope: Boundary,
        now: Timestamp,
    ) -> Result<Prepared<DevCommand>, ApiError> {
        let target = DevTarget {
            network_id: self.network_id,
            group_id: self.group_id,
            instance_id: self.instance_id,
            generation: self.generation,
        };
        let (mut s, instance) = target.current(tx, scope, now)?;
        let runtime = instance
            .runtime
            .ok_or_else(|| conflict("Missing server report"))?;
        let dev = runtime
            .dev
            .as_ref()
            .ok_or_else(|| conflict("Missing development report"))?;
        let previous = s.desired.dev_sequence(&instance.assignment);
        if dev.sequence != previous {
            return Err(conflict("Wait for the previous command in dev.profile.get"));
        }
        let mut impact = Impact::default();
        match self.action {
            DevAction::Overlay { connection, .. } if !dev.viewers.contains(&connection) => {
                return Err(conflict("Select a current connection from dev.profile.get"));
            }
            DevAction::Start { seconds } if !(1..=MAX_PROFILE_SECONDS).contains(&seconds) => {
                return Err(invalid("seconds", "Choose a duration from 1 to 60 seconds"));
            }
            DevAction::Start { .. } if dev.profile.as_ref().is_some_and(|p| p.active) => {
                return Err(conflict("Stop the current capture first"));
            }
            DevAction::Reload { restart, .. } => {
                if dev.build.is_none() {
                    return Err(conflict("Start a development server with a game first"));
                }
                // The override ends with its process, so do not accept one
                // on a server that a rollout already replaces.
                let group = s.desired.group(self.group_id)?;
                if group
                    .rollout
                    .as_ref()
                    .is_some_and(|rollout| rollout.replaces(&instance.assignment))
                {
                    return Err(conflict(
                        "A rollout is replacing this server. Reload the game on the new server when instance.list shows it ready",
                    ));
                }
                if let Some(review) = restart {
                    let id = review.guest.match_id;
                    if crate::queues::load(tx, self.network_id)?.protected(
                        self.instance_id,
                        self.generation,
                        Some(id),
                    ) {
                        return Err(conflict("The match allocator owns this round"));
                    }
                    let ack = runtime
                        .arena
                        .as_ref()
                        .and_then(|a| a.last_command)
                        .map_or(0, |a| a.sequence);
                    if runtime.dev_restart(id) != Some(review)
                        || s.desired
                            .arena_command(&instance.assignment)
                            .is_some_and(|c| c.sequence != ack)
                    {
                        return Err(conflict("Review the current running round again"));
                    }
                    impact.approvals.push("ops.production".into());
                    impact.affected_players = Some(u64::from(review.players));
                    impact.warnings.push(format!(
                        "Restarting match {id} aborts round {} for {} players. The previous guest state cannot be recovered.",
                        review.guest.round, review.players
                    ));
                }
            }
            _ => {}
        }
        let command = DevCommand {
            instance_id: self.instance_id,
            generation: self.generation,
            sequence: previous
                .checked_add(1)
                .ok_or_else(|| conflict("Command sequence exhausted"))?,
            action: self.action,
        };
        s.desired
            .dev_commands
            .insert(self.instance_id, DevDelivery::Pending(command));
        s.dirty = true;
        Ok(s.prepare(command, Impact {
            resources: vec![self.instance_id.to_string()],
            changes: json!({"development": command}),
            recovery: vec!["Check sequence and accepted in dev.profile.get. A stopped server forgets its diagnostics and live build overrides.".into()],
            ..impact
        }))
    }
}

/// Show or clear one viewer's diagnostic display.
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DevOverlay {
    /// Current development session.
    #[serde(flatten)]
    pub target: DevTarget,
    /// Current Java connection number from dev.profile.get.
    pub connection: i32,
    /// Show diagnostics until disabled or the viewer disconnects.
    pub enabled: bool,
}

/// Start a bounded development capture.
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct StartProfile {
    /// Current development session.
    #[serde(flatten)]
    pub target: DevTarget,
    /// Requested wall-clock duration.
    #[schemars(range(min = 1, max = 60))]
    pub seconds: u32,
}

impl Change for DevOverlay {
    type Output = DevCommand;
    const PERSON: bool = true;

    fn preview(
        &self,
        tx: &impl ReadTransaction,
        store: &Store,
        scope: Boundary,
        now: Timestamp,
    ) -> Result<Prepared<DevCommand>, ApiError> {
        self.target
            .request(DevAction::Overlay {
                connection: self.connection,
                enabled: self.enabled,
            })
            .preview(tx, store, scope, now)
    }
}

impl Change for StartProfile {
    type Output = DevCommand;
    const PERSON: bool = true;

    fn preview(
        &self,
        tx: &impl ReadTransaction,
        store: &Store,
        scope: Boundary,
        now: Timestamp,
    ) -> Result<Prepared<DevCommand>, ApiError> {
        self.target
            .request(DevAction::Start {
                seconds: self.seconds,
            })
            .preview(tx, store, scope, now)
    }
}

impl Change for DevTarget {
    type Output = DevCommand;
    const PERSON: bool = true;

    fn preview(
        &self,
        tx: &impl ReadTransaction,
        store: &Store,
        scope: Boundary,
        now: Timestamp,
    ) -> Result<Prepared<DevCommand>, ApiError> {
        self.request(DevAction::Stop).preview(tx, store, scope, now)
    }
}
