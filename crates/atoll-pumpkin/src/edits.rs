//! Bulk edits of a build world: reading cells away from the tick, writing them
//! in slices that respect a time budget, and saving at the tick boundary that
//! ends an edit. What to write is decided by `atoll-build`.
//!
//! Every write goes through Pumpkin's ordinary block write, one position at a
//! time, so light, listeners, points of interest and the custom block guard
//! see it. Custom cells use the block runtime's own commit.

use std::{
    io::{self, Cursor},
    sync::{Arc, Mutex, PoisonError},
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
use pumpkin_util::{
    math::{position::BlockPos, vector3::Vector3},
    text::TextComponent,
};
use pumpkin_world::chunk_system::ChunkPos;
use serde_json::Value;
use uuid::Uuid;

use crate::{CommandError, EngineError, RunningEngine, blocks::BlockRuntime};

/// Display entities an edit can place and take back.
const DISPLAYS: [&str; 3] = ["block_display", "item_display", "text_display"];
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
    /// Whether it carries or rides another entity. An edit leaves it alone,
    /// because the engine cannot mount it again. Never part of `nbt`.
    pub stacked: bool,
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
    /// Add it, unless another entity with its UUID exists.
    Add(EditDisplay),
    /// Remove it if it still looks like this.
    Remove(EditDisplay),
}

/// Blocks, then displays.
#[derive(Clone, Debug, Default)]
pub struct EditBatch {
    /// Block writes.
    pub blocks: Vec<BlockWrite>,
    /// Display writes.
    pub displays: Vec<DisplayWrite>,
}

/// What a write left alone, because it no longer was what the edit expects or
/// because the engine refused it.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct EditSkipped {
    /// Positions.
    pub blocks: Vec<[i32; 3]>,
    /// UUIDs of displays.
    pub displays: Vec<Uuid>,
}

/// One result per attempted write this tick, in batch order. False means
/// the target was left alone. Runs before the world can be checkpointed.
pub type SliceReport = dyn Fn(&[bool]) -> io::Result<()> + Send + Sync;

/// How to write a batch.
#[derive(Clone)]
pub struct EditOptions {
    /// Time one tick may spend. Every tick writes at least one change.
    pub budget: Duration,
    /// Update neighbors as if the blocks were placed by hand.
    pub neighbors: bool,
    /// Asked in every tick, right before its first write.
    pub allowed: Arc<dyn Fn() -> bool + Send + Sync>,
    /// Record the completed slice, even if the next one will be refused.
    pub written: Arc<SliceReport>,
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

/// Name of the block a state belongs to, without namespace, such as `stone`.
pub fn block_name(state: u16) -> Option<&'static str> {
    Some(Block::from_state_id(BlockStateId::new(state)?).name)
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

/// The state of a block with some of its properties named. The others keep the
/// value of the default state. The error names what is unknown.
pub fn state_with(name: &str, properties: &[(&str, &str)]) -> Result<u16, UnknownBlock> {
    let block = Block::from_name(name).ok_or(UnknownBlock::Name)?;
    let mut state = block.default_state.id;
    for (index, (key, value)) in properties.iter().enumerate() {
        let property = block
            .parse_property(key, value)
            .map_err(|_| UnknownBlock::Property(index))?;
        state = block
            .with_property(state, property)
            .ok_or(UnknownBlock::Property(index))?;
    }
    Ok(state.as_u16())
}

/// Every state of a block that has all of the named properties.
pub fn states_with(name: &str, properties: &[(&str, &str)]) -> Result<Vec<u16>, UnknownBlock> {
    let block = Block::from_name(name).ok_or(UnknownBlock::Name)?;
    let wanted = properties
        .iter()
        .enumerate()
        .map(|(index, (key, value))| {
            block
                .parse_property(key, value)
                .map_err(|_| UnknownBlock::Property(index))
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(block
        .states
        .iter()
        .filter(|state| {
            let has: Vec<_> = block.property_values(state.id).collect();
            wanted.iter().all(|property| has.contains(property))
        })
        .map(|state| state.id.as_u16())
        .collect())
}

/// What a block name does not resolve to.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UnknownBlock {
    /// No block has this name.
    Name,
    /// The block has no such property, or not with this value.
    Property(usize),
}

/// The complete name of a state, with every property: the form that
/// [`state_from_name`] and schematics read. `None` for an unknown state.
pub fn state_name(state: u16) -> Option<String> {
    let state = BlockStateId::new(state)?;
    let block = Block::from_state_id(state);
    let properties = block
        .property_values(state)
        .map(|value| format!("{}={}", value.key_str(), value.value_str()))
        .collect::<Vec<_>>();
    let name = block.name.strip_prefix("minecraft:").unwrap_or(block.name);
    Some(if properties.is_empty() {
        format!("minecraft:{name}")
    } else {
        format!("minecraft:{name}[{}]", properties.join(","))
    })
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

/// Values that the engine changes from tick to tick while the block does what
/// it is there for. Contents and settings are not among them.
fn counters(id: &str) -> &'static [&'static str] {
    match id.strip_prefix("minecraft:").unwrap_or(id) {
        "hopper" => &["TransferCooldown"],
        "furnace" | "smoker" | "blast_furnace" => &[
            "cooking_total_time",
            "cooking_time_spent",
            "lit_total_time",
            "lit_time_remaining",
        ],
        "brewing_stand" => &["BrewTime", "total_brew_time"],
        "campfire" => &["CookingTimes", "CookingTotalTimes"],
        "mob_spawner" => &["Delay"],
        "trial_spawner" => &[
            "registered_players",
            "current_mobs",
            "cooldown_ends_at",
            "next_mob_spawns_at",
            "total_mobs_spawned",
            "spawn_data",
            "ejecting_loot_table",
        ],
        "beacon" => &["Levels"],
        "conduit" => &["Target"],
        "creaking_heart" => &["creaking"],
        "crafter" => &["crafting_ticks_remaining"],
        "end_gateway" => &["Age"],
        "jukebox" => &["ticks_since_song_started"],
        "potent_sulfur" => &["countdown"],
        "comparator" => &["OutputSignal"],
        "sculk_sensor" | "calibrated_sculk_sensor" | "sculk_shrieker" => {
            &["listener", "last_vibration_frequency"]
        }
        _ => &[],
    }
}

/// Block entity data without its counters.
fn settled(bytes: &[u8]) -> Option<Vec<u8>> {
    let mut nbt = decode(bytes)?;
    let id = nbt.get_string("id")?.to_owned();
    for name in counters(&id) {
        nbt.child_tags.remove(*name);
    }
    if id == "minecraft:beehive"
        && let Some(NbtTag::List(bees)) = nbt.child_tags.get_mut("bees")
    {
        for bee in bees {
            if let NbtTag::Compound(bee) = bee {
                bee.child_tags.remove("ticks_in_hive");
            }
        }
    }
    encode(&nbt)
}

/// Whether two contents are the same for an edit. A block entity that ticks
/// changes its counters all the time: they do not count, but a record keeps
/// them.
pub fn same_block(a: &EditBlock, b: &EditBlock) -> bool {
    a.state == b.state
        && a.custom == b.custom
        && (a.entity == b.entity
            || match (&a.entity, &b.entity) {
                (Some(a), Some(b)) => settled(a).is_some_and(|a| Some(a) == settled(b)),
                _ => false,
            })
}

/// Whether two displays are the same for an edit. A world may keep an angle in
/// another range or lose its last bits.
pub fn same_display(a: &EditDisplay, b: &EditDisplay) -> bool {
    let same_angle = |(a, b): (f32, f32)| {
        let turn = (a - b).rem_euclid(360.0);
        turn.min(360.0 - turn) < 0.001
    };
    a.id == b.id
        && a.position.map(f64::to_bits) == b.position.map(f64::to_bits)
        && a.rotation.into_iter().zip(b.rotation).all(same_angle)
        && a.nbt == b.nbt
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
    if !read(world, runtime, position).is_some_and(|now| same_block(&now, &change.old)) {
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
        let container = if custom {
            change.old.entity.as_ref()
        } else {
            None
        };
        if container.is_some() {
            world.remove_block_entity(&position);
        }
        // One commit of the carrier and its data, under the chunk's lock.
        if change.old.custom != change.new.custom
            && runtime.write(world, position, logical, old).is_err()
        {
            // The block stayed, so its contents have to stay too.
            if let Some(entity) = container.and_then(|bytes| block_entity(bytes, position)) {
                world.add_block_entity(entity);
            }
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
        "Passengers",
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
        stacked: base.has_passengers() || base.has_vehicle(),
        nbt: encode(&nbt)?,
    })
}

/// Bring a display's data from the form the game writes into the one Pumpkin
/// reads: `block_state` as a number instead of a name with properties, and
/// `text` as JSON instead of a component. Returns `None` if one of them has no
/// certain meaning.
pub fn import_display(bytes: &[u8]) -> Option<Vec<u8>> {
    let mut nbt = decode(bytes)?;
    if let Some(tag) = nbt.child_tags.get("block_state") {
        let state = named_state(tag)?;
        nbt.put_int("block_state", i32::from(state));
    }
    if let Some(tag) = nbt.child_tags.get("text") {
        let text = json_text(tag)?;
        nbt.put_string("text", text);
    }
    encode(&nbt)
}

/// The reverse of [`import_display`]: the form that the game and other tools
/// read. A text that has no such form stays JSON, which only Pumpkin reads.
pub fn export_display(bytes: &[u8]) -> Option<Vec<u8>> {
    let mut nbt = decode(bytes)?;
    if let Some(NbtTag::Int(state)) = nbt.child_tags.get("block_state") {
        let name = state_name(u16::try_from(*state).ok()?)?;
        let (name, properties) = name
            .strip_suffix(']')
            .and_then(|name| name.split_once('['))
            .unwrap_or((&name, ""));
        let mut state = NbtCompound::new();
        state.put_string("Name", name.to_owned());
        let mut values = NbtCompound::new();
        for (key, value) in properties
            .split(',')
            .filter_map(|pair| pair.split_once('='))
        {
            values.put_string(key, value.to_owned());
        }
        if !values.child_tags.is_empty() {
            state.put("Properties", NbtTag::Compound(values));
        }
        nbt.put("block_state", NbtTag::Compound(state));
    }
    if let Some(NbtTag::String(text)) = nbt.child_tags.get("text")
        && let Ok(value) = serde_json::from_str::<Value>(text)
        && let Some(component) = component(&value)
    {
        nbt.put("text", component);
    }
    encode(&nbt)
}

/// A JSON component as NBT. `None` for a list of different kinds, which NBT
/// has no plain form for.
fn component(value: &Value) -> Option<NbtTag> {
    Some(match value {
        Value::Null => return None,
        Value::Bool(value) => NbtTag::Byte(i8::from(*value)),
        Value::Number(n) => match n.as_i64() {
            Some(n) => i32::try_from(n).map_or(NbtTag::Long(n), NbtTag::Int),
            None => NbtTag::Double(n.as_f64()?),
        },
        Value::String(text) => NbtTag::String(text.as_str().into()),
        Value::Array(list) => {
            let list = list.iter().map(component).collect::<Option<Vec<_>>>()?;
            let kind = list.first().map(std::mem::discriminant);
            if list
                .iter()
                .any(|tag| Some(std::mem::discriminant(tag)) != kind)
            {
                return None;
            }
            NbtTag::List(list)
        }
        Value::Object(fields) => {
            let mut nbt = NbtCompound::new();
            for (name, value) in fields {
                nbt.put(name.as_str(), component(value)?);
            }
            NbtTag::Compound(nbt)
        }
    })
}

fn named_state(tag: &NbtTag) -> Option<u16> {
    let state = match tag {
        NbtTag::Compound(state) => state,
        // Pumpkin's own form.
        NbtTag::Int(state) => {
            return Some(BlockStateId::new(u16::try_from(*state).ok()?)?.as_u16());
        }
        _ => return None,
    };
    let name = state.get_string("Name")?;
    let properties = match state.child_tags.get("Properties") {
        None => return state_from_name(name),
        Some(NbtTag::Compound(properties)) => properties,
        Some(_) => return None,
    };
    let properties = properties
        .child_tags
        .iter()
        .map(|(key, value)| match value {
            NbtTag::String(value) => Some(format!("{key}={value}")),
            _ => None,
        })
        .collect::<Option<Vec<_>>>()?;
    state_from_name(&format!("{name}[{}]", properties.join(",")))
}

fn json_text(tag: &NbtTag) -> Option<String> {
    let readable = |json: &str| serde_json::from_str::<TextComponent>(json).is_ok();
    if let NbtTag::String(text) = tag {
        // Pumpkin and older versions of the game write a component as JSON
        // into the string. In present versions a plain string is the text.
        return if readable(text) {
            Some(text.to_string())
        } else {
            serde_json::to_string(&**text).ok()
        };
    }
    // `TextComponent::from_nbt` turns an error into an empty text.
    let json = json(tag)?.to_string();
    readable(&json).then_some(json)
}

fn json(tag: &NbtTag) -> Option<Value> {
    let float = |n: f64| Some(Value::Number(serde_json::Number::from_f64(n)?));
    Some(match tag {
        NbtTag::End => Value::Null,
        NbtTag::Byte(n) => (*n).into(),
        NbtTag::Short(n) => (*n).into(),
        NbtTag::Int(n) => (*n).into(),
        NbtTag::Long(n) => (*n).into(),
        // By its shortest decimal form: 0.1 as a float must not become
        // 0.10000000149011612.
        NbtTag::Float(n) => return float(n.to_string().parse().ok()?),
        NbtTag::Double(n) => return float(*n),
        NbtTag::String(text) => (&**text).into(),
        NbtTag::ByteArray(list) => list.iter().copied().collect(),
        NbtTag::IntArray(list) => list.iter().copied().collect(),
        NbtTag::LongArray(list) => list.iter().copied().collect(),
        NbtTag::List(list) => Value::Array(list.iter().map(json).collect::<Option<_>>()?),
        NbtTag::Compound(fields) => Value::Object(
            fields
                .child_tags
                .iter()
                .map(|(name, tag)| Some((name.to_string(), json(tag)?)))
                .collect::<Option<_>>()?,
        ),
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

/// Add or remove one display. Returns false if it was left alone.
fn write_display(world: &Arc<World>, change: &DisplayWrite) -> bool {
    match change {
        DisplayWrite::Add(display) => match world.get_entity_by_uuid(display.id) {
            Some(_) => false,
            None => display_entity(world, display).is_some_and(|entity| world.spawn_entity(entity)),
        },
        DisplayWrite::Remove(display) => {
            let Some(entity) = world.get_entity_by_uuid(display.id) else {
                return false;
            };
            let same =
                display_of(&*entity).is_some_and(|now| !now.stacked && same_display(&now, display));
            if same {
                world.remove_entity(&*entity);
            }
            same
        }
    }
}

/// Write from `next` until the batch or the budget ends, returning the
/// outcome of each attempt. Every call makes progress.
fn slice(
    world: &Arc<World>,
    runtime: Option<&Arc<BlockRuntime>>,
    batch: &EditBatch,
    mut next: usize,
    options: &EditOptions,
    skipped: &mut EditSkipped,
) -> Vec<bool> {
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
    let mut results = Vec::new();
    while next < batch.blocks.len() + batch.displays.len() {
        if !results.is_empty() && start.elapsed() >= options.budget {
            break;
        }
        if let Some(change) = batch.blocks.get(next) {
            let wrote = write(world, runtime, change, flags);
            results.push(wrote);
            if !wrote {
                skipped.blocks.push(change.position);
            }
        } else {
            let change = &batch.displays[next - batch.blocks.len()];
            let wrote = write_display(world, change);
            results.push(wrote);
            if !wrote {
                let (DisplayWrite::Add(display) | DisplayWrite::Remove(display)) = change;
                skipped.displays.push(display.id);
            }
        }
        next += 1;
    }
    results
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

    /// Load the saved entities of a chunk, so that [`Self::edit_displays`]
    /// finds the displays in it without a player nearby. Call it after
    /// [`Self::hold_build_chunk`], whose ticket keeps them loaded.
    pub async fn load_edit_displays(&self, [x, z]: [i32; 2]) -> Result<(), EngineError> {
        let world = self.build_world().ok_or(EngineError::ChunkUnavailable)?;
        if world.load_held_entity_chunk(ChunkPos::new(x, z)).await {
            Ok(())
        } else {
            Err(EngineError::ChunkUnavailable)
        }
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
    /// a ticket for every chunk and has journaled the batch. Returns what no
    /// longer had its old content and was left alone.
    ///
    /// Dropping the future stops after the slice that is already queued.
    pub async fn write_edit(
        &self,
        batch: Arc<EditBatch>,
        options: EditOptions,
    ) -> Result<EditSkipped, EditWriteError> {
        let world = self.build_world().ok_or(EngineError::ChunkUnavailable)?;
        let runtime = self.blocks.runtime();
        let total = batch.blocks.len() + batch.displays.len();
        let mut skipped = EditSkipped::default();
        let mut next = 0;
        while next < total {
            let command = {
                let (world, runtime) = (Arc::clone(&world), runtime.clone());
                let (batch, options) = (Arc::clone(&batch), options.clone());
                move |_: &crate::TickContext<'_>| {
                    if !(options.allowed)() {
                        return None;
                    }
                    let mut skipped = EditSkipped::default();
                    let results = slice(
                        &world,
                        runtime.as_ref(),
                        &batch,
                        next,
                        &options,
                        &mut skipped,
                    );
                    Some((options.written)(&results).map(|()| (next + results.len(), skipped)))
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
            let (end, left_alone) = result
                .ok_or(EditWriteError::Denied)?
                .map_err(EngineError::from)?;
            skipped.blocks.extend(left_alone.blocks);
            skipped.displays.extend(left_alone.displays);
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
        // A full queue drops the command. Keep the step for the next try.
        let step = Arc::new(Mutex::new(Some(step)));
        loop {
            let (storage, server) = (Arc::clone(&storage), Arc::clone(&server));
            let (blocks, step) = (Arc::clone(&blocks), Arc::clone(&step));
            let command = move |_: &crate::TickContext<'_>| {
                let Some(writer) = &storage.writer else {
                    return Err(EngineError::Checkpoint("this world has no writer".into()));
                };
                writer.check()?;
                let start = Instant::now();
                let result = server
                    .runtime
                    .block_on(server.checkpoint(|| {
                        blocks.save().map_err(|error| error.to_string())?;
                        let step = step.lock().unwrap_or_else(PoisonError::into_inner).take();
                        step.map_or(Ok(()), |step| step().map_err(|error| error.to_string()))
                    }))
                    .map_err(EngineError::Checkpoint);
                // The game waits for all of it.
                tracing::info!(
                    elapsed_ms = u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX),
                    "saved the world inside a tick to end an edit"
                );
                result
            };
            match self.commands().try_enqueue(command) {
                Ok(receipt) => return receipt.wait().await?.1,
                Err(CommandError::Full) => tokio::time::sleep(QUEUE_RETRY).await,
                Err(error) => return Err(error.into()),
            }
        }
    }
}

#[cfg(test)]
mod tests;
