//! Placement, breaking and interaction hooks. Each handler resolves the
//! committed definition, writes through [`BlockRuntime::write`] and dispatches
//! effects only after the commit succeeded.

use std::sync::Arc;

use atoll_content::{
    BlockAxis, ContentId, HorizontalFacing, ItemIdentity, LogicalBlockState, RegisteredBlock,
};
use pumpkin_core::{
    entity::{EntityBase, player::Player},
    net::ClientPlatform,
    plugin::{
        BoxFuture, EventPriority, EventRwHandler,
        block::{
            block_break::BlockBreakEvent,
            block_dispense::BlockDispenseEvent,
            block_piston::{BlockPistonExtendEvent, BlockPistonRetractEvent},
            note_play::NotePlayEvent,
        },
        player::player_interact_event::{InteractAction, PlayerInteractEvent},
    },
    server::Server,
    world::World,
};
use pumpkin_data::{
    Block, BlockDirection, FacingExt,
    block_properties::DispenserLikeProperties,
    data_component_impl::CustomDataImpl,
    item::Item,
    item_stack::ItemStack,
    sound::SoundCategory,
    tag::{RegistryKey, get_tag_ids},
};
use pumpkin_inventory::player::player_inventory::PlayerInventory;
use pumpkin_protocol::{
    codec::item_stack_seralizer::ItemStackSerializer,
    java::client::play::{CBlockUpdate, CSetPlayerInventory},
};
use pumpkin_util::{GameMode, Hand, math::position::BlockPos};
use rand::RngExt;

use super::BlockRuntime;

const ID: &str = "atoll:id";
const SCHEMA: &str = "atoll:schema_version";
/// Buckets that place water. The sulfur cube bucket places no block.
const WATER_BUCKETS: [u16; 7] = [
    Item::WATER_BUCKET.id,
    Item::AXOLOTL_BUCKET.id,
    Item::COD_BUCKET.id,
    Item::SALMON_BUCKET.id,
    Item::TROPICAL_FISH_BUCKET.id,
    Item::PUFFERFISH_BUCKET.id,
    Item::TADPOLE_BUCKET.id,
];

/// Read Atoll's identity fields from a stack. Grants nothing by itself.
pub(super) fn identity(stack: &ItemStack) -> Option<ItemIdentity> {
    let data = &stack.get_data_component::<CustomDataImpl>()?.data;
    Some(ItemIdentity {
        id: data.get_string(ID)?.parse().ok()?,
        schema_version: u32::try_from(data.get_int(SCHEMA)?).ok()?,
    })
}

pub(super) fn register(server: &Server, runtime: &Arc<BlockRuntime>) {
    let manager = &server.plugin_manager;
    let handler = Arc::new(Hooks(Arc::clone(runtime)));
    // Run first so later handlers observe the committed result.
    manager.register_blocking::<PlayerInteractEvent, _>(
        handler.clone(),
        EventPriority::Highest,
        None,
    );
    manager.register_blocking::<BlockBreakEvent, _>(handler.clone(), EventPriority::Highest, None);
    manager.register_blocking::<NotePlayEvent, _>(handler.clone(), EventPriority::Highest, None);
    manager.register_blocking::<BlockDispenseEvent, _>(
        handler.clone(),
        EventPriority::Highest,
        None,
    );
    manager.register_blocking::<BlockPistonExtendEvent, _>(
        handler.clone(),
        EventPriority::Highest,
        None,
    );
    manager.register_blocking::<BlockPistonRetractEvent, _>(handler, EventPriority::Highest, None);
}

struct Hooks(Arc<BlockRuntime>);

fn outward(player: &Player) -> HorizontalFacing {
    // A placed block faces the player, opposite to the view direction.
    use pumpkin_data::block_properties::HorizontalFacing as Facing;
    match player.get_entity().get_horizontal_facing() {
        Facing::North => HorizontalFacing::South,
        Facing::South => HorizontalFacing::North,
        Facing::East => HorizontalFacing::West,
        Facing::West => HorizontalFacing::East,
    }
}

fn axis(face: BlockDirection) -> BlockAxis {
    match face {
        BlockDirection::Down | BlockDirection::Up => BlockAxis::Y,
        BlockDirection::North | BlockDirection::South => BlockAxis::Z,
        BlockDirection::East | BlockDirection::West => BlockAxis::X,
    }
}

fn center(position: &BlockPos) -> pumpkin_util::math::vector3::Vector3<f64> {
    position.to_centered_f64()
}

impl Hooks {
    fn play(&self, world: &Arc<World>, position: &BlockPos, sound: Option<ContentId>) {
        if let Some(key) = sound.and_then(|id| self.0.registry().sound(id)) {
            world.play_custom_sound(
                key.as_str(),
                SoundCategory::Blocks,
                &center(position),
                1.0,
                1.0,
            );
        }
    }

    /// Take back what the acting client predicted. Nobody else saw it.
    fn resync(player: &Player, world: &Arc<World>, positions: [BlockPos; 2], hand: Hand) {
        let ClientPlatform::Java(client) = player.client.as_ref() else {
            return;
        };
        for position in positions {
            let state = world.get_block_state_id(&position).as_u16();
            client.try_send_packet(&CBlockUpdate::new(position, i32::from(state).into()));
        }
        let inventory = player.inventory();
        let slot = match hand {
            Hand::Right => i32::from(inventory.get_selected_slot()),
            Hand::Left => PlayerInventory::OFF_HAND_SLOT as i32,
        };
        let held = ItemStackSerializer::from(inventory.get_stack_in_hand(hand));
        client.try_send_packet(&CSetPlayerInventory::new(slot.into(), &held));
    }

    #[expect(clippy::too_many_arguments)]
    fn place(
        &self,
        player: &Arc<Player>,
        world: &Arc<World>,
        clicked: BlockPos,
        face: BlockDirection,
        hand: Hand,
        held: &ItemStack,
        block: &RegisteredBlock,
    ) {
        let replaceable = |pos: &BlockPos| world.get_block_state(pos).replaceable();
        let target = if replaceable(&clicked) && self.0.stored(&clicked).is_none() {
            clicked
        } else {
            clicked.offset(face.to_offset())
        };
        // A placement is a use of the item and obeys the same policy.
        let items = &self.0.items;
        let Some(accepted) = items.placing(&self.0.fallback, player, hand, held) else {
            Self::resync(player, world, [clicked, target], hand);
            return;
        };
        let expected = world.get_block_state_id(&target);
        // Like vanilla placement, non-operators cannot build near spawn.
        if world.is_in_spawn_protection(player, &target) {
            Self::resync(player, world, [clicked, target], hand);
            return;
        }
        let blocked = !replaceable(&target)
            || self.0.stored(&target).is_some()
            || !player.can_interact_with_block_at(&target, 1.0)
            || (block.block.collision != atoll_content::CollisionClass::None
                && occupied(world, &target));
        let logical = LogicalBlockState {
            id: block.id,
            schema_version: block.schema_version,
            properties: block
                .block
                .placement_properties(outward(player), axis(face)),
        };
        if blocked
            || self
                .0
                .write(world, target, Some(logical), expected)
                .is_err()
        {
            Self::resync(player, world, [clicked, target], hand);
            return;
        }
        let inventory = player.inventory();
        let mut held = inventory.get_stack_in_hand(hand);
        held.decrement_unless_creative(player.gamemode.load(), 1);
        inventory.set_stack_in_hand(hand, held);
        self.play(world, &target, block.block.sounds.place);
        items.placed(player, accepted);
    }

    fn drops(
        &self,
        world: &Arc<World>,
        position: &BlockPos,
        block: &RegisteredBlock,
        tool: &ItemStack,
    ) {
        if let Some(requirement) = &block.block.tool
            && requirement.required_for_drops
            && !has_tag(tool, requirement.tag.as_str())
        {
            return;
        }
        let mut rng = rand::rng();
        for drop in &block.block.drops {
            if rng.random::<f32>() >= drop.chance {
                continue;
            }
            let mut remaining = rng.random_range(drop.min..=drop.max);
            let limit = self
                .0
                .content
                .items
                .get(drop.item)
                .and_then(|item| item.patch.max_stack_size)
                .map_or(1, u16::from)
                .max(1);
            while remaining > 0 {
                let count = remaining.min(limit);
                remaining -= count;
                let Ok(count) = u8::try_from(count) else {
                    break;
                };
                if let Some(stack) = self.0.stack(drop.item, count) {
                    world.drop_stack(position, stack);
                }
            }
        }
    }

    fn break_block(&self, event: &mut BlockBreakEvent) {
        let position = event.block_position;
        let Some(stored) = self.0.stored(&position) else {
            return;
        };
        // Owned cells never break through the carrier's vanilla path.
        event.cancelled = true;
        let (Some(player), Some(block)) = (event.player.clone(), self.0.active(&position)) else {
            return;
        };
        let Some(expected) = self.0.engine_state(stored.carrier) else {
            return;
        };
        let world = Arc::clone(&event.world);
        if self.0.write(&world, position, None, expected).is_err() {
            return;
        }
        self.play(&world, &position, block.block.sounds.break_sound);
        if player.gamemode.load() != GameMode::Creative {
            let tool = player.inventory().held_item();
            self.drops(&world, &position, &block, &tool);
        }
    }

    fn interact(&self, event: &mut PlayerInteractEvent) {
        if event.action != InteractAction::RightClickBlock {
            return;
        }
        let (Some(clicked), Some(face)) = (event.clicked_pos, event.clicked_face) else {
            return;
        };
        let player = Arc::clone(&event.player);
        let world = player.world();
        if !self.0.is_world(&world) || player.gamemode.load() == GameMode::Spectator {
            return;
        }
        let held = player.inventory().get_stack_in_hand(event.hand);
        // The engine also names the block in view for a use without a target.
        // The item policy has already accepted that use as a whole, and a
        // click on the block itself arrived in a packet of its own.
        if self.0.items.is_untargeted_use(&player) {
            let sneaking = player.get_entity().is_sneaking();
            if let Some(target) = emptied_into(&world, held.item, clicked, face, sneaking)
                && self.0.stored(&target).is_some()
            {
                event.cancelled = true;
                Self::resync(&player, &world, [clicked, target], event.hand);
            }
            return;
        }
        if let Some(identity) = identity(&held)
            && let Some(block) = self.0.registry().placed_by(identity.id)
        {
            event.cancelled = true;
            let block = block.clone();
            self.place(&player, &world, clicked, face, event.hand, &held, &block);
            return;
        }
        if self.0.stored(&clicked).is_none()
            || (player.get_entity().is_sneaking() && !held.is_empty())
        {
            return;
        }
        // Suppress the carrier's own use, such as note tuning.
        event.cancelled = true;
        if let Some(block) = self.0.active(&clicked) {
            self.play(&world, &clicked, block.block.sounds.interact);
        }
    }
}

/// The cell that a full bucket puts its content in: the clicked one if it can
/// take it, otherwise the one in front. The engine empties the bucket even if
/// the write guard refuses the cell, so a use that aims at an owned cell must
/// stop before. The player may reach such a cell by looking over a slab or
/// past a tripwire at the block behind it.
fn emptied_into(
    world: &World,
    bucket: &Item,
    clicked: BlockPos,
    face: BlockDirection,
    sneaking: bool,
) -> Option<BlockPos> {
    let (block, state) = world.get_block_and_state(&clicked);
    let fills_clicked = match bucket.id {
        id if id == Item::LAVA_BUCKET.id => false,
        id if id == Item::POWDER_SNOW_BUCKET.id => state.replaceable(),
        id if WATER_BUCKETS.contains(&id) => {
            !sneaking && block.is_waterloggable() && !state.is_waterlogged()
        }
        _ => return None,
    };
    Some(if fills_clicked {
        clicked
    } else {
        clicked.offset(face.to_offset())
    })
}

fn occupied(world: &Arc<World>, target: &BlockPos) -> bool {
    world.players.load().iter().any(|player| {
        let feet = player.position();
        let column = (feet.x.floor() as i32, feet.z.floor() as i32);
        let y = feet.y.floor() as i32;
        column == (target.0.x, target.0.z) && (y == target.0.y || y + 1 == target.0.y)
    })
}

fn has_tag(stack: &ItemStack, tag: &str) -> bool {
    let id = stack.item.id;
    [tag, tag.strip_prefix("minecraft:").unwrap_or(tag)]
        .into_iter()
        .filter_map(|name| get_tag_ids(RegistryKey::Item, name))
        .any(|ids| ids.contains(&id))
}

impl EventRwHandler<PlayerInteractEvent> for Hooks {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut PlayerInteractEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move { self.interact(event) })
    }
}

impl EventRwHandler<BlockBreakEvent> for Hooks {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut BlockBreakEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if self.0.is_world(&event.world) {
                self.break_block(event);
            }
        })
    }
}

impl EventRwHandler<NotePlayEvent> for Hooks {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut NotePlayEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if self.0.stored(&event.block_pos).is_some() {
                event.cancelled = true;
            }
        })
    }
}

impl Hooks {
    /// Whether a dispenser would lose the content of a full bucket to the
    /// owned cell in front of it. The engine ignores that the write guard
    /// refuses the liquid. The event names no world, so the dispenser is
    /// looked up in the one with custom blocks.
    fn spills(&self, dispenser: &BlockPos, item: &str) -> bool {
        let Some(bucket) = Item::from_registry_key(item) else {
            return false;
        };
        let water = WATER_BUCKETS.contains(&bucket.id);
        if !water && bucket.id != Item::LAVA_BUCKET.id {
            return false;
        }
        let Some(world) = self.0.world.upgrade() else {
            return false;
        };
        let (block, state) = world.get_block_and_state(dispenser);
        if block.id != Block::DISPENSER.id {
            return false;
        }
        let facing = DispenserLikeProperties::from_state_id(state.id).facing;
        let target = dispenser.offset(facing.to_block_direction().to_offset());
        if self.0.stored(&target).is_none() {
            return false;
        }
        // Into any other carrier the engine pours nothing and drops the bucket.
        let (block, state) = world.get_block_and_state(&target);
        state.replaceable()
            || !state.is_solid()
            || (water && block.is_waterloggable() && !state.is_waterlogged())
    }
}

impl EventRwHandler<BlockDispenseEvent> for Hooks {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut BlockDispenseEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if self.spills(&event.block_pos, &event.item_name) {
                event.cancelled = true;
            }
        })
    }
}

fn moves_owned(runtime: &BlockRuntime, world: &Arc<World>, blocks: &[BlockPos]) -> bool {
    runtime.is_world(world) && blocks.iter().any(|p| runtime.stored(p).is_some())
}

impl EventRwHandler<BlockPistonExtendEvent> for Hooks {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut BlockPistonExtendEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if moves_owned(&self.0, &event.world, &event.blocks) {
                event.cancelled = true;
            }
        })
    }
}

impl EventRwHandler<BlockPistonRetractEvent> for Hooks {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut BlockPistonRetractEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if moves_owned(&self.0, &event.world, &event.blocks) {
                event.cancelled = true;
            }
        })
    }
}
