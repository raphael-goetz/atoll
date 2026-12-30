//! Body contact bypasses damage callbacks. Pumpkin and Java prediction both
//! consult the world scoreboard before exchanging an impulse.

use pumpkin_core::world::scoreboard::{CollisionRule, NameTagVisibility, Team};
use pumpkin_util::text::{TextComponent, color::NamedColor};

use super::{BTreeMap, BTreeSet, GamePlayers, World, lock};

#[derive(Default)]
pub(super) struct Collisions {
    name: String,
    previous: BTreeMap<String, Option<String>>,
}

impl GamePlayers {
    // Called with the writer lock. Drop the policy lock before sending packets.
    pub(super) fn sync_collisions(&self, world: &World) {
        let state = self.state();
        // A nonzero side is protected only when every assigned side, including
        // its own, and unassigned arrivals are forbidden to hurt it.
        let mut protected = state.denied[0];
        protected[0] = false;
        for actor in state.actors.values() {
            for (blocked, denied) in protected
                .iter_mut()
                .zip(state.denied[usize::from(actor.team)])
            {
                *blocked &= denied;
            }
        }
        let members: BTreeSet<_> = state
            .actors
            .values()
            .filter(|actor| protected[usize::from(actor.team)])
            .filter_map(|actor| actor.connection.upgrade())
            .map(|player| player.gameprofile.name.clone())
            .collect();
        drop(state);
        let mut collisions = lock(&self.collisions);
        if !collisions.previous.keys().eq(&members) {
            // Count a broadcast, but never postpone a combat rule or its cleanup.
            self.reserve_delivery(world.players.load().len());
            collisions.sync(world, &members);
        }
    }
}

impl Collisions {
    fn sync(&mut self, world: &World, members: &BTreeSet<String>) {
        let mut board = lock(&world.scoreboard);
        if self.previous.is_empty() {
            let mut index = 0;
            self.name = format!("atoll_{index}");
            while board.get_team(&self.name).is_some() {
                index += 1;
                self.name = format!("atoll_{index}");
            }
            board.add_team(
                world,
                Team {
                    name: self.name.clone(),
                    display_name: TextComponent::empty(),
                    options: 1, // Leave friendly fire to the match. Do not reveal invisible allies.
                    nametag_visibility: NameTagVisibility::Always,
                    collision_rule: CollisionRule::Never,
                    color: NamedColor::White,
                    player_prefix: TextComponent::empty(),
                    player_suffix: TextComponent::empty(),
                    players: Vec::new(),
                },
            );
        }
        self.previous.retain(|player, previous| {
            if members.contains(player) {
                return true;
            }
            // Respect a later reassignment made outside the match.
            if board
                .get_entity_team(player)
                .is_some_and(|team| team.name == self.name)
            {
                if let Some(name) = previous
                    .as_ref()
                    .filter(|name| board.get_team(name).is_some())
                {
                    board.add_player_to_team(world, name, player.clone());
                } else if !members.is_empty() {
                    board.remove_player_from_team(world, &self.name, player);
                }
            }
            false
        });
        if members.is_empty() {
            board.remove_team(world, &self.name);
            return;
        }
        for player in members {
            self.previous.entry(player.clone()).or_insert_with(|| {
                let previous = board.get_entity_team(player).map(|team| team.name.clone());
                board.add_player_to_team(world, &self.name, player.clone());
                previous
            });
        }
    }
}
