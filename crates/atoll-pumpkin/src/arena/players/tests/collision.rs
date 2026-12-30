use super::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn protected_side_blocks_body_pushes_until_an_attacker_is_allowed() -> Result {
    let f = Fixture::new().await?;
    let body = f.bot(4.)?;
    let (player, peer) = crate::scenes::tests::viewer_named_in(&f.server, &f.world, "Walker")?;
    let walker = Bot { player, peer };
    assert!(walker.player.set_observer_gamemode(GameMode::Survival));
    walker
        .player
        .living_entity
        .entity
        .set_pos(Vector3::new(4.3, 65., 4.));
    for (player, team) in [(body.id(), 1), (walker.id(), 2)] {
        f.apply(PlayerAction::Side { player, team });
    }
    for from in 0..=2 {
        f.apply(PlayerAction::Allow {
            from,
            to: 1,
            damage: false,
        });
    }
    let velocity = &body.player.living_entity.entity.velocity;
    let still = velocity.load();
    walker.player.push_entities();
    body.player.push_entities();
    assert_eq!(velocity.load(), still);
    assert!(walker.player.get_team().is_none());
    f.apply(PlayerAction::Allow {
        from: 2,
        to: 1,
        damage: true,
    });
    walker.player.push_entities();
    assert_ne!(velocity.load(), still);
    assert!(body.player.get_team().is_none());
    // The last permitted attacker leaves. Protection applies again immediately.
    f.game.clear_connection(&f.world, &walker.player);
    assert!(body.player.get_team().is_some());
    f.game.clear_connection(&f.world, &body.player);
    assert!(lock(&f.world.scoreboard).get_teams().is_empty());
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn java_predicts_no_push_on_a_protected_side_and_cleanup_restores_the_team() -> Result {
    use pumpkin_core::world::scoreboard::CollisionRule;
    use pumpkin_protocol::java::client::play::{CSetPlayerTeam, TeamMethod, TeamParameters};
    let f = Fixture::new().await?;
    let mut body = f.bot(4.)?;
    for from in 0..=1 {
        f.apply(PlayerAction::Allow {
            from,
            to: 1,
            damage: false,
        });
    }
    let player = body.id();
    let side = |team| PlayerAction::Side { player, team };
    f.apply(side(1));
    let mut team = body.player.get_team().ok_or("missing collision rule")?;
    assert_eq!(team.collision_rule, CollisionRule::Never);
    assert!(!team.can_see_friendly_invisibles());
    // This is the snapshot a joining Java client receives before live updates.
    body.read().await?;
    lock(&f.world.scoreboard).send_to_player(&body.player);
    let frame = tokio::time::timeout(
        Duration::from_secs(10),
        atoll_wire::read_frame(&mut body.peer, None),
    )
    .await??;
    let mut packet = frame.as_slice();
    assert_eq!(
        PacketId(atoll_wire::read_varint(&mut packet)?),
        client::SET_PLAYER_TEAM
    );
    let mut expected = Vec::new();
    CSetPlayerTeam {
        team_name: team.name.clone(),
        method: TeamMethod::Create,
        parameters: Some(TeamParameters {
            display_name: &team.display_name,
            options: 1,
            nametag_visibility: "always",
            collision_rule: "never",
            color: team.color as i32,
            player_prefix: &team.player_prefix,
            player_suffix: &team.player_suffix,
        }),
        players: vec![body.player.gameprofile.name.clone()].into(),
    }
    .write_packet_data(&mut expected, &CURRENT_MC_VERSION)?;
    assert_eq!(packet, expected);

    f.apply(side(0));
    team.collision_rule = CollisionRule::Always;
    let original = team.name.clone();
    lock(&f.world.scoreboard).add_team(&f.world, team);
    f.apply(side(1));
    assert_ne!(body.player.get_team_name(), Some(original.clone()));
    f.game.clear(&f.world, None);
    assert_eq!(body.player.get_team_name(), Some(original));
    assert_eq!(lock(&f.world.scoreboard).get_teams().len(), 1);
    Ok(())
}
