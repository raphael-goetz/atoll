//! Match-scoped engine actions for the game host. Each call names a match and
//! touches only that match's world, so an effect queued by one match cannot
//! reach a player or block of another.

use std::sync::Arc;

use pumpkin_core::world::World;
use pumpkin_data::{BlockStateId, item::Item, item_stack::ItemStack};
use pumpkin_inventory::inventory::{Clearable, Inventory};
use pumpkin_util::{
    math::{position::BlockPos, vector3::Vector3},
    text::TextComponent,
};
use pumpkin_world::world::BlockFlags;
use uuid::Uuid;

use super::TickContext;
use crate::MatchId;

/// A player in a match world.
#[derive(Clone, Debug, PartialEq)]
pub struct MatchPlayer {
    /// Engine identity.
    pub uuid: Uuid,
    /// Display name.
    pub name: String,
    /// Position in blocks at the time of the read.
    pub position: [f64; 3],
}

impl TickContext<'_> {
    /// Read the completed reset count and pin all match actions to that world.
    /// A concurrent reset cannot redirect the rest of a batch.
    pub fn pin_match(&self, id: MatchId) -> Option<(u64, Self)> {
        let (generation, world) = self.arena?.world_generation(id).ok()?;
        Some((
            generation,
            Self {
                server: self.server,
                arena: None,
                pinned: Some((id, world)),
                tick: self.tick,
            },
        ))
    }

    pub(super) fn match_world(&self, id: MatchId) -> Option<Arc<World>> {
        if let Some((slot, world)) = &self.pinned {
            return (*slot == id).then(|| Arc::clone(world));
        }
        self.arena?.world(id).ok()
    }

    /// World UUID of one match, or none for an unknown match.
    pub fn match_world_id(&self, id: MatchId) -> Option<Uuid> {
        Some(self.match_world(id)?.uuid)
    }

    /// Players currently in one match world, or none for an unknown match.
    pub fn match_players(&self, id: MatchId) -> Option<Vec<MatchPlayer>> {
        let world = self.match_world(id)?;
        Some(
            world
                .players
                .load()
                .iter()
                .map(|player| {
                    let at = player.position();
                    MatchPlayer {
                        uuid: player.gameprofile.id,
                        name: player.gameprofile.name.clone(),
                        position: [at.x, at.y, at.z],
                    }
                })
                .collect(),
        )
    }

    /// Send a system message to one player if they are in this match.
    pub fn message_match_player(&self, id: MatchId, player: Uuid, message: &str) -> bool {
        let Some(player) = self
            .match_world(id)
            .and_then(|world| world.get_online_player_by_uuid(player))
        else {
            return false;
        };
        player.send_system_message(&TextComponent::text(message.to_owned()));
        true
    }

    /// Move a player within this match's world. Returns false if the player
    /// is not in the match.
    pub fn teleport_in_match(&self, id: MatchId, player: Uuid, [x, y, z]: [f64; 3]) -> bool {
        let Some(player) = self
            .match_world(id)
            .and_then(|world| world.get_online_player_by_uuid(player))
        else {
            return false;
        };
        player.request_teleport(Vector3::new(x, y, z), 0.0, 0.0);
        true
    }

    /// Replace a match player's inventory with these `(slot, item, count)`
    /// stacks and send it to the client. Slots use the player inventory
    /// layout: 0 to 35 main, 36 to 39 armor, 40 offhand. Returns false if the
    /// player is not in the match or an item ID is unknown; then the inventory
    /// is unchanged.
    pub fn equip_in_match(&self, id: MatchId, player: Uuid, stacks: &[(u8, &str, u8)]) -> bool {
        let Some(player) = self
            .match_world(id)
            .and_then(|world| world.get_online_player_by_uuid(player))
        else {
            return false;
        };
        let Some(items) = stacks
            .iter()
            .map(|(slot, item, count)| {
                Item::from_registry_key(item).map(|item| (usize::from(*slot), item, *count))
            })
            .collect::<Option<Vec<_>>>()
        else {
            return false;
        };
        player.inventory.clear();
        for (slot, item, count) in items {
            player
                .inventory
                .set_stack(slot, ItemStack::new(count, item));
        }
        player.sync_inventory_to_client();
        true
    }

    /// The non-empty inventory slots of a match player as `(slot, item, count)`,
    /// or none if the player is not in the match.
    pub fn match_inventory(&self, id: MatchId, player: Uuid) -> Option<Vec<(u8, String, u8)>> {
        let player = self
            .match_world(id)
            .and_then(|world| world.get_online_player_by_uuid(player))?;
        let inventory = &player.inventory;
        Some(
            (0..=40_u8)
                .filter_map(|slot| {
                    let stack = inventory.get_stack(usize::from(slot));
                    (!stack.is_empty()).then(|| {
                        (
                            slot,
                            format!("minecraft:{}", stack.item.registry_key),
                            stack.item_count,
                        )
                    })
                })
                .collect(),
        )
    }

    /// Set a block in a loaded chunk of this match's world. Returns the
    /// previous state, or none if the match, state or chunk is unavailable.
    pub fn set_block_in_match(&self, id: MatchId, [x, y, z]: [i32; 3], state: u16) -> Option<u16> {
        let world = self.match_world(id)?;
        let pos = BlockPos::new(x, y, z);
        world.get_block_state_id_if_loaded(&pos)?;
        Some(
            world
                .set_block_state(&pos, BlockStateId::new(state)?, BlockFlags::NOTIFY_ALL)
                .as_u16(),
        )
    }
}
