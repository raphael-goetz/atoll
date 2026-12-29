//! Furniture that players place in the overworld.
//!
//! A placed piece is one [`FurnitureRecord`], and the record is the truth. The
//! actor that shows it, its clickable boxes and the barriers that make it
//! solid are made from the records and never read back.
//!
//! Every change goes through the same steps under one lock: write the record
//! with a stage that says what is in progress, change the cells and the actor,
//! change the player's inventory and save that player, write the final record.
//! A removal gives its cells up last, so nobody builds in them while the piece
//! can still come back.
//! The saved player carries the ID of the last change it paid for. A start
//! after a stop at any of these steps therefore knows which side was reached,
//! and `FurnitureRuntime::recover` completes the change or takes it back.
//! Between a piece and its item in the player's own inventory, nothing is lost
//! and nothing appears twice. An item that came out of a chest or off the
//! ground, or went there, is saved with the terrain, on that schedule.
//!
//! Terrain is saved on its own schedule, so the cells of a chunk are compared
//! with the records once it is loaded. That changes nothing the second time.

mod events;
mod limits;
mod maps;
mod seats;
mod store;
#[cfg(all(test, feature = "full"))]
mod tests;

use std::{
    cell::Cell as LocalCell,
    collections::{BTreeMap, BTreeSet, HashMap, hash_map::Entry},
    path::PathBuf,
    sync::{
        Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Instant,
};

use atoll_content::{AssetHash, ContentId, MAX_FURNITURE_CELLS, MAX_HITBOXES};
use atoll_model::{
    RigNode, RuntimeRig,
    rig::{HitboxShape, Rig},
};
use atoll_types::{PlayerId, ReleaseId};
use pumpkin_core::{
    entity::{EntityBase, player::Player},
    server::Server,
    world::{BlockFlags, BlockWriteGuard, World},
};
use pumpkin_data::{Block, BlockDirection, BlockState, BlockStateId, item_stack::ItemStack};
use pumpkin_inventory::player::player_inventory::PlayerInventory;
use pumpkin_nbt::tag::NbtTag;
use pumpkin_util::{
    GameMode, Hand,
    math::{position::BlockPos, vector2::Vector2, vector3::Vector3},
    permission::PermissionLvl,
    text::TextComponent,
};
use pumpkin_world::{
    clip::{ClipBlock, ClipContext, ClipFluid, clip},
    world::BlockAccessor,
};
use serde::{Deserialize, Serialize};
use tokio::task::JoinHandle;
use uuid::Uuid;

use crate::{
    EngineError, RunningEngine,
    actors::{ActorError, ActorId, ActorSpec, Actors, HitboxEvent, Interaction, Subscription},
    blocks,
    figures::REPEAT,
    items::{Accepted, ItemRuntime},
};
use limits::{MAX_FREED, SAVE_FREED, Turns};
use seats::Seat;

pub use limits::{MAX_CHUNK_BOXES, MAX_FURNITURE, MAX_OWNED};
pub use maps::saved_furniture;

/// Absolute block position.
type Cell = [i32; 3];

/// How far a clickable cell reaches over the barrier in it. Otherwise the
/// client would aim at the barrier instead.
const OVER: f64 = 1. / 64.;
/// Records inside the world tree, so checkpoints include them.
const RECORDS: &str = "atoll-furniture.json";
/// Ticks between two attempts to finish what could not be finished at once.
const RETRY: u64 = 20;
/// Ticks between two looks at the file of an absent player that cannot be read.
const PATIENCE: u64 = 60 * RETRY;
/// Where a saved player keeps the last change it paid for.
const PAID: (&str, &str) = ("atoll", "furniture");

/// A kind of furniture in the release this server runs.
#[derive(Clone, Debug)]
pub struct FurnitureDefinition {
    /// Item that places a piece and comes back.
    pub item: ContentId,
    /// Revision of the authored entry.
    pub revision: u64,
    /// Permission node to place it.
    pub permission: Option<String>,
    /// Boxes, seats and rotation rule.
    pub shape: atoll_content::Furniture,
    /// Displays of the compiled model.
    pub rig: RuntimeRig,
    /// Whether it is a Java model, whose display is in its middle.
    pub java: bool,
}

/// Everything a server can place.
#[derive(Clone, Debug, Default)]
pub struct FurnitureContent {
    /// Show pieces only to players who have applied this release's pack.
    pub release: Option<ReleaseId>,
    /// Kinds by permanent ID.
    pub kinds: BTreeMap<ContentId, FurnitureDefinition>,
    /// Pieces of the map that the world was made from. They count only while
    /// the world has no records of its own.
    pub map: Vec<FurnitureRecord>,
}

/// One placed piece.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FurnitureRecord {
    /// Permanent ID of this piece.
    pub id: Uuid,
    /// Kind of furniture.
    pub definition: ContentId,
    /// Revision of the kind when the piece was placed or last turned.
    pub revision: u64,
    /// Model file of that revision.
    pub model: AssetHash,
    /// Item that placed it and that its removal returns.
    pub item: ContentId,
    /// Player who placed it.
    pub owner: Uuid,
    /// Cell the piece was placed in.
    pub cell: [i32; 3],
    /// Height of its origin. The origin is in the middle of the cell, and
    /// lower than the cell if the piece stands on a slab.
    pub height: f64,
    /// Turn in degrees, counterclockwise from above.
    pub turn: f64,
    /// Solid cells.
    pub cells: BTreeSet<[i32; 3]>,
    /// What is in progress.
    pub stage: FurnitureStage,
}

impl FurnitureRecord {
    /// Origin in world blocks.
    #[must_use]
    pub fn origin(&self) -> [f64; 3] {
        [
            f64::from(self.cell[0]) + 0.5,
            self.height,
            f64::from(self.cell[2]) + 0.5,
        ]
    }
}

impl FurnitureRecord {
    /// Who pays or gets the item of the change in progress.
    fn payer(&self) -> Option<Uuid> {
        match self.stage {
            FurnitureStage::Placing { player } | FurnitureStage::Removing { player } => {
                Some(player)
            }
            FurnitureStage::Ready | FurnitureStage::Turning { .. } => None,
        }
    }
}

/// State of a [`FurnitureRecord`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum FurnitureStage {
    /// Stands in the world.
    Ready,
    /// Placed, until this player has paid the item.
    Placing {
        /// Who pays.
        player: Uuid,
    },
    /// Turned, until these cells are free again.
    Turning {
        /// Cells of the direction before.
        before: BTreeSet<[i32; 3]>,
    },
    /// Removed, until this player has the item back.
    Removing {
        /// Who gets it.
        player: Uuid,
    },
}

/// A player used a piece.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FurnitureUse {
    /// Who clicked.
    pub player: PlayerId,
    /// The managed visit that used the piece, when present.
    pub arrival: Option<atoll_types::players::SessionEpoch>,
    /// Which piece.
    pub piece: Uuid,
    /// Its kind.
    pub definition: ContentId,
}

/// Runs beside the tick, one use after the other. Keep it short.
pub type FurnitureListener = Arc<dyn Fn(&FurnitureUse) + Send + Sync>;

/// Which pieces staff remove without a click.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FurnitureTarget {
    /// One piece.
    Piece(Uuid),
    /// Every piece of one kind.
    Kind(ContentId),
}

/// What a removal by staff did.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct FurnitureRemoval {
    /// Pieces that are gone.
    pub removed: usize,
    /// How many of them went back to their owner as an item.
    pub returned: usize,
    /// Pieces that stay because their owner cannot receive the item or a
    /// change could not be completed.
    pub kept: usize,
}

/// Why nothing happened. Players see the text.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
enum Refusal {
    #[error("You may not build here.")]
    Build,
    #[error("You may not place this.")]
    Permission,
    #[error("Update this map's pack before placing this furniture.")]
    MissingRule,
    #[error("There is not enough room.")]
    Room,
    #[error("That is too far away.")]
    Reach,
    #[error("Something is in the way.")]
    Blocked,
    #[error("This world has no room for more furniture.")]
    Full,
    #[error("There is too much furniture here. Place this farther away.")]
    Chunk,
    #[error("You have placed as much furniture as one player can in this world.")]
    Owned,
    #[error("This belongs to another player.")]
    Owner,
    #[error("Your inventory is full.")]
    Inventory,
    #[error("You cannot receive an item right now.")]
    Unavailable,
    #[error("The item of this piece no longer exists. Ask the staff to remove it.")]
    Item,
    #[error("You no longer hold this item.")]
    Hand,
    #[error("This furniture is not available here.")]
    Kind,
    #[error("This cannot be turned.")]
    Fixed,
    #[error("This seat is taken.")]
    Taken,
    #[error("Stand up first.")]
    Riding,
    #[error("You cannot sit here now.")]
    Seat,
    #[error("Furniture cannot be saved right now.")]
    Storage,
    #[error("This piece is still being changed. Try again in a moment.")]
    Busy,
    #[error("Not so fast. Try again in a moment.")]
    Quick,
    #[error("Too many players change furniture. Try again in a moment.")]
    Crowded,
    #[error("The server is stopping.")]
    Stopping,
    /// The click has lost its subject, or the player their connection.
    #[error("That is no longer there.")]
    Gone,
}

impl From<EngineError> for Refusal {
    fn from(error: EngineError) -> Self {
        tracing::error!(%error, "cannot save furniture records");
        Self::Storage
    }
}

thread_local! {
    // The one cell the current thread is about to write for the runtime.
    static PLANNED: LocalCell<Option<Cell>> = const { LocalCell::new(None) };
}

/// Guards every block write of the overworld for the two owners of cells.
pub(crate) struct Guards {
    pub(crate) blocks: Arc<blocks::Slot>,
    pub(crate) furniture: Arc<Slot>,
}

impl BlockWriteGuard for Guards {
    fn permit(&self, position: &BlockPos, old: BlockStateId, new: BlockStateId) -> bool {
        self.furniture
            .0
            .get()
            .is_none_or(|furniture| furniture.permit(position))
            && self
                .blocks
                .runtime()
                .is_none_or(|blocks| blocks.permit(position, old, new))
    }
}

/// Shared between the engine handle, its shutdown task and the guard.
#[derive(Default)]
pub(crate) struct Slot(OnceLock<Arc<FurnitureRuntime>>);

impl Slot {
    pub(crate) fn debug_cells(&self, mut visit: impl FnMut([i32; 3])) {
        if let Some(runtime) = self.0.get() {
            for &cell in lock(&runtime.state).cells.keys() {
                visit(cell);
            }
        }
    }

    /// Keep every change out until the guard is dropped. No-op without
    /// furniture.
    pub(crate) fn hold(&self) -> Option<Held<'_>> {
        self.0.get().map(|runtime| Held {
            runtime,
            changes: lock(&runtime.changes),
        })
    }
}

/// No change is in progress or can begin.
pub(crate) struct Held<'a> {
    runtime: &'a FurnitureRuntime,
    changes: MutexGuard<'a, bool>,
}

impl Held<'_> {
    /// Write the records once all terrain is saved. Cells that were freed in
    /// loaded chunks are free in the saved terrain as well.
    pub(crate) fn save(&self) -> Result<(), EngineError> {
        lock(&self.runtime.state)
            .freed
            .retain(|_, settled| settled.is_none());
        self.runtime.persist()
    }

    /// Refuse every later change. The final save must have the last word.
    pub(crate) fn close(mut self, terrain_saved: bool) -> Result<(), EngineError> {
        *self.changes = true;
        if terrain_saved {
            self.save()
        } else {
            // A restart may still need to clear barriers from older terrain.
            self.runtime.persist()
        }
    }
}

#[derive(Default)]
struct State {
    pieces: BTreeMap<Uuid, FurnitureRecord>,
    /// Piece that fills a cell.
    cells: HashMap<Cell, Uuid>,
    /// Cells that saved terrain may still block. The number says when the
    /// terrain in memory became free; `None` waits for the chunk.
    freed: BTreeMap<Cell, Option<u64>>,
    /// Last number given out for `freed`.
    settled: u64,
    /// Chunks not yet compared with the records in this run.
    waiting: BTreeSet<(i32, i32)>,
    actors: HashMap<Uuid, ActorId>,
    /// Pieces that no actor shows, because the engine had no room for one.
    unshown: BTreeSet<Uuid>,
    /// Pieces whose change waits until it is certain whether its player paid,
    /// with the tick of the next look.
    unsaved: BTreeMap<Uuid, u64>,
    /// Tick of the last use by player and piece.
    uses: HashMap<(Uuid, Uuid), u64>,
    /// Occupied seats by piece.
    seats: HashMap<Uuid, Vec<Arc<Seat>>>,
}

impl State {
    /// A cell is free in the terrain in memory.
    fn settle(&mut self, cell: Cell) {
        self.settled += 1;
        self.freed.insert(cell, Some(self.settled));
    }

    /// Whether this use of a piece belongs to a press of the use key that has
    /// already counted.
    fn is_repeat(&mut self, player: Uuid, piece: Uuid, tick: u64) -> bool {
        self.uses
            .retain(|_, last| tick.saturating_sub(*last) < REPEAT);
        match self.uses.entry((player, piece)) {
            Entry::Occupied(_) => true,
            Entry::Vacant(first) => {
                first.insert(tick);
                false
            }
        }
    }

    /// Freed cells that only a save of the terrain still waits for.
    fn unsaved_terrain(&self) -> impl Iterator<Item = (Cell, u64)> {
        let freed = self.freed.iter();
        freed.filter_map(|(cell, settled)| settled.map(|number| (*cell, number)))
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn chunk_of(cell: Cell) -> (i32, i32) {
    (cell[0].div_euclid(16), cell[2].div_euclid(16))
}

fn position([x, y, z]: Cell) -> BlockPos {
    BlockPos::new(x, y, z)
}

/// Whether a player standing at `feet` touches a cell.
fn touches([x, y, z]: [f64; 3], cell: Cell) -> bool {
    // A client may stand exactly at a border.
    const SLACK: f64 = 1e-3;
    let near = |from: f64, to: f64, cell: i32| {
        to > f64::from(cell) + SLACK && from < f64::from(cell) + 1. - SLACK
    };
    near(x - 0.3, x + 0.3, cell[0]) && near(y, y + 1.8, cell[1]) && near(z - 0.3, z + 0.3, cell[2])
}

/// Steps at which a test stops the change as a dead process would.
#[cfg(test)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Step {
    Begun,
    World,
    Paid,
}

pub(crate) struct FurnitureRuntime {
    visits: Arc<crate::transport::Visits>,
    content: Mutex<Arc<FurnitureContent>>,
    /// Kind by the item that places it.
    by_item: HashMap<ContentId, ContentId>,
    items: Arc<ItemRuntime>,
    blocks: Arc<blocks::Slot>,
    actors: Actors,
    world: Weak<World>,
    path: PathBuf,
    listener: FurnitureListener,
    /// Held for a whole change. True once the final save began.
    changes: Mutex<bool>,
    state: Mutex<State>,
    turns: Mutex<Turns>,
    /// Counts the writes of the records.
    writes: AtomicU64,
    ticks: AtomicU64,
    /// Whether [`Self::settle`] or [`Self::trim`] runs.
    settling: AtomicBool,
    clicks: OnceLock<Subscription>,
    #[cfg(test)]
    stop_at: Mutex<Option<Step>>,
}

/// One admitted change. Dropping it makes room for the next one.
struct Turn {
    runtime: Arc<FurnitureRuntime>,
    player: Uuid,
}

impl Drop for Turn {
    fn drop(&mut self) {
        lock(&self.runtime.turns).end(self.player);
    }
}

/// The world as if some cells were empty.
struct Without<'a> {
    world: &'a World,
    cells: &'a BTreeSet<Cell>,
}

impl BlockAccessor for Without<'_> {
    fn get_block(&self, position: &BlockPos) -> &'static Block {
        self.get_block_and_state(position).0
    }

    fn get_block_state(&self, position: &BlockPos) -> &'static BlockState {
        self.get_block_and_state(position).1
    }

    fn get_block_state_id(&self, position: &BlockPos) -> BlockStateId {
        self.get_block_and_state(position).1.id
    }

    fn get_block_and_state(&self, position: &BlockPos) -> (&'static Block, &'static BlockState) {
        let cell = [position.0.x, position.0.y, position.0.z];
        if self.cells.contains(&cell) {
            (&Block::AIR, Block::AIR.default_state)
        } else {
            BlockAccessor::get_block_and_state(self.world, position)
        }
    }
}

/// Whether no block that stops bodies is between the two points. The cells of
/// the piece itself do not count.
fn clear_line(world: &World, cells: &BTreeSet<Cell>, [eye, point]: [[f64; 3]; 2]) -> bool {
    let vector = |[x, y, z]: [f64; 3]| Vector3::new(x, y, z);
    clip(
        &Without { world, cells },
        &ClipContext::new(
            vector(eye),
            vector(point),
            ClipBlock::Collider,
            ClipFluid::None,
        ),
    )
    .is_miss
}

/// A checked use of a furniture item, before the server looked at the place.
struct Order {
    player: Arc<Player>,
    hand: Hand,
    item: ContentId,
    clicked: BlockPos,
    face: BlockDirection,
    accepted: Accepted,
}

impl FurnitureRuntime {
    fn content(&self) -> Arc<FurnitureContent> {
        Arc::clone(&lock(&self.content))
    }

    /// Called by the world for every block write, under the chunk lock.
    fn permit(&self, position: &BlockPos) -> bool {
        let cell = [position.0.x, position.0.y, position.0.z];
        if PLANNED.with(|planned| planned.get() == Some(cell) && planned.take().is_some()) {
            return true;
        }
        let mut state = lock(&self.state);
        if state.cells.contains_key(&cell) {
            return false;
        }
        // Somebody else uses the cell now. Never clear it later.
        state.freed.remove(&cell);
        true
    }

    fn snapshot(&self) -> store::Saved {
        let state = lock(&self.state);
        store::Saved {
            pieces: state.pieces.clone(),
            freed: state.freed.keys().copied().collect(),
        }
    }

    fn persist(&self) -> Result<(), EngineError> {
        let saved = self.snapshot();
        self.writes.fetch_add(1, Ordering::Release);
        store::save(&self.path, &saved.pieces, saved.freed)
    }

    /// Set one cell to a barrier or to air. Only a comparison with the records
    /// has the `right` to replace whatever is there.
    fn write(world: &Arc<World>, cell: Cell, solid: bool, right: bool) -> bool {
        let new = if solid {
            Block::BARRIER.default_state.id
        } else {
            BlockStateId::AIR
        };
        let position = position(cell);
        match world.get_block_state_id_if_loaded(&position) {
            None => return false,
            Some(old) if old == new => return true,
            // Free only what this module blocked.
            Some(old) if !solid && old != Block::BARRIER.default_state.id => return true,
            Some(_) => {}
        }
        PLANNED.with(|planned| planned.set(Some(cell)));
        let written = world
            .set_block_state_if(&position, new, BlockFlags::NOTIFY_ALL, |old| {
                right || !solid || old.to_state().replaceable()
            })
            .is_some();
        PLANNED.with(|planned| planned.set(None));
        written
    }

    /// Give up cells: the guard lets go of them, the terrain becomes air.
    fn free(&self, world: &Arc<World>, cells: &BTreeSet<Cell>) {
        for &cell in cells {
            let cleared = Self::write(world, cell, false, false);
            let mut state = lock(&self.state);
            state.cells.remove(&cell);
            if cleared {
                state.settle(cell);
            } else {
                state.freed.insert(cell, None);
                state.waiting.insert(chunk_of(cell));
            }
        }
    }

    fn claim(&self, id: Uuid, cells: &BTreeSet<Cell>) {
        let mut state = lock(&self.state);
        for &cell in cells {
            state.cells.insert(cell, id);
            state.freed.remove(&cell);
        }
    }

    /// Show a piece in place of the actor it had. A kind without a model in
    /// this release shows nothing, but its cells stay clickable. A piece that
    /// the engine has no room for is tried again on later ticks.
    fn show(&self, record: &FurnitureRecord) -> Result<(), ActorError> {
        self.hide(record.id);
        let content = self.content();
        let mut spec = content.actor(record);
        let mut hitboxes = Vec::new();
        if spec.is_some()
            && let Some(kind) = content.kinds.get(&record.definition)
        {
            hitboxes.extend(kind.shape.interaction_boxes.iter().map(|b| HitboxShape {
                min: b.min.map(f64::from),
                max: b.max.map(f64::from),
                node: Some(0),
            }));
        }
        let origin = record.origin();
        let cell_box = |cell: &Cell| {
            let from = |axis: usize| f64::from(cell[axis]) - origin[axis];
            HitboxShape {
                min: [0, 1, 2].map(|axis| from(axis) - OVER),
                max: [0, 1, 2].map(|axis| from(axis) + 1. + OVER),
                node: None,
            }
        };
        hitboxes.extend(record.cells.iter().map(cell_box));
        // Without anything to click nobody could remove the piece.
        if hitboxes.is_empty() {
            hitboxes.push(cell_box(&record.cell));
        }
        hitboxes.truncate(MAX_HITBOXES);
        if let Some(spec) = &mut spec {
            spec.hitboxes = hitboxes.clone();
        }
        let shown = match spec.map(|spec| self.actors.spawn(spec)) {
            Some(Err(error)) if !matches!(error, ActorError::Full | ActorError::Stopped) => {
                tracing::warn!(%error, piece = %record.id, "cannot show furniture");
                None
            }
            shown => shown,
        };
        let shown = shown.unwrap_or_else(|| self.actors.spawn(cells_only(record, hitboxes)?));
        let mut state = lock(&self.state);
        match shown {
            Ok(actor) => {
                state.actors.insert(record.id, actor);
                Ok(())
            }
            Err(error) => {
                state.unshown.insert(record.id);
                Err(error)
            }
        }
    }

    fn hide(&self, id: Uuid) {
        let actor = {
            let mut state = lock(&self.state);
            state.unshown.remove(&id);
            state.actors.remove(&id)
        };
        if let Some(actor) = actor {
            self.actors.remove(actor);
        }
    }

    /// Show the pieces that the engine had no room for, up to the first one
    /// that still does not fit.
    fn show_rest(&self) {
        let Ok(_changes) = self.changes.try_lock() else {
            return;
        };
        let rest: Vec<FurnitureRecord> = {
            let state = lock(&self.state);
            let pieces = state.unshown.iter();
            pieces
                .filter_map(|id| state.pieces.get(id).cloned())
                .collect()
        };
        for piece in rest {
            if self.show(&piece).is_err() {
                break;
            }
        }
    }

    fn put(&self, record: &FurnitureRecord) {
        lock(&self.state).pieces.insert(record.id, record.clone());
    }

    /// Change an inventory and save the player with the ID of the change, as
    /// one step for every other save. Refused if the player has left or the
    /// inventory cannot be changed. False if the player could not be
    /// saved: the record then keeps its stage until [`Self::settle`] decides.
    fn pay(
        server: &Server,
        player: &Arc<Player>,
        change: String,
        inventory: impl FnOnce() -> Result<(), Refusal>,
    ) -> Result<bool, Refusal> {
        let storage = &server.player_data_storage;
        let _writes = storage.writes.blocking_lock();
        // A disconnect holds the same lock until its player is saved and gone.
        // Whoever left since the first check would now overwrite that save.
        if !is_online(server, player) {
            return Err(Refusal::Gone);
        }
        inventory()?;
        player
            .get_entity()
            .set_custom_data(PAID.0, PAID.1, NbtTag::String(change.into()));
        // The records are on the disk before this, so this must be there too.
        match storage.extract_data_and_save_player_synced(player) {
            Ok(()) => Ok(true),
            Err(error) => {
                tracing::error!(%error, "cannot save the player of a furniture change");
                Ok(false)
            }
        }
    }

    /// Whether a player can pay for a change now. They must still be on this
    /// connection, or the save would overwrite the next one. And a saved player
    /// names one change only, so an earlier one must have been completed.
    fn may_pay(&self, server: &Server, player: &Arc<Player>) -> Result<(), Refusal> {
        let id = player.gameprofile.id;
        if !is_online(server, player) {
            return Err(Refusal::Gone);
        }
        let state = lock(&self.state);
        let open = state.pieces.values().any(|p| p.payer() == Some(id));
        if open { Err(Refusal::Storage) } else { Ok(()) }
    }

    /// Whether a saved player paid for this change. `None` if the player's file
    /// cannot be read, which says neither.
    fn paid(server: &Server, player: Uuid, change: &str) -> Option<bool> {
        match server.player_data_storage.load_data(&player) {
            Ok(data) => Some(
                data.as_ref()
                    .and_then(|data| data.get_compound("data"))
                    .and_then(|data| data.get_compound(PAID.0))
                    .and_then(|data| data.get_string(PAID.1))
                    .is_some_and(|saved| saved == change),
            ),
            Err(error) => {
                tracing::error!(%error, "cannot tell whether a player has paid for furniture");
                None
            }
        }
    }

    /// Whether a player paid for this change, once that is certain. A player
    /// who is still online is saved first.
    fn decided(server: &Server, player: Uuid, change: &str) -> Option<bool> {
        let storage = &server.player_data_storage;
        let _writes = storage.writes.blocking_lock();
        let Some(online) = server.get_player_by_uuid(player) else {
            return Self::paid(server, player, change);
        };
        storage.extract_data_and_save_player_synced(&online).ok()?;
        let last = online.get_entity().get_custom_data(PAID.0, PAID.1);
        Some(matches!(last, Some(NbtTag::String(saved)) if *saved == *change))
    }

    /// Whether a piece stands after the change in progress. `None` while
    /// nobody can say whether its player has paid.
    fn stands(piece: &FurnitureRecord, paid: impl Fn(Uuid, &str) -> Option<bool>) -> Option<bool> {
        match piece.stage {
            FurnitureStage::Placing { player } => paid(player, &placed(piece.id)),
            FurnitureStage::Removing { player } => {
                paid(player, &removed(piece.id)).map(|paid| !paid)
            }
            FurnitureStage::Ready | FurnitureStage::Turning { .. } => Some(true),
        }
    }

    /// Finish the changes whose player could not be saved at first. Until then
    /// their cells belong to the piece.
    fn settle(&self) {
        let Ok(_changes) = self.begin() else {
            return;
        };
        let Ok((world, server)) = self.place_of_change() else {
            return;
        };
        let now = self.ticks.load(Ordering::Relaxed);
        let open: Vec<FurnitureRecord> = {
            let state = lock(&self.state);
            let due = state.unsaved.iter().filter(|(_, next)| **next <= now);
            due.filter_map(|(id, _)| state.pieces.get(id).cloned())
                .collect()
        };
        let mut settled = false;
        for mut piece in open {
            let decided = Self::stands(&piece, |player, change| {
                Self::decided(&server, player, change)
            });
            let Some(stands) = decided else {
                let online = piece.payer().and_then(|id| server.get_player_by_uuid(id));
                let wait = online.map_or(PATIENCE, |_| 0);
                lock(&self.state).unsaved.insert(piece.id, now + wait);
                continue;
            };
            settled = true;
            lock(&self.state).unsaved.remove(&piece.id);
            if stands {
                piece.stage = FurnitureStage::Ready;
                self.put(&piece);
                // Tried again on later ticks.
                let _ = self.show(&piece);
            } else {
                self.erase(&world, &piece);
            }
        }
        if settled && let Err(error) = self.persist() {
            tracing::error!(%error, "cannot save furniture records");
        }
    }

    #[cfg(test)]
    fn stops(&self, step: Step) -> Result<(), Refusal> {
        if *lock(&self.stop_at) == Some(step) {
            return Err(Refusal::Gone);
        }
        Ok(())
    }

    /// What vanilla asks before a player changes a block.
    fn may_build(world: &World, player: &Player, cells: &BTreeSet<Cell>) -> bool {
        player.gamemode.load() != GameMode::Spectator
            && player.may_build()
            && !cells
                .iter()
                .any(|cell| world.is_in_spawn_protection(player, &position(*cell)))
    }

    /// Whether a piece may fill these cells. `own` is the piece that turns.
    fn fits(&self, world: &Arc<World>, cells: &BTreeSet<Cell>, own: Option<Uuid>) -> bool {
        let owned = {
            let state = lock(&self.state);
            cells
                .iter()
                .filter_map(|cell| state.cells.get(cell).map(|id| (*cell, *id)))
                .collect::<HashMap<_, _>>()
        };
        let blocks = self.blocks.runtime();
        cells.len() <= MAX_FURNITURE_CELLS
            && cells.iter().all(|cell| {
                if let Some(id) = owned.get(cell) {
                    return Some(*id) == own;
                }
                let at = position(*cell);
                world.get_block_state_id_if_loaded(&at).is_some()
                    && world.get_block_state(&at).replaceable()
                    && blocks
                        .as_ref()
                        .is_none_or(|blocks| blocks.stored(&at).is_none())
                    && !world.players.load().iter().any(|player| {
                        let feet = player.position();
                        player.gamemode.load() != GameMode::Spectator
                            && touches([feet.x, feet.y, feet.z], *cell)
                    })
            })
    }

    /// Whether the player is still in the world of the pieces. Changes wait for
    /// their turn, and a portal does not wait for them.
    fn is_here(world: &Arc<World>, player: &Player) -> Result<(), Refusal> {
        if Arc::ptr_eq(world, &player.world()) {
            Ok(())
        } else {
            Err(Refusal::Reach)
        }
    }

    fn begin(&self) -> Result<MutexGuard<'_, bool>, Refusal> {
        let changes = lock(&self.changes);
        if *changes {
            return Err(Refusal::Stopping);
        }
        Ok(changes)
    }

    fn place_of_change(&self) -> Result<(Arc<World>, Arc<Server>), Refusal> {
        let world = self.world.upgrade().ok_or(Refusal::Stopping)?;
        let server = world.server.upgrade().ok_or(Refusal::Stopping)?;
        Ok((world, server))
    }

    /// Filled blocks and clickable boxes of a piece.
    fn boxes(&self, definition: ContentId, cells: &BTreeSet<Cell>) -> usize {
        let clickable = self
            .content()
            .kinds
            .get(&definition)
            .map_or(0, |kind| kind.shape.interaction_boxes.len());
        (cells.len() + clickable).clamp(1, MAX_HITBOXES)
    }

    /// Whether the world, the chunk and the owner may have one more piece.
    fn has_space(
        &self,
        owner: Uuid,
        definition: ContentId,
        cell: Cell,
        cells: &BTreeSet<Cell>,
    ) -> Result<(), Refusal> {
        let state = lock(&self.state);
        // A piece without solid cells still has its place.
        if state.pieces.values().any(|piece| piece.cell == cell) {
            return Err(Refusal::Room);
        }
        if state.pieces.len() >= MAX_FURNITURE {
            return Err(Refusal::Full);
        }
        let owned = state.pieces.values().filter(|piece| piece.owner == owner);
        if owned.count() >= MAX_OWNED {
            return Err(Refusal::Owned);
        }
        let near: usize = state
            .pieces
            .values()
            .filter(|piece| chunk_of(piece.cell) == chunk_of(cell))
            .map(|piece| self.boxes(piece.definition, &piece.cells))
            .sum();
        if near + self.boxes(definition, cells) > MAX_CHUNK_BOXES {
            return Err(Refusal::Chunk);
        }
        Ok(())
    }

    fn place(&self, order: Order) -> Result<Uuid, Refusal> {
        let _changes = self.begin()?;
        let (world, server) = self.place_of_change()?;
        let player = &order.player;
        Self::is_here(&world, player)?;
        self.may_pay(&server, player)?;
        // The click before this one may have taken the last item.
        let held = player.inventory().get_stack_in_hand(order.hand);
        if blocks::identity(&held).map(|item| item.id) != Some(order.item) {
            return Err(Refusal::Hand);
        }
        let definition = *self.by_item.get(&order.item).ok_or(Refusal::Kind)?;
        let content = self.content();
        let kind = content.kinds.get(&definition).ok_or(Refusal::Kind)?;
        // Build reads packed shapes. Older packs do not say whether this
        // piece was restricted. They can still show existing pieces.
        if kind.shape.item.is_some() && kind.shape.permission.is_none() {
            return Err(Refusal::MissingRule);
        }
        if let Some(node) = &kind.permission
            && !server.permission_manager.has_permission(
                &player.gameprofile.id,
                node,
                player.permission_lvl.load(),
            )
        {
            return Err(Refusal::Permission);
        }

        let clicked = order.clicked;
        let free_click = world.get_block_state(&clicked).replaceable()
            && self
                .blocks
                .runtime()
                .is_none_or(|blocks| blocks.stored(&clicked).is_none());
        let target = if free_click {
            clicked
        } else {
            clicked.offset(order.face.to_offset())
        };
        let cell = [target.0.x, target.0.y, target.0.z];
        // On a slab the piece stands lower than the cell it fills.
        let sunk = if free_click || order.face != BlockDirection::Up {
            0.
        } else {
            let top = world
                .get_block_state(&clicked)
                .get_block_outline_shapes()
                .map(|shape| shape.max.y)
                .fold(0., f64::max);
            if top > 0. {
                (1. - top).clamp(0., 1.)
            } else {
                0.
            }
        };
        // Actors turn the other way round than players look. The front of the
        // model then faces the player.
        let yaw = f64::from(player.get_entity().yaw.load());
        let turn = kind.shape.rotation.snap(-yaw);
        let cells = absolute(kind.shape.cells(turn), cell);
        let touched: BTreeSet<Cell> = cells.iter().copied().chain([cell]).collect();
        // The corners of a slanted model hang over blocks that it does not fill.
        let reach = &touched | &absolute(kind.shape.reach(turn), cell);
        if !Self::may_build(&world, player, &reach) {
            return Err(Refusal::Build);
        }
        if !player.can_interact_with_block_at(&target, 1.) {
            return Err(Refusal::Reach);
        }
        if !self.fits(&world, &touched, None) {
            return Err(Refusal::Room);
        }
        self.has_space(player.gameprofile.id, definition, cell, &cells)?;
        self.may_free()?;

        let id = Uuid::new_v4();
        let mut record = FurnitureRecord {
            id,
            definition,
            revision: kind.revision,
            model: kind.shape.model.hash.clone(),
            item: order.item,
            owner: player.gameprofile.id,
            cell,
            height: f64::from(cell[1]) - sunk,
            turn,
            cells,
            stage: FurnitureStage::Placing {
                player: player.gameprofile.id,
            },
        };
        self.put(&record);
        if let Err(error) = self.persist() {
            lock(&self.state).pieces.remove(&id);
            return Err(error.into());
        }
        #[cfg(test)]
        self.stops(Step::Begun)?;

        self.claim(id, &record.cells);
        if !record
            .cells
            .iter()
            .all(|cell| Self::write(&world, *cell, true, false))
        {
            // The chunk was unloaded in between. Nobody has paid yet.
            self.take_back(&world, &record)?;
            return Err(Refusal::Room);
        }
        // Nobody pays for a piece that cannot be clicked.
        if self.show(&record).is_err() {
            self.take_back(&world, &record)?;
            return Err(Refusal::Full);
        }
        #[cfg(test)]
        self.stops(Step::World)?;

        // The player may have dropped or moved the item in the meantime.
        let paid = match Self::pay(&server, player, placed(id), || {
            take_item(player, order.hand, order.item)
                .then_some(())
                .ok_or(Refusal::Hand)
        }) {
            Ok(paid) => paid,
            Err(refusal) => {
                self.take_back(&world, &record)?;
                return Err(refusal);
            }
        };
        self.items.placed(player, order.accepted);
        #[cfg(test)]
        self.stops(Step::Paid)?;

        if paid {
            record.stage = FurnitureStage::Ready;
            self.put(&record);
            self.persist()?;
        } else {
            lock(&self.state).unsaved.insert(id, 0);
        }
        Ok(id)
    }

    /// Undo a placement that nobody has paid.
    fn take_back(&self, world: &Arc<World>, record: &FurnitureRecord) -> Result<(), Refusal> {
        self.erase(world, record);
        Ok(self.persist()?)
    }

    /// Take a piece out of the world and the records in memory.
    fn erase(&self, world: &Arc<World>, record: &FurnitureRecord) {
        self.stand_up(world, record.id);
        self.hide(record.id);
        self.free(world, &record.cells);
        lock(&self.state).pieces.remove(&record.id);
    }

    /// The piece behind an actor, if nothing is in progress for it.
    fn piece(&self, actor: ActorId) -> Result<FurnitureRecord, Refusal> {
        let state = lock(&self.state);
        let piece = state
            .actors
            .iter()
            .find(|(_, shown)| **shown == actor)
            .and_then(|(id, _)| state.pieces.get(id))
            .ok_or(Refusal::Gone)?;
        if piece.stage != FurnitureStage::Ready {
            return Err(Refusal::Busy);
        }
        Ok(piece.clone())
    }

    /// The owner, and whoever could break a block there.
    fn may_change(world: &World, player: &Player, piece: &FurnitureRecord) -> Result<(), Refusal> {
        let cells = piece.cells.iter().copied().chain([piece.cell]).collect();
        if piece.owner == player.gameprofile.id || Self::may_build(world, player, &cells) {
            Ok(())
        } else if piece.owner.is_nil() {
            Err(Refusal::Build)
        } else {
            Err(Refusal::Owner)
        }
    }

    /// The item that comes back for a piece. `None` if it is not in this
    /// release.
    fn stack(&self, piece: &FurnitureRecord) -> Option<ItemStack> {
        self.items.current()?.stack(piece.item, 1).ok()
    }

    fn remove(&self, player: &Arc<Player>, actor: ActorId) -> Result<(), Refusal> {
        let _changes = self.begin()?;
        let (world, server) = self.place_of_change()?;
        self.may_pay(&server, player)?;
        let record = self.piece(actor)?;
        Self::may_change(&world, player, &record)?;
        // Like a broken block, a piece gives nothing to a creative player.
        let stack = if player.gamemode.load() == GameMode::Creative {
            None
        } else {
            let stack = self.stack(&record);
            match &stack {
                Some(stack) if !has_room(player, stack) => return Err(Refusal::Inventory),
                None if player.permission_lvl.load() < PermissionLvl::Two => {
                    return Err(Refusal::Item);
                }
                _ => stack,
            }
        };
        self.give_back(&world, &server, player, record, stack)
    }

    /// Remove a piece and give the player its item, if there is one.
    fn give_back(
        &self,
        world: &Arc<World>,
        server: &Server,
        player: &Arc<Player>,
        mut record: FurnitureRecord,
        stack: Option<ItemStack>,
    ) -> Result<(), Refusal> {
        let id = record.id;
        record.stage = FurnitureStage::Removing {
            player: player.gameprofile.id,
        };
        self.put(&record);
        if let Err(error) = self.persist() {
            record.stage = FurnitureStage::Ready;
            self.put(&record);
            return Err(error.into());
        }
        #[cfg(test)]
        self.stops(Step::Begun)?;

        self.stand_up(world, id);
        self.hide(id);
        #[cfg(test)]
        self.stops(Step::World)?;

        // Another click may have filled the last slot in between.
        let paid = match Self::pay(server, player, removed(id), || {
            stack.map_or(Ok(()), |item| refund(player, item))
        }) {
            Ok(paid) => paid,
            Err(refusal) => {
                // The player cannot receive the item. The piece never gave up
                // its cells.
                record.stage = FurnitureStage::Ready;
                self.put(&record);
                // Tried again on later ticks.
                let _ = self.show(&record);
                self.persist()?;
                return Err(refusal);
            }
        };
        #[cfg(test)]
        self.stops(Step::Paid)?;
        player.sync_inventory_to_client();
        if paid {
            self.erase(world, &record);
            self.persist()?;
        } else {
            lock(&self.state).unsaved.insert(id, 0);
        }
        Ok(())
    }

    /// Give a piece back to its owner. False if nobody can get an item for it:
    /// the owner is not online or creative, or the item is gone.
    fn return_to_owner(&self, id: Uuid) -> Result<bool, Refusal> {
        let _changes = self.begin()?;
        let (world, server) = self.place_of_change()?;
        let record = self.settled(id)?;
        let Some(owner) = server.get_player_by_uuid(record.owner) else {
            return Ok(false);
        };
        let Some(stack) = self
            .stack(&record)
            .filter(|_| owner.gamemode.load() != GameMode::Creative)
        else {
            return Ok(false);
        };
        // Lying on the ground it would be anybody's, and gone after a stop.
        if !has_room(&owner, &stack) {
            return Err(Refusal::Inventory);
        }
        self.may_pay(&server, &owner)?;
        self.give_back(&world, &server, &owner, record, Some(stack))?;
        Ok(true)
    }

    /// A piece without a change in progress.
    fn settled(&self, id: Uuid) -> Result<FurnitureRecord, Refusal> {
        let state = lock(&self.state);
        let piece = state.pieces.get(&id).ok_or(Refusal::Gone)?;
        if piece.stage != FurnitureStage::Ready {
            return Err(Refusal::Busy);
        }
        Ok(piece.clone())
    }

    /// Remove pieces for good, with one write of the records.
    fn discard(&self, ids: &[Uuid]) -> Result<usize, Refusal> {
        if ids.is_empty() {
            return Ok(0);
        }
        let _changes = self.begin()?;
        let (world, _) = self.place_of_change()?;
        let mut next = self.snapshot();
        let mut removed = Vec::new();
        for &id in ids {
            if let std::collections::btree_map::Entry::Occupied(entry) = next.pieces.entry(id)
                && entry.get().stage == FurnitureStage::Ready
            {
                let piece = entry.remove();
                next.freed.extend(&piece.cells);
                removed.push(piece);
            }
        }
        if removed.is_empty() {
            return Ok(0);
        }
        // Keep the live pieces intact on write failure. A restart after the
        // write can finish clearing any barriers left in the terrain.
        next.freed.sort_unstable();
        store::save(&self.path, &next.pieces, next.freed)?;
        for piece in &removed {
            self.erase(&world, piece);
        }
        self.writes.fetch_add(1, Ordering::Release);
        Ok(removed.len())
    }

    /// Remove pieces without a click. An owner who is on this server gets the
    /// item.
    fn clear(&self, target: FurnitureTarget) -> FurnitureRemoval {
        let ids: Vec<Uuid> = lock(&self.state)
            .pieces
            .values()
            .filter(|piece| match target {
                FurnitureTarget::Piece(id) => piece.id == id,
                FurnitureTarget::Kind(kind) => piece.definition == kind,
            })
            .map(|piece| piece.id)
            .collect();
        let mut removal = FurnitureRemoval::default();
        let mut rest = Vec::new();
        for &id in &ids {
            match self.return_to_owner(id) {
                Ok(true) => removal.returned += 1,
                Ok(false) => rest.push(id),
                Err(refusal) => {
                    tracing::warn!(piece = %id, %refusal, "cannot remove furniture");
                }
            }
        }
        let discarded = self.discard(&rest).unwrap_or_else(|refusal| {
            tracing::warn!(%refusal, "cannot remove furniture");
            0
        });
        removal.removed = removal.returned + discarded;
        removal.kept = ids.len() - removal.removed;
        removal
    }

    fn turn(&self, player: &Arc<Player>, actor: ActorId) -> Result<(), Refusal> {
        let _changes = self.begin()?;
        let (world, _) = self.place_of_change()?;
        let old = self.piece(actor)?;
        Self::may_change(&world, player, &old)?;
        let content = self.content();
        let kind = content.kinds.get(&old.definition).ok_or(Refusal::Kind)?;
        let step = kind.shape.rotation.step().ok_or(Refusal::Fixed)?;
        let turn = kind.shape.rotation.snap(old.turn + step);
        let cells = absolute(kind.shape.cells(turn), old.cell);
        // Owning a piece is no right to reach into more blocks with it.
        let reach = |turn| absolute(kind.shape.reach(turn), old.cell);
        let new = &(&(&reach(turn) | &cells) - &reach(old.turn)) - &old.cells;
        if !new.is_empty() && !Self::may_build(&world, player, &new) {
            return Err(Refusal::Build);
        }
        if !self.fits(&world, &cells, Some(old.id)) {
            return Err(Refusal::Room);
        }
        self.may_free()?;
        let mut record = FurnitureRecord {
            revision: kind.revision,
            model: kind.shape.model.hash.clone(),
            turn,
            cells,
            stage: FurnitureStage::Turning {
                before: old.cells.clone(),
            },
            ..old.clone()
        };
        self.put(&record);
        if let Err(error) = self.persist() {
            self.put(&old);
            return Err(error.into());
        }
        #[cfg(test)]
        self.stops(Step::Begun)?;

        self.claim(record.id, &record.cells);
        if !record
            .cells
            .iter()
            .all(|cell| Self::write(&world, *cell, true, false))
        {
            self.free(&world, &(&record.cells - &old.cells));
            self.put(&old);
            self.persist()?;
            return Err(Refusal::Room);
        }
        self.free(&world, &(&old.cells - &record.cells));
        self.stand_up(&world, record.id);
        // Tried again on later ticks.
        let _ = self.show(&record);
        #[cfg(test)]
        self.stops(Step::World)?;

        record.stage = FurnitureStage::Ready;
        self.put(&record);
        self.persist()?;
        Ok(())
    }

    /// Decide every change that a stop interrupted, then show all pieces.
    /// Runs once, before players join.
    fn recover(&self, server: &Server, freed: Vec<Cell>) -> Result<(), EngineError> {
        let _changes = lock(&self.changes);
        let mut unsettled: BTreeSet<Cell> = freed.into_iter().collect();
        let mut undecided = BTreeMap::new();
        let mut pieces = lock(&self.state).pieces.clone();
        let interrupted = pieces
            .values()
            .filter(|piece| piece.stage != FurnitureStage::Ready)
            .count();
        pieces.retain(|id, piece| {
            if let FurnitureStage::Turning { before } = &piece.stage {
                unsettled.extend(before - &piece.cells);
            }
            let Some(stays) =
                Self::stands(piece, |player, change| Self::paid(server, player, change))
            else {
                undecided.insert(*id, PATIENCE);
                return true;
            };
            piece.stage = FurnitureStage::Ready;
            if !stays {
                unsettled.extend(&piece.cells);
            }
            stays
        });
        let left = undecided.len();
        let mut unknown = 0;
        {
            let mut state = lock(&self.state);
            state.cells.clear();
            for piece in pieces.values() {
                for &cell in &piece.cells {
                    if state.cells.insert(cell, piece.id).is_some() {
                        return Err(EngineError::InvalidConfig(
                            "two pieces of furniture occupy the same block",
                        ));
                    }
                    state.waiting.insert(chunk_of(cell));
                }
                unknown += usize::from(!self.content().kinds.contains_key(&piece.definition));
            }
            state.freed = unsettled
                .into_iter()
                .filter(|cell| !state.cells.contains_key(cell))
                .map(|cell| (cell, None))
                .collect();
            let chunks: Vec<_> = state.freed.keys().map(|cell| chunk_of(*cell)).collect();
            state.waiting.extend(chunks);
            state.pieces = pieces.clone();
            state.unsaved = undecided;
        }
        if interrupted > 0 {
            tracing::warn!(
                interrupted,
                undecided = left,
                "completed interrupted furniture changes"
            );
        }
        if unknown > 0 {
            tracing::warn!(
                unknown,
                "placed furniture is not in this release: it stays solid and invisible until it is removed"
            );
        }
        self.persist()?;
        let hidden = pieces
            .values()
            .filter(|piece| self.show(piece).is_err())
            .count();
        if hidden > 0 {
            tracing::warn!(hidden, "too many actors to show all furniture yet");
        }
        Ok(())
    }

    /// Forget freed cells whose saved terrain is free as well. Loaded chunks
    /// are written for that, beside the tick and beside other changes: a cell
    /// that a piece takes and frees again meanwhile has another number.
    fn trim(&self, world: &World, server: &Server) {
        let freed: Vec<_> = lock(&self.state).unsaved_terrain().collect();
        let chunks: BTreeSet<_> = freed.iter().map(|(cell, _)| chunk_of(*cell)).collect();
        let chunks: Vec<_> = chunks.iter().map(|(x, z)| Vector2::new(*x, *z)).collect();
        // Terrain that is never saved has no barriers to take away.
        if world.level.capabilities.chunk_saving
            && let Err(error) = server
                .runtime
                .block_on(world.level.save_chunk_snapshot(&chunks))
        {
            // Another save has the chunk right now. Tried again soon.
            tracing::debug!(%error, "cannot save the terrain below removed furniture yet");
            return;
        }
        let mut state = lock(&self.state);
        for (cell, number) in freed {
            if state.freed.get(&cell) == Some(&Some(number)) {
                state.freed.remove(&cell);
            }
        }
    }

    /// Whether more cells can be freed. Every change writes the whole list.
    fn may_free(&self) -> Result<(), Refusal> {
        if lock(&self.state).unsaved_terrain().count() < MAX_FREED {
            Ok(())
        } else {
            Err(Refusal::Storage)
        }
    }

    /// Finish what earlier changes had to leave open.
    fn tick(self: &Arc<Self>, server: &Server) {
        let compare = !lock(&self.state).waiting.is_empty();
        if compare {
            self.compare();
        }
        if !self
            .ticks
            .fetch_add(1, Ordering::Relaxed)
            .is_multiple_of(RETRY)
        {
            return;
        }
        let (show, settle, trim) = {
            let state = lock(&self.state);
            (
                !state.unshown.is_empty(),
                !state.unsaved.is_empty(),
                state.unsaved_terrain().count() >= SAVE_FREED,
            )
        };
        if show {
            self.show_rest();
        }
        if (settle || trim) && !self.settling.swap(true, Ordering::AcqRel) {
            let runtime = Arc::clone(self);
            server.runtime.spawn_blocking(move || {
                runtime.settle();
                if trim && let Ok((world, server)) = runtime.place_of_change() {
                    runtime.trim(&world, &server);
                }
                runtime.settling.store(false, Ordering::Release);
            });
        }
    }

    /// Scan the smaller set in a world with many distant pieces. Never hold
    /// state while looking up chunks because a world write takes the chunk
    /// lock first. Keep the usual comparison order.
    fn comparison_candidates(&self, world: &World) -> Vec<(i32, i32)> {
        let pending = lock(&self.state).waiting.len();
        let loaded = &world.level.loaded_chunks;
        // Counting loaded chunks alone takes a lock on every map shard.
        if pending <= 64 || pending <= loaded.len() {
            return lock(&self.state).waiting.iter().copied().collect();
        }
        let mut candidates: Vec<_> = loaded
            .iter()
            .map(|entry| (entry.key().x, entry.key().y))
            .collect();
        {
            let state = lock(&self.state);
            candidates.retain(|chunk| state.waiting.contains(chunk));
        }
        candidates.sort_unstable();
        candidates
    }

    /// Bring chunks that were loaded since the last tick in line with the
    /// records. Costs nothing once every such chunk was seen.
    fn compare(&self) {
        // A change in progress holds the lock for longer than a tick may wait.
        let Ok(_changes) = self.changes.try_lock() else {
            return;
        };
        let Some(world) = self.world.upgrade() else {
            return;
        };
        for (x, z) in self.comparison_candidates(&world) {
            let probe = BlockPos::new(x * 16, world.dimension.min_y, z * 16);
            if world.get_block_state_id_if_loaded(&probe).is_none() {
                continue;
            }
            let (solid, freed) = {
                let state = lock(&self.state);
                let solid: Vec<Cell> = state
                    .cells
                    .keys()
                    .filter(|cell| chunk_of(**cell) == (x, z))
                    .copied()
                    .collect();
                let freed: Vec<Cell> = state
                    .freed
                    .iter()
                    .filter(|(cell, settled)| settled.is_none() && chunk_of(**cell) == (x, z))
                    .map(|(cell, _)| *cell)
                    .collect();
                (solid, freed)
            };
            let mut complete = true;
            for cell in solid {
                complete &= Self::write(&world, cell, true, true);
            }
            for cell in freed {
                let cleared = Self::write(&world, cell, false, true);
                complete &= cleared;
                if cleared {
                    lock(&self.state).settle(cell);
                }
            }
            if complete {
                lock(&self.state).waiting.remove(&(x, z));
            }
        }
    }

    /// Whether a step takes a player into a piece. Vanilla clients stop at a
    /// barrier themselves, and one that is already inside may leave.
    fn blocks_step(&self, from: [f64; 3], to: [f64; 3]) -> bool {
        let state = lock(&self.state);
        if state.cells.is_empty() {
            return false;
        }
        let base = to.map(|v| v.floor() as i32);
        for x in base[0] - 1..=base[0] + 1 {
            for y in base[1]..=base[1] + 2 {
                for z in base[2] - 1..=base[2] + 1 {
                    let cell = [x, y, z];
                    if touches(to, cell) && !touches(from, cell) && state.cells.contains_key(&cell)
                    {
                        return true;
                    }
                }
            }
        }
        false
    }

    /// Run one change off the tick. Saving a record waits for the disk.
    fn queue(
        self: &Arc<Self>,
        server: &Server,
        player: Arc<Player>,
        change: impl FnOnce(&Self, &Arc<Player>) -> Result<(), Refusal> + Send + 'static,
    ) {
        let id = player.gameprofile.id;
        if let Err(refusal) = lock(&self.turns).begin(id, Instant::now()) {
            tell(&player, refusal);
            return;
        }
        let turn = Turn {
            runtime: Arc::clone(self),
            player: id,
        };
        server.runtime.spawn_blocking(move || {
            let result = change(&turn.runtime, &player);
            drop(turn);
            if let Err(refusal) = result {
                tell(&player, refusal);
            }
        });
    }

    /// The piece behind an actor, if the player who clicked could see it.
    fn seen(&self, actor: ActorId, ray: [[f64; 3]; 2]) -> Result<FurnitureRecord, Refusal> {
        let piece = self.piece(actor)?;
        let (world, _) = self.place_of_change()?;
        if clear_line(&world, &piece.cells, ray) {
            Ok(piece)
        } else {
            Err(Refusal::Blocked)
        }
    }

    /// A click that step 45's checks accepted. They do not look for walls.
    fn clicked(self: &Arc<Self>, event: &HitboxEvent) {
        let HitboxEvent::Hit(hit) = event else {
            return;
        };
        let actor = hit.hitbox.actor;
        {
            let mut state = lock(&self.state);
            let shown = state.actors.iter().find(|(_, shown)| **shown == actor);
            let Some(piece) = shown.map(|(piece, _)| *piece) else {
                return;
            };
            if hit.action == Interaction::Use && state.is_repeat(hit.player.0, piece, hit.tick) {
                return;
            }
        }
        let Some(server) = self.world.upgrade().and_then(|w| w.server.upgrade()) else {
            return;
        };
        let Some(player) = server.get_player_by_uuid(hit.player.0) else {
            return;
        };
        let (action, ray) = (hit.action, hit.ray);
        self.queue(&server, player, move |runtime, player| {
            let piece = runtime.seen(actor, ray)?;
            if action == Interaction::Attack {
                return runtime.remove(player, actor);
            }
            let inventory = player.inventory();
            let empty = inventory.get_stack_in_hand(Hand::Right).is_empty();
            if empty && player.get_entity().is_sneaking() {
                return runtime.turn(player, actor);
            }
            runtime.sit(player, &piece, ray[1])?;
            (runtime.listener)(&FurnitureUse {
                player: PlayerId(player.gameprofile.id),
                arrival: runtime.visits.arrival(player),
                piece: piece.id,
                definition: piece.definition,
            });
            Ok(())
        });
    }
}

fn tell(player: &Player, refusal: Refusal) {
    player.send_system_message(&TextComponent::text(refusal.to_string()));
}

/// Whether this is the player's connection now, and not one before it.
fn is_online(server: &Server, player: &Arc<Player>) -> bool {
    server
        .get_player_by_uuid(player.gameprofile.id)
        .is_some_and(|online| Arc::ptr_eq(&online, player))
}

/// An actor without a model. Everybody has it, with or without a pack.
fn cells_only(
    record: &FurnitureRecord,
    hitboxes: Vec<HitboxShape>,
) -> Result<ActorSpec, ActorError> {
    let rig = Rig::new(RuntimeRig {
        nodes: vec![RigNode {
            id: "furniture:cells".into(),
            parent: None,
            pivot: [0.; 3],
            rotation: [0.; 3],
            display: None,
        }],
    })?;
    let mut spec = ActorSpec::new(Arc::new(rig), Vec::new(), record.origin());
    spec.hitboxes = hitboxes;
    Ok(spec)
}

fn placed(id: Uuid) -> String {
    format!("{id}:placed")
}

fn removed(id: Uuid) -> String {
    format!("{id}:removed")
}

/// Take one item, from wherever a quick player moved it within the inventory.
/// Looking and taking are one step for everybody else who changes it. False if
/// there is none any more.
fn take_item(player: &Player, hand: Hand, item: ContentId) -> bool {
    let inventory = player.inventory();
    let mode = player.gamemode.load();
    let is_it = |stack: &ItemStack| blocks::identity(stack).is_some_and(|held| held.id == item);
    if hand == Hand::Left
        && let Some(slot) = inventory
            .equipment_slots
            .get(&PlayerInventory::OFF_HAND_SLOT)
    {
        let mut equipment = lock(&inventory.entity_equipment);
        let mut stack = equipment.get(slot);
        if is_it(&stack) {
            stack.decrement_unless_creative(mode, 1);
            equipment.put(slot, stack);
            return true;
        }
    }
    let selected = usize::from(inventory.get_selected_slot());
    let mut slots = inventory
        .main_inventory
        .write()
        .unwrap_or_else(PoisonError::into_inner);
    let Some(at) = std::iter::once(selected)
        .chain(0..slots.len())
        .find(|at| is_it(&slots[*at]))
    else {
        return false;
    };
    slots[at].decrement_unless_creative(mode, 1);
    true
}

fn can_add(slot: &ItemStack, stack: &ItemStack) -> bool {
    slot.are_items_and_components_equal(stack) && slot.item_count < slot.get_max_stack_size()
}

/// Return one item in the usual order while holding the same inventory
/// lock as the death drop pass.
fn refund(player: &Player, stack: ItemStack) -> Result<(), Refusal> {
    let inventory = player.inventory();
    let mut slots = crate::items::delivery_slots(player).map_err(|_| Refusal::Unavailable)?;
    let selected = &mut slots[usize::from(inventory.get_selected_slot())];
    if can_add(selected, &stack) {
        selected.increment(1);
    } else if let Some(slot) = inventory
        .equipment_slots
        .get(&PlayerInventory::OFF_HAND_SLOT)
        && let Some(held) = lock(&inventory.entity_equipment).equipment.get_mut(slot)
        && can_add(held, &stack)
    {
        held.increment(1);
    } else if let Some(slot) = slots.iter_mut().find(|slot| can_add(slot, &stack)) {
        slot.increment(1);
    } else {
        *slots
            .iter_mut()
            .find(|slot| slot.is_empty())
            .ok_or(Refusal::Inventory)? = stack;
    }
    Ok(())
}

fn has_room(player: &Player, stack: &ItemStack) -> bool {
    let inventory = player.inventory();
    let Ok(slots) = inventory.main_inventory.read() else {
        return false;
    };
    slots
        .iter()
        .any(|slot| slot.is_empty() || can_add(slot, stack))
}

/// Cells relative to the one a piece was placed in, as world blocks.
fn absolute(cells: BTreeSet<Cell>, [x, y, z]: Cell) -> BTreeSet<Cell> {
    cells
        .into_iter()
        .map(|[dx, dy, dz]| [x + dx, y + dy, z + dz])
        .collect()
}

/// The model of a piece with its turn and authored offset in front. The first
/// node turns the authored clickable boxes, while solid cells stay in line
/// with the world.
fn stand(rig: &RuntimeRig, shape: &atoll_content::Furniture, turn: f64) -> RuntimeRig {
    let node = |id: &str, parent, pivot, rotation| RigNode {
        id: id.into(),
        parent,
        pivot,
        rotation,
        display: None,
    };
    let offset = shape.display.translation.map(|v| f64::from(v) * 16.);
    let mut nodes = vec![
        node("furniture:turn", None, [0.; 3], [0., turn, 0.]),
        node(
            "furniture:model",
            Some(0),
            offset,
            shape.display.rotation.map(f64::from),
        ),
    ];
    nodes.extend(rig.nodes.iter().cloned().map(|mut node| {
        node.parent = Some(node.parent.map_or(1, |parent| parent + 2));
        node
    }));
    RuntimeRig { nodes }
}

/// A seat-height update for the same kinds, items and shapes. Existing
/// passengers keep their vehicle until they dismount.
pub struct FurnitureSwitch {
    runtime: Option<Arc<FurnitureRuntime>>,
    content: Arc<FurnitureContent>,
}

impl FurnitureSwitch {
    /// Reserve the boundary without waiting on a placement or save. Call
    /// the returned action only after the other registries are ready.
    pub fn try_enter(&mut self) -> Option<impl FnOnce() + '_> {
        let held = match &self.runtime {
            Some(runtime) => {
                let changes = runtime.changes.try_lock().ok()?;
                if *changes {
                    return None;
                }
                Some((runtime, changes))
            }
            None => None,
        };
        let content = &mut self.content;
        Some(move || {
            if let Some((runtime, _changes)) = held {
                std::mem::swap(&mut *lock(&runtime.content), content);
            }
        })
    }
}

impl RunningEngine {
    /// Prepare a release with unchanged placement items and collision cells.
    pub fn switch_furniture(&self, mut content: FurnitureContent) -> FurnitureSwitch {
        if self.server.pack_channel.get().is_none() {
            content.release = None;
        }
        FurnitureSwitch {
            runtime: self.furniture.0.get().cloned(),
            content: Arc::new(content),
        }
    }

    /// Install furniture for the overworld before admitting players and
    /// repair what a stop interrupted. Needs writable terrain. `listener` gets
    /// the uses of placed pieces that were not a turn. Install once per run.
    pub fn install_furniture(
        &self,
        mut content: FurnitureContent,
        listener: FurnitureListener,
    ) -> Result<(), EngineError> {
        // Without a proxy that delivers packs nobody can report one. Such a
        // server assumes that its players have the pack, as its menus do.
        if self.server.pack_channel.get().is_none() {
            content.release = None;
        }
        let worlds = self.server.worlds.load_full();
        let world = worlds
            .first()
            .ok_or(EngineError::InvalidConfig("no overworld"))?;
        if world.level.static_world.is_some() {
            return Err(EngineError::InvalidConfig(
                "furniture needs writable terrain",
            ));
        }
        let path = self
            .storage
            .upgrade()
            .ok_or(EngineError::InvalidConfig("engine stopped"))?
            .root
            .join(RECORDS);
        let mut saved = store::load(&path)?;
        if !path.try_exists()? {
            saved.pieces = std::mem::take(&mut content.map)
                .into_iter()
                .map(|piece| (piece.id, piece))
                .collect();
        }
        let by_item = content
            .kinds
            .iter()
            .map(|(id, kind)| (kind.item, *id))
            .collect();
        let runtime = Arc::new(FurnitureRuntime {
            visits: Arc::clone(&self.visits),
            content: Mutex::new(Arc::new(content)),
            by_item,
            items: Arc::clone(&self.items),
            blocks: Arc::clone(&self.blocks),
            actors: self.actors(),
            world: Arc::downgrade(world),
            path,
            listener,
            changes: Mutex::new(false),
            state: Mutex::new(State {
                pieces: saved.pieces,
                ..State::default()
            }),
            turns: Mutex::default(),
            writes: AtomicU64::new(0),
            ticks: AtomicU64::new(0),
            settling: AtomicBool::new(false),
            clicks: OnceLock::new(),
            #[cfg(test)]
            stop_at: Mutex::new(None),
        });
        runtime.recover(&self.server, saved.freed)?;
        if self.furniture.0.set(Arc::clone(&runtime)).is_err() {
            return Err(EngineError::InvalidConfig("furniture already installed"));
        }
        self.guard_blocks(world);
        let clicks = Arc::downgrade(&runtime);
        let subscription =
            runtime
                .actors
                .subscribe_hitboxes(Arc::new(move |event: &HitboxEvent| {
                    if let Some(runtime) = clicks.upgrade() {
                        runtime.clicked(event);
                    }
                }));
        let _ = runtime.clicks.set(subscription);
        events::register(&self.server, &runtime);
        Ok(())
    }

    /// Whether the overworld has records of placed furniture, of this run or an
    /// earlier one.
    pub fn has_furniture_records(&self) -> bool {
        self.storage
            .upgrade()
            .is_some_and(|storage| storage.root.join(RECORDS).exists())
    }

    /// Let custom blocks and furniture judge every block write of a world.
    pub(crate) fn guard_blocks(&self, world: &World) {
        world.block_guard.get_or_init(|| {
            Arc::new(Guards {
                blocks: Arc::clone(&self.blocks),
                furniture: Arc::clone(&self.furniture),
            })
        });
    }

    /// Remove pieces of the overworld without a click, off the tick. An owner
    /// who is on this server and not in creative mode gets the item back, and
    /// keeps the piece during respawn or while their inventory is full.
    /// `None` without furniture.
    pub fn remove_furniture(
        &self,
        target: FurnitureTarget,
    ) -> Option<JoinHandle<FurnitureRemoval>> {
        let runtime = Arc::clone(self.furniture.0.get()?);
        Some(
            self.server
                .runtime
                .spawn_blocking(move || runtime.clear(target)),
        )
    }

    /// Grows with every change of the placed pieces. `None` without furniture.
    pub fn furniture_changes(&self) -> Option<u64> {
        let runtime = self.furniture.0.get()?;
        Some(runtime.writes.load(Ordering::Acquire))
    }

    /// Whether the running release has a kind of furniture.
    pub fn has_furniture_kind(&self, kind: ContentId) -> bool {
        self.furniture
            .0
            .get()
            .is_some_and(|runtime| runtime.content().kinds.contains_key(&kind))
    }

    /// Every placed piece in ID order, including changes in progress.
    pub fn placed_furniture(&self) -> Vec<FurnitureRecord> {
        self.furniture.0.get().map_or_else(Vec::new, |runtime| {
            lock(&runtime.state).pieces.values().cloned().collect()
        })
    }
}
