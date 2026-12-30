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
    crowded_round(false);
}

#[test]
fn sixteen_cooperative_escapes_share_the_viewer_budget() {
    crowded_round(true);
}

fn crowded_round(cooperative: bool) {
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
    if cooperative {
        guest.settings.insert("house".into(), "2".into());
        // The subject is the budget of sixteen simultaneous turns.
        guest.settings.insert("turns".into(), "1".into());
        // Every possible spawn is safe, visible and within drawing range.
        guest.settings.insert(
            "ghost".into(),
            "0.5 64 13.5;2.5 64 13.5;-3.5 64 13.5".into(),
        );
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
    let opening = frame(&mut game);
    game.set_world(std::sync::Arc::new(Catalog(Default::default())));
    if !cooperative {
        assert!(opening.iter().any(|e| matches!(e,
            Effect::Present(Presentation::Title { viewer: None, card: Some(card) })
                if card.text == "Haunt or be haunted?")));
        game.tick();
        frame(&mut game);
        // All sixteen ask to be haunted in one input batch. Even three
        // reluctant ghosts must fit alongside the ordinary role effects.
        for &player in &roster {
            let kit = game.loadout(player).unwrap();
            assert_eq!(kit.kit, "wish");
            let item = kit.slots[1].item.clone();
            assert!(game.input(MatchInput::ItemUsed {
                player,
                item,
                slot: 1
            }));
        }
        frame(&mut game);
        game.tick();
        let draw = frame(&mut game);
        assert_eq!(
            draw.iter()
                .filter(|e| matches!(e, Effect::Teleport { .. }))
                .count(),
            roster.len()
        );
    }
    let mut busiest = 0;
    let mut drafted = Vec::new();
    for tick in 1..=400 {
        game.tick();
        let effects = frame(&mut game);
        for effect in &effects {
            if let Effect::Message { player, text } = effect
                && text == "Nobody wanted to haunt. The house chose you."
            {
                drafted.push(*player);
            }
        }
        if tick == 400 && !cooperative {
            assert_eq!(effects.len(), 62);
        }
        let pulses = effects.iter().filter(|e| matches!(e,
            Effect::Present(Presentation::Play { viewer: Some(_), name, .. }) if name.ends_with(".heartbeat")
        )).count();
        busiest = busiest.max(pulses);
    }
    if !cooperative {
        assert_eq!(busiest, 13);
    }
    // Do not race the house's ten seconds of absence with a twenty-tick
    // opening. Keep this crowd together until its first safe appearance.
    if cooperative {
        for _ in 0..200 {
            game.tick();
            frame(&mut game);
        }
    }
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
    assert_eq!(haunted.len(), if cooperative { 16 } else { 13 });
    assert_eq!(drafted.len(), roster.len() - haunted.len());
    for player in &roster {
        assert_ne!(drafted.contains(player), haunted.contains(player));
    }
    let mut witnesses = std::collections::BTreeSet::new();
    for _ in 0..20 {
        game.tick();
        let mut drawn = 0;
        for effect in frame(&mut game) {
            if let Effect::Present(Presentation::Dust {
                viewer: Some(id),
                color: 0xd4eff2,
                ..
            }) = effect
            {
                drawn += 1;
                witnesses.insert(id);
            }
        }
        assert!(drawn <= 4);
    }
    if cooperative {
        assert_eq!(witnesses.len(), 16);
    }
    for &player in &haunted {
        assert_eq!(game.scores()[&("locks".into(), player)], 1);
        assert_eq!(game.loadout(player).unwrap().kit, "escape");
    }
    check_exit_lights(&mut game, lamps, &haunted);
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
        assert_eq!(stats["seconds_survived"], if cooperative { 31 } else { 21 });
    }
}

// Light every room before a mass escape, then restore the mock world.
fn check_exit_lights(game: &mut GameMatch, lamps: usize, haunted: &[Uuid]) {
    let lit = atoll_pumpkin::game_block_state("minecraft:redstone_lamp[lit=true]").unwrap();
    let mut switched = std::collections::BTreeSet::new();
    for _ in 0..lamps.div_ceil(2) {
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
    for &player in haunted {
        game.set_position(player, [0.5, 64.0, 6.5]);
    }
    for _ in 0..=80 {
        game.tick();
        for effect in frame(game) {
            if let Effect::SetBlock { pos, state: 0 } = effect {
                assert!(switched.remove(&pos));
            }
        }
    }
    assert!(switched.is_empty());
}

// Use the catalog shipped beside the component. The Java socket tests cover
// the actual stack encoding. Here every lookup has to cross the WIT boundary.
struct Catalog(std::collections::BTreeMap<String, String>);

impl atoll_game_host::WorldView for Catalog {
    fn kit_item(&self, name: &str) -> bool {
        atoll_pumpkin::game_kit_item(name) || self.0.values().any(|id| id == name)
    }

    fn release_prop(&self, id: atoll_types::ContentId) -> bool {
        let id = id.to_string();
        self.0.values().any(|known| *known == id)
    }

    fn released_item(&self, key: &str) -> Option<String> {
        self.0.get(key).cloned()
    }

    fn state(&self, name: &str) -> Option<u16> {
        atoll_pumpkin::game_block_state(name)
    }

    fn block(&self, _: [i32; 3]) -> Option<(u16, bool)> {
        Some((0, true))
    }
}

fn bundled_items() -> std::sync::Arc<Catalog> {
    let entries: Vec<serde_json::Value> = serde_json::from_str(include_str!(
        "../../../atoll-game-sdk/examples/ghost-house/look/entries.json"
    ))
    .unwrap();
    std::sync::Arc::new(Catalog(
        entries
            .iter()
            .filter(|row| row["schema"] == "atoll.item")
            .enumerate()
            .map(|(i, row)| {
                (
                    row["key"].as_str().unwrap().to_owned(),
                    format!("cnt_{i:026}"),
                )
            })
            .collect(),
    ))
}

#[test]
fn the_component_resolves_the_bundled_gear_and_scares_only_the_caught_player() {
    use atoll_game_host::{PlayerAction, play::Status};
    let catalog = bundled_items();
    let root = tempfile::tempdir().unwrap();
    let store = Store::open(root.path()).unwrap();
    let start = starter(&store, Template::GhostHouse).unwrap();
    let mut guest: GameManifest =
        serde_json::from_value(serde_json::to_value(start.guest).unwrap()).unwrap();
    guest
        .settings
        .insert("timing".into(), "20 3 60 4 15 1 30 20".into());
    let host = GameHost::new(HostPolicy::default())
        .unwrap()
        .with_block_states(atoll_pumpkin::game_block_state);
    let name = guest.game.clone();
    host.activate(guest, &ghost_guest::bytes().unwrap())
        .unwrap();
    let mut game = host.create_match(1, start.seed, &name).unwrap();
    let players = [Uuid::from_u128(1), Uuid::from_u128(2)];
    for (i, player) in players.into_iter().enumerate() {
        game.player_joined(player, &format!("Guest{i}")).unwrap();
        game.set_position(player, [0.5, 64.0, 0.5]);
        game.set_condition(player, [0.0, 0.0, 1.0], 20.0, 20.0);
    }
    game.start_round();
    frame(&mut game);
    game.set_world(catalog.clone());
    game.tick();
    frame(&mut game);
    for (slot, (player, key)) in players
        .into_iter()
        .zip(["ghost_house:haunt", "ghost_house:be_haunted"])
        .enumerate()
    {
        let kit = game.loadout(player).unwrap();
        assert_eq!(kit.kit, "wish");
        assert_eq!(kit.slots[slot].item, catalog.0[key]);
        assert!(game.input(MatchInput::ItemUsed {
            player,
            slot: slot as u8,
            item: catalog.0[key].clone(),
        }));
    }
    frame(&mut game);
    game.tick();
    frame(&mut game);
    game.tick();
    let equipped = frame(&mut game);
    let [ghost, haunted] = players;
    assert_eq!(game.loadout(ghost).unwrap().kit, "ghost");
    assert!(equipped.contains(&Effect::Player(PlayerAction::Effect {
        player: ghost,
        kind: Status::Invisibility,
        ticks: 72_000,
        level: 1,
    })));
    assert!(
        game.loadout(ghost)
            .unwrap()
            .slots
            .iter()
            .any(|s| s.slot == 39 && s.item == catalog.0["ghost_house:ghost"])
    );
    assert!(
        game.loadout(haunted)
            .unwrap()
            .slots
            .iter()
            .any(|s| s.slot == 8 && s.item == catalog.0["ghost_house:key_red"])
    );
    assert!(game.input(MatchInput::ItemUsed {
        player: haunted,
        slot: 0,
        item: catalog.0["ghost_house:runner"].clone(),
    }));
    assert_eq!(game.loadout(haunted).unwrap().kit, "haunted");
    frame(&mut game);
    let mut heard = false;
    for _ in 2..=400 {
        game.tick();
        heard |= frame(&mut game).iter().any(|effect| {
            matches!(
                effect,
                Effect::Present(Presentation::Play { viewer: Some(id), name, .. })
                    if *id == haunted && name == "ghost_house:sound/whisper"
            )
        });
    }
    assert!(heard);
    assert!(game.input(MatchInput::Down {
        player: haunted,
        attacker: Some(ghost)
    }));
    let pictures: Vec<_> = frame(&mut game)
        .into_iter()
        .filter_map(|effect| match effect {
            Effect::Present(Presentation::Picture {
                viewer,
                hud,
                fallback,
                ticks,
            }) => Some((viewer, hud, fallback, ticks)),
            _ => None,
        })
        .collect();
    assert_eq!(
        pictures,
        [(
            Some(haunted),
            "ghost_house:caught".to_owned(),
            "Caught".to_owned(),
            16
        )]
    );
}

#[test]
fn a_live_replacement_retires_both_props_and_restarts_the_solo_clock() {
    use atoll_game_host::play::{PropChange, PropTransform};

    let root = tempfile::tempdir().unwrap();
    let store = Store::open(root.path()).unwrap();
    let start = starter(&store, Template::GhostHouse).unwrap();
    let mut guest: GameManifest =
        serde_json::from_value(serde_json::to_value(start.guest).unwrap()).unwrap();
    guest
        .settings
        .insert("timing".into(), "20 3 60 4 15 1 30 20".into());
    guest.settings.insert(
        "ghost".into(),
        "0.5 64 13.5;2.5 64 13.5;-3.5 64 13.5".into(),
    );
    let bytes = ghost_guest::bytes().unwrap();
    let host = GameHost::new(HostPolicy::default())
        .unwrap()
        .with_block_states(atoll_pumpkin::game_block_state);
    host.activate(guest.clone(), &bytes).unwrap();
    let mut game = host.create_match(1, start.seed, &guest.game).unwrap();
    let catalog = bundled_items();
    game.set_world(catalog.clone());
    let player = Uuid::from_u128(1);
    game.player_joined_at(player, "Solo", [0.5, 64., 0.5], [0., 0., 1.], [20., 20.])
        .unwrap();
    assert!(game.start_round());
    let is_prop = |e: &Effect| matches!(e, Effect::Present(Presentation::Prop { .. }));
    // Three seconds of waiting, twenty of hiding, ten of protection.
    for _ in 1..660 {
        game.tick();
        assert!(!frame(&mut game).iter().any(is_prop));
    }
    game.tick();
    let effects = frame(&mut game);
    let mut shown = Vec::new();
    for effect in &effects {
        if let Effect::Present(Presentation::Prop {
            slot,
            viewer: None,
            change: PropChange::Show(prop),
        }) = effect
        {
            assert_eq!(prop.transform, PropTransform::Head);
            assert_eq!(prop.full_bright, *slot == 1);
            assert!(prop.at[2] - 0.5 >= 12.);
            shown.push(prop.item.as_str());
        }
    }
    assert_eq!(
        shown,
        [
            catalog.0["ghost_house:ghost"].as_str(),
            catalog.0["ghost_house:eyes"].as_str()
        ]
    );
    guest.version = "reloaded".into();
    host.stage_reload(guest, &bytes)
        .unwrap()
        .activate(Some(&mut game))
        .unwrap();
    assert_eq!(game.reloads(), 1);
    let cleanup = frame(&mut game);
    assert!(cleanup.contains(&Effect::Clear(None)));
    assert!(!cleanup.iter().any(is_prop));
    // The new round takes exactly as long as the first one.
    for _ in 1..660 {
        game.tick();
        assert!(!frame(&mut game).iter().any(is_prop));
    }
    game.tick();
    assert_eq!(frame(&mut game).iter().filter(|e| is_prop(e)).count(), 2);
}
