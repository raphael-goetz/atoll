use super::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_viewer_follows_the_round_start_and_another_jump_while_walking() -> Result {
    use atoll_wire::PlayPacket::{EntityDelta, EntityPosition};

    let f = Fixture::new().await?;
    let mut viewer = f.bot(5.)?;
    let (player, peer) = crate::scenes::tests::viewer_in(&f.server, &f.world)?;
    let mut runner = Bot { player, peer };
    let entity = runner.player.entity_id();
    runner.player.set_client_loaded(false);
    runner
        .player
        .request_teleport(Vector3::new(4.5, 65., 4.5), 0., 0.);
    // The viewer has the chunk but has not seen this body yet.
    assert!(viewer.read().await?.moves.is_empty());
    f.world.add_arriving_player(&runner.player);
    // The game assigns a start before the runner has confirmed arrival.
    let start = [14.5, 65., 4.5];
    assert!(f.game.teleport(&f.world, runner.id(), start));
    assert!(viewer.read().await?.spawned.contains(&entity));
    runner.ack_respawn(&f.server).await?;

    // The viewer still tracks the runner but has not received the second chunk.
    for destination in [start, [26., 65., 6.]] {
        let old = runner.player.position();
        if destination == start {
            f.game.tick(&f.world, Some((1, 0)));
        } else {
            assert!(f.game.teleport(&f.world, runner.id(), destination));
        }
        // The client is still walking at the old location until the teleport arrives.
        runner.step(&f.server, old.add_raw(0.25, 0., 0.))?;
        let jump = viewer.read().await?;
        assert!(!jump.spawned.contains(&entity) && !jump.removed.contains(&entity));
        let [
            EntityPosition {
                entity_id,
                position,
            },
        ] = jump.moves.as_slice()
        else {
            panic!("expected just the jump, got {:?}", jump.moves);
        };
        assert_eq!((*entity_id, *position), (entity, destination));

        runner.ack_teleport(&f.server).await?;
        let next = runner.player.position().add_raw(0.3, 0., 0.2);
        runner.step(&f.server, next)?;
        assert_eq!(runner.player.position(), next);

        let seen = viewer.read().await?;
        assert!(!seen.spawned.contains(&entity) && !seen.removed.contains(&entity));
        let [EntityDelta { entity_id, delta }] = seen.moves.as_slice() else {
            panic!("expected just the step, got {:?}", seen.moves);
        };
        assert_eq!(*entity_id, entity);
        let [x, y, z] = std::array::from_fn(|i| position[i] + delta[i]);
        assert!((Vector3::new(x, y, z) - next).length_squared() < 0.1 * 0.1);
    }
    Ok(())
}

/// Where a Java client that saw the player at `at` draws them after `moves`.
fn drawn(mut at: [f64; 3], entity: i32, moves: &[atoll_wire::PlayPacket]) -> Vector3<f64> {
    use atoll_wire::PlayPacket::{EntityDelta, EntityPosition};

    for packet in moves {
        match packet {
            EntityPosition {
                entity_id,
                position,
            } if *entity_id == entity => at = *position,
            EntityDelta { entity_id, delta } if *entity_id == entity => {
                at = std::array::from_fn(|i| at[i] + delta[i]);
            }
            _ => {}
        }
    }
    Vector3::new(at[0], at[1], at[2])
}

fn assert_near(seen: Vector3<f64>, player: &Player) {
    let at = player.position();
    assert!(
        (seen - at).length_squared() < 0.001 * 0.001,
        "drawn at {seen:?} instead of {at:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn many_short_steps_leave_the_viewer_where_the_runner_stands() -> Result {
    let f = Fixture::new().await?;
    let runner = f.bot(2.)?;
    let mut viewer = f.bot(5.)?;
    let entity = runner.player.entity_id();
    let mut seen = Vector3::new(2., 65., 4.);
    // A tenth of a block has no exact encoding. Losing the rest of each step
    // would leave the runner more than a hundredth of a block behind.
    for step in 1..=100 {
        let x = f64::from(step).mul_add(0.1, 2.);
        runner.step(&f.server, Vector3::new(x, 65., 4.))?;
        if step % 10 == 0 {
            let moves = viewer.read().await?.moves;
            assert_eq!(moves.len(), 10);
            seen = drawn([seen.x, seen.y, seen.z], entity, &moves);
            assert_near(seen, &runner.player);
        }
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_viewer_sees_a_rider_get_off_and_walk_on_from_there() -> Result {
    use pumpkin_core::entity::{EntityBase, r#type::from_type};
    use pumpkin_data::entity::EntityType;

    let f = Fixture::new().await?;
    let mut rider = f.bot(2.)?;
    let mut viewer = f.bot(5.)?;
    let entity = rider.player.entity_id();
    let cart = from_type(
        &EntityType::MINECART,
        rider.player.position(),
        &f.world,
        Uuid::new_v4(),
    );
    assert!(f.world.spawn_entity(cart.clone()));
    assert!(
        cart.get_entity()
            .add_passenger(cart.clone(), rider.player.clone())
    );
    // Viewers move a rider with the vehicle and hear nothing of its position.
    let end = Vector3::new(12., 65., 6.);
    cart.get_entity().set_pos(end);
    rider.player.get_entity().set_pos(end);
    let mounted = viewer.read().await?;
    assert!(mounted.spawned.contains(&entity) && mounted.moves.is_empty());

    cart.get_entity().remove_passenger(entity);
    let off = rider.player.position();
    assert!((off - end).length_squared() < 9.);
    assert_eq!(
        viewer.read().await?.moves,
        [atoll_wire::PlayPacket::EntityPosition {
            entity_id: entity,
            position: [off.x, off.y, off.z],
        }]
    );
    // Getting on was a teleport too. Its answer comes first and is outdated.
    rider.ack_teleport(&f.server).await?;
    rider.ack_teleport(&f.server).await?;
    rider.step(&f.server, off.add_raw(0.3, 0., 0.2))?;
    assert_ne!(rider.player.position(), off);
    let moves = viewer.read().await?.moves;
    assert_near(drawn([off.x, off.y, off.z], entity, &moves), &rider.player);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_push_before_the_teleport_is_confirmed_is_undone_for_viewers() -> Result {
    use pumpkin_core::entity::MoverType;

    let f = Fixture::new().await?;
    let mut runner = f.bot(4.)?;
    let mut viewer = f.bot(5.)?;
    let entity = runner.player.entity_id();
    let start = Vector3::new(8.5, 65., 4.5);
    runner.player.request_teleport(start, 0., 0.);
    runner
        .player
        .apply_pushed_move(MoverType::Piston, Vector3::new(0.5, 0., 0.));
    assert_ne!(runner.player.position(), start);
    let pushed = drawn([0.; 3], entity, &viewer.read().await?.moves);
    assert_near(pushed, &runner.player);

    runner.ack_teleport(&f.server).await?;
    assert_eq!(runner.player.position(), start);
    let moves = viewer.read().await?.moves;
    let seen = drawn([pushed.x, pushed.y, pushed.z], entity, &moves);
    assert_near(seen, &runner.player);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn viewers_follow_a_player_whose_camera_moves_along_with_another() -> Result {
    use pumpkin_core::entity::EntityBase;

    let f = Fixture::new().await?;
    let watcher = f.bot(3.)?;
    let target = f.bot(6.)?;
    let mut viewer = f.bot(5.)?;
    let entity = watcher.player.entity_id();
    assert!(viewer.read().await?.spawned.contains(&entity));
    watcher
        .player
        .set_camera_entity_id(target.player.entity_id());
    let mut seen = Vector3::new(3., 65., 4.);
    for x in [6.5, 7.1] {
        target
            .player
            .get_entity()
            .set_pos(Vector3::new(x, 65., 4.4));
        watcher.player.tick(&f.server);
        assert_eq!(watcher.player.position(), target.player.position());
        let moves = viewer.read().await?.moves;
        seen = drawn([seen.x, seen.y, seen.z], entity, &moves);
        assert_near(seen, &watcher.player);
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_jump_during_a_step_supersedes_it_and_stays_private() -> Result {
    use pumpkin_core::{
        entity::EntityBase,
        plugin::{BoxFuture, EventPriority, EventRwHandler, player::player_move::PlayerMoveEvent},
    };

    struct Jump;
    impl EventRwHandler<PlayerMoveEvent> for Jump {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut PlayerMoveEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                event
                    .player
                    .teleport(Vector3::new(14., 65., 4.), None, None, event.player.world());
            })
        }
    }
    let f = Fixture::new().await?;
    let runner = f.bot(4.)?;
    let mut viewer = f.bot(5.)?;
    let mut excluded = f.bot(6.)?;
    let entity_id = runner.player.entity_id();
    assert!(excluded.read().await?.spawned.contains(&entity_id));
    f.apply(PlayerAction::Hide {
        player: runner.id(),
        viewer: Some(excluded.id()),
        hidden: true,
    });
    assert!(excluded.read().await?.removed.contains(&entity_id));
    assert!(viewer.read().await?.spawned.contains(&entity_id));
    f.server
        .plugin_manager
        .register_blocking::<PlayerMoveEvent, _>(Arc::new(Jump), EventPriority::Normal, None);
    runner.step(&f.server, Vector3::new(4.25, 65., 4.))?;
    assert_eq!(runner.player.position(), Vector3::new(14., 65., 4.));
    assert_eq!(
        viewer.read().await?.moves,
        [atoll_wire::PlayPacket::EntityPosition {
            entity_id,
            position: [14., 65., 4.],
        }]
    );
    let hidden = excluded.read().await?;
    assert!(hidden.moves.is_empty() && !hidden.spawned.contains(&entity_id));
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn both_damage_and_counted_swings_need_the_selected_weapon() -> Result {
    use pumpkin_data::item::Item;
    use pumpkin_inventory::Inventory as _;

    let f = Fixture::new().await?;
    let attacker = f.bot(4.)?;
    let victim = f.bot(5.)?;
    let player = attacker.id();
    let inventory = &attacker.player.inventory;
    inventory.set_stack(1, ItemStack::new(1, &Item::STICK));
    inventory.set_stack(2, ItemStack::new(1, &Item::FEATHER));
    f.apply(PlayerAction::RequireWeapon {
        player,
        item: Some("minecraft:stick".into()),
    });
    let strike = || {
        f.game.swing(&attacker.player);
        victim.player.damage_with_context(
            victim.player.as_ref(),
            3.,
            DamageType::PLAYER_ATTACK,
            None,
            Some(attacker.player.as_ref()),
            Some(attacker.player.as_ref()),
        )
    };
    for slot in [0, 2] {
        inventory.set_selected_slot(slot);
        assert!(!strike());
    }
    assert_eq!(victim.player.living_entity.health.load(), 20.);
    assert_eq!(f.game.swings(&attacker.player), 0);
    assert!(f.game.tick(&f.world, Some((1, 0))).is_empty());
    inventory.set_selected_slot(1);
    assert!(strike());
    inventory.set_selected_slot(0);
    assert_eq!(f.game.swings(&attacker.player), 1);
    assert!(matches!(
        f.game.tick(&f.world, Some((1, 0))).as_slice(),
        [MatchInput::Hit { attacker: Some(id), .. }] if *id == player
    ));
    f.apply(PlayerAction::RequireWeapon { player, item: None });
    assert!(f.game.allow_damage(&victim.player, Some(&attacker.player)));
    f.game.swing(&attacker.player);
    assert_eq!(f.game.swings(&attacker.player), 2);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hiding_survives_late_pairing_and_a_real_respawn_until_reveal() -> Result {
    let f = Fixture::new().await?;
    let mut body = f.bot(4.)?;
    let entity = body.player.entity_id();
    let player = body.id();
    let hide = |hidden| PlayerAction::Hide {
        player,
        viewer: None,
        hidden,
    };
    f.apply(hide(true));
    let mut late = f.bot(5.)?;
    assert!(!late.read().await?.spawned.contains(&entity));
    assert!(
        !f.world
            .entity_tracker
            .get_tracked_entity(entity)
            .ok_or("tracker")?
            .is_seen_by(&late.id())
    );
    body.player.kill();
    assert!(body.read().await?.killed);
    body.click_respawn(&f.server).await?;
    assert_eq!(body.player.entity_id(), entity);
    let paired = f
        .world
        .entity_tracker
        .get_tracked_entity(entity)
        .ok_or("tracker after respawn")?;
    assert!(!paired.is_seen_by(&late.id()));
    assert!(!late.read().await?.spawned.contains(&entity));
    f.apply(hide(false));
    assert!(paired.is_seen_by(&late.id()));
    assert!(late.read().await?.spawned.contains(&entity));
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn death_notice_stays_in_the_match() -> Result {
    let f = Fixture::new().await?;
    let other =
        f.server
            .try_create_world_with_seed("other".into(), f.world.dimension.clone(), None)?;
    other
        .level
        .loaded_chunks
        .insert(Vector2::new(0, 0), ChunkData::empty_sync(0, 0));
    let victim = f.bot(4.)?;
    let mut same = f.bot(5.)?;
    let mut sibling = f.bot_in(&other, 4.)?;
    assert!(f.server.isolate_worlds(Box::new(|_| None)));
    same.read().await?;
    sibling.read().await?;
    victim.player.kill();
    assert!(same.read().await?.chat);
    assert!(!sibling.read().await?.chat);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_matches_on_one_server_keep_damage_and_hiding_separate() -> Result {
    let f = Fixture::new().await?;
    let other =
        f.server
            .try_create_world_with_seed("other".into(), f.world.dimension.clone(), None)?;
    assert_ne!(other.uuid, f.world.uuid);
    other
        .level
        .loaded_chunks
        .insert(Vector2::new(0, 0), ChunkData::empty_sync(0, 0));
    let second = Arc::new(GamePlayers::default());
    second.install(&other, Arc::default());
    assert!(second.tick(&other, Some((1, 0))).is_empty());
    let mut a = f.bot(4.)?;
    let b = f.bot(5.)?;
    let mut c = f.bot_in(&other, 4.)?;
    let d = f.bot_in(&other, 5.)?;
    for (game, world, attacker, victim) in [(&f.game, &f.world, &a, &b), (&second, &other, &c, &d)]
    {
        for (player, team) in [(attacker.id(), 1), (victim.id(), 2)] {
            assert!(game.apply(world, PlayerAction::Side { player, team }));
        }
    }
    f.apply(PlayerAction::Allow {
        from: 1,
        to: 2,
        damage: false,
    });
    let hit = |source: &Bot, target: &Bot| {
        target.player.damage_with_context(
            target.player.as_ref(),
            2.,
            DamageType::PLAYER_ATTACK,
            None,
            Some(source.player.as_ref()),
            Some(source.player.as_ref()),
        )
    };
    assert!(!hit(&a, &b));
    assert!(hit(&c, &d));
    assert_eq!(b.player.living_entity.health.load(), 20.);
    assert_eq!(d.player.living_entity.health.load(), 18.);
    assert!(f.game.tick(&f.world, Some((1, 0))).is_empty());
    assert!(matches!(second.tick(&other, Some((1, 0))).as_slice(),
        [MatchInput::Hit { player, attacker: Some(source), .. }] if *player == d.id() && *source == c.id()));
    assert!(a.read().await?.spawned.contains(&b.player.entity_id()));
    assert!(c.read().await?.spawned.contains(&d.player.entity_id()));
    let hide = |player| PlayerAction::Hide {
        player,
        viewer: None,
        hidden: true,
    };
    assert!(!f.game.apply(&f.world, hide(d.id())));
    f.apply(hide(b.id()));
    assert!(a.read().await?.removed.contains(&b.player.entity_id()));
    assert!(c.read().await?.removed.is_empty());
    assert!(second.apply(&other, hide(d.id())));
    f.game.clear(&f.world, None);
    assert!(a.read().await?.spawned.contains(&b.player.entity_id()));
    assert!(c.read().await?.removed.contains(&d.player.entity_id()));
    assert!(!second.visible_to(&d.player, &c.player));
    second.clear(&other, None);
    assert!(c.read().await?.spawned.contains(&d.player.entity_id()));
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn arrows_pass_through_only_the_bodies_hidden_from_the_shooter() -> Result {
    use pumpkin_core::entity::{
        Entity, EntityBase,
        projectile::{abstract_arrow::AbstractArrow, arrow::ArrowEntity},
    };
    use pumpkin_data::entity::EntityType;

    let f = Fixture::new().await?;
    let archer = f.bot(4.)?;
    let other = f.bot(3.)?;
    let near = f.bot(6.)?;
    let far = f.bot(8.)?;
    let trace = |shooter: &Bot| {
        let from = Vector3::new(4.5, 66., 4.);
        let to = Vector3::new(9., 66., 4.);
        let arrow = ArrowEntity::new(
            Entity::new(f.world.clone(), from, &EntityType::ARROW),
            Some(shooter.player.get_entity()),
        );
        arrow.get_entity().velocity.store(to - from);
        arrow
            .find_hit_entities(from, to)
            .into_iter()
            .map(|(hit, _)| hit.get_entity().entity_id)
            .collect::<Vec<_>>()
    };
    let hide = |hidden| PlayerAction::Hide {
        player: near.id(),
        viewer: Some(archer.id()),
        hidden,
    };
    f.apply(hide(true));
    assert_eq!(trace(&archer), [far.player.entity_id()]);
    assert!(trace(&other).contains(&near.player.entity_id()));
    assert!(!f.game.allow_damage(&near.player, Some(&archer.player)));
    assert!(f.game.allow_damage(&near.player, Some(&other.player)));
    assert!(f.game.allow_damage(&near.player, None));
    f.apply(hide(false));
    assert!(trace(&archer).contains(&near.player.entity_id()));
    assert!(f.game.allow_damage(&near.player, Some(&archer.player)));
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hidden_steps_and_hurt_are_private_but_the_player_hears_their_own_hurt() -> Result {
    use pumpkin_core::entity::EntityBase;
    use pumpkin_data::Block;

    let f = Fixture::new().await?;
    let mut body = f.bot(4.)?;
    let mut hidden_from = f.bot(5.)?;
    let mut witness = f.bot(6.)?;
    let hide = |hidden| PlayerAction::Hide {
        player: body.id(),
        viewer: Some(hidden_from.id()),
        hidden,
    };
    let show = hide(false);
    f.apply(hide(true));
    body.read().await?;
    witness.read().await?;
    hidden_from.read().await?;
    body.player
        .play_block_step_sound(Block::STONE.default_state);
    assert!(body.player.damage_generic(1.));
    let sounds = witness.read().await?.sounds;
    assert!(
        sounds.iter().any(|name| name.ends_with("stone.step")),
        "{sounds:?}"
    );
    assert!(
        sounds.iter().any(|name| name.ends_with(".hurt")),
        "{sounds:?}"
    );
    assert!(hidden_from.read().await?.sounds.is_empty());
    let own = body.read().await?.sounds;
    assert!(!own.iter().any(|name| name.ends_with(".step")));
    assert!(own.iter().any(|name| name.ends_with(".hurt")));
    f.apply(show);
    body.player
        .play_block_step_sound(Block::STONE.default_state);
    assert!(
        hidden_from
            .read()
            .await?
            .sounds
            .iter()
            .any(|name| name.ends_with("stone.step"))
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_lava_down_returns_to_spawn_but_a_voluntary_watcher_keeps_their_place() -> Result {
    use pumpkin_data::Block;
    use pumpkin_world::world::BlockFlags;

    let f = Fixture::new().await?;
    f.world.level_info.rcu(|info| {
        let mut info = (**info).clone();
        info.spawn_x = 1;
        info.spawn_y = 65;
        info.spawn_z = 2;
        info
    });
    let victim = f.bot(4.)?;
    let waiting = f.bot(5.)?;
    let voluntary = f.bot(7.)?;
    let origin = voluntary.player.position();
    f.apply(PlayerAction::Intercept { enabled: true });
    for bot in [&victim, &waiting] {
        f.world.set_block_state(
            &BlockPos::floored_v(bot.player.position()),
            Block::LAVA.default_state.id,
            BlockFlags::NOTIFY_ALL,
        );
        assert!(
            bot.player
                .damage(bot.player.as_ref(), 40., DamageType::LAVA)
        );
    }
    for bot in [&victim, &voluntary] {
        f.apply(PlayerAction::Watch {
            player: bot.id(),
            enabled: true,
        });
        bot.player
            .living_entity
            .entity
            .set_pos(Vector3::new(9., 67., 4.));
    }
    f.game.clear(&f.world, None);
    for bot in [&victim, &waiting] {
        assert_eq!(bot.player.position(), Vector3::new(1.5, 65., 2.5));
        assert!(!bot.player.is_spectator());
    }
    assert_eq!(voluntary.player.position(), origin);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_named_viewers_see_an_outline_and_only_watchers_can_see_a_watcher() -> Result {
    let f = Fixture::new().await?;
    let a = f.bot(4.)?;
    let mut b = f.bot(5.)?;
    let mut c = f.bot(6.)?;
    let player = a.id();
    let entity = a.player.entity_id();
    let tracked = f
        .world
        .entity_tracker
        .get_tracked_entity(entity)
        .ok_or("tracker")?;
    assert!(tracked.is_seen_by(&b.id()) && tracked.is_seen_by(&c.id()));
    f.apply(PlayerAction::Glow {
        player,
        viewer: b.id(),
        glowing: true,
    });
    assert!(b.read().await?.glow.contains(&(entity, true)));
    assert!(!c.read().await?.glow.contains(&(entity, true)));
    f.apply(PlayerAction::Hide {
        player,
        viewer: Some(c.id()),
        hidden: true,
    });
    assert!(c.read().await?.removed.contains(&entity));
    assert!(tracked.is_seen_by(&b.id()) && !tracked.is_seen_by(&c.id()));
    f.apply(PlayerAction::Watch {
        player,
        enabled: true,
    });
    assert!(!tracked.is_seen_by(&b.id()));
    assert!(a.player.is_spectator() && !a.player.is_observing());
    assert!(!a.player.tab_list_listed.load(Relaxed));
    assert!(!f.game.may_interact(&a.player));
    assert!(!f.game.allow_damage(&b.player, Some(&a.player)));
    f.apply(PlayerAction::Watch {
        player: b.id(),
        enabled: true,
    });
    assert!(tracked.is_seen_by(&b.id()));
    assert!(b.read().await?.glow.contains(&(entity, true)));
    f.apply(PlayerAction::Watch {
        player: b.id(),
        enabled: false,
    });
    assert!(!tracked.is_seen_by(&b.id()));
    assert!(b.read().await?.removed.contains(&entity));
    f.game.clear(&f.world, None);
    assert!(tracked.is_seen_by(&b.id()) && tracked.is_seen_by(&c.id()));
    assert!(!a.player.is_spectator() && !b.player.is_spectator());
    assert!(a.player.tab_list_listed.load(Relaxed));
    assert!(f.game.may_interact(&a.player));
    assert!(!f.game.glowing_to(&a.player, &b.player));
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_policy_worlds_send_an_extra_hook_release() -> Result {
    use pumpkin_core::entity::{
        Entity, EntityBase, projectile::fishing_bobber::FishingBobberEntity,
    };
    use pumpkin_data::{entity::EntityType, tracked_data::fishing_bobber::HOOKED_ENTITY};
    for f in [Fixture::without_policy().await?, Fixture::new().await?] {
        let owner = f.bot(4.)?;
        let target = f.bot(8.)?;
        let hook = FishingBobberEntity::new(
            Entity::new(
                f.world.clone(),
                owner.player.position(),
                &EntityType::FISHING_BOBBER,
            ),
            &owner.player,
        );
        let id = target.player.entity_id();
        hook.hooked_entity_id.store(id, Relaxed);
        hook.entity.set_synced_data(HOOKED_ENTITY, id + 1);
        target.player.get_entity().removed.store(true, Relaxed);
        hook.process_tick(&hook, &f.server);
        assert_eq!(hook.hooked_entity_id.load(Relaxed), 0);
        // Setting the old value is a change only if the release was sent.
        assert_eq!(
            hook.entity.set_synced_data(HOOKED_ENTITY, id + 1),
            f.world.player_policy.get().is_some()
        );
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_deflected_wind_charge_follows_only_the_deflectors_connection() -> Result {
    use pumpkin_core::entity::{
        Entity, EntityBase,
        projectile::{ThrownItemEntity, owner::ProjectileOwner, wind_charge::WindChargeEntity},
        projectile_deflection::{ProjectileDeflection, deflect},
    };
    use pumpkin_data::entity::EntityType;

    let f = Fixture::new().await?;
    let shooter = f.bot(4.)?;
    let deflector = f.bot(6.)?;
    let charge = WindChargeEntity::new_normal(ThrownItemEntity::new(
        Entity::new(
            f.world.clone(),
            shooter.player.position(),
            &EntityType::WIND_CHARGE,
        ),
        shooter.player.get_entity(),
        0.,
    ));
    charge
        .deflect_cooldown()
        .ok_or("cooldown")?
        .store(0, Relaxed);
    assert!(deflect(
        &charge,
        ProjectileDeflection::AimDeflect,
        Some(deflector.player.as_ref()),
        Some(deflector.id()),
        true,
        Vector3::new(1., 1., 1.),
    ));
    let shot = charge.get_projectile_owner().ok_or("shooter")?;
    let mut record = pumpkin_nbt::compound::NbtCompound::new();
    shot.write_nbt(&mut record);
    let restored = ProjectileOwner::none();
    restored.read_nbt(&record);
    assert!(
        f.world
            .remove_player(&shooter.player, false)
            .await
            .is_some()
    );
    for owner in [shot, &restored] {
        assert_eq!(owner.uuid(), Some(deflector.id()));
        assert!(
            owner
                .get_player(&f.world)
                .is_some_and(|p| Arc::ptr_eq(&p, &deflector.player))
        );
    }
    assert!(
        f.world
            .remove_player(&deflector.player, false)
            .await
            .is_some()
    );
    for owner in [shot, &restored] {
        assert!(owner.get(&f.world).is_none());
        assert!(!owner.can_hit(&f.world, shooter.player.get_entity()));
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn thrown_items_skip_hidden_players_and_a_hook_rechecks_before_pulling() -> Result {
    use pumpkin_core::entity::{
        Entity, EntityBase,
        projectile::{
            ender_pearl::EnderPearlEntity, fishing_bobber::FishingBobberEntity,
            snowball::SnowballEntity,
        },
    };
    use pumpkin_data::{entity::EntityType, item::Item};
    let f = Fixture::new().await?;
    let owner = f.bot(4.)?;
    let target = f.bot(6.)?;
    let shooter = owner.player.get_entity();
    let body = target.player.get_entity();
    let at = shooter.pos.load();
    let ball = SnowballEntity::new_shot(
        Entity::new(f.world.clone(), at, &EntityType::SNOWBALL),
        shooter,
    );
    let pearl = EnderPearlEntity::new_shot(
        Entity::new(f.world.clone(), at, &EntityType::ENDER_PEARL),
        shooter,
    );
    let hook = FishingBobberEntity::new(
        Entity::new(f.world.clone(), at, &EntityType::FISHING_BOBBER),
        &owner.player,
    );
    let mut record = pumpkin_nbt::compound::NbtCompound::new();
    pearl.write_nbt(&mut record);
    let restored =
        EnderPearlEntity::new(Entity::new(f.world.clone(), at, &EntityType::ENDER_PEARL));
    restored.read_nbt_non_mut(&record);
    let shots = [
        &ball.thrown.owner,
        &pearl.thrown.owner,
        &hook.owner,
        &restored.thrown.owner,
    ];
    let hide = |hidden| PlayerAction::Hide {
        player: target.id(),
        viewer: Some(owner.id()),
        hidden,
    };
    for shot in shots {
        assert!(
            shot.get_player(&f.world)
                .is_some_and(|p| Arc::ptr_eq(&p, &owner.player))
        );
        assert!(shot.can_hit(&f.world, body));
    }
    hook.entity.set_pos(body.pos.load());
    hook.hooked_entity_id.store(body.entity_id, Relaxed);
    f.apply(hide(true));
    for shot in shots {
        assert!(!shot.can_hit(&f.world, body));
    }
    let rod = ItemStack::new(1, &Item::FISHING_ROD);
    let before = body.velocity.load();
    assert_eq!(hook.reel_in(&owner.player, &rod), 0);
    f.apply(hide(false));
    let permit = |damage| PlayerAction::Allow {
        from: 0,
        to: 0,
        damage,
    };
    f.apply(permit(false));
    assert_eq!(hook.reel_in(&owner.player, &rod), 0);
    assert_eq!(body.velocity.load(), before);
    f.apply(permit(true));
    assert_eq!(hook.reel_in(&owner.player, &rod), 5);
    assert_ne!(body.velocity.load(), before);
    // Keep the old Arc alive, as a transfer does. Neither a cached owner
    // nor server-wide lookup may restore the shooter's rights.
    assert!(f.world.remove_player(&owner.player, false).await.is_some());
    let other =
        f.server
            .try_create_world_with_seed("other".into(), f.world.dimension.clone(), None)?;
    other.players.store(Arc::new(vec![owner.player.clone()]));
    assert!(other.get_player_by_uuid(owner.id()).is_some());
    for shot in shots {
        assert!(shot.get_player(&other).is_none());
        assert!(shot.get(&f.world).is_none());
        assert!(!shot.can_hit(&f.world, body));
    }
    let before = owner.player.position();
    let health = owner.player.living_entity.health.load();
    pearl.on_hit(pumpkin_core::entity::projectile::ProjectileHit::Entity {
        entity: target.player.clone(),
        hit_pos: target.player.position(),
        normal: Vector3::default(),
    });
    assert_eq!(owner.player.position(), before);
    assert_eq!(owner.player.living_entity.health.load(), health);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_mace_pushes_only_bystanders_the_attacker_can_hurt() -> Result {
    use pumpkin_core::entity::EntityBase;
    use pumpkin_data::item::Item;
    use pumpkin_inventory::Inventory as _;

    let f = Fixture::new().await?;
    let attacker = f.bot(3.)?;
    let victim = f.bot(5.)?;
    let protected = f.bot(6.)?;
    let other = f.bot(7.)?;
    f.apply(PlayerAction::Side {
        player: protected.id(),
        team: 1,
    });
    f.apply(PlayerAction::Allow {
        from: 0,
        to: 1,
        damage: false,
    });
    attacker
        .player
        .inventory
        .set_stack(0, ItemStack::new(1, &Item::MACE));
    attacker.player.last_attacked_ticks.store(100, Relaxed);
    attacker.player.get_entity().on_ground.store(false, Relaxed);
    attacker.player.get_entity().fall_distance.store(2.);
    let before = protected.player.get_entity().velocity.load();
    let target: Arc<dyn EntityBase> = victim.player.clone();
    attacker.player.attack(&target);
    assert!(other.player.get_entity().velocity.load().y > 0.);
    assert_eq!(protected.player.get_entity().velocity.load(), before);
    Ok(())
}
