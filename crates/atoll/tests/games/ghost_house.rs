//! Exercise the real Wasmtime budgets, block registry and settlement imports.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, RwLock},
};

use atoll_game_host::{
    Effect, GameHost, GameManifest, GameMatch, HostPolicy, MatchInput, MatchStatus, PlayerAction,
    Presentation,
    play::{PropChange, PropTransform, Status},
};
use atoll_ops::games::{Template, starter};
use atoll_pumpkin::game_block_state;
use atoll_store::Store;
use uuid::Uuid;

use super::ghost_guest;

fn frame(game: &mut GameMatch) -> Vec<Effect> {
    assert_eq!(game.status(), &MatchStatus::Running);
    assert!(game.refusals().is_empty(), "{:?}", game.refusals());
    assert!(
        game.log().is_empty(),
        "tick {}: {:?}",
        game.tick_count(),
        game.log()
    );
    let effects = game.take_effects();
    assert!(
        effects.len() <= 64,
        "tick {}: {effects:?}",
        game.tick_count()
    );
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

fn through(game: &mut GameMatch, tick: u64) -> Vec<Effect> {
    advance(game, tick, |_| {})
}

fn advance(game: &mut GameMatch, tick: u64, apply: impl Fn(&[Effect])) -> Vec<Effect> {
    let mut effects = frame(game);
    apply(&effects);
    while game.round_active() && game.tick_count() < tick {
        game.tick();
        let batch = frame(game);
        apply(&batch);
        effects.extend(batch);
    }
    effects
}

pub(super) fn manor() -> GameManifest {
    let root = tempfile::tempdir().unwrap();
    let store = Store::open(root.path()).unwrap();
    let start = starter(&store, Template::GhostHouse).unwrap();
    serde_json::from_value(serde_json::to_value(start.guest).unwrap()).unwrap()
}

fn host() -> GameHost {
    GameHost::new(HostPolicy::default())
        .unwrap()
        .with_block_states(game_block_state)
}

fn roster(game: &mut GameMatch, n: u128) -> Vec<Uuid> {
    let players: Vec<_> = (1..=n).map(Uuid::from_u128).collect();
    for (i, &id) in players.iter().enumerate() {
        game.player_joined_at(
            id,
            &format!("Guest{i}"),
            [0.5, 64., 0.5],
            [0., 0., 1.],
            [20., 20.],
        )
        .unwrap();
    }
    assert!(game.start_round());
    players
}

fn writes(effects: &[Effect], state: u16) -> BTreeSet<[i32; 3]> {
    effects
        .iter()
        .filter_map(|e| match e {
            Effect::SetBlock { pos, state: sent } if *sent == state => Some(*pos),
            _ => None,
        })
        .collect()
}

#[test]
fn a_dropped_vault_write_is_retried_until_the_world_confirms_it() {
    let mut guest = manor();
    guest.settings.insert(
        "lock".into(),
        (0..12)
            .map(|x| format!("{x} 65 2 N"))
            .collect::<Vec<_>>()
            .join(";"),
    );
    let name = guest.game.clone();
    let host = host();
    host.activate(guest, &ghost_guest::bytes().unwrap())
        .unwrap();
    let mut game = host.create_match(1, 1, &name).unwrap();
    roster(&mut game, 2);
    let catalog = Arc::new(Catalog::default());
    game.set_world(catalog.clone());
    let closed =
        game_block_state("minecraft:vault[facing=north,ominous=true,vault_state=inactive]")
            .unwrap();
    let mut first = through(&mut game, 1);
    let sites = writes(&first, closed);
    assert_eq!(sites.len(), 4);
    let missing = *sites.first().unwrap();
    first.retain(|e| !matches!(e, Effect::SetBlock { pos, .. } if *pos == missing));
    catalog.apply(&first);
    let retry = through(&mut game, 2);
    assert_eq!(writes(&retry, closed), BTreeSet::from([missing]));
    catalog.apply(&retry);
    assert!(writes(&through(&mut game, 400), closed).is_empty());
}

#[test]
fn dropped_turn_cancel_and_open_writes_catch_up_without_spending_another_key() {
    let mut guest = manor();
    guest.settings.insert(
        "lock".into(),
        (0..12)
            .map(|x| format!("{x} 65 2 N"))
            .collect::<Vec<_>>()
            .join(";"),
    );
    for (key, value) in [("keys", "2"), ("quota", "100"), ("turn_seconds", "1")] {
        guest.settings.insert(key.into(), value.into());
    }
    let name = guest.game.clone();
    let host = host();
    host.activate(guest, &ghost_guest::bytes().unwrap())
        .unwrap();
    let mut game = host.create_match(1, 1, &name).unwrap();
    let players = roster(&mut game, 2);
    let catalog = Arc::new(Catalog::default());
    game.set_world(catalog.clone());
    let opening = advance(&mut game, 400, |batch| catalog.apply(batch));
    let vault = |state: &str, ominous| {
        game_block_state(&format!(
            "minecraft:vault[facing=north,ominous={ominous},vault_state={state}]"
        ))
        .unwrap()
    };
    let closed = vault("inactive", true);
    let turning = vault("unlocking", true);
    let open = vault("ejecting", false);
    let sites = writes(&opening, closed);
    assert_eq!(sites.len(), 2);
    let player = players
        .into_iter()
        .find(|&id| game.loadout(id).unwrap().slots.iter().any(|e| e.slot == 8))
        .unwrap();
    let click = |game: &mut GameMatch, pos: [i32; 3]| {
        game.set_position(player, [f64::from(pos[0]) + 0.5, 64., 0.5]);
        assert!(game.input(MatchInput::BlockUsed { player, pos }));
        assert!(game.input(MatchInput::ItemUsed {
            player,
            item: "minecraft:tripwire_hook".into(),
            slot: 8,
        }));
        frame(game)
    };
    // Drop the first delivery. During the next half second the guest must
    // repair just this site and stop sending once the world reflects it.
    let repair = |game: &mut GameMatch, dropped: &[Effect], pos, state| {
        let expected = BTreeSet::from([pos]);
        assert_eq!(writes(dropped, state), expected);
        let start = game.tick_count();
        let retry = advance(game, start + 5, |batch| catalog.apply(batch));
        assert_eq!(writes(&retry, state), expected);
        assert!(writes(&through(game, start + 10), state).is_empty());
    };
    let first = *sites.first().unwrap();
    let attempt = click(&mut game, first);
    repair(&mut game, &attempt, first, turning);
    game.set_position(player, [f64::from(first[0]) + 0.5, 64., -1.5]);
    game.tick();
    let cancel = frame(&mut game);
    repair(&mut game, &cancel, first, closed);
    for (index, pos) in sites.into_iter().enumerate() {
        catalog.apply(&click(&mut game, pos));
        // The last opening follows the lights announcement by one tick.
        let due = game.tick_count() + 20 + index as u64;
        let completion = through(&mut game, due);
        repair(&mut game, &completion, pos, open);
        let kit = game.loadout(player).unwrap();
        if index == 0 {
            assert!(kit.slots.iter().any(|e| e.slot == 8 && e.count == 1));
        } else {
            assert!(kit.slots.iter().any(|e| e.item == "minecraft:iron_sword"));
        }
    }
}

#[test]
fn a_vault_behind_a_wall_ticks_but_the_nearest_visible_keyhole_sparkles() {
    let mut guest = manor();
    // Five players draw all twelve vaults. Two keyholes are close, but
    // the wall to the south hides the nearer one from every listener.
    let mut locks = String::from("0 65 2 N;3 65 0 W");
    for x in 0..10 {
        locks.push_str(&format!(";{x} 65 12 N"));
    }
    guest.settings.insert("lock".into(), locks);
    let name = guest.game.clone();
    let host = host();
    host.activate(guest, &ghost_guest::bytes().unwrap())
        .unwrap();
    let mut game = host.create_match(1, 1, &name).unwrap();
    let players = roster(&mut game, 5);
    let catalog = Arc::new(Catalog::default());
    catalog.apply(&[Effect::SetBlock {
        pos: [0, 65, 1],
        state: game_block_state("minecraft:stone").unwrap(),
    }]);
    game.set_world(catalog.clone());
    advance(&mut game, 400, |batch| catalog.apply(batch));
    for &id in &players {
        game.set_position(id, [0.5, 64., 0.5]);
    }
    let effects = through(&mut game, 420);
    let mut listeners = BTreeSet::new();
    let mut viewers = BTreeSet::new();
    for effect in effects {
        match effect {
            Effect::Present(Presentation::Play {
                viewer: Some(id),
                name,
                at,
                ..
            }) if name == "minecraft:block.note_block.hat" => {
                assert_eq!(at, Some([0.5, 65.5, 2.5]));
                listeners.insert(id);
            }
            Effect::Present(Presentation::Dust {
                viewer: Some(id),
                color: 0xffdb77,
                start,
                ..
            }) => {
                assert_eq!(start, [3.5 - 0.55, 65.5, 0.5]);
                viewers.insert(id);
            }
            _ => {}
        }
    }
    assert_eq!(listeners.len(), 4);
    assert_eq!(viewers, listeners);
}

#[test]
fn the_last_departure_seals_one_result_before_the_queue_closes() {
    let guest = manor();
    let host = host();
    let name = guest.game.clone();
    host.activate(guest, &ghost_guest::bytes().unwrap())
        .unwrap();
    let mut game = host.create_match(1, 1, &name).unwrap();
    let players = roster(&mut game, 3);
    let catalog = Arc::new(Catalog::default());
    game.set_world(catalog.clone());
    advance(&mut game, 401, |batch| catalog.apply(batch));
    assert!(game.players_left(&players));
    assert!(!game.round_active());
    game.close();
    let records = game.take_unsettled();
    assert_eq!(records.len(), 1);
    let result = records[0].result.as_ref().unwrap();
    assert_eq!(result.winner.as_deref(), Some("ghost"));
    assert!(result.placements.is_empty());
}

#[test]
fn a_full_house_turns_every_key_and_brings_down_all_three_ghosts() {
    crowded_round(false);
}

#[test]
fn sixteen_cooperative_turns_and_the_full_lamp_wave_fit_the_host_budget() {
    crowded_round(true);
}

#[test]
fn eight_last_second_hides_and_the_light_fit_a_single_delivery_batch() {
    let mut guest = manor();
    for (name, value) in [
        ("house", "2"),
        ("quota", "50"),
        ("keys", "1"),
        ("turn_seconds", "1"),
    ] {
        guest.settings.insert(name.into(), value.into());
    }
    let locks = (0..16)
        .map(|x| format!("{x} 65 2 N"))
        .collect::<Vec<_>>()
        .join(";");
    guest.settings.insert("lock".into(), locks);
    let host = host();
    let name = guest.game.clone();
    host.activate(guest, &ghost_guest::bytes().unwrap())
        .unwrap();
    let mut game = host.create_match(1, 1, &name).unwrap();
    roster(&mut game, 16);
    let catalog = release();
    game.set_world(catalog.clone());
    // On tick 419 every fourth seat gets a progress bar if turning.
    // Choose alternating seats in the drawn order so that sample is
    // quiet and the eight global hides really spend all 1,024 units.
    let players: Vec<_> = advance(&mut game, 20, |batch| catalog.apply(batch))
        .into_iter()
        .filter_map(|effect| match effect {
            Effect::Teleport { player, .. } => Some(player),
            _ => None,
        })
        .collect();
    assert_eq!(players.len(), 16);
    for &player in players.iter().skip(1).step_by(2) {
        game.set_position(player, [0.5, 64., -20.5]);
    }
    let catalog = &catalog;
    let vanish = |slot| {
        players
            .iter()
            .skip(1)
            .step_by(2)
            .map(move |&player| MatchInput::ItemUsed {
                player,
                item: catalog.0["ghost_house:vanish"].clone(),
                slot,
            })
    };
    assert_eq!(game.inputs(vanish(2)).len(), 8);
    through(&mut game, 400);
    for (x, &player) in players.iter().step_by(2).enumerate() {
        game.set_position(player, [x as f64 + 0.5, 64., 0.5]);
        assert!(game.input(MatchInput::BlockUsed {
            player,
            pos: [x as i32, 65, 2]
        }));
        assert!(game.input(MatchInput::ItemUsed {
            player,
            item: catalog.0["ghost_house:key"].clone(),
            slot: 8,
        }));
    }
    advance(&mut game, 419, |batch| catalog.apply(batch));
    // Do not drain effects between the inputs and the decisive guest tick.
    assert_eq!(game.inputs(vanish(0)).len(), 8);
    game.tick();
    let mut batch = game.take_effects();
    let hides = |batch: &[Effect], value: bool| {
        batch
            .iter()
            .filter(|e| {
                matches!(e, Effect::Player(PlayerAction::Hide { hidden, .. }) if *hidden == value)
            })
            .count()
    };
    assert_eq!(hides(&batch, true), 8);
    for &player in &players {
        assert!(batch.contains(&Effect::Player(PlayerAction::Effect {
            player,
            kind: Status::Darkness,
            ticks: 0,
            level: 1,
        })));
    }
    batch.extend(through(&mut game, 422));
    assert_eq!(hides(&batch, false), 8);
    for player in players {
        assert!(
            game.loadout(player)
                .unwrap()
                .slots
                .iter()
                .any(|e| e.slot == 1 && e.item == catalog.0["ghost_house:candlestick"])
        );
    }
}

fn crowded_round(cooperative: bool) {
    let mut guest = manor();
    let players = if cooperative { 16 } else { 13 };
    for (name, value) in [
        ("ghosts", "3"),
        ("quota", "100"),
        ("keys", "1"),
        ("turn_seconds", "1"),
        ("lights_seconds", "60"),
        ("house", if cooperative { "2" } else { "0" }),
    ] {
        guest.settings.insert(name.into(), value.into());
    }
    let locks = (0..players)
        .map(|x| format!("{x} 65 2 N"))
        .collect::<Vec<_>>()
        .join(";");
    guest.settings.insert("lock".into(), locks);
    for (group, z) in [("lamp", 20), ("lamp.2", 21)] {
        let lamps = (0..80)
            .map(|x| format!("{x} 68 {z}"))
            .collect::<Vec<_>>()
            .join(";");
        guest.settings.insert(group.into(), lamps);
    }
    let host = host();
    let name = guest.game.clone();
    host.activate(guest, &ghost_guest::bytes().unwrap())
        .unwrap();
    let mut game = host.create_match(1, 1, &name).unwrap();
    let roster = roster(&mut game, 16);
    let catalog = Arc::new(Catalog::default());
    game.set_world(catalog.clone());
    let opening = advance(&mut game, 400, |batch| catalog.apply(batch));
    let vault = |state: &str, ominous| {
        game_block_state(&format!(
            "minecraft:vault[facing=north,ominous={ominous},vault_state={state}]"
        ))
        .unwrap()
    };
    let closed = writes(&opening, vault("inactive", true));
    assert_eq!(closed.len(), players);
    let (haunted, ghosts): (Vec<_>, Vec<_>) = roster.into_iter().partition(|&id| {
        game.loadout(id)
            .unwrap()
            .slots
            .iter()
            .any(|e| e.slot == 8 && e.count == 1 && e.item == "minecraft:tripwire_hook")
    });
    assert_eq!(haunted.len(), players);
    // Each block click is a pair of events. Sixteen inputs fill a tick.
    // The second group starts before any of the first eight have finished.
    let mut night = Vec::new();
    for (i, (&player, &pos)) in haunted.iter().zip(&closed).enumerate() {
        if i == 8 {
            game.tick();
            night.extend(frame(&mut game));
        }
        game.set_position(player, [f64::from(pos[0]) + 0.5, 64., 0.5]);
        assert!(game.input(MatchInput::BlockUsed { player, pos }));
        assert!(game.input(MatchInput::ItemUsed {
            player,
            item: "minecraft:tripwire_hook".into(),
            slot: 8,
        }));
        night.extend(frame(&mut game));
    }
    catalog.apply(&night);
    night.extend(advance(&mut game, 421, |batch| catalog.apply(batch)));
    assert_eq!(writes(&night, vault("unlocking", true)), closed);
    // A view with no safe footing forces a fresh floor check per player.
    // They must still leave room to read and light three lamps each tick.
    let light = advance(&mut game, 481, |batch| catalog.apply(batch));
    let lamps = writes(
        &light,
        game_block_state("minecraft:redstone_lamp[lit=true]").unwrap(),
    );
    assert_eq!(
        lamps.len(),
        160,
        "the wave must finish within three seconds"
    );
    let open = vault("ejecting", false);
    let mut turned = writes(&night, open);
    turned.extend(writes(&light, open));
    assert_eq!(turned, closed);
    for &player in &haunted {
        assert!(
            opening
                .iter()
                .any(|e| matches!(e, Effect::Player(PlayerAction::Effect {
            player: subject, kind: Status::Darkness, ticks, ..
        }) if *subject == player && *ticks > 0))
        );
        assert!(night.contains(&Effect::Player(PlayerAction::Effect {
            player,
            kind: Status::Darkness,
            ticks: 0,
            level: 1,
        })));
        assert!(
            game.loadout(player)
                .unwrap()
                .slots
                .iter()
                .any(|s| s.slot == 1 && s.item == "minecraft:iron_sword")
        );
    }
    // When the house plays, nobody strikes back. Otherwise the haunted
    // finish the ghosts as soon as the last lamp is lit.
    for player in ghosts {
        assert!(game.input(MatchInput::Down {
            player,
            attacker: Some(haunted[0])
        }));
        frame(&mut game);
    }
    let end = through(&mut game, 421 + (60 + 10) * 20);
    assert!(!game.round_active());
    assert_eq!(game.pending_timers(), 0);
    let restored = writes(&end, original());
    assert!(lamps.is_subset(&restored));
    assert!(closed.is_subset(&restored));
    let records = game.take_unsettled();
    assert_eq!(records.len(), 1);
    let result = records[0].result.as_ref().unwrap();
    assert_eq!(
        result.winner.as_deref(),
        Some(if cooperative { "ghost" } else { "haunted" })
    );
    assert_eq!(result.placements.len(), 16);
    for player in haunted {
        let stats = &records[0].stats[&player];
        assert_eq!(stats["haunted_rounds"], 1);
        assert_eq!(stats["locks"], 1);
        assert_eq!(stats.contains_key("haunted_wins"), !cooperative);
    }
}

// Use nonzero, passable terrain to distinguish restoration from clearing.
fn original() -> u16 {
    static STATE: std::sync::LazyLock<u16> =
        std::sync::LazyLock::new(|| game_block_state("minecraft:cave_air").unwrap());
    *STATE
}

#[derive(Default)]
struct Catalog(BTreeMap<String, String>, RwLock<BTreeMap<[i32; 3], u16>>);

impl Catalog {
    fn apply(&self, effects: &[Effect]) {
        let mut blocks = self.1.write().unwrap();
        for effect in effects {
            if let Effect::SetBlock { pos, state } = effect {
                blocks.insert(*pos, *state);
            }
        }
    }
}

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
        game_block_state(name)
    }

    fn block(&self, pos: [i32; 3]) -> Option<(u16, bool)> {
        let state = self
            .1
            .read()
            .unwrap()
            .get(&pos)
            .copied()
            .unwrap_or_else(original);
        Some((state, atoll_pumpkin::game_passable(state)))
    }
}

// A complete, independently pinned release. Each key must resolve through
// WIT. The network tests exercise the template's actual published pack.
fn release() -> Arc<Catalog> {
    let keys = [
        "ghost",
        "eyes",
        "key",
        "sickle",
        "candlestick",
        "sprint",
        "leap",
        "vanish",
        "smoke",
        "dash",
        "rush",
        "mist",
        "shriek",
    ];
    Arc::new(Catalog(
        keys.into_iter()
            .enumerate()
            .map(|(i, key)| (format!("ghost_house:{key}"), format!("cnt_{i:026}")))
            .collect(),
        RwLock::default(),
    ))
}

#[test]
fn the_component_resolves_the_gear_and_scares_only_the_caught_player() {
    let catalog = release();
    let guest = manor();
    let name = guest.game.clone();
    let host = host();
    host.activate(guest, &ghost_guest::bytes().unwrap())
        .unwrap();
    let mut game = host.create_match(1, 1, &name).unwrap();
    let players = roster(&mut game, 2);
    game.set_world(catalog.clone());
    let opening = advance(&mut game, 20, |batch| catalog.apply(batch));
    let haunted = *players
        .iter()
        .find(|&&player| {
            game.loadout(player)
                .unwrap()
                .slots
                .iter()
                .any(|s| s.slot == 8 && s.item == catalog.0["ghost_house:key"] && s.count == 4)
        })
        .unwrap();
    let ghost = *players.iter().find(|&&p| p != haunted).unwrap();
    assert!(opening.contains(&Effect::Player(PlayerAction::Effect {
        player: ghost,
        kind: Status::Invisibility,
        ticks: 72_000,
        level: 1,
    })));
    for (player, key) in [(ghost, "ghost_house:dash"), (haunted, "ghost_house:sprint")] {
        assert!(game.input(MatchInput::ItemUsed {
            player,
            slot: 0,
            item: catalog.0[key].clone(),
        }));
        frame(&mut game);
    }
    through(&mut game, 400);
    let kit = game.loadout(ghost).unwrap();
    for (slot, key) in [
        (39, "ghost_house:ghost"),
        (0, "ghost_house:sickle"),
        (1, "ghost_house:dash"),
    ] {
        assert!(
            kit.slots
                .iter()
                .any(|s| s.slot == slot && s.item == catalog.0[key])
        );
    }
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
    let mut guest = manor();
    guest.settings.insert(
        "ghost".into(),
        "0.5 64 13.5;2.5 64 13.5;-3.5 64 13.5".into(),
    );
    let bytes = ghost_guest::bytes().unwrap();
    let host = host();
    host.activate(guest.clone(), &bytes).unwrap();
    let mut game = host.create_match(1, 1, &guest.game).unwrap();
    let catalog = release();
    game.set_world(catalog.clone());
    roster(&mut game, 1);
    let is_prop = |e: &Effect| matches!(e, Effect::Present(Presentation::Prop { .. }));
    // Three seconds of waiting, twenty of hiding, ten of protection.
    assert!(
        !advance(&mut game, 659, |batch| catalog.apply(batch))
            .iter()
            .any(is_prop)
    );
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
    assert!(!through(&mut game, 1319).iter().any(is_prop));
    game.tick();
    assert_eq!(frame(&mut game).iter().filter(|e| is_prop(e)).count(), 2);
}
