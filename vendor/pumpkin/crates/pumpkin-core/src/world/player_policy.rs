//! Optional world-local player decisions for embedding hosts.

use std::sync::Arc;

use crate::{entity::player::Player, world::World};
use pumpkin_data::item_stack::ItemStack;
use pumpkin_util::{Hand, math::position::BlockPos};

/// Installed once before admission. Calls are synchronous. Implementations
/// must only consult local data, never invoke guest code or wait on I/O.
pub trait PlayerPolicy: Send + Sync {
    /// Once the player and its tracking edges are detached, on both
    /// disconnect and transfer, while the old world still owns the body.
    fn departed(&self, _world: &World, _player: &Arc<Player>) {}

    /// False leaves movement and protocol acknowledgements available, but
    /// denies inventory, entity, block and command interactions.
    fn may_interact(&self, _player: &Player) -> bool {
        true
    }

    /// Restrict ordinary entity tracking without overriding distance, chunk
    /// readiness or spectator checks.
    fn visible_to(&self, _subject: &Player, _viewer: &Player) -> bool {
        true
    }

    /// Add a Java outline for just this pairing. Global flags are untouched.
    fn glowing_to(&self, _subject: &Player, _viewer: &Player) -> bool {
        false
    }

    /// One bit per player-inventory index, independent of the current window.
    fn locked_slots(&self, _player: &Player) -> u64 {
        0
    }

    /// Called with the authoritative hand after the item hook and reach
    /// checks. A host may consume a click and suppress its vanilla result.
    fn use_item(
        &self,
        _player: &Player,
        _hand: Hand,
        _stack: &ItemStack,
        _at: Option<BlockPos>,
        _sequence: i32,
    ) -> bool {
        true
    }

    /// Whether exhaustion and starvation are active.
    fn hunger(&self) -> bool {
        true
    }

    /// Whether stacks may be dropped in this world.
    fn allow_drops(&self) -> bool {
        true
    }

    /// Whether players may break blocks.
    fn may_break(&self) -> bool {
        true
    }

    /// Whether players may place blocks.
    fn may_place(&self) -> bool {
        true
    }

    /// Runs before shield, armour, cooldown and damage side effects. An
    /// indirect attack names its owner. Environmental damage has no attacker.
    fn allow_damage(&self, _victim: &Player, _attacker: Option<&Player>) -> bool {
        true
    }

    /// Damage actually reaching health. On a lethal hit, returning true
    /// reserves death handling for the host, leaving one health point without
    /// consuming a totem or sending the client through death and respawn.
    fn hit(
        &self,
        _victim: &Player,
        _attacker: Option<&Player>,
        _damage: f32,
        _lethal: bool,
    ) -> bool {
        false
    }

    /// A lethal hit was neither reserved by the host nor saved by a totem.
    fn died(&self, _victim: &Player, _attacker: Option<&Player>) {}
}
