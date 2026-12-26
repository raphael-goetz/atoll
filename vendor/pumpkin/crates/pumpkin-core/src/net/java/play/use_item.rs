#[allow(clippy::wildcard_imports)]
use super::*;
use pumpkin_util::version::JavaMinecraftVersion;

impl JavaClient {
    pub fn handle_use_item(&self, player: &Arc<Player>, use_item: &SUseItem, server: &Arc<Server>) {
        if !player.has_client_loaded() {
            return;
        }
        player.update_last_action_time();

        let inventory = player.inventory();
        let Ok(hand) = Hand::from_packet_id(use_item.hand.0) else {
            self.try_kick(&TextComponent::text("InvalidHand"));
            return;
        };
        if self.version.load() >= JavaMinecraftVersion::V_1_21
            && (!use_item.yaw.is_finite() || !use_item.pitch.is_finite())
        {
            self.try_kick(&TextComponent::text("Invalid item use rotation"));
            return;
        }
        self.update_sequence(use_item.sequence.0);

        let mut item_in_hand = inventory.get_stack_in_hand(hand);
        // The host can start a cooldown for this very action. Only a
        // pre-existing cooldown should prevent its first equipment swap.
        let group = item_in_hand
            .get_use_cooldown()
            .and_then(|c| c.cooldown_group.clone())
            .unwrap_or_else(|| item_in_hand.item.registry_key.to_string());
        let cooling_down = player.is_on_cooldown(&group);
        if !crate::item::hooks::allow(
            player,
            &crate::item::hooks::ItemAction::Use(hand),
            &item_in_hand,
        ) {
            return;
        }

        if let Some(policy) = player.world().player_policy.get()
            && !policy.use_item(player, hand, &item_in_hand, None, use_item.sequence.0)
        {
            let slot = if hand == Hand::Right {
                usize::from(inventory.get_selected_slot())
            } else {
                PlayerInventory::OFF_HAND_SLOT
            };
            player.sync_hand_slot(slot, item_in_hand);
            return;
        }

        let mut consume_event =
            crate::plugin::api::events::player::player_item_consume::PlayerItemConsumeEvent::new(
                player.clone(),
                item_in_hand.item.registry_key.to_string(),
            );
        consume_event = server.plugin_manager.fire_blocking(server, consume_event);
        if consume_event.cancelled {
            return;
        }

        let (item_id, _item) = (item_in_hand.item.id, item_in_hand.item);
        player.increment_stat(StatisticCategory::Used, item_id as i32, 1);

        let hit = player.world().clip(&pumpkin_world::clip::ClipContext::new(
            player.eye_position(),
            player.eye_position().add(
                &(Vector3::rotation_vector(f64::from(use_item.pitch), f64::from(use_item.yaw))
                    * 4.5),
            ),
            pumpkin_world::clip::ClipBlock::Outline,
            pumpkin_world::clip::ClipFluid::None,
        ));

        let event = if hit.is_miss {
            PlayerInteractEvent::new(
                player,
                InteractAction::RightClickAir,
                &Block::AIR,
                None,
                None,
                hand,
            )
        } else {
            let hit_pos = hit.block_pos;
            PlayerInteractEvent::new(
                player,
                InteractAction::RightClickBlock,
                player.world().get_block(&hit_pos),
                Some(hit_pos),
                Some(hit.direction),
                hand,
            )
        };
        if player.world().level.static_world.is_some() {
            // Air-use items (notably buckets) can also target terrain. Keep
            // the host interaction without applying vanilla item side effects.
            server.plugin_manager.fire_blocking(server, event);
            return;
        }
        let (item_for_use, stack_for_use) = (item_in_hand.item, item_in_hand.clone());
        let (use_yaw, use_pitch) = if self.version.load() >= JavaMinecraftVersion::V_1_21 {
            (use_item.yaw, use_item.pitch)
        } else {
            player.rotation()
        };
        if !cooling_down {
            Self::prepare_hand_item_for_use(player, hand, &mut item_in_hand);
        }

        if !Self::should_continue_use_after_fish_event(server, player, hand, item_for_use) {
            return;
        }

        send_cancellable_blocking! {{
            server;
            event;
            'after: {
                server
                    .item_registry
                    .on_use_with_rotation(&stack_for_use, player, use_yaw, use_pitch, hand);
            }
        }}
    }

    fn prepare_hand_item_for_use(player: &Arc<Player>, hand: Hand, held: &mut ItemStack) {
        let inventory = player.inventory();

        if held.get_data_component::<ConsumableImpl>().is_some()
            || held.get_data_component::<BlocksAttacksImpl>().is_some()
            || held
                .get_data_component::<pumpkin_data::data_component_impl::KineticWeaponImpl>()
                .is_some()
        {
            // If its food we want to make sure we can actually consume it
            if let Some(food) = held.get_data_component::<FoodImpl>() {
                if player.can_eat(food.can_always_eat) {
                    player.living_entity.set_active_hand(
                        hand,
                        held.clone(),
                        held.get_max_use_time(),
                    );
                }
            } else {
                player
                    .living_entity
                    .set_active_hand(hand, held.clone(), held.get_max_use_time());
            }
        }
        let equipment_slot = held
            .get_data_component::<EquippableImpl>()
            .filter(|equippable| {
                equippable.swappable
                    && (equippable.slot.slot_type()
                        == pumpkin_data::data_component_impl::EquipmentType::HumanoidArmor
                        || matches!(equippable.slot, EquipmentSlot::OffHand(_)))
                    && equippable.allowed_entities.as_ref().is_none_or(|allowed| {
                        allowed.contains(&pumpkin_data::entity::EntityType::PLAYER)
                    })
            })
            .map(|equippable| equippable.slot.clone());
        if let Some(slot) = equipment_slot {
            if let Some(policy) = player.world().player_policy.get() {
                let source = if hand == Hand::Right {
                    usize::from(inventory.get_selected_slot())
                } else {
                    PlayerInventory::OFF_HAND_SLOT
                };
                let destination = if slot == EquipmentSlot::OFF_HAND {
                    PlayerInventory::OFF_HAND_SLOT
                } else {
                    36 + slot.get_entity_slot_id() as usize
                };
                if policy.locked_slots(player) & ((1 << source) | (1 << destination)) != 0 {
                    player.sync_inventory_to_client();
                    return;
                }
            }
            if !crate::item::hooks::allow(
                player,
                &crate::item::hooks::ItemAction::Equip(slot.clone()),
                held,
            ) {
                return;
            }
            // The equipment lock has to be released before touching the hand again:
            // the off hand lives in the same map, so holding it here would deadlock.
            let current_equipped = inventory
                .entity_equipment
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get(&slot);
            let gamemode = player.gamemode.load();
            if (current_equipped.has_prevent_armor_change() && gamemode != GameMode::Creative)
                || current_equipped.are_items_and_components_equal(held)
            {
                return;
            }

            let equipped = if held.item_count <= 1 {
                let swapped_to_eq = if gamemode == GameMode::Creative {
                    held.clone()
                } else {
                    held.copy_with_count(1)
                };
                if gamemode != GameMode::Creative || !current_equipped.is_empty() {
                    *held = current_equipped;
                }
                swapped_to_eq
            } else {
                let swapped_to_eq = held.copy_with_count(1);
                held.decrement_unless_creative(gamemode, 1);
                if !current_equipped.is_empty() {
                    inventory.offer(current_equipped, false, player.as_ref());
                }
                swapped_to_eq
            };

            player.enqueue_equipment_change(&slot, &equipped);
            inventory
                .entity_equipment
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .put(&slot, equipped);
            inventory.set_stack_in_hand(hand, held.clone());
            player
                .player_screen_handler
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .send_content_updates();
        }
    }

    fn should_continue_use_after_fish_event(
        server: &Arc<Server>,
        player: &Arc<Player>,
        hand: Hand,
        item_for_use: &Item,
    ) -> bool {
        if item_for_use.id != Item::FISHING_ROD.id {
            return true;
        }

        // TODO: Apply fishing rod durability on retrieval based on catch type.
        let mut fish_event = PlayerFishEvent::new(
            player.clone(),
            None,
            uuid::Uuid::nil(),
            String::new(),
            PlayerFishState::Fishing,
            hand,
            0,
        );
        fish_event = server.plugin_manager.fire_blocking(server, fish_event);
        !fish_event.cancelled
    }
}
