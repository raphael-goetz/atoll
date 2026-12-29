//! Writable creative sessions for a trusted host sharing the map catalog.
//! Bind authenticated accounts to verified Java UUIDs before issuing visits.
//! Call Project::evict_idle periodically, including after the last visit.

pub mod apply;
mod bulk;
pub mod edit;
mod furniture;
mod host;
pub mod journal;
mod network;
pub mod syntax;
#[cfg(test)]
mod tests;
mod tools;

use std::{net::SocketAddr, sync::Arc};

use atoll_ops::Principal;
use atoll_pumpkin::{BuildRole, CommandError, EngineError, RunningEngine, SubsystemCapabilities};
use atoll_store::{Storage, Store};
use atoll_world::{WorkspaceGrant, WorldError};
use uuid::Uuid;

pub use atoll_pumpkin::{ForwardingConfig, state_from_name};
pub use host::{Hosting, Project, Slots, UnsavedReason};
pub use network::{
    BuildNetwork, GameEvent, HostedServer, Pending, Players, Settings, UnsavedProject,
};

/// Independent project settings. Terrain capabilities are fixed while the
/// world is open. Install a new profile between sessions.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Physics {
    /// Permit creative flight.
    pub flight: bool,
    /// Builders take ordinary damage.
    pub damage: bool,
    /// Let the sun and weather advance.
    pub environment: bool,
    /// Permit automatic mob spawners.
    pub spawning: bool,
    /// Scheduled and random block updates.
    pub block_ticks: bool,
    /// Redstone behavior requires block updates.
    pub redstone: bool,
    /// Fluid simulation.
    pub fluids: bool,
}

impl Default for Physics {
    fn default() -> Self {
        Self {
            flight: true,
            damage: false,
            environment: false,
            spawning: false,
            block_ticks: false,
            redstone: false,
            fluids: false,
        }
    }
}

/// A session never advertises readiness or a successful save after failure.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The actor has no, or no longer has, the requested authority.
    #[error("build permission denied")]
    Forbidden,
    /// This UUID already has a visit or is still disconnecting.
    #[error("visit already active")]
    Busy,
    /// The shared open failed. A sole host can retry on a new request.
    #[error("build session unavailable")]
    Unavailable,
    /// This host has its fixed number of worlds open.
    #[error("{limit} build projects are open, which is the most this host runs at a time")]
    Full {
        /// The fixed number.
        limit: usize,
    },
    /// The last save of this project failed, and nobody has decided yet what
    /// happens to its files.
    #[error(
        "the last save of this project failed, and an operator has to decide with build.abandon"
    )]
    Unsaved,
    /// The world is close to the largest size that can be saved.
    #[error(
        "this world is close to the largest size that can be saved, so it takes no new edits. Undo still works"
    )]
    WorldFull,
    /// Failed to publish a verified writer receipt.
    #[error("build checkpoint requires recovery")]
    Recovery,
    /// The engine did not write a checkpoint within its time limit.
    #[error("the world did not answer in time")]
    Slow,
    /// Target must be a loaded in-bounds block and the state must be valid.
    #[error("invalid or unloaded block")]
    Block,
    /// A bulk edit was refused before it wrote anything.
    #[error(transparent)]
    Edit(#[from] edit::EditError),
    /// A command was taken back because its audit entry could not be saved.
    #[error("the audit record could not be saved, so the edit was stopped")]
    Audit,
    /// The builder cancelled a bulk edit. The world is as it was before.
    #[error("edit cancelled")]
    Cancelled,
    /// A bulk edit stopped early and was taken back, but some places held
    /// something the edit never wrote. They stay as they are.
    #[error("{cause}; places left alone because they had changed: {}", .conflicts.len())]
    RolledBack {
        /// Why it stopped.
        cause: Box<Error>,
        /// What the rollback left alone.
        conflicts: Vec<edit::Conflict>,
    },
    /// The world holds the whole edit, but the history does not: nobody can
    /// undo it.
    #[error("the edit is in the world but could not be entered into the history: {0}")]
    Unrecorded(Box<Error>),
    /// The history has no such edit, or it is not in a state for this.
    #[error("no such edit to undo or redo")]
    NoSuchEdit,
    /// The edit index failed.
    #[error(transparent)]
    Index(#[from] atoll_store::Error),
    /// A journal record failed.
    #[error(transparent)]
    Record(#[from] atoll_store::BlobError),
    /// Catalog failure.
    #[error(transparent)]
    World(#[from] WorldError),
    /// Host IO failure.
    #[error(transparent)]
    Io(#[from] std::io::Error),
    /// Engine initialization or save failed.
    #[error(transparent)]
    Engine(#[from] EngineError),
    /// Engine cannot accept the command.
    #[error(transparent)]
    Command(#[from] CommandError),
    /// Host worker failed.
    #[error(transparent)]
    Worker(#[from] tokio::task::JoinError),
}

type Result<T> = std::result::Result<T, Error>;

/// Prepare the files of a stopped session for import as a separate map.
/// A pending bulk edit may include only part of the requested changes.
pub fn recovery_archive(world: &std::path::Path) -> Result<tempfile::NamedTempFile> {
    let copy = atoll_pumpkin::copy_build_world(world)?;
    if journal::is_unfinished(copy.path())? {
        return Err(Error::Recovery);
    }
    Ok(atoll_world::anvil_archive(copy.path())?)
}

/// The only dimension that a build session opens.
const OVERWORLD: &str = "minecraft:overworld";

struct Access {
    store: Store,
    principal: Principal,
    grant: WorkspaceGrant,
    physics: Physics,
}

impl Access {
    fn role(&self) -> Option<BuildRole> {
        if !self.principal.allows("maps.read") {
            return None;
        }
        self.store.read(|tx| Ok(self.grant.check(tx)?)).ok()?;
        // Placing a block by hand can change its neighbors across a border.
        // Somebody barred from a region therefore builds with bulk edits only.
        if self.grant.editor() && self.principal.allows("maps.write") {
            Some(BuildRole::Builder {
                flight: self.physics.flight,
                damage: self.physics.damage,
            })
        } else {
            Some(BuildRole::Visitor)
        }
    }

    /// Whether the actor may edit anything here at the moment.
    fn edit(&self) -> Result<()> {
        if self.grant.builder()
            && self.principal.allows("maps.read")
            && self.principal.allows("maps.write")
            && self.store.read(|tx| Ok(self.grant.check(tx)?)).is_ok()
        {
            Ok(())
        } else {
            Err(Error::Forbidden)
        }
    }

    /// Whether no region between two corners bars the actor. The grant is
    /// fixed: a new policy or revision ends it as a whole, which
    /// [`Self::edit`] notices.
    fn reaches(&self, min: [i32; 3], max: [i32; 3]) -> bool {
        self.grant.permits(OVERWORLD, min, max)
    }
}

/// Keep this handle alive for the lifetime of a visit, including login.
/// Dropping it revokes further interactions and releases the visit hold.
pub struct Visit {
    engine: Arc<RunningEngine>,
    roster: Arc<host::Roster>,
    id: Uuid,
    access: Arc<Access>,
    bulk: Arc<bulk::Bulk>,
    furniture: Option<Arc<furniture::Furniture>>,
}

impl Visit {
    /// What a builder should know about the furniture of this map.
    pub(crate) fn notice(&self) -> Option<String> {
        self.furniture.as_ref()?.notice()
    }

    /// Loopback Java listener after the spawn chunk became available.
    pub fn address(&self) -> SocketAddr {
        self.engine.local_addr()
    }

    /// Whether the visitor is in the world, not on the way.
    pub(crate) fn is_online(&self) -> bool {
        self.engine
            .online_players()
            .iter()
            .any(|player| player.uuid == self.id)
    }

    /// The effective engine switches on this session.
    pub fn capabilities(&self) -> SubsystemCapabilities {
        self.engine.capabilities()
    }

    /// A read against the live session, denied on revocation.
    pub fn block(&self, pos: [i32; 3]) -> Result<u16> {
        self.access.role().ok_or(Error::Forbidden)?;
        self.engine.loaded_block_state(pos).ok_or(Error::Block)
    }

    /// Retain the world through an asynchronous edit, even after logout.
    pub fn begin_edit(&self) -> Result<Edit> {
        self.access.edit()?;
        Ok(Edit {
            engine: self.engine.clone(),
            access: self.access.clone(),
            bulk: self.bulk.clone(),
        })
    }
}

impl Drop for Visit {
    fn drop(&mut self) {
        host::lock(&self.roster).remove(&self.id);
    }
}

/// A pending operation keeps the world alive. Permissions are checked again
/// inside the command that actually commits the edit.
pub struct Edit {
    engine: Arc<RunningEngine>,
    access: Arc<Access>,
    bulk: Arc<bulk::Bulk>,
}

impl Edit {
    /// Hold a chunk through a tick-boundary edit. Return the previous state.
    pub async fn set_block(&self, pos: [i32; 3], state: u16) -> Result<u16> {
        self.access.edit()?;
        // This write updates the neighbors like a block placed by hand.
        let beside = edit::Selection::new(pos, pos).grown(1);
        if !self.access.reaches(beside.min(), beside.max()) {
            return Err(Error::Forbidden);
        }
        let chunk = self.engine.hold_build_chunk(pos).await?;
        let access = self.access.clone();
        let pending = self.engine.clone();
        let command = self.engine.commands().try_enqueue(move |tick| {
            let _hold = (chunk, pending);
            access.edit()?;
            tick.edit_build_block(pos, state).ok_or(Error::Block)
        })?;
        command.wait().await?.1
    }
}
