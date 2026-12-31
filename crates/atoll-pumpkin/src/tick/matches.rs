//! Match-scoped engine actions for the game host. Each call names a match and
//! touches only that match's world, so an effect queued by one match cannot
//! reach a player or block of another.

mod motion;
mod standing;

use std::sync::{Arc, Weak};

use atoll_types::play::WorldView;

use pumpkin_core::{entity::EntityBase, world::World};
use pumpkin_data::{BlockStateId, item::Item};
use pumpkin_inventory::inventory::Inventory;
use pumpkin_util::math::{position::BlockPos, vector3::Vector3};
use pumpkin_world::world::BlockFlags;
use uuid::Uuid;

use super::TickContext;
use crate::{
    MatchId,
    items::{Installed, game_item_name, game_stack},
};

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
struct Loaded {
    world: Weak<World>,
    lifetime: Weak<()>,
    // One release for the whole guest step.
    items: Option<Arc<Installed>>,
    motion: motion::Sample,
}

pub(crate) fn view(actions: &crate::MatchActions<'_>) -> Arc<dyn WorldView> {
    Arc::new(Loaded {
        world: Arc::downgrade(&actions.world),
        lifetime: actions.lifetime.clone(),
        items: actions.items(),
        motion: motion::Sample::read(&actions.world, actions),
    })
}

impl WorldView for Loaded {
    fn current(&self) -> bool {
        self.lifetime.strong_count() != 0
    }

    fn release_prop(&self, id: atoll_types::ContentId) -> bool {
        self.current()
            && self
                .items
                .as_ref()
                .and_then(|items| items.display_stacks(id))
                .is_some()
    }

    fn kit_item(&self, name: &str) -> bool {
        game_kit_item(name) || self.kit_stack(name, 1)
    }

    fn kit_stack(&self, name: &str, count: u8) -> bool {
        game_stack(self.items.as_deref(), name, count).is_some()
    }

    fn released_item(&self, key: &str) -> Option<String> {
        self.items.as_ref()?.game_id(key)
    }

    fn motion(&self, player: Uuid) -> Option<(bool, bool, u32)> {
        self.motion.players.get(&player).copied()
    }

    fn arrow_crossed(&self, centre: [f64; 3], radius: f64) -> bool {
        self.motion.crossed(centre, radius)
    }

    fn state(&self, name: &str) -> Option<u16> {
        game_block_state(name)
    }

    fn can_stand(&self, at: [f64; 3]) -> bool {
        self.world
            .upgrade()
            .is_some_and(|world| standing::safe(at, |pos| world.get_block_state_id_if_loaded(pos)))
    }

    fn block(&self, [x, y, z]: [i32; 3]) -> Option<(u16, bool)> {
        let world = self.world.upgrade()?;
        let id = world.get_block_state_id_if_loaded(&BlockPos::new(x, y, z))?;
        Some((id.as_u16(), game_passable(id.as_u16())))
    }

    fn sight_through(&self, state: u16, pos: [i32; 3], start: [f64; 3], delta: [f64; 3]) -> bool {
        game_sight_through(state, pos, start, delta)
    }
}

/// Check a vanilla kit item for a simulation without a release.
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

/// Whether a sight segment from `start` to `start + delta` misses this block's shapes.
pub fn game_sight_through(
    state: u16,
    [x, y, z]: [i32; 3],
    [sx, sy, sz]: [f64; 3],
    [dx, dy, dz]: [f64; 3],
) -> bool {
    let Some(id) = BlockStateId::new(state) else {
        return false;
    };
    let local = Vector3::new(sx - f64::from(x), sy - f64::from(y), sz - f64::from(z));
    let delta = Vector3::new(dx, dy, dz);
    id.to_state()
        .get_block_collision_shapes_at(&BlockPos::new(x, y, z))
        .all(|shape| shape.ray_intersection(local, delta).is_none())
}

impl<'tick> TickContext<'tick> {
    /// Access the current world and its game-owned state for this boundary.
    pub fn game_actions(&self, id: MatchId) -> Option<crate::MatchActions<'tick>> {
        if let Some((slot, actions)) = &self.pinned {
            return (*slot == id).then(|| actions.clone());
        }
        // The engine clock also advances in an arena with no guest driver.
        // All commands and pinned views on this tick share one allowance.
        let actions = self.arena?.game_actions(id)?;
        actions.begin_tick(self.tick);
        Some(actions)
    }

    /// A generation-specific view for queries on the game worker.
    pub fn game_world(&self, id: MatchId) -> Option<Arc<dyn WorldView>> {
        Some(view(&self.game_actions(id)?))
    }

    /// Read the completed reset count and pin all match actions to that world.
    /// A concurrent reset cannot redirect the rest of a batch.
    pub fn pin_match(&self, id: MatchId) -> Option<(u64, Self)> {
        let actions = self.game_actions(id)?;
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
            .filter(|p| crate::arrival::connected(p) && !p.is_observing())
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
        let release = actions.items();
        let mut taken = [false; 41];
        let Some(items) = stacks
            .iter()
            .map(|(slot, item, count)| {
                let slot = usize::from(*slot);
                if std::mem::replace(taken.get_mut(slot)?, true) {
                    return None;
                }
                Some((slot, game_stack(release.as_deref(), item, *count)?))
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
                    if stack.is_empty() {
                        return None;
                    }
                    Some((slot, game_item_name(&stack)?, stack.item_count))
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
    fn open_doors_leave_a_clear_centre_but_the_panel_still_blocks_sight() {
        let pos = [-4, 61, -12];
        let across = [2.0, 0.0, 0.0];
        for half in ["upper", "lower"] {
            for hinge in ["left", "right"] {
                let door = |open| {
                    game_block_state(&format!(
                        "minecraft:dark_oak_door[facing=east,half={half},hinge={hinge},open={open}]"
                    ))
                    .unwrap()
                };
                let centre = [-4.5, 61.5, -11.5];
                assert!(game_sight_through(door(true), pos, centre, across));
                assert!(!game_sight_through(door(false), pos, centre, across));
                let inside = [-3.5, 61.5, -11.5];
                assert!(game_sight_through(door(true), pos, inside, [0.0; 3]));
                assert!(!game_sight_through(
                    door(true),
                    pos,
                    [-3.5, 61.5, -12.5],
                    [0.0, 0.0, 2.0],
                ));
            }
        }
    }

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
