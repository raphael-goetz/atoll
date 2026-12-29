#[allow(clippy::wildcard_imports)]
use super::*;

impl JavaClient {
    pub fn handle_set_creative_slot(
        &self,
        player: &Arc<Player>,
        packet: SSetCreativeSlot,
    ) -> Result<(), InventoryError> {
        if player.gamemode.load() != GameMode::Creative {
            return Err(InventoryError::PermissionError);
        }
        let is_negative = packet.slot < 0;
        let valid_slot = packet.slot >= 1 && packet.slot as usize <= 45;
        let item_stack = packet
            .clicked_item
            .to_stack_for_version(&pumpkin_data::packet::CURRENT_MC_VERSION);
        let mut creative_event =
            crate::plugin::api::events::inventory::inventory_creative::InventoryCreativeEvent::new(
                player.clone(),
                packet.slot,
                item_stack.item.registry_key.to_string(),
                item_stack.item_count,
            );
        if let Some(server) = player.world().server.upgrade() {
            creative_event = server.plugin_manager.fire_blocking(&server, creative_event);
        }
        if creative_event.cancelled {
            return Ok(());
        }
        if let Some(policy) = player.world().player_policy.get()
            && (policy.locked_slots(player) != 0 || (is_negative && !policy.allow_drops()))
        {
            player.sync_inventory_to_client();
            return Ok(());
        }

        let hook = player
            .world()
            .server
            .upgrade()
            .and_then(|server| server.item_hook.get().cloned());
        let is_legal =
            item_stack.is_empty() || item_stack.item_count <= item_stack.get_max_stack_size();

        if valid_slot && is_legal {
            let mut player_screen_handler = player
                .player_screen_handler
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);

            let previous = player_screen_handler
                .get_slot(packet.slot as usize)
                .get_stack();
            if hook.as_ref().is_some_and(|hook| {
                !hook.allow_creative(&item_stack) || !hook.allow_creative(&previous)
            }) {
                player_screen_handler.cancel();
                return Ok(());
            }
            if !previous.are_equal(&item_stack) {
                player.sync_screen_slot_equipment(packet.slot as usize, &item_stack);
            }

            player_screen_handler
                .get_slot(packet.slot as usize)
                .set_stack(item_stack.clone());
            player_screen_handler.set_received_stack(packet.slot as usize, item_stack);
            player_screen_handler.send_content_updates();
            drop(player_screen_handler);
        } else if is_negative
            && is_legal
            && hook.is_none_or(|hook| hook.allow_creative(&item_stack))
        {
            // Item drop
            player.drop_item(item_stack);
        }
        Ok(())
    }
}
