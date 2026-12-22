//! Bulk edits of a build world: reading cells away from the tick, writing them
//! in slices that respect a time budget, and saving at the tick boundary that
//! ends an edit. What to write is decided by `atoll-build`.
//!
//! Every write goes through Pumpkin's ordinary block write, one position at a
//! time, so light, listeners, points of interest and the custom block guard
//! see it. Custom cells use the block runtime's own commit.

use std::{
    io::{self, Cursor},
    sync::Arc,
    time::{Duration, Instant},
};

use atoll_content::LogicalBlockState;
use pumpkin_core::{
    block::entities::{BlockEntity, block_entity_from_nbt, create_block_entity_for_state},
    entity::{EntityBase, r#type::load_static_entity_from_nbt},
    world::{BlockFlags, World},
};
use pumpkin_data::{
    Block, BlockStateId, Property,
    block_properties::{ChestType, SideChainPart, StairsShape},
    block_rotation::{Mirror, Rotation},
};
use pumpkin_nbt::{
    Nbt, NbtCompound, deserializer::NbtReadHelperJava, serializer::NbtWriteHelperJava, tag::NbtTag,
};
use pumpkin_util::math::{position::BlockPos, vector3::Vector3};
use uuid::Uuid;

use crate::{CommandError, EngineError, RunningEngine, blocks::BlockRuntime};

/// Display entities an edit can place and take back.
const DISPLAYS: [&str; 3] = ["block_display", "item_display", "text_display"];
/// Changes between two looks at the clock.
const CLOCK_INTERVAL: usize = 8;
/// How long to wait when the tick queue is full.
const QUEUE_RETRY: Duration = Duration::from_millis(50);

/// The content of one block position.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EditBlock {
    /// Block state ID. For a custom block, its carrier.
    pub state: u16,
    /// Block entity as unnamed NBT with sorted keys, without its position.
    pub entity: Option<Vec<u8>>,
    /// Logical state of a custom block, as JSON.
    pub custom: Option<String>,
}

/// A display entity.
#[derive(Clone, Debug, PartialEq)]
pub struct EditDisplay {
    /// Entity UUID.
    pub id: Uuid,
    /// Absolute position.
    pub position: [f64; 3],
    /// Yaw in degrees from 0 to below 360, and pitch.
    pub rotation: [f32; 2],
    /// Unnamed NBT with sorted keys, without UUID, position, rotation and
    /// what only describes the moment.
    pub nbt: Vec<u8>,
    /// Whether the display has no translation or rotation of its own, which a
    /// mirror image would have to change. Read from `nbt`, ignored on writes.
    pub untransformed: bool,
}

/// One block to write.
#[derive(Clone, Debug)]
pub struct BlockWrite {
    /// Absolute position.
    pub position: [i32; 3],
    /// Content that must be there. Anything else is left alone.
    pub old: EditBlock,
    /// Content to write.
    pub new: EditBlock,
}

/// One display to add or remove.
#[derive(Clone, Debug)]
pub enum DisplayWrite {
    /// Add it, unless an entity with its UUID exists.
    Add(EditDisplay),
    /// Remove the entity with this UUID, if it exists.
    Remove(Uuid),
}

/// Blocks, then displays.
#[derive(Clone, Debug, Default)]
pub struct EditBatch {
    /// Block writes.
    pub blocks: Vec<BlockWrite>,
    /// Display writes.
    pub displays: Vec<DisplayWrite>,
}

/// How to write a batch.
#[derive(Clone)]
pub struct EditOptions {
    /// Time one tick may spend. Every tick writes at least a few blocks.
    pub budget: Duration,
    /// Update neighbors as if the blocks were placed by hand.
    pub neighbors: bool,
    /// Asked in every tick, right before its first write.
    pub allowed: Arc<dyn Fn() -> bool + Send + Sync>,
    /// Told the number of changes after every tick.
    pub written: Arc<dyn Fn(u64) + Send + Sync>,
}

/// A batch stopped early. What was written before stays in the world.
#[derive(Debug, thiserror::Error)]
pub enum EditWriteError {
    /// `allowed` said no.
    #[error("edit permission denied")]
    Denied,
    /// The engine stopped or refused the command.
    #[error(transparent)]
    Engine(#[from] EngineError),
}

/// The block a state belongs to, or `None` for an unknown state.
pub fn block_of_state(state: u16) -> Option<u16> {
    Some(BlockStateId::new(state)?.to_block_id().as_u16())
}

/// Resolve `minecraft:name[key=value,…]`. Either all properties are named or
/// none, which means the block's default state.
pub fn state_from_name(name: &str) -> Option<u16> {
    let (block, selector) = match name.split_once('[') {
        Some((block, rest)) => (block, rest.strip_suffix(']')?),
        None => (name, ""),
    };
    crate::blocks::resolve_state(block, selector).map(BlockStateId::as_u16)
}

/// The mirror image along X. The registry follows the game, which leaves the
/// corners of most stairs, the halves of double chests and shelves as they are. In an
/// image, left and right always change places.
fn mirror_state(state: BlockStateId) -> Option<BlockStateId> {
    let block = Block::from_state_id(state);
    let image = state.mirror(Mirror::FrontBack).id;
    let Some(before) = block.properties(state) else {
        return Some(image);
    };
    let swapped = before.to_props().into_iter().find_map(|property| {
        Some(match property {
            Property::StairsShape(shape) => Property::StairsShape(match shape {
                StairsShape::Straight => StairsShape::Straight,
                StairsShape::InnerLeft => StairsShape::InnerRight,
                StairsShape::InnerRight => StairsShape::InnerLeft,
                StairsShape::OuterLeft => StairsShape::OuterRight,
                StairsShape::OuterRight => StairsShape::OuterLeft,
            }),
            Property::ChestType(kind) => Property::ChestType(match kind {
                ChestType::Single => ChestType::Single,
                ChestType::Left => ChestType::Right,
                ChestType::Right => ChestType::Left,
            }),
            Property::SideChain(part) => Property::SideChain(match part {
                SideChainPart::Left => SideChainPart::Right,
                SideChainPart::Right => SideChainPart::Left,
                part => part,
            }),
            _ => return None,
        })
    });
    let Some(swapped) = swapped else {
        return Some(image);
    };
    let mut properties = block.properties(image)?.to_props();
    for property in &mut properties {
        if std::mem::discriminant(property) == std::mem::discriminant(&swapped) {
            *property = swapped;
        }
    }
    Some(block.state_from_properties(&properties)?.id)
}

/// Mirror a state along X, then turn it clockwise.
pub fn turn_state(state: u16, mirrored: bool, quarters: u8) -> Option<u16> {
    let mut state = BlockStateId::new(state)?;
    if mirrored {
        state = mirror_state(state)?;
    }
    let rotation = match quarters % 4 {
        0 => return Some(state.as_u16()),
        1 => Rotation::Clockwise90,
        2 => Rotation::Rotate180,
        _ => Rotation::CounterClockwise90,
    };
    Some(state.rotate(rotation).id.as_u16())
}

/// The block entity a block will have after it was written with this data, or
/// with none. Returns `Some(None)` for a block that has no block entity and
/// `None` if the data belongs to another block.
pub fn canonical_entity(state: u16, nbt: Option<&[u8]>) -> Option<Option<Vec<u8>>> {
    let state = BlockStateId::new(state)?;
    let Some(nbt) = nbt else {
        let entity = create_block_entity_for_state(state, BlockPos::new(0, 0, 0));
        return Some(entity.and_then(|entity| entity_bytes(&*entity)));
    };
    let native = create_block_entity_for_state(state, BlockPos::new(0, 0, 0))?;
    let entity = block_entity(nbt, BlockPos::new(0, 0, 0))?;
    if entity.resource_location() != native.resource_location() {
        return None;
    }
    entity_bytes(&*entity).map(Some)
}

fn decode(bytes: &[u8]) -> Option<NbtCompound> {
    let mut reader = NbtReadHelperJava::new(Cursor::new(bytes));
    Some(Nbt::read_unnamed(&mut reader).ok()?.root_tag)
}

/// Pumpkin keeps compounds in a hash map. Sort the keys, so that equal data
/// gives equal bytes.
fn encode(compound: &NbtCompound) -> Option<Vec<u8>> {
    let mut out = vec![10];
    content(compound, &mut out)?;
    Some(out)
}

fn content(compound: &NbtCompound, out: &mut Vec<u8>) -> Option<()> {
    let mut fields: Vec<_> = compound.child_tags.iter().collect();
    fields.sort_unstable_by_key(|(name, _)| *name);
    for (name, tag) in fields {
        out.push(tag.get_type_id());
        value(&NbtTag::String(name.clone()), out)?;
        value(tag, out)?;
    }
    out.push(0);
    Some(())
}

fn value(tag: &NbtTag, out: &mut Vec<u8>) -> Option<()> {
    match tag {
        NbtTag::Compound(compound) => return content(compound, out),
        NbtTag::List(items) => {
            // Lists of one nested kind hold compounds that need sorting too.
            // Leave everything else to Pumpkin.
            if let Some(kind @ (9 | 10)) = items.first().map(NbtTag::get_type_id)
                && items.iter().all(|item| item.get_type_id() == kind)
            {
                out.push(kind);
                out.extend(i32::try_from(items.len()).ok()?.to_be_bytes());
                return items.iter().try_for_each(|item| value(item, out));
            }
        }
        _ => {}
    }
    tag.clone()
        .serialize_data(&mut NbtWriteHelperJava::new(&mut *out))
        .ok()
}

fn entity_bytes(entity: &dyn BlockEntity) -> Option<Vec<u8>> {
    let mut nbt = NbtCompound::new();
    entity.write_internal(&mut nbt);
    for key in ["x", "y", "z"] {
        nbt.child_tags.remove(key);
    }
    encode(&nbt)
}

fn block_entity(bytes: &[u8], position: BlockPos) -> Option<Arc<dyn BlockEntity>> {
    let mut nbt = decode(bytes)?;
    nbt.put_int("x", position.0.x);
    nbt.put_int("y", position.0.y);
    nbt.put_int("z", position.0.z);
    block_entity_from_nbt(&nbt)
}

fn read(
    world: &World,
    runtime: Option<&Arc<BlockRuntime>>,
    position: BlockPos,
) -> Option<EditBlock> {
    let state = world.get_block_state_id_if_loaded(&position)?;
    let entity = if Block::from_state_id(state).has_block_entity() {
        world
            .get_block_entity(&position)
            .and_then(|entity| entity_bytes(&*entity))
    } else {
        None
    };
    let custom = runtime
        .and_then(|runtime| runtime.stored(&position))
        .and_then(|stored| serde_json::to_string(&stored.logical).ok());
    Some(EditBlock {
        state: state.as_u16(),
        entity,
        custom,
    })
}

/// Write one block if it still is what the edit expects.
fn write(
    world: &Arc<World>,
    runtime: Option<&Arc<BlockRuntime>>,
    change: &BlockWrite,
    flags: BlockFlags,
) -> bool {
    let [x, y, z] = change.position;
    let position = BlockPos::new(x, y, z);
    if read(world, runtime, position).as_ref() != Some(&change.old) {
        return false;
    }
    let (Some(mut old), Some(new)) = (
        BlockStateId::new(change.old.state),
        BlockStateId::new(change.new.state),
    ) else {
        return false;
    };
    if change.old.custom.is_some() || change.new.custom.is_some() {
        let Some(runtime) = runtime else { return false };
        let logical = match &change.new.custom {
            None => None,
            Some(json) => match serde_json::from_str::<LogicalBlockState>(json) {
                Ok(logical) => Some(logical),
                Err(_) => return false,
            },
        };
        let custom = logical.is_some();
        // The runtime's commit knows no flags. Take a container away first,
        // or it spills what the journal already holds.
        if custom && change.old.entity.is_some() {
            world.remove_block_entity(&position);
        }
        // One commit of the carrier and its data, under the chunk's lock.
        if change.old.custom != change.new.custom
            && runtime.write(world, position, logical, old).is_err()
        {
            return false;
        }
        if custom {
            return true;
        }
        // The cell is free now, and holds air.
        old = BlockStateId::AIR;
    }
    if old != new
        && world
            .set_block_state_if(&position, new, flags, |state| state == old)
            .is_none()
    {
        return false;
    }
    match &change.new.entity {
        Some(bytes) => {
            // Checked by `canonical_entity` before the edit was journaled.
            if let Some(entity) = block_entity(bytes, position) {
                world.add_block_entity(entity);
            }
        }
        None => {
            if !Block::from_state_id(new).has_block_entity() && change.old.entity.is_some() {
                world.remove_block_entity(&position);
            }
        }
    }
    true
}

fn display_of(entity: &dyn EntityBase) -> Option<EditDisplay> {
    let base = entity.get_entity();
    if !DISPLAYS.contains(&base.entity_type.resource_name) || base.is_removed() {
        return None;
    }
    let mut nbt = NbtCompound::new();
    entity.write_nbt(&mut nbt);
    for key in [
        "UUID",
        "Pos",
        "Rotation",
        "Motion",
        "Air",
        "Fire",
        "OnGround",
        "PortalCooldown",
        "fall_distance",
    ] {
        nbt.child_tags.remove(key);
    }
    let position = base.pos.load();
    Some(EditDisplay {
        id: base.entity_uuid,
        position: [position.x, position.y, position.z],
        rotation: [base.yaw.load().rem_euclid(360.0), base.pitch.load()],
        untransformed: untransformed(&nbt),
        nbt: encode(&nbt)?,
    })
}

fn untransformed(nbt: &NbtCompound) -> bool {
    let Some(transformation) = nbt.get_compound("transformation") else {
        return true;
    };
    let is = |name: &str, expected: &[f32]| {
        transformation.get_list(name).is_none_or(|list| {
            list.len() == expected.len()
                && list
                    .iter()
                    .zip(expected)
                    .all(|(tag, n)| tag.extract_float() == Some(*n))
        })
    };
    is("translation", &[0.0; 3])
        && is("left_rotation", &[0.0, 0.0, 0.0, 1.0])
        && is("right_rotation", &[0.0, 0.0, 0.0, 1.0])
}

fn display_entity(world: &Arc<World>, display: &EditDisplay) -> Option<Arc<dyn EntityBase>> {
    let mut nbt = decode(&display.nbt)?;
    let [x, y, z] = display.position;
    nbt.put_uuid("UUID", display.id);
    nbt.put_list("Pos", vec![x.into(), y.into(), z.into()]);
    nbt.put_list(
        "Rotation",
        display.rotation.into_iter().map(NbtTag::Float).collect(),
    );
    let entity = load_static_entity_from_nbt(&nbt, Vector3::new(x, y, z), world)?;
    DISPLAYS
        .contains(&entity.get_entity().entity_type.resource_name)
        .then_some(entity)
}

/// Write from `next` until the batch or the budget ends. Returns where to go
/// on. Every call writes at least [`CLOCK_INTERVAL`] changes.
fn slice(
    world: &Arc<World>,
    runtime: Option<&Arc<BlockRuntime>>,
    batch: &EditBatch,
    mut next: usize,
    options: &EditOptions,
    skipped: &mut Vec<[i32; 3]>,
) -> usize {
    let start = Instant::now();
    // The edit restores contents itself: nothing may drop or spill.
    let quiet = BlockFlags::SKIP_DROPS | BlockFlags::SKIP_BLOCK_ENTITY_REPLACED_CALLBACK;
    let flags = if options.neighbors {
        quiet | BlockFlags::NOTIFY_ALL
    } else {
        quiet
            | BlockFlags::NOTIFY_LISTENERS
            | BlockFlags::UPDATE_KNOWN_SHAPE
            | BlockFlags::SKIP_BLOCK_ADDED_CALLBACK
    };
    let first = next;
    while next < batch.blocks.len() + batch.displays.len() {
        if next > first
            && (next - first).is_multiple_of(CLOCK_INTERVAL)
            && start.elapsed() >= options.budget
        {
            break;
        }
        if let Some(change) = batch.blocks.get(next) {
            if !write(world, runtime, change, flags) {
                skipped.push(change.position);
            }
        } else {
            match &batch.displays[next - batch.blocks.len()] {
                DisplayWrite::Add(display) => {
                    if world.get_entity_by_uuid(display.id).is_none()
                        && let Some(entity) = display_entity(world, display)
                    {
                        world.spawn_entity(entity);
                    }
                }
                DisplayWrite::Remove(id) => {
                    if let Some(entity) = world.get_entity_by_uuid(*id) {
                        world.remove_entity(&*entity);
                    }
                }
            }
        }
        next += 1;
    }
    next
}

impl RunningEngine {
    fn build_world(&self) -> Option<Arc<World>> {
        self.server.player_access.get()?;
        self.server.worlds.load().first().cloned()
    }

    /// Read one loaded block of a build world, from any thread.
    pub fn edit_block(&self, [x, y, z]: [i32; 3]) -> Option<EditBlock> {
        let world = self.build_world()?;
        read(
            &world,
            self.blocks.runtime().as_ref(),
            BlockPos::new(x, y, z),
        )
    }

    /// Read the loaded displays of a build world between two blocks, both
    /// included.
    pub fn edit_displays(&self, min: [i32; 3], max: [i32; 3]) -> Vec<EditDisplay> {
        let Some(world) = self.build_world() else {
            return Vec::new();
        };
        let inside = |position: Vector3<f64>| {
            [position.x, position.y, position.z]
                .into_iter()
                .zip(min.into_iter().zip(max))
                .all(|(n, (min, max))| n >= f64::from(min) && n < f64::from(max) + 1.0)
        };
        world
            .entities
            .load()
            .iter()
            .filter(|entity| inside(entity.get_entity().pos.load()))
            .filter_map(|entity| display_of(&**entity))
            .collect()
    }

    /// The display as the world would give it back, without adding it.
    pub fn canonical_display(&self, display: &EditDisplay) -> Option<EditDisplay> {
        let world = self.build_world()?;
        display_of(&*display_entity(&world, display)?)
    }

    /// Write a batch over as many ticks as its budget needs. The caller holds
    /// a ticket for every chunk and has journaled the batch. Returns the
    /// positions that no longer had their old content and were left alone.
    ///
    /// Dropping the future stops after the slice that is already queued.
    pub async fn write_edit(
        &self,
        batch: Arc<EditBatch>,
        options: EditOptions,
    ) -> Result<Vec<[i32; 3]>, EditWriteError> {
        let world = self.build_world().ok_or(EngineError::ChunkUnavailable)?;
        let runtime = self.blocks.runtime();
        let total = batch.blocks.len() + batch.displays.len();
        let mut skipped = Vec::new();
        let mut next = 0;
        while next < total {
            let command = {
                let (world, runtime) = (Arc::clone(&world), runtime.clone());
                let (batch, options) = (Arc::clone(&batch), options.clone());
                move |_: &crate::TickContext<'_>| {
                    if !(options.allowed)() {
                        return None;
                    }
                    let mut skipped = Vec::new();
                    let end = slice(
                        &world,
                        runtime.as_ref(),
                        &batch,
                        next,
                        &options,
                        &mut skipped,
                    );
                    Some((end, skipped))
                }
            };
            let receipt = match self.commands().try_enqueue_content(command) {
                Ok(receipt) => receipt,
                Err(CommandError::Full) => {
                    tokio::time::sleep(QUEUE_RETRY).await;
                    continue;
                }
                Err(error) => return Err(EngineError::from(error).into()),
            };
            // A command queued now runs before the next tick, never in the
            // one that is draining: one slice per tick.
            let (_, result) = receipt.wait().await.map_err(EngineError::from)?;
            let (end, left_alone) = result.ok_or(EditWriteError::Denied)?;
            (options.written)((end - next) as u64);
            skipped.extend(left_alone);
            next = end;
        }
        Ok(skipped)
    }

    /// Save the world and the custom block data at one tick boundary, then run
    /// a short step before the tick goes on. Unlike [`Self::checkpoint`] this
    /// publishes nothing: it only makes the world's own files current. The
    /// step does not run if saving failed.
    pub async fn save_edit(
        &self,
        step: impl FnOnce() -> io::Result<()> + Send + 'static,
    ) -> Result<(), EngineError> {
        let storage = self.storage.upgrade().ok_or(CommandError::Closed)?;
        let server = Arc::clone(&self.server);
        let blocks = Arc::clone(&self.blocks);
        let receipt = self.commands().try_enqueue(move |_| {
            let Some(writer) = &storage.writer else {
                return Err(EngineError::Checkpoint("this world has no writer".into()));
            };
            writer.check()?;
            server
                .runtime
                .block_on(server.checkpoint(|| {
                    blocks.save().map_err(|error| error.to_string())?;
                    step().map_err(|error| error.to_string())
                }))
                .map_err(EngineError::Checkpoint)
        })?;
        receipt.wait().await?.1
    }
}

#[cfg(test)]
mod tests;
