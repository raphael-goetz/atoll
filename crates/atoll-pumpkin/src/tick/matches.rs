//! Match-scoped engine actions for the game host. Each call names a match and
//! touches only that match's world, so an effect queued by one match cannot
//! reach a player or block of another.

use std::sync::{Arc, Weak};

use atoll_types::play::WorldView;

use pumpkin_core::{entity::EntityBase, world::World};
use pumpkin_data::{BlockStateId, item::Item, item_stack::ItemStack};
use pumpkin_inventory::inventory::Inventory;
use pumpkin_util::math::{position::BlockPos, vector3::Vector3};
use pumpkin_world::world::BlockFlags;
use uuid::Uuid;

use super::TickContext;
use crate::MatchId;

/// A player in a match world.
#[derive(Clone, Debug, PartialEq)]
pub struct MatchPlayer {
    /// Connection incarnation. A reconnect always gets a new entity.
    pub entity: i32,
    /// Direction of view, in world coordinates.
    pub look: [f64; 3],
    /// Current health and maximum health in points.
    pub health: [f32; 2],
    /// Engine identity.
    pub uuid: Uuid,
    /// Display name.
    pub name: String,
    /// Position in blocks at the time of the read.
    pub position: [f64; 3],
}

/// Read only already loaded terrain and never keep a retired world alive.
struct Loaded(Weak<World>, Weak<()>, crate::arena::presentation::Services);

pub(crate) fn view(
    world: &Arc<World>,
    lifetime: Weak<()>,
    services: crate::arena::presentation::Services,
) -> Arc<dyn WorldView> {
    Arc::new(Loaded(Arc::downgrade(world), lifetime, services))
}

impl WorldView for Loaded {
    fn current(&self) -> bool {
        self.1.strong_count() != 0
    }

    fn release_prop(&self, id: atoll_types::ContentId) -> bool {
        self.current()
            && self
                .2
                .items()
                .and_then(|items| items.display_stacks(id))
                .is_some()
    }

    fn kit_item(&self, name: &str) -> bool {
        game_kit_item(name)
    }

    fn state(&self, name: &str) -> Option<u16> {
        game_block_state(name)
    }

    fn block(&self, [x, y, z]: [i32; 3]) -> Option<(u16, bool)> {
        let world = self.0.upgrade()?;
        let id = world.get_block_state_id_if_loaded(&BlockPos::new(x, y, z))?;
        Some((id.as_u16(), game_passable(id.as_u16())))
    }
}

/// A kit cooldown names a nonempty vanilla stack, never a custom item or air.
pub fn game_kit_item(name: &str) -> bool {
    name.starts_with("minecraft:")
        && Item::from_registry_key(name).is_some_and(|item| item.id != Item::AIR.id)
}

/// Resolve a vanilla state, leaving unspecified properties at their default.
pub fn game_block_state(spec: &str) -> Option<u16> {
    if spec.len() > 256 {
        return None;
    }
    let Some((name, properties)) = spec.split_once('[') else {
        return crate::state_with(spec, &[]).ok();
    };
    let mut pairs = Vec::new();
    for pair in properties.strip_suffix(']')?.split(',') {
        let (key, value) = pair.split_once('=')?;
        if key.is_empty() || value.is_empty() || pairs.iter().any(|(k, _)| *k == key) {
            return None;
        }
        pairs.push((key, value));
    }
    crate::state_with(name, &pairs).ok()
}

/// Conservative free path test. Even partial blocks with collision stop a step.
pub fn game_passable(state: u16) -> bool {
    BlockStateId::new(state)
        .is_some_and(|id| id.to_state().get_block_collision_shapes().next().is_none())
}

impl TickContext<'_> {
    /// Access the current world and its game-owned state for this boundary.
    pub fn game_actions(&self, id: MatchId) -> Option<crate::MatchActions<'_>> {
        if let Some((slot, actions)) = &self.pinned {
            return (*slot == id).then(|| actions.clone());
        }
        self.arena?.game_actions(id)
    }

    /// A generation-specific view for queries on the game worker.
    pub fn game_world(&self, id: MatchId) -> Option<Arc<dyn WorldView>> {
        let actions = self.game_actions(id)?;
        Some(actions.view())
    }

    /// Read the completed reset count and pin all match actions to that world.
    /// A concurrent reset cannot redirect the rest of a batch.
    pub fn pin_match(&self, id: MatchId) -> Option<(u64, Self)> {
        let actions = self.arena?.game_actions(id)?;
        Some((
            actions.generation,
            Self {
                server: self.server,
                arena: None,
                pinned: Some((id, actions)),
                tick: self.tick,
            },
        ))
    }

    /// Bind private game commands to the roster that produced this batch.
    pub fn for_sessions(
        mut self,
        sessions: std::collections::BTreeMap<Uuid, i32>,
        delivery: Option<Weak<()>>,
    ) -> Self {
        if let Some((_, actions)) = &mut self.pinned {
            actions.sessions = Some(Arc::new(sessions));
            actions.delivery = delivery;
        }
        self
    }

    pub(super) fn match_world(&self, id: MatchId) -> Option<Arc<World>> {
        if let Some((slot, actions)) = &self.pinned {
            return (*slot == id).then(|| Arc::clone(&actions.world));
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
                .filter(|player| {
                    // The client can leave Play before the world removes its
                    // body. It no longer receives input or competes for a win.
                    !player.is_observing()
                        && player.world().uuid == world.uuid
                        && if player.client.java().is_some() {
                            crate::scenes::connected(player)
                        } else {
                            !player.client.closed()
                        }
                })
                .map(|player| {
                    let at = player.position();
                    let look = player.get_looking_vector();
                    MatchPlayer {
                        entity: player.entity_id(),
                        look: [look.x, look.y, look.z],
                        health: [
                            player.living_entity.health.load(),
                            player.living_entity.get_max_health(),
                        ],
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
        self.game_actions(id)
            .is_some_and(|actions| actions.message(player, message))
    }

    /// Move a player within this match's world. Returns false if the player
    /// is not in the match.
    pub fn teleport_in_match(&self, id: MatchId, player: Uuid, [x, y, z]: [f64; 3]) -> bool {
        let Some(player) = self
            .match_world(id)
            .and_then(|world| world.get_online_player_by_uuid(player))
            .filter(|p| crate::scenes::connected(p) && !p.is_observing())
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
        let Some(actions) = self.game_actions(id) else {
            return false;
        };
        let Some(items) = stacks
            .iter()
            .map(|(slot, item, count)| {
                Item::from_registry_key(item)
                    .map(|item| (usize::from(*slot), ItemStack::new(*count, item)))
            })
            .collect::<Option<Vec<_>>>()
        else {
            return false;
        };
        actions.equip(player, items)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn game_queries_keep_unspecified_properties_and_refuse_invalid_selectors() {
        let candle = game_block_state("minecraft:candle[candles=3,lit=true]").unwrap();
        let name = crate::state_name(candle).unwrap();
        for property in ["lit=true", "candles=3", "waterlogged=false"] {
            assert!(name.contains(property), "{name}");
        }
        for bad in [
            "minecraft:candle[candles=5]",
            "minecraft:candle[lit=true,lit=false]",
            "minecraft:stone[lit=true]",
            "minecraft:candle[lit=true,]",
            "minecraft:candle[]",
        ] {
            assert_eq!(game_block_state(bad), None, "{bad}");
        }
        assert!(game_passable(game_block_state("minecraft:air").unwrap()));
        assert!(!game_passable(game_block_state("minecraft:stone").unwrap()));
        assert!(!game_passable(candle));
    }
}
