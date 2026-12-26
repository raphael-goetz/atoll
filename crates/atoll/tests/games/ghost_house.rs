//! Exercise the real Wasmtime limits and the raw score and progress imports.

use atoll_game_host::{
    Effect, GameHost, GameManifest, GameMatch, HostPolicy, MatchInput, MatchStatus, Presentation,
};
use atoll_ops::games::{Template, starter};
use atoll_store::Store;
use uuid::Uuid;

use super::ghost_guest;

fn frame(game: &mut GameMatch) -> Vec<Effect> {
    assert_eq!(game.status(), &MatchStatus::Running);
    assert!(game.refusals().is_empty(), "{:?}", game.refusals());
    assert!(game.log().is_empty(), "{:?}", game.log());
    let effects = game.take_effects();
    assert!(effects.len() <= 64, "tick {}", game.tick_count());
    let samples: usize = effects
        .iter()
        .map(|effect| match effect {
            Effect::Present(Presentation::Dust { count, .. }) => usize::from(*count),
            _ => 0,
        })
        .sum();
    assert!(samples <= 128);
    effects
}

#[test]
fn a_full_house_opens_every_lock_and_records_every_survivor() {
    let root = tempfile::tempdir().unwrap();
    let store = Store::open(root.path()).unwrap();
    let start = starter(&store, Template::GhostHouse).unwrap();
    let mut guest: GameManifest =
        serde_json::from_value(serde_json::to_value(start.guest).unwrap()).unwrap();
    // Keep every participant within earshot and four wall plates in reach
    // from one tile. End selection and hiding on the same tick.
    for (name, value) in [
        ("ghosts", "3"),
        ("quota", "100"),
        ("timing", "20 3 60 4 20 1 30 20"),
        ("lock", "0 65 1;0 65 2;-1 65 2;1 65 2"),
        ("exit", "0.5 64 6.5;2.5 64 6.5"),
    ] {
        guest.settings.insert(name.into(), value.into());
    }
    let lamps = guest.settings["lamp"].split(';').count();
    let host = GameHost::new(HostPolicy::default())
        .unwrap()
        .with_block_states(atoll_pumpkin::game_block_state);
    let name = guest.game.clone();
    host.activate(guest, &ghost_guest::bytes().unwrap())
        .unwrap();
    let mut game = host.create_match(1, start.seed, &name).unwrap();
    let roster: Vec<_> = (1..=16).map(Uuid::from_u128).collect();
    for (i, &id) in roster.iter().enumerate() {
        game.player_joined(id, &format!("Guest{i}")).unwrap();
        game.set_position(id, [0.5, 64.0, 0.5]);
        game.set_condition(id, [0.0, 0.0, 1.0], 20.0, 20.0);
    }
    game.start_round();
    // The opening role titles now arrive privately with each kit.
    assert_eq!(frame(&mut game).len(), 62);
    let mut busiest = 0;
    for tick in 1..=400 {
        game.tick();
        let effects = frame(&mut game);
        if tick == 400 {
            assert_eq!(effects.len(), 62);
        }
        let pulses = effects.iter().filter(|e| matches!(e,
            Effect::Present(Presentation::Play { viewer: Some(_), name, .. }) if name.ends_with(".heartbeat")
        )).count();
        busiest = busiest.max(pulses);
    }
    assert_eq!(busiest, 13);
    let mut haunted = Vec::new();
    for &player in &roster {
        let kit = game.loadout(player).unwrap();
        if let Some(key) = kit.slots.iter().find(|s| s.slot == 8) {
            let item = key.item.clone();
            assert!(game.input(MatchInput::ItemUsed {
                player,
                item,
                slot: 8
            }));
            haunted.push(player);
        }
    }
    assert_eq!(haunted.len(), 13);
    for _ in 0..20 {
        game.tick();
        frame(&mut game);
    }
    for &player in &haunted {
        assert_eq!(game.scores()[&("locks".into(), player)], 1);
        assert_eq!(game.loadout(player).unwrap().kit, "escape");
        game.set_position(player, [0.5, 64.0, 6.5]);
    }
    check_exit_lights(&mut game, lamps);
    assert!(!game.round_active());
    assert_eq!(game.pending_timers(), 0);
    let records = game.take_unsettled();
    assert_eq!(records.len(), 1);
    let result = records[0].result.as_ref().unwrap();
    assert_eq!(result.winner.as_deref(), Some("haunted"));
    assert_eq!(result.placements.len(), 16);
    for player in roster {
        let stats = &records[0].stats[&player];
        if haunted.contains(&player) {
            assert_eq!(stats["haunted_rounds"], 1);
            assert_eq!(stats["haunted_wins"], 1);
            assert_eq!(stats["escapes"], 1);
        } else {
            assert_eq!(stats["ghost_rounds"], 1);
            assert!(!stats.contains_key("ghost_wins"));
        }
        assert_eq!(stats["seconds_survived"], 21);
    }
}

// Even an immediate mass escape lets the lights reach the whole manor.
fn check_exit_lights(game: &mut GameMatch, lamps: usize) {
    let lit = atoll_pumpkin::game_block_state("minecraft:redstone_lamp[lit=true]").unwrap();
    let mut switched = std::collections::BTreeSet::new();
    for _ in 0..=80 {
        game.tick();
        for effect in frame(game) {
            if let Effect::SetBlock { pos, state } = effect
                && state == lit
            {
                assert!(switched.insert(pos));
            }
        }
    }
    assert_eq!(switched.len(), lamps);
}
