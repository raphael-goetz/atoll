use super::*;
use atoll_types::play::Status;
use pumpkin_core::entity::player::{ClientMove, ClientMoveOutcome};
use pumpkin_data::{effect::StatusEffect, potion::Effect};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn full_audience_hides_leave_room_for_health_equipment_and_sight() -> Result {
    use pumpkin_data::item::Item;
    use pumpkin_inventory::Inventory as _;
    let f = Fixture::new().await?;
    let players = (0..16).map(|_| f.bot(4.)).collect::<Result<Vec<_>>>()?;
    let presentation = f.game.presentation.get().ok_or("presentation")?;
    let darkness = |player, ticks| PlayerAction::Effect {
        player,
        kind: Status::Darkness,
        ticks,
        level: 1,
    };
    for bot in &players {
        f.apply(darkness(bot.id(), 80));
        assert!(bot.player.has_effect(&StatusEffect::DARKNESS));
    }
    presentation.begin_tick(1);
    for bot in &players[..8] {
        f.apply(PlayerAction::Hide {
            player: bot.id(),
            viewer: None,
            hidden: true,
        });
    }
    for bot in &players {
        let player = bot.id();
        f.apply(darkness(player, 0));
        f.apply(PlayerAction::Health {
            player,
            current: 8.,
            maximum: 12.,
        });
        assert!(f.game.equip(
            &f.world,
            player,
            vec![(0, ItemStack::new(1, &Item::IRON_SWORD))]
        ));
        assert!(!bot.player.has_effect(&StatusEffect::DARKNESS));
        assert_eq!(bot.player.living_entity.health.load(), 8.);
        assert_eq!(bot.player.inventory.get_stack(0).item, &Item::IRON_SWORD);
    }
    let owner = Some((1, 0));
    f.game.tick(&f.world, owner);
    let visible = |i: usize| f.game.visible_to(&players[i].player, &players[15].player);
    assert!(visible(7));
    presentation.begin_tick(2);
    f.game.tick(&f.world, owner);
    assert!((0..8).all(|i| !visible(i)));
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn deferred_player_changes_follow_the_latest_intent_and_round() -> Result {
    use pumpkin_data::item::Item;
    use pumpkin_inventory::Inventory as _;
    let f = Fixture::new().await?;
    let bot = f.bot(4.)?;
    let viewer = f.bot(5.)?;
    let presentation = f.game.presentation.get().ok_or("presentation")?;
    let player = bot.id();
    let round = Arc::new(());
    let lease = Arc::downgrade(&round);
    let audience = || crate::arena::Audience {
        world: &f.world,
        sessions: None,
        delivery: Some(&lease),
    };
    let update = |current, hidden| {
        assert!(f.game.apply(
            audience(),
            PlayerAction::Health {
                player,
                current,
                maximum: 12.,
            }
        ));
        assert!(f.game.apply(
            audience(),
            PlayerAction::Hide {
                player,
                viewer: None,
                hidden,
            }
        ));
        assert!(f.game.apply(
            audience(),
            PlayerAction::Effect {
                player,
                kind: Status::Darkness,
                ticks: if hidden { 80 } else { 0 },
                level: 1,
            }
        ));
    };
    assert!(presentation.reserve(1024));
    update(4., false);
    update(8., true);
    assert!(f.game.equip(
        audience(),
        player,
        vec![(0, ItemStack::new(1, &Item::TORCH))]
    ));
    assert_eq!(bot.player.living_entity.health.load(), 20.);
    presentation.begin_tick(1);
    f.game.tick(&f.world, Some((1, 0)));
    assert_eq!(bot.player.living_entity.health.load(), 8.);
    assert_eq!(bot.player.inventory.get_stack(0).item, &Item::TORCH);
    assert!(!f.game.visible_to(&bot.player, &viewer.player));
    assert!(bot.player.has_effect(&StatusEffect::DARKNESS));
    presentation.begin_tick(2);
    assert!(presentation.reserve(1024));
    update(4., false);
    drop(round);
    presentation.begin_tick(3);
    f.game.tick(&f.world, Some((2, 0)));
    assert_eq!(bot.player.living_entity.health.load(), 8.);
    assert!(!f.game.visible_to(&bot.player, &viewer.player));
    assert!(bot.player.has_effect(&StatusEffect::DARKNESS));
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn delayed_health_does_not_cross_a_down_or_a_real_death() -> Result {
    let f = Fixture::new().await?;
    let mut dead = f.bot(4.)?;
    let down = f.bot(5.)?;
    let presentation = f.game.presentation.get().ok_or("presentation")?;
    assert!(presentation.reserve(1024));
    for bot in [&dead, &down] {
        f.apply(PlayerAction::Health {
            player: bot.id(),
            current: 4.,
            maximum: 8.,
        });
    }
    dead.player.kill();
    assert!(dead.read().await?.killed);
    dead.click_respawn(&f.server).await?;
    f.apply(PlayerAction::Intercept { enabled: true });
    assert!(f.game.hit(&down.player, None, 25., true));
    presentation.begin_tick(1);
    f.game.tick(&f.world, Some((1, 0)));
    for bot in [&dead, &down] {
        assert_eq!(bot.player.living_entity.get_max_health(), 20.);
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cleanup_during_configuration_restores_state_without_any_play_frame() -> Result {
    use pumpkin_protocol::ConnectionState;
    let f = Fixture::new().await?;
    let mut bot = f.bot(4.)?;
    let player = bot.id();
    f.apply(PlayerAction::Health {
        player,
        current: 4.,
        maximum: 8.,
    });
    f.apply(PlayerAction::Watch {
        player,
        enabled: true,
    });
    bot.read().await?;
    let java = bot.player.client.java().ok_or("missing client")?;
    java.connection_state.store(ConnectionState::Config);
    f.world.set_time_of_day(4000);
    f.game.clear(&f.world, None);
    assert_eq!(bot.player.living_entity.get_max_health(), 20.);
    assert!(!bot.player.is_spectator());
    assert!(!bot.player.is_awaiting_teleport());
    java.connection_state.store(ConnectionState::Play);
    bot.player
        .try_send_client_packet(&CActionBar::new(&TextComponent::text("resumed")));
    let first = tokio::time::timeout(
        Duration::from_secs(10),
        atoll_wire::read_frame(&mut bot.peer, None),
    )
    .await??;
    assert_eq!(
        atoll_wire::hud::decode(&first)?,
        Some(HudPacket::ActionBar("resumed".into()))
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exhausting_delivery_cannot_hold_an_unanswered_player_forever() -> Result {
    let f = Fixture::new().await?;
    let bot = f.bot(4.)?;
    let player = bot.id();
    f.apply(PlayerAction::Intercept { enabled: true });
    assert!(f.game.hit(&bot.player, None, 25., true));
    assert!(bot.player.is_movement_locked());
    assert!(
        f.game
            .presentation
            .get()
            .ok_or("presentation")?
            .reserve(1024)
    );
    f.apply(PlayerAction::Watch {
        player,
        enabled: true,
    });
    assert!(!bot.player.is_movement_locked());
    assert!(bot.player.is_spectator());
    // The exemption ends with the down. A voluntary change must still pay.
    assert!(!f.game.apply(
        &f.world,
        PlayerAction::Watch {
            player,
            enabled: false
        }
    ));
    f.game.clear(&f.world, None);
    assert!(!bot.player.is_spectator());
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_hold_corrects_displacement_without_rewinding_a_turn() -> Result {
    let f = Fixture::new().await?;
    let mut bot = f.bot(4.)?;
    f.apply(PlayerAction::Hold {
        player: bot.id(),
        still: true,
    });
    let turn = ClientMove {
        position: None,
        yaw: Some(31.),
        pitch: Some(12.),
        head_yaw: None,
        on_ground: false,
        horizontal_collision: false,
    };
    for position in [None, Some(bot.player.position())] {
        assert_eq!(
            bot.player
                .apply_client_move(&f.server, ClientMove { position, ..turn }),
            ClientMoveOutcome::Applied
        );
        assert!(!bot.player.is_awaiting_teleport());
    }
    assert_eq!(bot.player.rotation(), (31., 12.));
    assert!(bot.read().await?.corrections.is_empty());
    let step = ClientMove {
        position: Some(Vector3::new(5., 65., 4.)),
        ..turn
    };
    assert_eq!(
        bot.player.apply_client_move(&f.server, step),
        ClientMoveOutcome::Rejected
    );
    assert!(bot.player.is_awaiting_teleport());
    let packets = bot.read().await?;
    let [correction] = packets.corrections.as_slice() else {
        return Err("expected one correction".into());
    };
    assert_eq!(
        correction.resolve([5., 65., 4.], 80., -30.),
        ([4., 65., 4.], 80., -30.)
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn falling_and_locked_bodies_do_not_use_up_the_flight_grace_period() -> Result {
    let f = Fixture::new().await?;
    let falling = f.bot(4.)?;
    let held = f.bot(5.)?;
    let down = f.bot(6.)?;
    let movement = |y| ClientMove {
        position: Some(Vector3::new(4., y, 4.)),
        yaw: None,
        pitch: None,
        head_yaw: None,
        on_ground: false,
        horizontal_collision: false,
    };
    let fall = |y| {
        assert_eq!(
            falling.player.apply_client_move(&f.server, movement(y)),
            ClientMoveOutcome::Applied
        );
    };
    fall(66.);
    let flight = falling.player.client.java().ok_or("Java")?;
    falling.player.tick(&f.server);
    // The last packet descends quickly, but the body ends where it began.
    fall(66.25);
    fall(66.);
    assert!(flight.client_is_floating.load(Relaxed));
    falling.player.tick(&f.server);
    assert_eq!(flight.above_ground_tick_count.load(Relaxed), 2);
    // Both a slow sink and exactly 1/32 block use the floating grace.
    fall(66. - 1. / 64.);
    assert!(flight.client_is_floating.load(Relaxed));
    falling.player.tick(&f.server);
    fall(66. - 3. / 64.);
    assert!(flight.client_is_floating.load(Relaxed));
    // Two small packets can also add up to a legitimate descent.
    fall(66. - 4. / 64.);
    assert!(!flight.client_is_floating.load(Relaxed));
    falling.player.tick(&f.server);
    assert_eq!(flight.above_ground_tick_count.load(Relaxed), 0);
    fall(66. - 7. / 64.);
    assert!(!flight.client_is_floating.load(Relaxed));
    falling.player.tick(&f.server);
    fall(66.);
    assert!(
        falling
            .player
            .client
            .java()
            .ok_or("Java")?
            .client_is_floating
            .load(Relaxed)
    );
    falling.player.tick(&f.server);
    for bot in [&held, &down] {
        let client = bot.player.client.java().ok_or("Java")?;
        client.client_is_floating.store(true, Relaxed);
        client.above_ground_tick_count.store(79, Relaxed);
    }
    f.apply(PlayerAction::Hold {
        player: held.id(),
        still: true,
    });
    f.apply(PlayerAction::Intercept { enabled: true });
    assert!(f.game.hit(&down.player, None, 25., true));
    // Tick the actual player flight check beyond the normal 80-tick grace.
    for tick in 1..=100 {
        fall(66. - f64::from(tick) * 0.5);
        for bot in [&held, &down, &falling] {
            bot.player.tick(&f.server);
            let client = bot.player.client.java().ok_or("Java")?;
            assert!(!client.is_closed());
            assert!(!client.client_is_floating.load(Relaxed));
            assert_eq!(client.above_ground_tick_count.load(Relaxed), 0);
        }
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_leap_protects_only_its_landing_even_on_a_long_descent() -> Result {
    let f = Fixture::new().await?;
    let bot = f.bot(4.)?;
    let player = bot.player.as_ref();
    let living = &player.living_entity;
    living.entity.on_ground.store(true, Relaxed);
    f.apply(PlayerAction::Leap {
        player: bot.id(),
        velocity: [0.2, 1., 0.],
    });
    assert_eq!(living.entity.velocity.load().y, 1.);
    // The client has not received the velocity yet.
    for _ in 0..5 {
        player.tick(&f.server);
        f.game.expire(player);
    }
    living.entity.on_ground.store(false, Relaxed);
    // Descend for longer than both the impulse grace and a three-second potion.
    for _ in 0..100 {
        player.tick(&f.server);
        f.game.expire(player);
    }
    assert!(player.damage(player, 2., DamageType::LAVA));
    let after_lava = living.health.load();
    assert!(after_lava < 20.);
    assert!(!living.handle_fall_damage(player, 80., 1.));
    assert_eq!(living.health.load(), after_lava);
    // A second fall already hurts before the next game callback.
    assert!(living.handle_fall_damage(player, 10., 1.));
    assert!(living.health.load() < after_lava);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn harmless_landings_and_cleanup_end_only_the_games_own_leap() -> Result {
    let f = Fixture::new().await?;
    let bot = f.bot(4.)?;
    let player = bot.player.as_ref();
    let living = &player.living_entity;
    let launch = || {
        living.entity.on_ground.store(false, Relaxed);
        f.apply(PlayerAction::Leap {
            player: bot.id(),
            velocity: [0., 1., 0.],
        });
        f.game.expire(player);
        assert!(living.is_ignoring_fall_damage_from_current_impulse());
    };
    launch();
    living.entity.on_ground.store(true, Relaxed);
    f.game.expire(player);
    assert!(!living.is_ignoring_fall_damage_from_current_impulse());
    launch();
    living.entity.touching_lava.store(true, Relaxed);
    f.game.expire(player);
    assert!(!living.is_ignoring_fall_damage_from_current_impulse());
    living.entity.touching_lava.store(false, Relaxed);
    launch();
    f.game.clear(&f.world, Some(bot.id()));
    assert!(!living.is_ignoring_fall_damage_from_current_impulse());
    launch();
    let other = player.position();
    living.set_ignore_fall_damage_from_current_impulse(true, other);
    f.game.clear(&f.world, None);
    assert_eq!(living.current_impulse_impact_pos.load(), Some(other));
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn upward_pushes_renew_flight_grace_only_for_the_pushed_player() -> Result {
    let f = Fixture::new().await?;
    let bot = f.bot(4.)?;
    let client = bot.player.client.java().ok_or("Java")?;
    let push = |y| {
        f.apply(PlayerAction::Push {
            player: bot.id(),
            velocity: [0.2, y, 0.],
        })
    };
    client.above_ground_tick_count.store(79, Relaxed);
    push(0.);
    assert_eq!(client.above_ground_tick_count.load(Relaxed), 79);
    for _ in 0..100 {
        client.client_is_floating.store(true, Relaxed);
        push(0.1);
        bot.player.tick(&f.server);
        assert_eq!(client.above_ground_tick_count.load(Relaxed), 0);
        assert!(!client.is_closed());
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn revival_mid_fall_clears_momentum_fire_and_frost_but_keeps_effects() -> Result {
    let f = Fixture::new().await?;
    let bot = f.bot(4.)?;
    let player = bot.id();
    f.apply(PlayerAction::Intercept { enabled: true });
    f.apply(PlayerAction::Effect {
        player,
        kind: Status::Speed,
        ticks: 200,
        level: 2,
    });
    let living = &bot.player.living_entity;
    let body = &living.entity;
    body.fall_distance.store(32.);
    body.fire_ticks.store(200, Relaxed);
    body.set_on_fire(true);
    body.set_frozen_ticks(100);
    body.is_in_powder_snow.store(true, Relaxed);
    body.velocity.store(Vector3::new(1., -2., 0.));
    body.movement.store(Vector3::new(0., -2., 0.));
    assert!(bot.player.damage_generic(32.));
    f.apply(PlayerAction::Revive {
        player,
        at: [3., 80., 5.],
    });
    assert_eq!(bot.player.position(), Vector3::new(3., 80., 5.));
    assert_eq!(body.fall_distance.load(), 0.);
    assert!(!body.is_on_fire());
    assert!(!body.has_visual_fire.load(Relaxed));
    assert_eq!(body.get_frozen_ticks(), 0);
    assert!(!body.is_in_powder_snow());
    assert_eq!(body.velocity.load(), Vector3::default());
    assert_eq!(body.movement.load(), Vector3::default());
    assert!(bot.player.has_effect(&StatusEffect::SPEED));
    assert_eq!(living.health.load(), living.get_max_health());
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cleanup_refills_only_eliminated_players_after_restoring_their_maximum() -> Result {
    let f = Fixture::new().await?;
    let down = f.bot(4.)?;
    let watcher = f.bot(5.)?;
    let survivor = f.bot(6.)?;
    f.apply(PlayerAction::Intercept { enabled: true });
    for bot in [&down, &watcher, &survivor] {
        bot.player.set_health(3.);
    }
    for bot in [&watcher, &survivor] {
        f.apply(PlayerAction::Health {
            player: bot.id(),
            current: 4.,
            maximum: 8.,
        });
    }
    for bot in [&down, &watcher] {
        assert!(bot.player.damage_generic(12.));
        assert_eq!(bot.player.living_entity.health.load(), 1.);
    }
    f.apply(PlayerAction::Watch {
        player: watcher.id(),
        enabled: true,
    });
    f.game.clear(&f.world, None);
    for bot in [&down, &watcher] {
        assert_eq!(bot.player.living_entity.get_max_health(), 20.);
        assert_eq!(bot.player.living_entity.health.load(), 20.);
    }
    assert_eq!(survivor.player.living_entity.health.load(), 3.);
    down.player.set_health(7.);
    f.game.clear(&f.world, None);
    assert_eq!(down.player.living_entity.health.load(), 7.);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn round_end_between_detachment_and_departure_restores_the_original_body() -> Result {
    let f = Fixture::new().await?;
    let a = f.bot(4.)?;
    let player = a.id();
    f.apply(PlayerAction::Hold {
        player,
        still: true,
    });
    f.apply(PlayerAction::Health {
        player,
        current: 8.,
        maximum: 10.,
    });
    // Reproduce the two sides of World::remove_player without a timing race.
    f.world.players.store(Arc::default());
    f.game.clear(&f.world, None);
    assert!(!a.player.is_movement_locked());
    assert_eq!(a.player.living_entity.health.load(), 20.);
    a.player.set_health(13.);
    f.game.departed(&f.world, &a.player);
    assert_eq!(a.player.living_entity.health.load(), 13.);
    assert!(f.game.tick(&f.world, Some((1, 0))).is_empty());
    f.apply(PlayerAction::Intercept { enabled: true });
    assert!(!f.game.hit(&a.player, None, 20., true));
    assert!(f.game.tick(&f.world, Some((1, 0))).is_empty());
    assert!(!a.player.is_movement_locked());
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn effects_health_and_movement_are_restored_once_on_departure() -> Result {
    let f = Fixture::new().await?;
    let a = f.bot(4.)?;
    let b = f.bot(5.)?;
    let player = a.id();
    let effect = |kind| PlayerAction::Effect {
        player,
        kind,
        ticks: 200,
        level: 2,
    };
    f.apply(effect(Status::Darkness));
    f.apply(effect(Status::Speed));
    f.apply(PlayerAction::Health {
        player,
        current: 30.,
        maximum: 40.,
    });
    f.apply(PlayerAction::Heal { player, amount: 4. });
    f.apply(PlayerAction::Push {
        player,
        velocity: [0., 0.3, 0.],
    });
    assert_eq!(a.player.living_entity.entity.velocity.load().y, 0.3);
    f.apply(PlayerAction::Hold {
        player,
        still: true,
    });
    assert!(a.player.is_movement_locked());
    assert_eq!(a.player.living_entity.health.load(), 34.);
    assert_eq!(
        a.player
            .get_effect(&StatusEffect::DARKNESS)
            .ok_or("no effect")?
            .amplifier,
        1
    );
    assert!(!b.player.has_effect(&StatusEffect::DARKNESS));
    assert!(!b.player.is_movement_locked());
    // An operator's later effect survives the game.
    a.player
        .add_effect(Effect::new(&StatusEffect::SPEED, 400, 3));
    assert!(f.world.remove_player(&a.player, false).await.is_some());
    assert!(!a.player.is_movement_locked());
    assert!(!a.player.has_effect(&StatusEffect::DARKNESS));
    assert_eq!(a.player.living_entity.health.load(), 20.);
    assert_eq!(a.player.living_entity.get_max_health(), 20.);
    assert_eq!(
        a.player
            .get_effect(&StatusEffect::SPEED)
            .ok_or("lost replacement")?
            .amplifier,
        3
    );
    a.player.set_health(13.);
    f.game.clear(&f.world, Some(player));
    assert_eq!(a.player.living_entity.health.load(), 13.);
    f.game.retire(&f.world);
    assert!(!f.game.apply(
        &f.world,
        PlayerAction::Hold {
            player: b.id(),
            still: true
        }
    ));
    assert!(!b.player.is_movement_locked());
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn returning_to_play_refills_only_intercepted_players() -> Result {
    let f = Fixture::new().await?;
    f.apply(PlayerAction::Intercept { enabled: true });
    for (down, seat) in [(true, true), (true, false), (false, true)] {
        let bot = f.bot(4.)?;
        let player = bot.id();
        f.apply(PlayerAction::Health {
            player,
            current: 3.,
            maximum: 8.,
        });
        if down {
            assert!(bot.player.damage_generic(10.));
            assert_eq!(bot.player.living_entity.health.load(), 1.);
        }
        if seat {
            f.apply(PlayerAction::Watch {
                player,
                enabled: true,
            });
        }
        f.apply(PlayerAction::Watch {
            player,
            enabled: false,
        });
        assert_eq!(
            bot.player.living_entity.health.load(),
            if down { 8. } else { 3. }
        );
        assert!(f.game.may_interact(&bot.player));
    }
    Ok(())
}
