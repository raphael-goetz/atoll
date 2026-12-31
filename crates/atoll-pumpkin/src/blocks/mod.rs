//! Custom blocks in one writable overworld: carrier substitution, atomic
//! commits of the logical sidecar with the physical write, placement,
//! breaking, drops, sounds, per-viewer encoding and persistence.
//!
//! The runtime owns a sparse [`BlockChunk`] per chunk. A world write guard
//! (patch P052) runs under Pumpkin's chunk lock for every block change. It
//! commits a planned sidecar edit together with the physical carrier and
//! refuses every other change of an owned cell, such as note tuning, neighbour
//! updates, redstone, fluids, pistons and explosions. Viewers receive states
//! through [`BlockChunk::encode`] for chunks, single changes and section
//! updates alike (patch P053 lets the packet hook replace a payload).

mod bedrock;
mod events;
mod store;
mod view;
#[cfg(test)]
mod writes;

use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet, HashMap},
    path::PathBuf,
    sync::{Arc, Mutex, PoisonError, Weak},
};

use atoll_content::{
    BlockChunk, BlockEdit, BlockFallback, BlockMutationError, BlockRegistry, CarrierFamily,
    CarrierState, ContentId, ItemRegistry, LocalBlockPos, LogicalBlockState, RegisteredBlock,
    StoredBlock,
};
use atoll_types::ReleaseId;
use pumpkin_core::world::{BlockFlags, BlockWriteGuard, World};
use pumpkin_data::{Block, BlockStateId, item_stack::ItemStack};
use pumpkin_util::math::position::BlockPos;

pub(crate) use events::{identity, resync};

use crate::{
    EngineError, RunningEngine,
    items::{Installed, ItemRuntime},
};

/// Java resource location and complete state selector of a family-local slot,
/// as produced by the pack compiler's carrier catalog.
pub type CarrierStates = fn(CarrierFamily, u32) -> Option<(&'static str, String)>;

/// A released block table for the engine's overworld.
#[derive(Clone)]
pub struct BlockContent {
    /// Active blocks and reservations of the pinned release and world.
    pub registry: Arc<BlockRegistry>,
    /// Items used for placement and drops in the same release.
    pub items: Arc<ItemRegistry>,
    /// Carrier catalog of the release's target.
    pub states: CarrierStates,
    /// Release whose base pack carries the custom models. Viewers on a trusted
    /// proxy see carriers only once the proxy reports this release applied.
    pub release: Option<ReleaseId>,
    /// Treat connections without a proxy pack report as having the pack.
    /// Use only where every client is known to load the same release.
    pub direct_pack: bool,
    /// Locale for item names on dropped stacks.
    pub locale: String,
}

/// A host edit of one custom cell failed.
#[derive(Debug, thiserror::Error)]
pub enum BlockEditError {
    /// Blocks are not installed or the engine stopped.
    #[error(transparent)]
    Engine(#[from] EngineError),
    /// The edit was invalid, stale, out of the world or in an unloaded chunk.
    #[error(transparent)]
    Rejected(#[from] BlockMutationError),
}

/// One placed custom block, for inspection tools.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PlacedBlock {
    /// Absolute block position.
    pub position: [i32; 3],
    /// Permanent ID, schema and properties as committed.
    pub logical: LogicalBlockState,
    /// Physical carrier at commit time.
    pub carrier: CarrierState,
    /// Whether the active release still grants this cell its behavior.
    pub active: bool,
}

thread_local! {
    // The one write the current thread is about to perform for the runtime.
    static PLANNED: RefCell<Option<Planned>> = const { RefCell::new(None) };
}

struct Planned {
    position: BlockPos,
    expected: BlockStateId,
    revision: u64,
    edit: BlockEdit,
}

pub(crate) struct BlockRuntime {
    registry: Arc<BlockRegistry>,
    release: Mutex<Option<ReleaseId>>,
    direct_pack: bool,
    /// Use policy and events of the items that place blocks.
    items: Arc<ItemRuntime>,
    /// The items that this release's blocks place or drop, while the engine has
    /// no item registry.
    fallback: Arc<Installed>,
    world: Weak<World>,
    min_y: i32,
    to_engine: BTreeMap<CarrierState, BlockStateId>,
    from_engine: HashMap<u16, CarrierState>,
    chunks: Mutex<HashMap<(i32, i32), BlockChunk>>,
    path: PathBuf,
}

pub(crate) fn resolve_state(name: &str, selector: &str) -> Option<BlockStateId> {
    let block = Block::from_name(name)?;
    let properties = selector
        .split(',')
        .filter(|pair| !pair.is_empty())
        .map(|pair| {
            let (key, value) = pair.split_once('=')?;
            block.parse_property(key, value).ok()
        })
        .collect::<Option<Vec<_>>>()?;
    if properties.is_empty() {
        return Some(block.default_state.id);
    }
    Some(block.state_from_properties(&properties)?.id)
}

fn split(position: &BlockPos) -> Option<((i32, i32), LocalBlockPos)> {
    let [x, y, z] = [position.0.x, position.0.y, position.0.z];
    let local = LocalBlockPos::new(x.rem_euclid(16) as u8, y, z.rem_euclid(16) as u8)?;
    Some(((x.div_euclid(16), z.div_euclid(16)), local))
}

impl BlockRuntime {
    /// Restrict inspection to nearby custom cells. The caller reads the
    /// physical world only after releasing this sidecar lock.
    pub(crate) fn debug_cells(&self, [x, _, z]: [i32; 3], mut visit: impl FnMut([i32; 3])) {
        let chunks = self.chunks();
        let (cx, cz) = (x.div_euclid(16), z.div_euclid(16));
        for x in cx - 1..=cx + 1 {
            for z in cz - 1..=cz + 1 {
                if let Some(chunk) = chunks.get(&(x, z)) {
                    for (local, _) in chunk.iter() {
                        let (dx, y, dz) = local.coordinates();
                        visit([x * 16 + i32::from(dx), y, z * 16 + i32::from(dz)]);
                    }
                }
            }
        }
    }

    fn new(
        content: BlockContent,
        items: Arc<ItemRuntime>,
        world: &Arc<World>,
        path: PathBuf,
    ) -> Result<Self, EngineError> {
        // Blocks must not depend on items that they neither place nor drop.
        let used: BTreeSet<ContentId> = content
            .registry
            .iter()
            .flat_map(|block| {
                let drops = block.block.drops.iter().map(|drop| drop.item);
                block.block.item.into_iter().chain(drops)
            })
            .collect();
        let fallback = Installed::prepare_only(
            content.release,
            Arc::clone(&content.items),
            &content.locale,
            |item| used.contains(&item),
        )
        .map_err(|error| EngineError::Setup(Box::new(error)))?;
        let mut to_engine = BTreeMap::new();
        let mut from_engine = HashMap::new();
        let mut map = |state: CarrierState| -> Result<BlockStateId, EngineError> {
            let (name, selector) = (content.states)(state.family, state.slot).ok_or(
                EngineError::InvalidConfig("carrier outside the Java catalog"),
            )?;
            let id = resolve_state(name, &selector)
                .ok_or(EngineError::InvalidConfig("carrier unknown to the engine"))?;
            to_engine.insert(state, id);
            from_engine.insert(id.as_u16(), state);
            Ok(id)
        };
        for block in content.registry.iter() {
            if block.block.carrier == CarrierFamily::DisplayEntity {
                continue;
            }
            for assignment in &block.assignments {
                let state = assignment.state();
                map(state)?;
                if let Some(replacement) = state.vanilla_replacement() {
                    map(replacement)?;
                    if state.family == CarrierFamily::Mushroom {
                        map(CarrierState {
                            family: CarrierFamily::NoteBlock,
                            slot: 0,
                        })?;
                    }
                }
            }
        }
        Ok(Self {
            min_y: world.dimension.min_y,
            world: Arc::downgrade(world),
            to_engine,
            from_engine,
            chunks: Mutex::new(store::load(&path)?),
            registry: content.registry,
            release: Mutex::new(content.release),
            direct_pack: content.direct_pack,
            items,
            fallback: Arc::new(fallback),
            path,
        })
    }

    fn registry(&self) -> &BlockRegistry {
        &self.registry
    }

    /// The complete stack of a release item, as the item policy expects it.
    fn stack(&self, item: ContentId, count: u8) -> Option<ItemStack> {
        self.installed_items().stack(item, count).ok()
    }

    fn installed_items(&self) -> Arc<Installed> {
        self.items
            .current()
            .unwrap_or_else(|| Arc::clone(&self.fallback))
    }

    fn chunks(&self) -> std::sync::MutexGuard<'_, HashMap<(i32, i32), BlockChunk>> {
        self.chunks.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn is_world(&self, world: &Arc<World>) -> bool {
        std::ptr::eq(self.world.as_ptr(), Arc::as_ptr(world))
    }

    fn engine_state(&self, carrier: CarrierState) -> Option<BlockStateId> {
        self.to_engine.get(&carrier).copied()
    }

    fn fallback_state(fallback: BlockFallback) -> Option<BlockStateId> {
        let (name, selector) = fallback.state();
        resolve_state(name, selector)
    }

    pub(crate) fn stored(&self, position: &BlockPos) -> Option<StoredBlock> {
        let (chunk, local) = split(position)?;
        self.chunks().get(&chunk)?.get(local).cloned()
    }

    /// The active definition of an owned cell whose carrier is still bound.
    fn active(&self, position: &BlockPos) -> Option<RegisteredBlock> {
        let (chunk, local) = split(position)?;
        let chunks = self.chunks();
        chunks.get(&chunk)?.active(local, self.registry()).cloned()
    }

    /// Validate an edit against the current revision, then perform the
    /// physical write. The guard commits the sidecar under the chunk lock.
    pub(crate) fn write(
        &self,
        world: &Arc<World>,
        position: BlockPos,
        replacement: Option<LogicalBlockState>,
        expected: BlockStateId,
    ) -> Result<(), BlockMutationError> {
        let (chunk, local) = split(&position).ok_or(BlockMutationError::NoChange)?;
        let edit = BlockEdit {
            position: local,
            replacement,
        };
        let (revision, physical) = {
            let mut chunks = self.chunks();
            let mut empty = BlockChunk::default();
            let entry = chunks.get_mut(&chunk).unwrap_or(&mut empty);
            let revision = entry.revision();
            let prepared = entry.prepare(revision, [edit.clone()], self.registry())?;
            let after = prepared.changes()[0].after.as_ref().map(|s| s.carrier);
            drop(prepared);
            (revision, after)
        };
        let new = match physical {
            Some(carrier) => self
                .engine_state(carrier)
                .ok_or(BlockMutationError::Inactive)?,
            None => BlockStateId::AIR,
        };
        PLANNED.with(|planned| {
            *planned.borrow_mut() = Some(Planned {
                position,
                expected,
                revision,
                edit,
            });
        });
        let written = world.set_block_state_if(&position, new, BlockFlags::NOTIFY_ALL, |old| {
            old == expected
        });
        let unused = PLANNED.with(|planned| planned.borrow_mut().take());
        match (written, unused) {
            (Some(_), None) => Ok(()),
            _ => Err(BlockMutationError::StaleRevision),
        }
    }

    fn placed(&self) -> Vec<PlacedBlock> {
        let chunks = self.chunks();
        let mut placed = Vec::new();
        for (&(cx, cz), chunk) in chunks.iter() {
            for (local, stored) in chunk.iter() {
                let (x, y, z) = local.coordinates();
                placed.push(PlacedBlock {
                    position: [cx * 16 + i32::from(x), y, cz * 16 + i32::from(z)],
                    logical: stored.logical.clone(),
                    carrier: stored.carrier,
                    active: chunk.active(local, self.registry()).is_some(),
                });
            }
        }
        placed.sort_by_key(|p| (p.position[1], p.position[2], p.position[0]));
        placed
    }

    pub(crate) fn save(&self) -> Result<(), EngineError> {
        store::save(&self.path, &self.chunks())
    }
}

impl BlockWriteGuard for BlockRuntime {
    fn permit(&self, position: &BlockPos, old: BlockStateId, _new: BlockStateId) -> bool {
        let Some((chunk, local)) = split(position) else {
            return true;
        };
        let planned = PLANNED.with(|planned| {
            planned
                .borrow_mut()
                .take_if(|planned| planned.position == *position)
        });
        let mut chunks = self.chunks();
        let Some(planned) = planned else {
            return chunks.get(&chunk).is_none_or(|c| c.get(local).is_none());
        };
        if old != planned.expected {
            return false;
        }
        let entry = chunks.entry(chunk).or_default();
        match entry.prepare(planned.revision, [planned.edit], self.registry()) {
            Ok(prepared) => {
                prepared.commit();
                true
            }
            Err(_) => false,
        }
    }
}

/// Shared between the engine handle and its shutdown task.
#[derive(Default)]
pub(crate) struct Slot(std::sync::OnceLock<Arc<BlockRuntime>>);

impl Slot {
    /// The installed runtime, if the world has custom blocks.
    pub(crate) fn runtime(&self) -> Option<Arc<BlockRuntime>> {
        self.0.get().cloned()
    }

    /// Persist the sidecar before the world is published. No-op without blocks.
    pub(crate) fn save(&self) -> Result<(), EngineError> {
        self.0.get().map_or(Ok(()), |runtime| runtime.save())
    }
}

/// Sidecar location inside the world tree, so checkpoints include it.
const SIDECAR: &str = "atoll-blocks.json";

impl RunningEngine {
    /// Protect retired cells in a writable world with no active block definitions.
    /// Returns false if there are no saved records to guard.
    pub fn guard_saved_blocks(&self) -> Result<bool, EngineError> {
        let worlds = self.server.worlds.load();
        let world = worlds
            .first()
            .ok_or(EngineError::InvalidConfig("no overworld"))?;
        if world.level.static_world.is_some() {
            return Ok(false);
        }
        let path = self
            .storage
            .upgrade()
            .ok_or(EngineError::InvalidConfig("engine stopped"))?
            .root
            .join(SIDECAR);
        if !path.try_exists()? {
            return Ok(false);
        }
        let set = atoll_content::ContentSet::default();
        let registry = BlockRegistry::compile(&set, &Default::default(), &Default::default())
            .map_err(|_| EngineError::InvalidConfig("empty block registry"))?;
        let items = ItemRegistry::compile(&set, &BTreeMap::new())
            .map_err(|_| EngineError::InvalidConfig("empty item registry"))?;
        let content = BlockContent {
            registry: Arc::new(registry),
            items: Arc::new(items),
            states: |_, _| None,
            release: None,
            direct_pack: false,
            locale: "en".into(),
        };
        self.install_block_runtime(content, true)
    }

    /// Prepare a tick-boundary change of the viewer pack pin. The host must
    /// first check that all block definitions and allocations are unchanged.
    pub fn repin_blocks(&self, release: ReleaseId) -> impl FnOnce() + Send + 'static {
        let runtime = self.blocks.runtime();
        move || {
            if let Some(runtime) = runtime {
                *runtime
                    .release
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner) = Some(release);
            }
        }
    }

    /// Install custom blocks for the overworld before admitting players.
    ///
    /// Requires writable storage. Loads the saved sidecar, installs the write
    /// guard and the placement, break and viewer hooks. One allocation per run.
    pub fn install_blocks(&self, content: BlockContent) -> Result<(), EngineError> {
        self.install_block_runtime(content, false).map(|_| ())
    }

    fn install_block_runtime(
        &self,
        content: BlockContent,
        saved_only: bool,
    ) -> Result<bool, EngineError> {
        let worlds = self.server.worlds.load_full();
        let world = worlds
            .first()
            .ok_or(EngineError::InvalidConfig("no overworld"))?;
        if world.level.static_world.is_some() {
            return Err(EngineError::InvalidConfig(
                "custom blocks need writable terrain",
            ));
        }
        let root = self
            .storage
            .upgrade()
            .ok_or(EngineError::InvalidConfig("engine stopped"))?
            .root
            .clone();
        let runtime = Arc::new(BlockRuntime::new(
            content,
            Arc::clone(&self.items),
            world,
            root.join(SIDECAR),
        )?);
        // Removing the last cell leaves a valid, empty sidecar. Inspect the
        // loaded records before installing the per-write guard and hooks.
        if saved_only && runtime.chunks().is_empty() {
            return Ok(false);
        }
        if self.blocks.0.set(Arc::clone(&runtime)).is_err() {
            return Err(EngineError::InvalidConfig(
                "custom blocks already installed",
            ));
        }
        self.guard_blocks(world);
        world
            .bedrock_blocks
            .set(runtime.clone())
            .map_err(|_| EngineError::InvalidConfig("custom block view already installed"))?;
        events::register(&self.server, &runtime);
        // With only retired cells there is no substitution to make.
        if !runtime.from_engine.is_empty() {
            view::register(&self.server, &runtime);
        }
        Ok(true)
    }

    /// Committed custom cells in height, Z, X order, including inert ones.
    pub fn placed_blocks(&self) -> Vec<PlacedBlock> {
        self.blocks.0.get().map(|r| r.placed()).unwrap_or_default()
    }

    /// Place, replace or remove custom blocks as the host, in one batch
    /// before the next tick. Use this for tools and bulk edits. Each edit
    /// commits its sidecar cell and physical carrier together like a player
    /// edit and reaches viewers in the same tick. Edits play no sounds and
    /// drop nothing. A placement overwrites the vanilla block in the cell.
    /// Edits before the first rejection stay committed. The error gives
    /// only the reason for rejection. Chunks must be loaded.
    pub async fn set_custom_blocks(
        &self,
        edits: Vec<([i32; 3], Option<LogicalBlockState>)>,
    ) -> Result<(), BlockEditError> {
        let runtime = self
            .blocks
            .0
            .get()
            .cloned()
            .ok_or(EngineError::InvalidConfig("custom blocks not installed"))?;
        let receipt = self
            .commands()
            .try_enqueue(move |_| {
                let world = runtime
                    .world
                    .upgrade()
                    .ok_or(BlockMutationError::NoChange)?;
                for ([x, y, z], block) in edits {
                    let position = BlockPos::new(x, y, z);
                    let expected = world
                        .get_block_state_id_if_loaded(&position)
                        .ok_or(BlockMutationError::NoChange)?;
                    runtime.write(&world, position, block, expected)?;
                }
                Ok::<_, BlockMutationError>(())
            })
            .map_err(EngineError::from)?;
        Ok(receipt.wait().await.map_err(EngineError::from)?.1?)
    }

    /// Give a player the custom item that places `block`, in the selected slot.
    pub fn give_block_item(
        &self,
        player: uuid::Uuid,
        block: ContentId,
        count: u8,
    ) -> Result<(), EngineError> {
        let runtime = self
            .blocks
            .0
            .get()
            .ok_or(EngineError::InvalidConfig("custom blocks not installed"))?;
        let item = runtime
            .registry()
            .get(block)
            .and_then(|b| b.block.item)
            .ok_or(EngineError::InvalidConfig("block has no item"))?;
        let stack = runtime
            .stack(item, count)
            .ok_or(EngineError::InvalidConfig("item cannot be stacked"))?;
        let player = self
            .server
            .get_player_by_uuid(player)
            .ok_or(EngineError::InvalidConfig("player offline"))?;
        player
            .inventory()
            .set_stack_in_hand(pumpkin_util::Hand::Right, stack);
        Ok(())
    }

    /// Custom item stacks lying in the overworld, by permanent ID and count.
    pub fn dropped_items(&self) -> Vec<(ContentId, u8)> {
        let worlds = self.server.worlds.load_full();
        let Some(world) = worlds.first() else {
            return Vec::new();
        };
        let mut found = Vec::new();
        for entity in world.entities.load().iter() {
            if let Some(item) = entity.get_item_entity() {
                item.insert_into(|stack| {
                    if let Some(id) = events::identity(&stack) {
                        found.push((id.id, stack.item_count));
                    }
                    stack
                });
            }
        }
        found.sort();
        found
    }
}
