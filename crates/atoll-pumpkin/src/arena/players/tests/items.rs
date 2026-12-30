use super::*;
use pumpkin_data::{item::Item, packet::serverbound::play as server};
use pumpkin_inventory::Inventory as _;
use pumpkin_protocol::{
    VarInt,
    java::server::play::{SSetHeldItem, SUseItem, SUseItemOn},
};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn frames_cannot_take_a_locked_hand_or_be_emptied_in_a_protected_match() -> Result {
    use pumpkin_core::entity::{Entity, EntityBase, decoration::item_frame::ItemFrameEntity};
    use pumpkin_data::entity::EntityType;
    use pumpkin_protocol::java::server::play::{ActionType, SAttack, SInteract};

    let f = Fixture::new().await?;
    let bot = f.bot(4.)?;
    let rules = &f.game.presentation.get().ok_or("no presentation")?.rules;
    for (hand, slot, kind) in [
        (0, 0, &EntityType::ITEM_FRAME),
        (1, 40, &EntityType::GLOW_ITEM_FRAME),
    ] {
        let frame = Arc::new(ItemFrameEntity::new(Entity::new(
            f.world.clone(),
            Vector3::new(5., 66., 4.),
            kind,
        )));
        let entity_id = VarInt(frame.get_entity().entity_id);
        f.world.spawn_entity_non_save(frame.clone());
        bot.player
            .inventory
            .set_stack(usize::from(slot), ItemStack::new(1, &Item::STICK));
        let lock_hand = |locked| {
            f.apply(PlayerAction::Lock {
                player: bot.id(),
                slot,
                locked,
            })
        };
        let insert = || {
            bot.input(
                &f.server,
                server::INTERACT,
                SInteract {
                    entity_id,
                    r#type: VarInt(ActionType::InteractAt as i32),
                    target_position: Some(Vector3::default()),
                    hand: Some(VarInt(hand)),
                    sneaking: false,
                },
            )
        };
        lock_hand(true);
        insert()?;
        assert!(frame.get_item().is_empty());
        assert_eq!(
            bot.player.inventory.get_stack(usize::from(slot)).item,
            &Item::STICK
        );
        lock_hand(false);
        rules.placing.store(false, Relaxed);
        insert()?;
        assert!(frame.get_item().is_empty());
        rules.placing.store(true, Relaxed);
        insert()?;
        assert_eq!(frame.get_item().item, &Item::STICK);
        assert!(bot.player.inventory.get_stack(usize::from(slot)).is_empty());
        rules.breaking.store(false, Relaxed);
        bot.input(&f.server, server::ATTACK, SAttack { entity_id })?;
        assert_eq!(frame.get_item().item, &Item::STICK);
        rules.breaking.store(true, Relaxed);
        bot.input(&f.server, server::ATTACK, SAttack { entity_id })?;
        assert!(frame.get_item().is_empty());
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn arrows_cannot_break_paintings_or_stands_in_a_protected_match() -> Result {
    use pumpkin_core::entity::{
        Entity, EntityBase,
        decoration::{armor_stand::ArmorStandEntity, painting::PaintingEntity},
        projectile::arrow::ArrowEntity,
    };
    use pumpkin_data::entity::EntityType;

    let f = Fixture::new().await?;
    let bot = f.bot(4.)?;
    let rules = &f.game.presentation.get().ok_or("no presentation")?.rules;
    let at = Vector3::new(6., 66., 4.);
    let arrow = ArrowEntity::new(
        Entity::new(f.world.clone(), at, &EntityType::ARROW),
        Some(bot.player.get_entity()),
    );
    let decorations: [Arc<dyn EntityBase>; 2] = [
        Arc::new(PaintingEntity::new(Entity::new(
            f.world.clone(),
            at,
            &EntityType::PAINTING,
        ))),
        Arc::new(ArmorStandEntity::new(Entity::new(
            f.world.clone(),
            at,
            &EntityType::ARMOR_STAND,
        ))),
    ];
    for decoration in decorations {
        f.world.spawn_entity_non_save(decoration.clone());
        let hit = || {
            decoration.damage_with_context(
                decoration.as_ref(),
                1.,
                DamageType::ARROW,
                None,
                Some(&arrow),
                Some(bot.player.as_ref()),
            )
        };
        rules.breaking.store(false, Relaxed);
        assert!(!hit());
        assert!(!decoration.get_entity().is_removed());
        rules.breaking.store(true, Relaxed);
        assert!(hit());
        assert!(decoration.get_entity().is_removed());
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_placement_rule_covers_boats_and_decorations_but_allows_tools() -> Result {
    let f = Fixture::new().await?;
    let bot = f.bot(4.)?;
    let rules = &f.game.presentation.get().ok_or("no presentation")?.rules;
    let use_item = |item: &'static Item, at| {
        f.game
            .use_item(&bot.player, Hand::Right, &ItemStack::new(1, item), at, 1)
    };
    for item in [
        &Item::ITEM_FRAME,
        &Item::GLOW_ITEM_FRAME,
        &Item::PAINTING,
        &Item::ARMOR_STAND,
        &Item::OAK_BOAT,
        &Item::BAMBOO_CHEST_RAFT,
    ] {
        rules.placing.store(false, Relaxed);
        assert!(!use_item(item, Some(BlockPos::new(4, 64, 4))));
        assert!(!use_item(item, None));
        assert!(use_item(&Item::STICK, None));
        rules.placing.store(true, Relaxed);
        assert!(use_item(item, None));
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_late_close_leaves_the_replacement_chest_open() -> Result {
    let f = Fixture::new().await?;
    let bot = f.bot(4.)?;
    let player = &bot.player;
    let first = player.open_ender_chest().ok_or("no first chest")?;
    player.close_handled_screen();
    let second = player.open_ender_chest().ok_or("no second chest")?;
    assert_ne!(first, second);
    assert!(!player.on_window_closed(i32::from(first)));
    assert!(!player.on_window_closed(0));
    assert!(player.on_window_closed(i32::from(second)));
    assert!(!player.on_window_closed(i32::from(second)));
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn down_closes_the_container_and_revive_corrects_the_predicted_hotbar_slot() -> Result {
    let f = Fixture::new().await?;
    let mut bot = f.bot(4.)?;
    let select = |slot| bot.input(&f.server, server::SET_CARRIED_ITEM, SSetHeldItem { slot });
    select(2)?;
    let window = bot.player.open_ender_chest().ok_or("no chest")?;
    f.apply(PlayerAction::Intercept { enabled: true });
    assert!(bot.player.damage_generic(32.));
    select(5)?;
    assert_eq!(bot.player.inventory.get_selected_slot(), 2);
    assert_eq!(
        lock(&bot.player.current_screen_handler)
            .lock()
            .unwrap()
            .sync_id(),
        0
    );
    assert!(bot.read().await?.closed.contains(&i32::from(window)));
    f.apply(PlayerAction::Revive {
        player: bot.id(),
        at: [4., 65., 4.],
    });
    assert_eq!(bot.read().await?.selected, [2]);
    bot.input(
        &f.server,
        server::SET_CARRIED_ITEM,
        SSetHeldItem { slot: 5 },
    )?;
    assert_eq!(bot.player.inventory.get_selected_slot(), 5);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_closed_screen_cannot_restore_old_kit_or_death_items() -> Result {
    use pumpkin_inventory::screen_handler::ScreenHandler;
    let f = Fixture::new().await?;
    for death in [false, true] {
        let bot = f.bot(4.)?;
        let p = &bot.player;
        {
            let screen = lock(&p.player_screen_handler);
            *lock(&screen.get_behaviour().cursor_stack) = ItemStack::new(1, &Item::APPLE);
            screen.get_slot(1).set_stack(ItemStack::new(1, &Item::DIRT));
        }
        if death {
            p.kill();
            assert!(p.living_entity.is_dead_or_dying());
        } else {
            assert!(f.game.equip(&f.world, bot.id(), Vec::new()));
        }
        p.on_window_closed(0);
        assert!(p.inventory.is_empty());
        let drops = f
            .world
            .entities
            .load()
            .iter()
            .filter(|entity| entity.get_item_entity().is_some())
            .count();
        assert_eq!(drops, if death { 2 } else { 0 });
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn releasing_a_survivor_returns_the_inventory_from_before_the_first_kit() -> Result {
    use pumpkin_inventory::screen_handler::ScreenHandler;

    let f = Fixture::new().await?;
    for release_one in [false, true] {
        let bot = f.bot(4.)?;
        let p = &bot.player;
        p.inventory.set_selected_slot(3);
        p.inventory.set_stack(3, ItemStack::new(7, &Item::APPLE));
        p.inventory
            .set_stack(39, ItemStack::new(1, &Item::IRON_HELMET));
        p.inventory.set_stack(40, ItemStack::new(1, &Item::TORCH));
        {
            let screen = lock(&p.player_screen_handler);
            screen.get_slot(1).set_stack(ItemStack::new(2, &Item::DIRT));
        }
        for item in [&Item::STICK, &Item::PAPER] {
            assert!(f.game.equip(
                &f.world,
                bot.id(),
                vec![(3, ItemStack::new(1, item)), (40, ItemStack::new(1, item))]
            ));
            f.game.tick(&f.world, Some((1, 0)));
            assert_eq!(p.inventory.held_item().item, item);
            assert!(p.inventory.get_stack(39).is_empty());
        }
        p.inventory.set_selected_slot(1);
        p.inventory.set_stack(18, ItemStack::new(1, &Item::STICK));
        {
            let screen = lock(&p.player_screen_handler);
            *lock(&screen.get_behaviour().cursor_stack) = ItemStack::new(1, &Item::PAPER);
        }
        f.game.clear(&f.world, release_one.then_some(bot.id()));
        assert_eq!(p.inventory.held_item().item, &Item::APPLE);
        assert_eq!(p.inventory.held_item().item_count, 7);
        assert_eq!(p.inventory.get_stack(39).item, &Item::IRON_HELMET);
        assert_eq!(p.inventory.off_hand_item().item, &Item::TORCH);
        assert_eq!(p.inventory.count_item(&Item::DIRT), 2);
        assert!(p.inventory.get_stack(18).is_empty());
        assert!(p.take_screen_items().is_empty());
        p.inventory.set_stack(18, ItemStack::new(1, &Item::APPLE));
        f.game.clear(&f.world, None);
        assert_eq!(p.inventory.get_stack(18).item, &Item::APPLE);
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn locked_hotbar_and_equipment_survive_the_death_and_respawn_passes() -> Result {
    let f = Fixture::new().await?;
    let mut bot = f.bot(4.)?;
    assert!(!f.world.level_info.load().game_rules.keep_inventory);
    let player = bot.id();
    for (slot, item) in [
        (0, &Item::STICK),
        (39, &Item::IRON_HELMET),
        (40, &Item::APPLE),
    ] {
        bot.player
            .inventory
            .set_stack(usize::from(slot), ItemStack::new(1, item));
        f.apply(PlayerAction::Lock {
            player,
            slot,
            locked: true,
        });
    }
    bot.player
        .inventory
        .set_stack(1, ItemStack::new(1, &Item::DIRT));
    bot.player.kill();
    assert!(bot.read().await?.killed);
    assert!(bot.player.inventory.get_stack(1).is_empty());
    assert_eq!(bot.player.inventory.held_item().item, &Item::STICK);
    bot.click_respawn(&f.server).await?;
    assert_eq!(bot.player.inventory.held_item().item, &Item::STICK);
    assert_eq!(bot.player.inventory.get_stack(39).item, &Item::IRON_HELMET);
    assert_eq!(bot.player.inventory.off_hand_item().item, &Item::APPLE);
    assert!(bot.player.inventory.get_stack(1).is_empty());
    f.game.clear(&f.world, None);
    bot.player.swap_item();
    assert_eq!(bot.player.inventory.held_item().item, &Item::APPLE);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn expired_cooldown_returns_its_group_and_cleanup_preserves_a_later_owner() -> Result {
    let f = Fixture::new().await?;
    let mut a = f.bot(4.)?;
    let player = a.id();
    let set = |ticks| PlayerAction::Cooldown {
        player,
        item: "minecraft:stick".into(),
        ticks,
    };
    a.player.start_cooldown("stick".into(), 100);
    f.apply(set(5));
    a.player.tick_counter.fetch_add(5, Relaxed);
    assert!(!a.player.is_on_cooldown("stick"));
    assert!(f.game.tick(&f.world, Some((1, 0))).is_empty());
    assert_eq!(a.player.get_item_cooldown("stick"), Some(95));
    assert_eq!(a.read().await?.cooldowns, [100, 5, 95]);
    f.apply(set(8));
    a.player.start_cooldown("stick".into(), 40);
    f.game.clear(&f.world, None);
    assert_eq!(a.player.get_item_cooldown("stick"), Some(40));
    assert_eq!(a.read().await?.cooldowns, [8, 40]);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn trying_both_hands_on_a_plain_block_reports_one_block_use() -> Result {
    let f = Fixture::new().await?;
    let bot = f.bot(4.)?;
    let player = bot.id();
    bot.player
        .inventory
        .set_stack(40, ItemStack::new(1, &Item::STICK));
    for hand in [0, 1] {
        bot.input(
            &f.server,
            server::USE_ITEM_ON,
            SUseItemOn {
                hand: VarInt(hand),
                position: BlockPos::new(4, 64, 4),
                face: VarInt(1),
                cursor_pos: Vector3::new(0.5, 1., 0.5),
                inside_block: false,
                is_against_world_border: false,
                sequence: VarInt(2 + hand),
            },
        )?;
    }
    assert_eq!(
        f.game.tick(&f.world, Some((1, 0))),
        [
            MatchInput::BlockUsed {
                player,
                pos: [4, 64, 4]
            },
            MatchInput::ItemUsed {
                player,
                item: "minecraft:stick".into(),
                slot: 40
            },
        ]
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_click_reports_one_use_and_a_locked_hand_cannot_drop_or_swap() -> Result {
    let f = Fixture::new().await?;
    let mut a = f.bot(4.)?;
    let mut b = f.bot(5.)?;
    let player = a.id();
    a.player
        .inventory
        .set_stack(0, ItemStack::new(1, &Item::STICK));
    f.apply(PlayerAction::Lock {
        player,
        slot: 0,
        locked: true,
    });
    a.player.drop_held_item(true);
    a.player.swap_item();
    assert_eq!(a.player.inventory.held_item().item, &Item::STICK);
    a.input(
        &f.server,
        server::USE_ITEM_ON,
        SUseItemOn {
            hand: VarInt(0),
            position: BlockPos::new(4, 64, 4),
            face: VarInt(1),
            cursor_pos: Vector3::new(0.5, 1., 0.5),
            inside_block: false,
            is_against_world_border: false,
            sequence: VarInt(2),
        },
    )?;
    let click = |sequence| SUseItem {
        hand: VarInt(0),
        sequence: VarInt(sequence),
        yaw: 0.,
        pitch: 0.,
    };
    a.input(&f.server, server::USE_ITEM, click(3))?;
    assert_eq!(
        f.game.tick(&f.world, Some((1, 0))),
        [
            MatchInput::BlockUsed {
                player,
                pos: [4, 64, 4]
            },
            MatchInput::ItemUsed {
                player,
                item: "minecraft:stick".into(),
                slot: 0
            },
        ]
    );
    f.apply(PlayerAction::Cooldown {
        player,
        item: "minecraft:stick".into(),
        ticks: 20,
    });
    a.input(&f.server, server::USE_ITEM, click(4))?;
    assert!(f.game.tick(&f.world, Some((1, 0))).is_empty());
    assert_eq!(a.read().await?.cooldowns, [20]);
    assert!(b.read().await?.cooldowns.is_empty());
    f.game.clear(&f.world, None);
    assert_eq!(a.read().await?.cooldowns, [0]);
    a.player.swap_item();
    assert_eq!(a.player.inventory.off_hand_item().item, &Item::STICK);
    f.apply(PlayerAction::Watch {
        player,
        enabled: true,
    });
    a.input(&f.server, server::USE_ITEM, click(5))?;
    assert!(f.game.tick(&f.world, Some((1, 0))).is_empty());
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn released_items_keep_identity_across_clicks_cooldowns_and_respawn() -> Result {
    use crate::items::{Installed, game_item_name, game_stack};
    use atoll_content::{ContentId, ItemRegistry};

    let services = crate::arena::presentation::Services::default();
    let f = Fixture::with_services(&services).await?;
    let runtime = crate::items::install(&f.server);
    let mask = ContentId::generate();
    let charm = ContentId::generate();
    let set = serde_json::from_value(serde_json::json!({
        "entries": [
            {"id": mask, "key": "hall:mask", "schema_version": 1,
                "definition": {"kind": "item", "data": {
                    "display_name": [{"text": "Mask"}], "material": "minecraft:paper",
                    "components": {"max_stack_size": 1, "equippable": {"slot": "head"}}
                }}},
            {"id": charm, "key": "hall:charm", "schema_version": 1,
                "definition": {"kind": "item", "data": {
                    "display_name": [{"text": "Charm"}], "material": "minecraft:paper",
                    "components": {"max_stack_size": 1, "use_cooldown": {"seconds": 0.05}}
                }}}
        ]
    }))?;
    let registry =
        ItemRegistry::compile(&set, &BTreeMap::new()).map_err(|error| format!("{error:?}"))?;
    runtime.set_test_release(Installed::prepare(None, Arc::new(registry), "en")?);
    services.set_items(Arc::downgrade(&runtime));
    let release = services.items().ok_or("no items")?;
    let stack =
        |id: ContentId| game_stack(Some(&release), &id.to_string(), 1).ok_or("missing item");
    let mut bot = f.bot(4.)?;
    let player = bot.id();
    for slot in [0, 39] {
        bot.player
            .inventory
            .set_stack(usize::from(slot), stack(mask)?);
        f.apply(PlayerAction::Lock {
            player,
            slot,
            locked: true,
        });
    }
    let block = |sequence| SUseItemOn {
        hand: VarInt(0),
        position: BlockPos::new(4, 64, 4),
        face: VarInt(1),
        cursor_pos: Vector3::new(0.5, 1., 0.5),
        inside_block: false,
        is_against_world_border: false,
        sequence: VarInt(sequence),
    };
    let air = |sequence| SUseItem {
        hand: VarInt(0),
        sequence: VarInt(sequence),
        yaw: 0.,
        pitch: 0.,
    };
    let at = MatchInput::BlockUsed {
        player,
        pos: [4, 64, 4],
    };
    let used = |id: ContentId| MatchInput::ItemUsed {
        player,
        item: id.to_string(),
        slot: 0,
    };
    bot.input(&f.server, server::USE_ITEM_ON, block(2))?;
    bot.input(&f.server, server::USE_ITEM, air(3))?;
    assert_eq!(
        f.game.tick(&f.world, Some((1, 0))),
        [at.clone(), used(mask)]
    );

    // Replacing a kit between packets changes the meaning of the click
    // even if the new tool also happens to be made of paper.
    bot.input(&f.server, server::USE_ITEM_ON, block(4))?;
    bot.player.inventory.set_stack(0, stack(charm)?);
    bot.input(&f.server, server::USE_ITEM, air(5))?;
    assert_eq!(
        f.game.tick(&f.world, Some((1, 0))),
        [at, used(mask), used(charm)]
    );
    f.apply(PlayerAction::Cooldown {
        player,
        item: charm.to_string(),
        ticks: 20,
    });
    assert!(
        !f.game
            .use_item(&bot.player, Hand::Right, &stack(charm)?, None, 6)
    );
    bot.input(&f.server, server::USE_ITEM, air(6))?;
    assert!(f.game.tick(&f.world, Some((1, 0))).is_empty());
    bot.player.drop_held_item(true);
    bot.player.swap_item();
    assert_eq!(
        game_item_name(&bot.player.inventory.held_item()),
        Some(charm.to_string())
    );
    bot.player.kill();
    assert!(bot.read().await?.killed);
    bot.click_respawn(&f.server).await?;
    assert_eq!(
        game_item_name(&bot.player.inventory.held_item()),
        Some(charm.to_string())
    );
    assert_eq!(
        game_item_name(&bot.player.inventory.get_stack(39)),
        Some(mask.to_string())
    );
    Ok(())
}
