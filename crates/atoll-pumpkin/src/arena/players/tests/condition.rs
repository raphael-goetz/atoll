use super::*;
use atoll_types::play::Status;
use pumpkin_core::entity::player::{ClientMove, ClientMoveOutcome};
use pumpkin_data::{effect::StatusEffect, potion::Effect};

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
    assert!(
        falling
            .player
            .client
            .java()
            .ok_or("Java")?
            .client_is_floating
            .load(Relaxed)
    );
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
