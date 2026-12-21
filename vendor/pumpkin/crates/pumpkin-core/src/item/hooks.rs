//! Host hook for item interactions (Atoll patch P036).
//!
//! An embedding host installs one [`ItemHook`] per server before it accepts
//! connections. The engine consults it with the complete stack before vanilla
//! handling of a use, an attack, a finished consumption and a newly worn
//! armor piece. A refusal skips the vanilla effect.

use std::sync::Arc;

use pumpkin_data::data_component_impl::EquipmentSlot;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_util::Hand;

use crate::entity::player::Player;

/// The interaction being attempted with a stack.
#[derive(Clone, PartialEq, Eq)]
pub enum ItemAction {
    /// Right click with the stack in this hand, before any vanilla use.
    Use(Hand),
    /// Melee attack with the main-hand stack against this entity ID.
    Attack(i32),
    /// The use duration of the stack in this hand elapsed.
    Consume(Hand),
    /// The stack appeared in this armor slot since the last equipment report.
    Equip(EquipmentSlot),
}

/// Host policy for item interactions. Runs on network and tick tasks, so it
/// must not block or wait for other tasks.
pub trait ItemHook: Send + Sync {
    /// Return `false` to refuse the interaction.
    fn allow(&self, player: &Player, action: &ItemAction, stack: &ItemStack) -> bool;
}

/// Ask the installed hook. Without a hook, or for an empty stack, allow.
pub(crate) fn allow(player: &Player, action: &ItemAction, stack: &ItemStack) -> bool {
    if stack.is_empty() {
        return true;
    }
    let hook: Option<Arc<dyn ItemHook>> = player
        .world()
        .server
        .upgrade()
        .and_then(|server| server.item_hook.get().cloned());
    hook.is_none_or(|hook| hook.allow(player, action, stack))
}
