//! One outstanding command per generation. Polling repeats a command until
//! its acknowledgement arrives. No operator input is interpreted as a path.

use atoll_store::{BlobId, ReadTransaction, Storage, Store};
use atoll_types::{ApiError, GroupId, Impact, InstanceId, NetworkId, Timestamp};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::{
    Assignment, Boundary, Change, Desired, GroupKind, Intent, ListInstances, Prepared, conflict,
    missing, repository::Snapshot,
};

/// An arena operation on one assigned process. Creation uses the empty template.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum ArenaAction {
    /// Allocate an empty, disposable match at the assigned template revision.
    Create {
        /// Instance template revision.
        revision: u64,
    },
    /// Start after the complete roster has arrived.
    Start {
        /// Generation-local match number.
        match_id: u32,
    },
    /// Discard this round and reopen the same template.
    Reset {
        /// Instance-local match number.
        match_id: u32,
    },
    /// Retire the match and release the slot.
    Close {
        /// Instance-local match number.
        match_id: u32,
    },
    /// Resolve the development server's current default at assignment.
    DefaultGame {
        /// Instance-local match number.
        match_id: u32,
    },
    /// Run a game build in the match from its next safe point: at once
    /// between rounds, otherwise when the current round ends.
    Game {
        /// Instance-local match number.
        match_id: u32,
        /// BLAKE3 digest of the game component.
        #[schemars(with = "String", regex(pattern = "^[0-9a-f]{64}$"))]
        build: BlobId,
    },
}

/// A bounded instruction delivered only to the assigned process lifetime.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ArenaCommand {
    /// Target process.
    pub instance_id: InstanceId,
    /// Expected process lifetime.
    pub generation: u64,
    /// One-based and increasing within this lifetime.
    pub sequence: u64,
    /// Validated operation.
    pub action: ArenaAction,
}

/// Last completed command. Errors are deliberately coarse so paths stay private.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ArenaAck {
    /// Sequence of the accepted operation.
    pub sequence: u64,
    /// Created, reset or closed match number. Absent if the operation failed.
    pub match_id: Option<u32>,
}

/// Open an empty match using the assigned arena's template revision.
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CreateMatch {
    /// Owning network.
    pub network_id: NetworkId,
    /// Parent group.
    pub group_id: GroupId,
    /// Assigned arena.
    pub instance_id: InstanceId,
    /// Current process generation.
    pub generation: u64,
}

/// Reset or close one match of a particular generation.
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct UpdateMatch<const CLOSE: bool> {
    /// Owning network.
    pub network_id: NetworkId,
    /// Parent group.
    pub group_id: GroupId,
    /// Assigned arena.
    pub instance_id: InstanceId,
    /// Current process generation.
    pub generation: u64,
    /// Current match number from instance.list.
    pub match_id: u32,
}

/// Run a staged game build in one match of a particular generation.
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AssignMatchGame {
    /// Owning network.
    pub network_id: NetworkId,
    /// Parent group.
    pub group_id: GroupId,
    /// Assigned arena.
    pub instance_id: InstanceId,
    /// Current process generation.
    pub generation: u64,
    /// Current match number from instance.list.
    pub match_id: u32,
    /// Exact staged component digest. Omit only to select the current development default.
    #[schemars(with = "Option<String>", regex(pattern = "^[0-9a-f]{64}$"))]
    pub build: Option<BlobId>,
}

/// A change to an existing match.
#[derive(Clone, Copy)]
enum Update {
    Reset,
    Close,
    Game(Option<BlobId>),
}

impl Desired {
    pub(crate) fn arena_command(&self, assignment: &Assignment) -> Option<ArenaCommand> {
        self.arena_commands
            .get(&assignment.id)
            .copied()
            .filter(|command| {
                assignment.intent == Intent::Run && command.generation == assignment.generation
            })
    }
}

impl CreateMatch {
    fn prepare(
        &self,
        tx: &impl ReadTransaction,
        scope: Boundary,
        now: Timestamp,
        update: Option<(u32, Update)>,
    ) -> Result<Prepared<ArenaCommand>, ApiError> {
        scope.group(self.network_id, self.group_id)?;
        let mut s = Snapshot::load(tx, self.network_id)?;
        if crate::queues::load(tx, self.network_id)?.protected(
            self.instance_id,
            self.generation,
            update.map(|(slot, _)| slot),
        ) {
            return Err(conflict(
                "Match allocator owns the slot or pending arena command",
            ));
        }
        let instance = ListInstances {
            network_id: self.network_id,
            group_id: Some(self.group_id),
        }
        .project_snapshot(tx, &s, now, false, std::convert::identity)?
        .into_iter()
        .find(|i| i.assignment.id == self.instance_id)
        .ok_or_else(|| missing("Unknown arena instance"))?;
        let a = &instance.assignment;
        if a.generation != self.generation {
            return Err(conflict("The instance restarted. Reload the match list"));
        }
        let manifest = crate::maps::assigned_manifest(tx, &s.desired, a)?;
        if !matches!(manifest.check_profile()?, GroupKind::Arena | GroupKind::Dev) {
            return Err(conflict("Choose an arena template"));
        }
        let runtime = instance
            .serving_runtime(now)
            .ok_or_else(|| conflict("A current accepting runtime report is required"))?;
        if runtime.map != manifest.map {
            return Err(conflict("Wait for the assigned map to be restored"));
        }
        let arena = runtime
            .arena
            .as_ref()
            .filter(|_| runtime.capabilities.contains(ARENA_CAPABILITY))
            .ok_or_else(|| conflict("This runtime does not manage matches"))?;
        let previous = s.desired.arena_command(a).map_or(0, |cmd| cmd.sequence);
        if arena.last_command.map_or(0, |ack| ack.sequence) != previous {
            return Err(conflict(
                "Wait for the previous command to appear in instance.list",
            ));
        }
        let action = if let Some((match_id, update)) = update {
            let current = arena
                .matches
                .iter()
                .find(|m| m.id == match_id)
                .ok_or_else(|| missing("Unknown arena match"))?;
            if current.state == "resetting" {
                return Err(conflict("Wait for the current reset to finish"));
            }
            match update {
                Update::Reset => ArenaAction::Reset { match_id },
                Update::Close => ArenaAction::Close { match_id },
                Update::Game(Some(build)) => ArenaAction::Game { match_id, build },
                Update::Game(None) if manifest.distro == "dev" && manifest.game.is_some() => {
                    ArenaAction::DefaultGame { match_id }
                }
                Update::Game(None) => {
                    return Err(crate::invalid("build", "Choose a staged game build"));
                }
            }
        } else {
            if instance.retiring {
                return Err(conflict("Choose an arena that is not retiring"));
            }
            if arena.free_slots() == 0 || arena.matches.len() >= manifest.capacity.matches as usize
            {
                return Err(conflict("The arena has no declared match slots available"));
            }
            ArenaAction::Create {
                revision: a.revision,
            }
        };
        let command = ArenaCommand {
            instance_id: a.id,
            generation: a.generation,
            sequence: previous
                .checked_add(1)
                .ok_or_else(|| conflict("Command sequence exhausted"))?,
            action,
        };
        let mut impact = Impact {
            resources: vec![a.id.to_string()],
            changes: json!({"arena":command}),
            recovery: vec!["Follow runtime.arena.last_command in instance.list. A discarded round cannot be recovered.".into()],
            ..Impact::default()
        };
        let group = s.desired.group(self.group_id)?;
        if s.desired
            .environments
            .get(&group.environment)
            .is_some_and(|env| env.production)
        {
            impact.approvals.push("ops.production".into());
        }
        s.desired.arena_commands.insert(a.id, command);
        s.dirty = true;
        let mut prepared = s.prepare(command, impact);
        prepared.arena_activity = Some(a.id);
        Ok(prepared)
    }
}

/// Capability negotiated by the managed runtime link for typed arena commands.
pub const ARENA_CAPABILITY: &str = "arena_commands";

impl Change for CreateMatch {
    type Output = ArenaCommand;

    fn preview(
        &self,
        tx: &impl ReadTransaction,
        _: &Store,
        scope: Boundary,
        now: Timestamp,
    ) -> Result<Prepared<Self::Output>, ApiError> {
        self.prepare(tx, scope, now, None)
    }
}

impl<const CLOSE: bool> Change for UpdateMatch<CLOSE> {
    type Output = ArenaCommand;

    fn preview(
        &self,
        tx: &impl ReadTransaction,
        _: &Store,
        scope: Boundary,
        now: Timestamp,
    ) -> Result<Prepared<Self::Output>, ApiError> {
        CreateMatch {
            network_id: self.network_id,
            group_id: self.group_id,
            instance_id: self.instance_id,
            generation: self.generation,
        }
        .prepare(
            tx,
            scope,
            now,
            Some((
                self.match_id,
                if CLOSE { Update::Close } else { Update::Reset },
            )),
        )
    }
}

impl Change for AssignMatchGame {
    type Output = ArenaCommand;

    fn preview(
        &self,
        tx: &impl ReadTransaction,
        store: &Store,
        scope: Boundary,
        now: Timestamp,
    ) -> Result<Prepared<Self::Output>, ApiError> {
        // The arena validates the component itself when it loads the build.
        if let Some(build) = self.build {
            store
                .blobs()
                .verify(build)
                .map_err(|_| missing("Stage the game build in the blob store first"))?;
        }
        CreateMatch {
            network_id: self.network_id,
            group_id: self.group_id,
            instance_id: self.instance_id,
            generation: self.generation,
        }
        .prepare(
            tx,
            scope,
            now,
            Some((self.match_id, Update::Game(self.build))),
        )
    }
}
