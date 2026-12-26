//! Bulk edits of a build project. The host that owns the open worlds computes
//! and writes them behind [`BuildHost`]; the operations here check the caller,
//! plan and admit an edit and report its progress.

mod operations;

use atoll_types::{ApiError, OperationId};
use atoll_world::MapId;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

use crate::Principal;

pub(crate) use operations::register;

/// Outbox topic that starts an admitted run. Its payload is a [`RunRequest`].
/// The host listens to it, so that no edit starts before its audit record is
/// committed.
pub const RUN_TOPIC: &str = "build.run";

/// The payload of [`RUN_TOPIC`].
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct RunRequest {
    /// Run to start.
    pub run: OperationId,
}

/// One branch of a map in the caller's network.
#[derive(Clone, Debug, Eq, Hash, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProjectRef {
    /// The map.
    pub map: MapId,
    /// Its branch.
    #[serde(default = "main_branch")]
    pub branch: String,
}

fn main_branch() -> String {
    "main".into()
}

/// Two opposite corners of a cuboid, both included, as X, Y, Z.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Area {
    /// One corner.
    pub from: [i32; 3],
    /// The opposite corner.
    pub to: [i32; 3],
}

/// How a pasted copy is turned about its origin: mirrored first, then turned.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Placement {
    /// Clockwise quarter turns as seen from above.
    #[schemars(range(min = 0, max = 3))]
    pub turns: u8,
    /// Swap east and west before turning.
    pub mirror: bool,
    /// Do not write the air of the copy.
    pub skip_air: bool,
}

/// One bulk edit. Patterns and masks use the syntax of the builder's guide.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum BuildEdit {
    /// Write a pattern into every block of an area.
    Fill {
        /// Blocks to fill.
        area: Area,
        /// What to write.
        pattern: String,
        /// Only change blocks that match.
        #[serde(default)]
        mask: Option<String>,
    },
    /// Write a pattern into the six faces of an area.
    Outline {
        /// The area.
        area: Area,
        /// What to write.
        pattern: String,
        /// Only change blocks that match.
        #[serde(default)]
        mask: Option<String>,
    },
    /// Replace the inside of an area and keep its outer layers.
    Hollow {
        /// The area.
        area: Area,
        /// Layers that stay.
        #[serde(default = "one")]
        #[schemars(range(min = 1))]
        walls: u32,
        /// What replaces the inside. Air by default.
        #[serde(default)]
        pattern: Option<String>,
    },
    /// Remove the blocks and displays of an area.
    Clear {
        /// The area.
        area: Area,
    },
    /// Copy an area to another place in the same world.
    Copy {
        /// What to copy.
        area: Area,
        /// Where the area's `from` corner goes.
        to: [i32; 3],
        /// Turn and mirror.
        #[serde(default)]
        placement: Placement,
    },
    /// Paste a schematic of the asset library.
    Schematic {
        /// Library path, for example `mynetwork:schematics/tower.schem`.
        asset: String,
        /// Where the schematic's origin goes. Its own offset applies.
        to: [i32; 3],
        /// Turn and mirror.
        #[serde(default)]
        placement: Placement,
    },
}

fn one() -> u32 {
    1
}

/// What a run does.
#[derive(Clone, Debug, PartialEq)]
pub enum BuildAction {
    /// A new edit. `file` holds the schematic of [`BuildEdit::Schematic`].
    Edit {
        /// The edit.
        edit: BuildEdit,
        /// Bytes of the schematic, already looked up in the caller's library.
        file: Option<Arc<Vec<u8>>>,
        /// Seed of random patterns, bound to the plan.
        seed: u64,
    },
    /// Take back one of the caller's own edits.
    Undo(u64),
    /// Repeat an edit that was taken back.
    Redo(u64),
}

/// What a run would do.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Effect {
    /// Affected area. Masked blocks count. Absent for an undo and a redo.
    pub area: Option<[[i32; 3]; 2]>,
    /// Blocks in the area.
    pub volume: u64,
    /// Blocks that change.
    pub blocks: u64,
    /// Displays added or removed.
    pub displays: u64,
    /// Chunks touched.
    pub chunks: u64,
    /// What a copy or schematic loses, and what stays although it was selected.
    pub notes: Vec<String>,
}

/// A checked action.
#[derive(Clone, Debug)]
pub struct PreparedRun {
    /// Names the run that waits for its [`RunRequest`]. An unused one expires.
    /// Absent if the action was only checked.
    pub run: Option<OperationId>,
    /// State of the world it was computed for. Another state refuses it.
    pub revision: String,
    /// What it will do.
    pub effect: Effect,
}

/// A selection as a schematic file.
#[derive(Clone, Debug)]
pub struct ExportedArea {
    /// Compressed Sponge v3 file.
    pub bytes: Vec<u8>,
    /// What the file lacks of the world.
    pub notes: Vec<String>,
}

/// Progress of an admitted run.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum RunState {
    /// Admitted, not started yet.
    Waiting,
    /// Writing.
    Running {
        /// Changes written.
        done: u64,
        /// Changes in total.
        total: u64,
    },
    /// Complete.
    Done {
        /// Number in the caller's history. Absent if nothing had to change.
        number: Option<u64>,
        /// Blocks and displays changed.
        changed: u64,
        /// Places left alone, because somebody changed them meanwhile.
        left: u64,
    },
    /// Cancelled. The world is as it was before.
    Cancelled,
    /// Stopped and taken back.
    Failed {
        /// Why.
        reason: String,
    },
}

/// One of the caller's own edits on a branch.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct HistoryEntry {
    /// Number for undo and redo.
    pub number: u64,
    /// When it was made.
    pub at: atoll_types::Timestamp,
    /// Blocks changed.
    pub blocks: u64,
    /// Displays changed.
    pub displays: u64,
    /// Whether it is taken back at the moment.
    pub undone: bool,
}

/// Grant to see who built what in the projects of a network. Audit grants
/// cannot be held for a network. Like them, this one is only for staff who
/// have signed in: no token and no linked character carries it.
pub const MAPS_AUDIT: &str = "maps.audit";

/// A session whose last save failed.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct LostSession {
    /// Names it for [`atoll_world::MapStore::abandon_session`].
    pub generation: u64,
    /// Folder of its files, relative to the host's data directory.
    pub folder: String,
    /// Whether the files are there. A backup does not hold them.
    pub kept: bool,
    /// When that save began.
    pub at: atoll_types::Timestamp,
}

/// One bulk edit of any builder, as the index keeps it.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct IndexedEdit {
    /// Number in the branch.
    pub number: u64,
    /// Subject ID of the builder.
    pub actor: String,
    /// When it was made.
    pub at: atoll_types::Timestamp,
    /// Two corners of the changed area.
    pub area: Option<[[i32; 3]; 2]>,
    /// Blocks changed.
    pub blocks: u64,
    /// Displays changed.
    pub displays: u64,
    /// Whether it is taken back at the moment.
    pub undone: bool,
    /// Whether a revision of the branch holds it. Otherwise it is in the open
    /// world only. Edits that were lost with a world are not listed.
    pub saved: bool,
}

/// The host of the open build worlds. Every method blocks and expects a
/// blocking worker inside a Tokio runtime. It checks the caller's rights for
/// the project and for every region that an action reaches.
pub trait BuildHost: Send + Sync + 'static {
    /// Check an action and compute its effect. Writes nothing to the world.
    /// With `admit` it waits for its [`RunRequest`] afterwards, and nothing
    /// that the caller does later removes it. If too many wait already, this
    /// one is refused.
    fn prepare(
        &self,
        caller: &Principal,
        project: &ProjectRef,
        action: BuildAction,
        admit: bool,
    ) -> Result<PreparedRun, ApiError>;

    /// Read an area as a schematic with `origin` as its paste origin.
    fn export(
        &self,
        caller: &Principal,
        project: &ProjectRef,
        area: Area,
        origin: [i32; 3],
    ) -> Result<ExportedArea, ApiError>;

    /// The session of this project whose last save failed.
    fn unsaved(&self, caller: &Principal, project: &ProjectRef) -> Result<LostSession, ApiError>;

    /// The caller's own finished edits, oldest first. Opens no world.
    fn history(
        &self,
        caller: &Principal,
        project: &ProjectRef,
    ) -> Result<Vec<HistoryEntry>, ApiError>;

    /// Writer generation of a project's world, if it is open here. With it,
    /// [`atoll_store::edits::current`] tells what the open world holds.
    fn open_generation(&self, scope: &str, project: &ProjectRef) -> Result<Option<u64>, ApiError>;

    /// Whether an admitted run still waits for its start. A host that stops
    /// drops those, and it starts none any more. Does not read the store.
    fn waits(&self, run: OperationId) -> bool;

    /// Progress of one of the caller's own runs.
    fn run(&self, caller: &Principal, run: OperationId) -> Result<RunState, ApiError>;

    /// Stop one of the caller's own runs. Its changes are taken back.
    fn cancel(&self, caller: &Principal, run: OperationId) -> Result<(), ApiError>;
}

/// The service a host attaches to every request.
#[derive(Clone)]
pub struct Builds(pub Arc<dyn BuildHost>);
