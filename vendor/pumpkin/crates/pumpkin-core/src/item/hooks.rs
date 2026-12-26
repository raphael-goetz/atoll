//! Host hook for item interactions (Atoll patch P036).
//!
//! An embedding host installs one [`ItemHook`] per server before it accepts
//! connections. The engine consults it with the complete stack before vanilla
//! handling of a use, an attack, a finished consumption and a newly worn
//! armor piece. A refusal skips the vanilla effect.

use std::sync::Arc;

use pumpkin_data::data_component_impl::{EquipmentSlot, EquipmentType, EquippableImpl};
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::screen::WindowType;
use pumpkin_inventory::{Inventory, screen_handler::ScreenHandler};
use pumpkin_protocol::java::server::play::{SClickSlot, SlotActionType};
use pumpkin_util::Hand;

use crate::entity::player::Player;

/// Check the screen's *actual* inventory and index. Bulk moves choose
/// destinations inside a handler and cannot promise to avoid a locked slot.
pub(crate) fn allow_slot_click(
    player: &Player,
    screen: &dyn ScreenHandler,
    packet: &SClickSlot,
) -> bool {
    let world = player.world();
    let Some(policy) = world.player_policy.get() else {
        return true;
    };
    if !policy.allow_drops()
        && (packet.mode == SlotActionType::Throw || packet.slot == -999)
    {
        return false;
    }
    let locks = policy.locked_slots(player);
    if locks == 0 {
        return true;
    }
    if matches!(
        packet.mode,
        SlotActionType::QuickMove | SlotActionType::PickupAll | SlotActionType::QuickCraft
    ) || (packet.mode == SlotActionType::Swap
        && (0..=40).contains(&packet.button)
        && locks & (1 << packet.button) != 0)
    {
        return false;
    }
    let inventory: Arc<dyn Inventory> = player.inventory.clone();
    screen
        .get_behaviour()
        .slots
        .get(packet.slot as usize)
        .is_none_or(|slot| {
            !Arc::ptr_eq(&slot.get_inventory(), &inventory)
                || slot.get_index() > 40
                || locks & (1 << slot.get_index()) == 0
        })
}

/// The interaction being attempted with a stack.
#[derive(Clone, PartialEq, Eq)]
pub enum ItemAction {
    /// Right click with the stack in this hand, before any vanilla use.
    Use(Hand),
    /// Right click on a reachable block, after mutable interaction handlers.
    /// Returning false consumes the interaction and corrects client prediction.
    UseOnBlock(Hand),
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

    /// Can an untrusted creative packet create or overwrite this stack?
    /// Called under a screen lock. Only inspect the supplied stack.
    fn allow_creative(&self, _stack: &ItemStack) -> bool {
        true
    }

    /// Refresh a server-owned stack under its owner's lock. Return whether
    /// it changed. Never called on a stack supplied by a packet.
    fn refresh_owned(&self, _player: &Player, _stack: &mut ItemStack) -> bool {
        false
    }

    /// Is this the host's inert presentation of an already worn item?
    /// Only equipment reporting may use this, never an equip request.
    fn keep_worn(&self, _stack: &ItemStack) -> bool {
        false
    }

    /// Validate a server-owned stack before a move, drop or pickup.
    fn allow_move(&self, _stack: &ItemStack) -> bool {
        true
    }

    /// Is this stack owned by the host? Vanilla recipe auto-fill and
    /// dispenser behaviors skip it, because they only know its carrier.
    fn reserved(&self, _stack: &ItemStack) -> bool {
        false
    }
}

/// The result slot of a window that makes something, and how many slots
/// belong to the window itself. Its inputs and result come before the
/// player's slots. No window type means the player's own crafting grid.
fn result_slot(window: Option<WindowType>) -> Option<(usize, usize)> {
    match window {
        None => Some((0, 5)),
        Some(WindowType::Crafting) => Some((0, 10)),
        Some(WindowType::Anvil | WindowType::Grindstone | WindowType::CartographyTable) => {
            Some((2, 3))
        }
        Some(WindowType::Smithing | WindowType::Loom) => Some((3, 4)),
        Some(WindowType::Stonecutter) => Some((1, 2)),
        _ => None,
    }
}

/// Validate actual inventory contents, never the client's predicted slot hashes.
/// Run after all mutable event handlers while the screen is locked.
pub(crate) fn allow_click(
    hook: &dyn ItemHook,
    player: &Player,
    screen: &dyn ScreenHandler,
    packet: &SClickSlot,
) -> bool {
    let b = screen.get_behaviour();
    let index = packet.slot as usize;
    let slot = b.slots.get(index);
    let result = result_slot(screen.window_type());
    let mut refresh = |stack: &mut ItemStack| hook.refresh_owned(player, stack);
    // A result is only an offer. Refreshing it would strip what the player is
    // about to pay for.
    for candidate in b.slots.iter().enumerate().filter_map(|(i, slot)| {
        ((i == index || packet.mode == SlotActionType::PickupAll)
            && result.is_none_or(|(result, _)| i != result))
        .then_some(slot)
    }) {
        let inv = candidate.get_inventory();
        if inv.update_stack(candidate.get_index(), &mut refresh) {
            inv.mark_dirty();
        }
    }
    let clicked = slot.map(|slot| slot.get_cloned_stack());
    let cursor = {
        let mut stack = b
            .cursor_stack
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        refresh(&mut stack);
        stack.clone()
    };
    let swap = (packet.mode == SlotActionType::Swap
        && ((0..9).contains(&packet.button) || packet.button == SClickSlot::BUTTON_OFFHAND_SWAP))
        .then(|| {
            let slot = packet.button as usize;
            player.inventory().update_stack(slot, &mut refresh);
            player.inventory().get_stack(slot)
        });
    if !hook.allow_move(&cursor)
        || clicked.as_ref().is_some_and(|s| !hook.allow_move(s))
        || swap.as_ref().is_some_and(|s| !hook.allow_move(s))
    {
        return false;
    }
    if packet.mode == SlotActionType::Clone {
        return clicked.as_ref().is_none_or(|s| hook.allow_creative(s));
    }
    if packet.mode == SlotActionType::QuickCraft && (packet.button >> 2) & 3 == 2 {
        return hook.allow_creative(&cursor);
    }
    // Vanilla recipes only know the carrier. Never consume a reserved
    // ingredient or manufacture a host stack through their result slots.
    // Collecting with a double click never takes from a result slot.
    // A recipe also spends what a container holds. The other windows copy a
    // container with its contents, so there only the stack itself counts.
    let grid = matches!(screen.window_type(), None | Some(WindowType::Crafting));
    let held = |stack: &ItemStack| hook.reserved(stack) || (grid && !hook.allow_creative(stack));
    if let Some((result, own)) = result
        && index == result
        && b.slots
            .iter()
            .take(own)
            .any(|slot| held(&slot.get_cloned_stack()))
    {
        return false;
    }
    if screen.window_type().is_some() {
        return true;
    }
    // Quick-move and cursor placement announce armor immediately. Check
    // the same destination before either path can write or apply effects.
    let incoming = match packet.mode {
        SlotActionType::QuickMove if index >= 9 => clicked.as_ref(),
        SlotActionType::Pickup if (5..9).contains(&index) => Some(&cursor),
        _ => None,
    };
    if let Some(stack) = incoming
        && let Some(equip) = stack.get_data_component::<EquippableImpl>()
        && equip.slot.slot_type() == EquipmentType::HumanoidArmor
    {
        let destination = (8 - equip.slot.get_entity_slot_id()) as usize;
        if let Some(target) = b.slots.get(destination)
            && target.can_insert(stack)
            && (index == destination
                || (packet.mode == SlotActionType::QuickMove && !target.has_stack()))
        {
            return hook.allow(player, &ItemAction::Equip(equip.slot.clone()), stack);
        }
    }
    true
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
