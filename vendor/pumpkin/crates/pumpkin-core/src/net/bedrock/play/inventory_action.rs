#[allow(clippy::wildcard_imports)]
use super::*;
use crate::item::registry::should_try_block_placement;
use crate::plugin::player::player_interact_unknown_entity_event::PlayerInteractUnknownEntityEvent;
use pumpkin_data::tag::{self, Taggable};
use pumpkin_protocol::bedrock::server::inventory_transaction::HandSlot;

impl BedrockClient {
    fn correct_rejected_food_use(&self, player: &Player) {
        // Holding use can repeat rejected transactions. Limit prediction corrections
        // to every 20 ticks, without indefinitely trusting a previously sent snapshot.
        const CORRECTION_INTERVAL_TICKS: i32 = 20;
        let tick = player.tick_counter.load(Ordering::Relaxed);
        let recently_corrected = self.last_food_rejection_tick.load().is_some_and(|last| {
            tick >= last && tick.saturating_sub(last) < CORRECTION_INTERVAL_TICKS
        });
        let has_active_use = player
            .living_entity
            .item_in_use
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_some();
        if recently_corrected && !has_active_use {
            return;
        }
        if player.has_client_loaded() {
            self.last_food_rejection_tick.store(Some(tick));
        }
        player.living_entity.clear_active_hand();
        player.send_health();
    }

    #[allow(clippy::too_many_lines, clippy::collapsible_if, clippy::unreachable)]
    pub fn handle_inventory_action(&self, player: &Arc<Player>, packet: SInventoryTransaction) {
        // Keep the read-only block inspection below. Legacy inventory
        // changes run before that handler and must not accompany the click.
        if player.is_spectator()
            && (!packet.actions.is_empty()
                || !packet.legacy_set_item_slots.is_empty()
                || !matches!(&packet.transaction_data, TransactionData::UseItem(data) if data.action_type.0 == 0))
        {
            if packet.legacy_request_id.0 != 0 {
                self.reject_stack_requests(std::iter::once(packet.legacy_request_id));
            }
            return;
        }
        // A host can also supply item definitions to a direct connection.
        // Its custom stacks need the same authoritative checks and use hooks.
        let mut packet = packet;
        if !packet.actions.is_empty() || !packet.legacy_set_item_slots.is_empty() {
            let current = player
                .current_screen_handler
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            let mut handler = current
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(menu) = handler.bedrock_menu() {
                menu.click(None);
                return;
            }
        }
        let managed = self.forwarded_entity_id().is_some() || self.resources.get().is_some();
        if managed {
            if !packet.actions.is_empty() || !packet.legacy_set_item_slots.is_empty() {
                packet.actions.clear();
                packet.legacy_set_item_slots.clear();
                player.sync_inventory_to_client();
            }
            let check = match &packet.transaction_data {
                TransactionData::UseItem(data) => {
                    Some((data.hand, data.hot_bar_slot, &data.item_in_hand))
                }
                TransactionData::UseItemOnEntity(data) => {
                    Some((data.hand, data.hot_bar_slot, &data.item_in_hand))
                }
                TransactionData::ReleaseItem(data) => {
                    Some((data.hand, data.hot_bar_slot, &data.item_in_hand))
                }
                _ => None,
            };
            if let Some((hand, slot, claimed)) = check {
                let hand = match hand {
                    HandSlot::Mainhand => Hand::Right,
                    HandSlot::Offhand => Hand::Left,
                };
                let inv = player.inventory();
                let actual = self.item_descriptor(&inv.get_stack_in_hand(hand));
                if slot.0 != i32::from(inv.get_selected_slot())
                    || claimed.id.0 != i32::from(actual.id)
                    || claimed.stack_size != actual.stack_size
                    || claimed.aux_value != actual.aux_value
                {
                    let index = if hand == Hand::Right {
                        usize::from(inv.get_selected_slot())
                    } else {
                        PlayerInventory::OFF_HAND_SLOT
                    };
                    player.sync_hand_slot(index, inv.get_stack_in_hand(hand));
                    return;
                }
            }
        }
        let mut inventory_updated = false;
        let mut updates = Vec::new();
        let result = 0u8;

        if packet.actions.is_empty() && packet.legacy_request_id.0 != 0 {
            let mut player_screen_handler = player
                .player_screen_handler
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            for legacy_slot in &packet.legacy_set_item_slots {
                // Legacy slots may name the container instead of its id
                let mapped_window_id = match i32::from(legacy_slot.container_id) {
                    28 | 29 => WINDOW_ID_INVENTORY, // HotBar or Inventory
                    6 | WINDOW_ID_ARMOUR => WINDOW_ID_ARMOUR,
                    34 | WINDOW_ID_OFF_HAND => WINDOW_ID_OFF_HAND,
                    other => other,
                };
                for &slot_id in &legacy_slot.slots {
                    if let Some(screen_slot) =
                        map_bedrock_slot_to_screen_handler(mapped_window_id, slot_id as u32)
                    {
                        let current_stack = player_screen_handler
                            .get_slot(screen_slot)
                            .get_cloned_stack();
                        if !current_stack.is_empty() {
                            player.drop_item(current_stack);

                            player_screen_handler
                                .get_slot(screen_slot)
                                .set_stack(ItemStack::EMPTY.clone());
                            player_screen_handler
                                .set_received_stack(screen_slot, ItemStack::EMPTY.clone());

                            record_update(
                                &mut updates,
                                FullContainerName {
                                    container_name: match legacy_slot.container_id {
                                        28 => ContainerName::HotBar,
                                        _ => ContainerName::Inventory,
                                    },
                                    dynamic_id: None,
                                },
                                slot_id,
                                ItemStack::EMPTY,
                            );
                            inventory_updated = true;
                        }
                    }
                }
            }
            player_screen_handler.send_content_updates();
            drop(player_screen_handler);
        }

        for action in &packet.actions {
            use pumpkin_protocol::bedrock::server::inventory_transaction::InventoryActionSource;
            let source_type = InventoryActionSource::from(action.source_type);
            if source_type == InventoryActionSource::World {
                let old_stack = descriptor_to_stack(&action.old_item);
                let new_stack = descriptor_to_stack(&action.new_item);
                if old_stack.is_empty() && !new_stack.is_empty() {
                    player.drop_item(new_stack);
                }
            } else if let Some(window_id) = action.window_id {
                if let Some(screen_slot) =
                    map_bedrock_slot_to_screen_handler(window_id, action.inventory_slot)
                {
                    let item_stack = descriptor_to_stack(&action.new_item);

                    let mut player_screen_handler = player
                        .player_screen_handler
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);

                    let is_armor_equipped = player_screen_handler
                        .get_slot(screen_slot)
                        .get_stack()
                        .are_equal(&item_stack);

                    if !is_armor_equipped {
                        player.sync_screen_slot_equipment(screen_slot, &item_stack);
                    }

                    player_screen_handler
                        .get_slot(screen_slot)
                        .set_stack(item_stack.clone());
                    player_screen_handler.set_received_stack(screen_slot, item_stack);
                    player_screen_handler.send_content_updates();
                    drop(player_screen_handler);

                    inventory_updated = true;
                }
            }
        }

        if inventory_updated {
            let slots = player
                .inventory()
                .main_inventory
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .iter()
                .map(|stack| self.item_descriptor(stack))
                .collect();
            self.try_enqueue_client_packet(&CInventoryContent {
                container_id: VarUInt(0),
                slots,
                full_container_name: FullContainerName {
                    container_name: ContainerName::Inventory,
                    dynamic_id: None,
                },
                storage_item: NetworkItemStackDescriptor::default(),
            });
        }

        match packet.transaction_data {
            TransactionData::Normal(_data) => {
                // Actions are already applied to the inventory screen handler above.
            }
            TransactionData::Mismatch(_data) => {
                // Actions are already applied to the inventory screen handler above.
            }
            TransactionData::UseItem(data) => {
                if data.action_type.0 == 0
                    && !player.can_interact_with_block_at(&data.block_position, 1.0)
                {
                    return;
                }
                let face = match data.block_face {
                    0 => BlockDirection::Down,
                    2 => BlockDirection::North,
                    3 => BlockDirection::South,
                    4 => BlockDirection::West,
                    5 => BlockDirection::East,
                    _ => BlockDirection::Up,
                };
                let world = player.world();
                let Some(server) = world.server.upgrade() else {
                    return;
                };

                if player.gamemode.load() == GameMode::Spectator {
                    if data.action_type.0 != 0 {
                        return;
                    }
                    let block = world.get_block(&data.block_position);
                    if let Some(factory) = server.block_registry.get_screen_handler_factory(
                        block,
                        player,
                        &data.block_position,
                        &server,
                        &world,
                    ) {
                        player.open_handled_screen(factory.as_ref(), Some(data.block_position));
                    }
                    return;
                }

                if data.action_type.0 == 0 {
                    // Click block
                    let block = world.get_block(&data.block_position);
                    let hand = match data.hand {
                        HandSlot::Mainhand => Hand::Right,
                        HandSlot::Offhand => Hand::Left,
                    };
                    if managed {
                        if data.block_face > 5 {
                            return;
                        }
                        let event = PlayerInteractEvent::new(
                            player,
                            InteractAction::RightClickBlock,
                            block,
                            Some(data.block_position),
                            Some(face),
                            hand,
                        );
                        if server
                            .plugin_manager
                            .fire_blocking(&server, event)
                            .cancelled
                            || !Arc::ptr_eq(&world, &player.world())
                        {
                            return;
                        }
                        let stack = player.inventory().get_stack_in_hand(hand);
                        if !crate::item::hooks::allow(
                            player,
                            &crate::item::hooks::ItemAction::UseOnBlock(hand),
                            &stack,
                        ) || world.player_policy.get().is_some_and(|policy| {
                            !policy.use_item(player, hand, &stack, Some(data.block_position), 0)
                                || (!policy.may_place()
                                    && !stack.is_empty()
                                    && pumpkin_data::Block::from_item_id(stack.item.id).is_some())
                        }) || world.level.static_world.is_some()
                            || hand == Hand::Left
                        {
                            player.sync_block_state(&world, data.block_position);
                            player.sync_block_state(
                                &world,
                                data.block_position.offset(face.to_offset()),
                            );
                            player.sync_inventory_to_client();
                            return;
                        }
                    }
                    let mut held_item = player.inventory().held_item();

                    let before_use = held_item.clone();
                    let result = server.block_registry.use_with_item(
                        block,
                        player,
                        &data.block_position,
                        &BlockHitResult {
                            face: &face,
                            cursor_pos: &data.click_position,
                        },
                        &mut held_item,
                        &EquipmentSlot::MAIN_HAND,
                        &server,
                        &world,
                    );

                    if result.consumes_action() {
                        let inventory = player.inventory();
                        let selected = inventory.get_selected_slot() as usize;
                        let used = || {
                            Player::used_hand_stack(
                                &inventory.get_stack(selected),
                                &before_use,
                                &held_item,
                            )
                        };
                        if let Some(used_stack) = used() {
                            if before_use.is_damageable() && used_stack.is_empty() {
                                player.increment_stat(
                                    pumpkin_data::statistic::StatisticCategory::Broken,
                                    i32::from(before_use.item.id),
                                    1,
                                );
                                player.world().send_entity_status(
                                    player.get_entity(),
                                    crate::entity::equipment_break_status(
                                        &EquipmentSlot::MAIN_HAND,
                                    ),
                                    ActorEventID::None,
                                );
                            }
                            // the Broken statistic event may change the slot
                            if let Some(used_stack) = used() {
                                inventory.set_stack(selected, used_stack.clone());
                                player.sync_hand_slot(selected, used_stack);
                            }
                        }
                        return;
                    }

                    if matches!(result, BlockActionResult::PassToDefaultBlockAction) {
                        if !Arc::ptr_eq(&player.world(), &world) {
                            return;
                        }
                        let result = server.block_registry.on_use(
                            block,
                            player,
                            &data.block_position,
                            &BlockHitResult {
                                face: &face,
                                cursor_pos: &data.click_position,
                            },
                            &server,
                            &world,
                        );

                        if result.consumes_action() {
                            return;
                        }
                    }

                    let server_held = player.inventory().held_item();
                    if !server_held.is_empty()
                        && server_held.item.has_tag(&tag::Item::MINECRAFT_BOATS)
                    {
                        // Bedrock sends ClickBlock (not ClickAir) when placing a boat on a block.
                        if Arc::ptr_eq(&world, &player.world()) {
                            server
                                .item_registry
                                .on_use(&server_held, player, Hand::Right);
                        }
                    } else {
                        let mut stack = held_item;
                        // TODO: vanilla ItemStack.useOn awards ITEM_USED after Item.useOn, only on a successful item interaction
                        if !stack.is_empty() {
                            player.increment_stat(
                                pumpkin_data::statistic::StatisticCategory::Used,
                                stack.item.id as i32,
                                1,
                            );
                            stack = player.inventory().held_item();
                        }
                        // A statistic handler may have moved the player to another world.
                        if !stack.is_empty() && Arc::ptr_eq(&world, &player.world()) {
                            let item_id = stack.item.id;
                            let before = stack.clone();
                            let slot_index = player.inventory().get_selected_slot() as usize;
                            // TODO: reject unloaded target (get_block_state_id_if_loaded), teleport may unload it
                            // block handlers may change it
                            let block = world.get_block(&data.block_position);
                            let item_result = server.item_registry.use_on_block(
                                &mut stack,
                                player,
                                data.block_position,
                                face,
                                data.click_position,
                                block,
                                &server,
                            );

                            if should_try_block_placement(&item_result)
                                && Arc::ptr_eq(&world, &player.world())
                            {
                                let item_id = stack.item.id;
                                if let Some(placed_block) =
                                    pumpkin_data::Block::from_item_id(item_id)
                                {
                                    let dummy_use_item_on =
                                        pumpkin_protocol::java::server::play::SUseItemOn {
                                            hand: VarInt(0),
                                            position: data.block_position,
                                            face: VarInt(i32::from(data.block_face)),
                                            cursor_pos: data.click_position,
                                            inside_block: false,
                                            is_against_world_border: false,
                                            sequence: VarInt(0),
                                        };

                                    if let Ok(Some(_)) = server.block_registry.place_block(
                                        player,
                                        placed_block,
                                        &server,
                                        &dummy_use_item_on,
                                        data.block_position,
                                        face,
                                        &stack,
                                    ) && player.gamemode.load() != GameMode::Creative
                                    {
                                        stack.decrement(1);
                                    }
                                }
                            }
                            let inventory = player.inventory();
                            let used = || {
                                Player::used_hand_stack(
                                    &inventory.get_stack(slot_index),
                                    &before,
                                    &stack,
                                )
                            };
                            if let Some(used_stack) = used() {
                                if before.is_damageable() && used_stack.is_empty() {
                                    player.increment_stat(
                                        pumpkin_data::statistic::StatisticCategory::Broken,
                                        item_id as i32,
                                        1,
                                    );
                                    player.world().send_entity_status(
                                        player.get_entity(),
                                        crate::entity::equipment_break_status(
                                            &EquipmentSlot::MAIN_HAND,
                                        ),
                                        ActorEventID::None,
                                    );
                                }
                                // the Broken statistic event may change the slot
                                if let Some(used_stack) = used() {
                                    inventory.set_stack(slot_index, used_stack);
                                }
                            }
                        }
                    }
                } else if data.action_type.0 == 1 {
                    // Click air / Use item
                    let hand = match data.hand {
                        HandSlot::Mainhand => Hand::Right,
                        HandSlot::Offhand => Hand::Left,
                    };
                    let mut held = player.inventory().get_stack_in_hand(hand);
                    if managed
                        && (!crate::item::hooks::allow(
                            player,
                            &crate::item::hooks::ItemAction::Use(hand),
                            &held,
                        ) || world
                            .player_policy
                            .get()
                            .is_some_and(|policy| !policy.use_item(player, hand, &held, None, 0)))
                    {
                        player.sync_inventory_to_client();
                        return;
                    }
                    if !held.is_empty() {
                        player.increment_stat(
                            pumpkin_data::statistic::StatisticCategory::Used,
                            held.item.id as i32,
                            1,
                        );
                    }

                    let event = PlayerInteractEvent::new(
                        player,
                        InteractAction::RightClickAir,
                        &pumpkin_data::Block::AIR,
                        None,
                        None,
                        hand,
                    );

                    if managed && world.level.static_world.is_some() {
                        server.plugin_manager.fire_blocking(&server, event);
                        return;
                    }
                    let stack_for_use = held.clone();

                    {
                        let mut cooldown_active = false;
                        if let Some(cooldown) = held.get_use_cooldown() {
                            let group = cooldown
                                .cooldown_group
                                .clone()
                                .unwrap_or_else(|| held.item.registry_key.to_string());
                            if player.is_on_cooldown(&group) {
                                cooldown_active = true;
                            }
                        }

                        if !cooldown_active {
                            // Bedrock can repeat click-air while using an item. Do not
                            // restart its server-side use timer on these timed inputs.
                            let already_using =
                                player.living_entity.item_use_time.load(Ordering::Relaxed) > 0
                                    && player
                                        .living_entity
                                        .item_in_use
                                        .lock()
                                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                                        .as_ref()
                                        .is_some_and(|item| {
                                            item.are_items_and_components_equal(&held)
                                        });
                            if !already_using
                                && held.get_data_component::<ConsumableImpl>().is_some()
                            {
                                if held
                                    .get_data_component::<FoodImpl>()
                                    .is_none_or(|food| player.can_eat(food.can_always_eat))
                                {
                                    player.living_entity.set_active_hand(
                                        hand,
                                        held.clone(),
                                        held.get_max_use_time(),
                                    );
                                } else {
                                    // Correct predicted eating when the server's food
                                    // level is already full, even if it has not changed.
                                    self.correct_rejected_food_use(player);
                                }
                            }
                            if let Some(equippable) = held.get_data_component::<EquippableImpl>() {
                                let should_change = {
                                    let inventory = player.inventory();
                                    let equipment_guard = inventory
                                        .entity_equipment
                                        .lock()
                                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                                    let current_equipped = equipment_guard.get(equippable.slot);
                                    !current_equipped.are_items_and_components_equal(&held)
                                };
                                if should_change {
                                    player.enqueue_equipment_change(equippable.slot, &held);

                                    let inventory = player.inventory();
                                    let mut equipment_guard = inventory
                                        .entity_equipment
                                        .lock()
                                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                                    let equip_item = equipment_guard
                                        .equipment
                                        .entry(equippable.slot.clone())
                                        .or_insert_with(|| ItemStack::EMPTY.clone());
                                    if equip_item.is_empty() {
                                        *equip_item = held.clone();
                                        held.decrement_unless_creative(player.gamemode.load(), 1);
                                    } else {
                                        let old_held = held.clone();
                                        held = equip_item.clone();
                                        *equip_item = old_held;
                                    }
                                    drop(equipment_guard);
                                    player.inventory().set_stack_in_hand(hand, held.clone());
                                }
                            }
                        }
                    }

                    send_cancellable_blocking! {{
                        &server;
                        event;
                        'after: {
                            server.item_registry.on_use(&stack_for_use, player, hand);
                        }
                    }}
                }
            }
            TransactionData::UseItemOnEntity(data) if data.action_type.0 == 1 => {
                // The shared melee path always uses the main hand.
                if data.hand == HandSlot::Mainhand
                    && let Ok(id) = i32::try_from(data.target_entity_runtime_id.0)
                    && let Some(server) = player.world().server.upgrade()
                {
                    crate::entity::combat::attack_entity(player, id, &server);
                }
            }
            TransactionData::UseItemOnEntity(data) => {
                let action = match data.action_type.0 {
                    // Bedrock does not distinguish an entity hit position here. ItemInteract is
                    // therefore exposed as the general Interact action rather than InteractAt.
                    0 | 2 => ActionType::Interact,
                    action => {
                        tracing::warn!("invalid UseItemOnEntity action type {action}");
                        return;
                    }
                };
                let Ok(target_runtime_id) = i32::try_from(data.target_entity_runtime_id.0) else {
                    tracing::warn!(
                        "invalid UseItemOnEntity target runtime ID {}",
                        data.target_entity_runtime_id.0
                    );
                    return;
                };

                let world = player.world();
                let Some(server) = world.server.upgrade() else {
                    return;
                };
                let Some(target) = world.get_entity_by_id(target_runtime_id) else {
                    // A host can show an actor to one viewer without adding it
                    // to the world. The host checks visibility, aim and reach.
                    if player.has_client_loaded() && !player.living_entity.is_dead_or_dying() {
                        server.plugin_manager.fire_blocking(
                            &server,
                            PlayerInteractUnknownEntityEvent::new(
                                player,
                                target_runtime_id,
                                action,
                            ),
                        );
                    }
                    return;
                };
                if !player.can_interact_with_entity(target.as_ref(), 1.0) {
                    return;
                }

                let mut event = PlayerInteractEntityEvent::new(
                    player,
                    target.clone(),
                    action,
                    None,
                    player.get_entity().is_sneaking(),
                );
                event = server.plugin_manager.fire_blocking(&server, event);
                if event.cancelled || event.target.get_entity().is_removed() {
                    return;
                }

                match event.action {
                    ActionType::Interact | ActionType::InteractAt => {
                        let hand = if managed && data.hand == HandSlot::Offhand {
                            Hand::Left
                        } else {
                            Hand::Right
                        };
                        if managed {
                            use crate::plugin::player::player_interact_at_entity::PlayerInteractAtEntityEvent;
                            let pos = data.click_position;
                            if !pos.x.is_finite() || !pos.y.is_finite() || !pos.z.is_finite() {
                                return;
                            }
                            let hit = PlayerInteractAtEntityEvent::new(
                                player.clone(),
                                event.target.get_entity().entity_id,
                                f64::from(pos.x),
                                f64::from(pos.y),
                                f64::from(pos.z),
                                u8::from(hand == Hand::Left),
                            );
                            if server.plugin_manager.fire_blocking(&server, hit).cancelled
                                || event.target.get_entity().is_removed()
                                || !Arc::ptr_eq(&world, &player.world())
                            {
                                return;
                            }
                        }
                        let mut stack = player.inventory().get_stack_in_hand(hand);
                        if managed {
                            use pumpkin_data::entity::EntityType;
                            let kind = event.target.get_entity().entity_type;
                            let slot = if hand == Hand::Right {
                                usize::from(player.inventory().get_selected_slot())
                            } else {
                                PlayerInventory::OFF_HAND_SLOT
                            };
                            let restricted = world.player_policy.get().is_some_and(|policy| {
                                (kind == &EntityType::ITEM_FRAME
                                    || kind == &EntityType::GLOW_ITEM_FRAME
                                    || kind == &EntityType::ARMOR_STAND)
                                    && (!policy.may_place()
                                        || (kind == &EntityType::ARMOR_STAND
                                            && !policy.may_break())
                                        || policy.locked_slots(player) & (1 << slot) != 0)
                            });
                            let group = stack
                                .get_use_cooldown()
                                .and_then(|c| c.cooldown_group.clone())
                                .unwrap_or_else(|| stack.item.registry_key.to_string());
                            if restricted || player.is_on_cooldown(&group) {
                                player.sync_hand_slot(slot, stack);
                                return;
                            }
                        }
                        let item_id = stack.item.id;
                        let before = stack.clone();
                        let native_interaction =
                            event.target.interact_with_hand(player, &mut stack, hand);
                        if !native_interaction
                            .unwrap_or_else(|| event.target.interact(player, &mut stack))
                        {
                            server
                                .item_registry
                                .use_on_entity(&mut stack, player, event.target);
                        }
                        if native_interaction.is_none() && !stack.are_equal(&before) {
                            player.increment_stat(
                                pumpkin_data::statistic::StatisticCategory::Used,
                                item_id as i32,
                                1,
                            );
                            if before.is_damageable() && stack.is_empty() {
                                player.increment_stat(
                                    pumpkin_data::statistic::StatisticCategory::Broken,
                                    item_id as i32,
                                    1,
                                );
                                player.world().send_entity_status(
                                    player.get_entity(),
                                    crate::entity::equipment_break_status(
                                        &crate::entity::hand_equipment_slot(hand),
                                    ),
                                    ActorEventID::None,
                                );
                            }
                        }
                        if !managed
                            || player
                                .inventory()
                                .get_stack_in_hand(hand)
                                .are_equal(&before)
                        {
                            player.inventory().set_stack_in_hand(hand, stack);
                        }
                    }
                    // A use event cannot bypass the checks for an attack.
                    ActionType::Attack => return,
                }
            }
            TransactionData::ReleaseItem(_data) => {
                let item_in_use = player
                    .living_entity
                    .item_in_use
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .clone();
                if let Some(stack) = item_in_use {
                    let Some(server) = player.world().server.upgrade() else {
                        return;
                    };
                    server.item_registry.on_stopped_using(&stack, player);
                }
                player.living_entity.clear_active_hand();
            }
        }

        if packet.legacy_request_id.0 != 0 {
            use pumpkin_protocol::bedrock::client::item_stack_response::{
                CItemStackResponse, ItemStackResponseContainerInfo, ItemStackResponseInfo,
                ItemStackResponseSlotInfo,
            };

            let mut container_infos = Vec::new();
            if result == 0 {
                for update in updates {
                    let container_info = container_infos.iter_mut().find(
                        |info: &&mut ItemStackResponseContainerInfo| {
                            info.full_container_name == update.container_name
                        },
                    );

                    let slot_info = ItemStackResponseSlotInfo {
                        requested_slot: update.slot_id,
                        slot: update.slot_id,
                        amount: update.count,
                        item_stack_net_id: update.stack_id,
                        custom_name: String::new(),
                        filtered_custom_name: String::new(),
                        durability_correction: VarInt(0),
                    };

                    if let Some(info) = container_info {
                        info.slots.push(slot_info);
                    } else {
                        container_infos.push(ItemStackResponseContainerInfo {
                            full_container_name: update.container_name.clone(),
                            slots: vec![slot_info],
                        });
                    }
                }
            }

            self.try_enqueue_client_packet(&CItemStackResponse {
                responses: vec![ItemStackResponseInfo {
                    result,
                    client_request_id: packet.legacy_request_id,
                    containers: container_infos,
                }],
            });
        }
    }
}
