use super::*;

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
