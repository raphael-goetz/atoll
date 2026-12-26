//! Optional world-local player decisions for embedding hosts.

use crate::entity::player::Player;

/// Installed once before admission. Calls are synchronous. Implementations
/// must only consult local data, never invoke guest code or wait on I/O.
pub trait PlayerPolicy: Send + Sync {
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
