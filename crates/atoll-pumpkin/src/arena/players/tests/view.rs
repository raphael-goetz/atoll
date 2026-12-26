use super::*;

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
