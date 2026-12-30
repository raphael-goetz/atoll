//! Slot policy uses the authoritative hand and inventory index, never predicted
//! changes supplied by a client. Cooldowns use the engine's own group names.

use std::{
    collections::BTreeMap,
    sync::{Arc, atomic::Ordering::Relaxed},
};

use atoll_types::play::MatchInput;
use pumpkin_core::{
    entity::player::{ItemCooldown, Player},
    world::player_policy::PlayerPolicy,
};
use pumpkin_data::{
    item::Item,
    item_stack::ItemStack,
    tag::{self, Taggable},
};
use pumpkin_inventory::{
    inventory::{Clearable, Inventory as _},
    screen_handler::InventoryPlayer,
};
use pumpkin_protocol::{
    VarInt,
    java::client::play::{CItemCooldown, CSetSelectedSlot},
};
use pumpkin_util::{Hand, math::position::BlockPos};

use super::{GamePlayers, Kit};
use crate::items::{game_item_name, game_stack};

/// Slot changes are predicted locally while the server ignores interactions.
pub(super) fn sync_selected(player: &Player) {
    if !crate::arrival::connected(player) {
        return;
    }
    let slot = player.inventory.get_selected_slot();
    player.enqueue_set_held_item_packet(&CSetSelectedSlot::new(slot as i8));
}

struct Cooldown {
    previous_until: Option<i32>,
    start: i32,
    duration: i32,
}

impl Cooldown {
    fn matches(&self, current: &ItemCooldown) -> bool {
        current.start_tick == self.start && current.duration == self.duration
    }

    fn expired(&self, now: i32) -> bool {
        now.wrapping_sub(self.start) >= self.duration
    }

    fn restore(self, player: &Player, group: String) {
        let now = player.tick_counter.load(Relaxed);
        let remaining = self
            .previous_until
            .map_or(0, |until| until.saturating_sub(now).max(0));
        // Check and restore under the same engine lock as start_cooldown.
        // Vanilla may have removed our expired entry during an item use.
        let mut current = super::lock(&player.item_cooldowns);
        match current.get(&group) {
            Some(active) if !self.matches(active) => return,
            None if !self.expired(now) || remaining == 0 => return,
            _ => {}
        }
        if remaining > 0 {
            current.insert(
                group.clone(),
                ItemCooldown {
                    start_tick: now,
                    duration: remaining,
                },
            );
        } else {
            current.remove(&group);
        }
        if (remaining > 0 || !self.expired(now)) && crate::scenes::connected(player) {
            player.try_send_client_packet(&CItemCooldown::new(group, VarInt(remaining)));
        }
    }
}

struct SavedInventory {
    slots: Kit,
    screen: Vec<ItemStack>,
    selected: u8,
}

fn load(player: &Player, slots: Kit, screen: Vec<ItemStack>) {
    player.inventory.clear();
    for (slot, stack) in slots {
        player.inventory.set_stack(slot, stack);
    }
    // The original screen may have closed while playing. Return those
    // stacks as vanilla does on close, after putting back the fixed slots.
    for stack in screen {
        player.inventory.offer(stack, false, player);
    }
    if crate::arrival::connected(player) {
        player.sync_inventory_to_client();
    }
}

#[derive(Default)]
pub(super) struct Inventory {
    original: Option<SavedInventory>,
    locked: u64,
    cooldowns: BTreeMap<String, Cooldown>,
    /// A vanilla block click may be followed by the same hand's air-use
    /// packet, with the next sequence number, within the following tick.
    // Two released items can have the same carrier and occupy the same
    // slot on successive clicks. Compare the identity sent to the game.
    block_click: Option<(u8, String, i32, i32)>,
}

impl Inventory {
    pub(super) fn lock(&mut self, slot: u8, locked: bool) {
        if locked {
            self.locked |= 1 << slot;
        } else {
            self.locked &= !(1 << slot);
        }
    }

    pub(super) fn locks(&self) -> u64 {
        self.locked
    }

    fn new_click(&mut self, block: bool, slot: u8, item: &str, sequence: i32, tick: i32) -> bool {
        let prior = self.block_click.take();
        if block {
            self.block_click = Some((slot, item.to_owned(), sequence, tick));
            return true;
        }
        !prior.is_some_and(|(hand, name, first, when)| {
            hand == slot
                && name == item
                && first.checked_add(1) == Some(sequence)
                && (0..=1).contains(&tick.wrapping_sub(when))
        })
    }

    pub(super) fn restore(self, player: &Player) {
        if let Some(saved) = self.original {
            drop(player.take_screen_items());
            if player.inventory.get_selected_slot() != saved.selected {
                player.inventory.set_selected_slot(saved.selected);
                sync_selected(player);
            }
            load(player, saved.slots, saved.screen);
        }
        for (group, cooldown) in self.cooldowns {
            cooldown.restore(player, group);
        }
    }

    pub(super) fn take_expired(&mut self, now: i32) -> Self {
        Self {
            cooldowns: self
                .cooldowns
                .extract_if(.., |_, entry| entry.expired(now))
                .collect(),
            ..Self::default()
        }
    }
}

impl GamePlayers {
    // Both delivery paths hold the retirement lock. Take ownership only
    // when the first kit actually arrives, never for a cancelled request.
    pub(super) fn equip_now(&self, player: &Arc<Player>, kit: Kit) {
        let screen = player.take_screen_items();
        if self.state().actor(player).inventory.original.is_none() {
            let slots = (0..player.inventory.size())
                .map(|slot| (slot, player.inventory.remove_stack(slot)))
                .filter(|(_, stack)| !stack.is_empty())
                .collect();
            let saved = SavedInventory {
                slots,
                screen,
                selected: player.inventory.get_selected_slot(),
            };
            self.state().actor(player).inventory.original = Some(saved);
        }
        load(player, kit, Vec::new());
    }

    pub(super) fn cooldown(&self, player: &Arc<Player>, name: &str, ticks: u32) -> bool {
        let release = self.presentation.get().and_then(|p| p.items());
        let Some(stack) = game_stack(release.as_deref(), name, 1) else {
            return false;
        };
        let Ok(duration) = i32::try_from(ticks) else {
            return false;
        };
        let group = stack
            .get_use_cooldown()
            .and_then(|c| c.cooldown_group.clone())
            .unwrap_or_else(|| stack.item.registry_key.to_owned());
        let start = player.tick_counter.load(Relaxed);
        let saved = self
            .state()
            .actor(player)
            .inventory
            .cooldowns
            .remove(&group);
        if duration == 0 {
            if let Some(saved) = saved {
                saved.restore(player, group);
            }
            return true;
        }
        let saved = saved.filter(|entry| {
            super::lock(&player.item_cooldowns)
                .get(&group)
                .is_some_and(|current| entry.matches(current))
        });
        let previous_until = saved.map_or_else(
            || {
                player
                    .get_item_cooldown(&group)
                    .map(|old| start.saturating_add(old))
            },
            |old| old.previous_until,
        );
        self.state().actor(player).inventory.cooldowns.insert(
            group.clone(),
            Cooldown {
                start,
                duration,
                previous_until,
            },
        );
        player.start_cooldown(group, duration);
        true
    }

    pub(super) fn used(
        &self,
        player: &Player,
        hand: Hand,
        stack: &ItemStack,
        at: Option<BlockPos>,
        sequence: i32,
    ) -> bool {
        let slot = if hand == Hand::Right {
            player.inventory.get_selected_slot()
        } else {
            40
        };
        let material = stack.item.registry_key;
        // Boats and buckets can change the world even through an air-use packet.
        let placed_entity = stack.item.has_tag(&tag::Item::MINECRAFT_BOATS)
            || [
                Item::ARMOR_STAND.id,
                Item::ITEM_FRAME.id,
                Item::GLOW_ITEM_FRAME.id,
                Item::PAINTING.id,
            ]
            .contains(&stack.item.id);
        let allowed = (!material.ends_with("bucket") || (self.may_place() && self.may_break()))
            && (!placed_entity
                || (self.may_place() && self.locked_slots(player) & (1 << slot) == 0));
        let now = player.tick_counter.load(Relaxed);
        let mut state = self.state();
        let id = player.gameprofile.id;
        let group = stack
            .get_use_cooldown()
            .and_then(|c| c.cooldown_group.as_deref())
            .unwrap_or(material);
        let cooling = state
            .get(player)
            .and_then(|a| a.inventory.cooldowns.get(group))
            .is_some_and(|cooldown| !cooldown.expired(now));
        if state.inputs.owner.is_none() || !state.inputs.has_share(id) {
            return allowed && !cooling;
        }
        let Some(connection) = self.attached(player) else {
            return false;
        };
        state.inputs.remember(&connection);
        let inventory = &mut state.actor(&connection).inventory;
        let item = game_item_name(stack);
        let fresh = inventory.new_click(
            at.is_some(),
            slot,
            item.as_deref().unwrap_or_default(),
            sequence,
            now,
        );
        // A stock client retries a plain block with the other hand. Keep
        // real item uses from either hand but report the block only once.
        if hand == Hand::Right
            && let Some(pos) = at
        {
            state.inputs.push(MatchInput::BlockUsed {
                player: id,
                pos: [pos.0.x, pos.0.y, pos.0.z],
            });
        }
        if !cooling
            && fresh
            && !stack.is_empty()
            && let Some(item) = item
        {
            state.inputs.push(MatchInput::ItemUsed {
                player: id,
                item,
                slot,
            });
        }
        allowed && !cooling
    }
}
