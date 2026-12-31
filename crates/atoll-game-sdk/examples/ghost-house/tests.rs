//! Drive public callbacks against boundary samples. Only the host's answers
//! change under the game, including across departures and reconnects.
mod balance;

use super::{
    House, Life, Phase, Round, assets,
    gear::KEY_SLOT,
    rules::{SECOND, Verdict},
};
use atoll_game_sdk::{
    BlockUse, DownInfo, HitInfo, InputEvent, ItemUse, MatchInfo, Player, Rng, Setting, Status,
    Vec3,
    play::{Action, MockGame},
};

pub(super) type Game = MockGame<House>;

const SOUTH: Vec3 = Vec3 {
    x: 0.,
    y: 0.,
    z: 1.,
};

pub(super) fn info(options: &[(&str, &str)]) -> MatchInfo {
    let line = |count, height, z, face: &str| {
        (0..count)
            .map(|i| format!("{} {height} {z}{face}", i * 4))
            .collect::<Vec<_>>()
            .join(";")
    };
    let mut settings: Vec<_> = [
        ("haunted", line(16, 64, 10, "")),
        ("ghost", line(3, 64, -10, "")),
        ("lock", line(32, 65, 30, " N")),
        ("lamp", "2 67 15".into()),
    ]
    .into_iter()
    .filter(|(k, _)| !options.iter().any(|(key, _)| key == k))
    .map(|(key, value)| Setting {
        key: key.into(),
        value,
    })
    .collect();
    settings.extend(options.iter().map(|(key, value)| Setting {
        key: (*key).into(),
        value: (*value).into(),
    }));
    MatchInfo {
        match_id: 1,
        game: "ghost-house".into(),
        version: "2".into(),
        seed: 1,
        settings,
    }
}

pub(super) fn load(g: &mut Game) {
    for (i, state) in ["inactive", "unlocking", "ejecting"]
        .into_iter()
        .enumerate()
    {
        g.mock().states.insert(
            format!(
                "minecraft:vault[facing=north,ominous={},vault_state={state}]",
                i != 2
            ),
            i as u32 + 10,
        );
    }
    // The native mock has no block writer. Supply the closed state the
    // guest reads back after placement. The host suite checks delivery.
    for p in g.game().manor.locks.clone() {
        g.mock().blocks.insert(
            [p.x.floor() as i32, p.y.floor() as i32, p.z.floor() as i32],
            10,
        );
    }
}

pub(super) fn state(g: &Game) -> &Round {
    g.game().round.as_ref().unwrap()
}

fn create(count: u32, seed: u64, options: &[(&str, &str)]) -> Game {
    let mut specs = info(options);
    specs.seed = seed;
    let mut g = Game::create(specs).unwrap();
    load(&mut g);
    for id in 1..=count {
        g.player_joined(Player {
            id,
            name: format!("Guest{id}"),
        });
        g.mock().look.insert(id, SOUTH);
    }
    g.round_started(1);
    if count == 1 {
        g.tick(3 * SECOND);
    }
    let start = state(&g).since;
    let actions = g.mock().take();
    assert!(actions.len() <= 64);
    for a in actions {
        if let Action::Teleport(id, p) = a {
            g.mock().positions.insert(id, p);
        }
    }
    for tick in start + 1..=start + 10 {
        g.tick(tick);
        assert!(g.mock().take().len() <= 64);
    }
    g
}

pub(super) fn with_options(count: u32, options: &[(&str, &str)]) -> Game {
    create(count, 1, options)
}
pub(super) fn begin_hunt(g: &mut Game) {
    g.tick(state(g).deadline);
    assert_eq!(state(g).phase, Phase::Night);
    g.mock().take();
}

pub(super) fn move_to(g: &mut Game, i: usize, p: Vec3) {
    let id = state(g).seats[i].id;
    g.mock().positions.insert(id, p);
}

pub(super) fn use_item(g: &mut Game, i: usize, item: &str, slot: u8) {
    let player = state(g).seats[i].id;
    g.on_input(InputEvent::ItemUsed(ItemUse {
        player,
        item: item.into(),
        slot,
    }));
}

pub(super) fn turn(g: &mut Game, i: usize, v: usize) {
    let r = state(g);
    let at = r.vaults[v].at;
    let pos = r.vaults[v].block();
    let player = r.seats[i].id;
    move_to(
        g,
        i,
        Vec3 {
            x: at.x,
            y: at.y - 1.5,
            z: at.z - 1.,
        },
    );
    g.mock().look.insert(player, SOUTH);
    g.on_input(InputEvent::BlockUsed(BlockUse { player, pos }));
    use_item(g, i, assets::KEY, KEY_SLOT);
}

pub(super) fn lights(count: u32) -> Game {
    let mut g = with_options(count, &[("keys", "1")]);
    begin_hunt(&mut g);
    let r = state(&g);
    let first = r.seats.iter().position(|s| !s.ghost).unwrap();
    let due = r.since + r.settings.turn;
    for v in 0..r.target {
        turn(&mut g, first + v, v);
    }
    g.tick(due);
    assert_eq!(state(&g).phase, Phase::Lights);
    g.mock().take();
    g
}

fn hit(g: &mut Game, from: usize, to: usize) {
    let s = &state(g).seats;
    g.on_input(InputEvent::Hit(HitInfo {
        player: s[to].id,
        attacker: Some(s[from].id),
        damage: 1.,
    }));
}

fn reconnect(g: &mut Game, i: usize, new: u32) {
    let name = state(g).seats[i].name.clone();
    g.player_joined(Player { id: new, name });
}

#[test]
fn a_short_roster_gets_a_ghost_or_releases_the_arena_after_thirty_seconds() {
    for returns in [false, true] {
        let mut g = Game::create(info(&[("house", "0")])).unwrap();
        let player = |id| Player {
            id,
            name: format!("Guest{id}"),
        };
        g.player_joined(player(1));
        g.round_started(1);
        g.tick(30 * SECOND - 1);
        assert!(g.game().round.is_none());
        assert!(!g.mock().take().contains(&Action::FinishRound));
        if returns {
            g.player_joined(player(2));
        }
        g.tick(30 * SECOND);
        if returns {
            assert_eq!(state(&g).seats.len(), 2);
            assert!(state(&g).hunter.is_none());
            assert!(!g.mock().take().contains(&Action::FinishRound));
        } else {
            g.tick(30 * SECOND + 1);
            assert!(g.game().round.is_none());
            assert_eq!(
                g.mock().take(),
                [
                    Action::Commit(atoll_game_sdk::progress::Outcome::failed_start()),
                    Action::FinishRound,
                ]
            );
        }
    }
    assert!(state(&with_options(1, &[])).hunter.is_some());
}

#[test]
fn one_key_per_vault_requires_a_matching_click_and_continuous_aim() {
    let mut g = with_options(3, &[]);
    begin_hunt(&mut g);
    let start = state(&g).since;
    let player = state(&g).seats[1].id;
    use_item(&mut g, 1, assets::KEY, KEY_SLOT);
    assert!(state(&g).seats[1].opening.is_none());
    turn(&mut g, 1, 0);
    turn(&mut g, 2, 0);
    assert!(state(&g).seats[2].opening.is_none());
    g.mock().look.insert(player, Vec3 { z: -1., ..SOUTH });
    g.tick(start + 1);
    assert!(state(&g).seats[1].opening.is_none());
    turn(&mut g, 1, 0);
    g.mock().obstructed = true;
    g.tick(start + 2);
    assert!(state(&g).seats[1].opening.is_none());
    g.mock().obstructed = false;
    turn(&mut g, 1, 0);
    move_to(&mut g, 1, SOUTH);
    g.tick(start + 3);
    assert!(state(&g).seats[1].opening.is_none());
    turn(&mut g, 1, 0);
    hit(&mut g, 0, 1);
    assert!(state(&g).seats[1].opening.is_none());
    turn(&mut g, 2, 0);
    g.tick(start + 62);
    assert_eq!(state(&g).turned(), 0);
    g.tick(start + 63);
    turn(&mut g, 1, 0);
    assert!(state(&g).seats[1].opening.is_none());
    assert_eq!(state(&g).turned(), 1);
    assert_eq!(state(&g).seats[2].keys, 2);
}

#[test]
fn three_hits_drop_a_stack_for_the_haunted_and_never_revive_a_spectator() {
    let mut g = with_options(3, &[]);
    begin_hunt(&mut g);
    let r = state(&g);
    let now = r.since;
    let victim = r.seats[1].id;
    let ghost = r.seats[0].id;
    let survivor = r.seats[2].id;
    let at = r.seats[1].pos;
    hit(&mut g, 1, 0);
    hit(&mut g, 1, 2);
    assert_eq!(state(&g).seats[0].hp.current, 20.);
    assert_eq!(state(&g).seats[2].hp.current, 20.);
    for points in [13., 6.] {
        hit(&mut g, 0, 1);
        assert_eq!(state(&g).seats[1].hp.current, points);
    }
    hit(&mut g, 0, 1);
    assert_eq!(state(&g).seats[1].life, Life::Dead);
    g.tick(now + 1);
    let calls = g.mock().take();
    assert!(calls.contains(&Action::Watch(victim, true)));
    assert!(calls.iter().any(
        |a| matches!(a,Action::ShowProp(_,Some(id),body) if *id==survivor && body.full_bright)
    ));
    assert!(
        !calls
            .iter()
            .any(|a| matches!(a,Action::ShowProp(_,Some(id),_) if *id==ghost))
    );
    g.player_left(victim);
    reconnect(&mut g, 1, 91);
    g.player_joined(Player {
        id: 92,
        name: "Late".into(),
    });
    let calls = g.mock().take();
    for id in [91, 92] {
        assert!(calls.contains(&Action::Watch(id, true)));
    }
    move_to(&mut g, 2, at);
    g.tick(now + 2);
    g.tick(now + 3);
    assert_eq!(state(&g).seats[2].keys, 6);
    assert_eq!(state(&g).seats[1].dropped, 0);
    assert_eq!(state(&g).target, 5);
}

#[test]
fn darkness_is_renewed_and_the_turn_restores_four_hearts_even_while_away() {
    let mut g = with_options(3, &[("keys", "1"), ("quota", "50")]);
    let victim = state(&g).seats[1].id;
    begin_hunt(&mut g);
    let now = state(&g).since;
    g.tick(601);
    assert!(
        g.mock()
            .take()
            .contains(&Action::Effect(victim, Status::Darkness, 1200, 1))
    );
    hit(&mut g, 0, 1);
    hit(&mut g, 0, 1);
    g.player_left(victim);
    turn(&mut g, 2, 0);
    g.tick(661);
    assert_eq!(state(&g).phase, Phase::Lights);
    reconnect(&mut g, 1, 99);
    assert_eq!(state(&g).seats[1].hp.current, 14.);
    assert_eq!(state(&g).seats[0].hp.maximum, 32.);
    let calls = g.mock().take();
    assert!(calls.contains(&Action::Effect(99, Status::Darkness, 0, 1)));
    assert!(
        !calls
            .iter()
            .any(|a| matches!(a, Action::Effect(99, Status::Darkness, 1.., 1)))
    );
    let ghost = state(&g).seats[0].id;
    assert_eq!(now, 400);
    for (tick, on) in [(662, true), (721, false), (961, true), (981, false)] {
        g.tick(tick);
        assert!(g.mock().take().contains(&Action::Glow(ghost, 99, on)));
    }
}

#[test]
fn a_reservation_expires_at_thirty_seconds_and_the_keys_stay_in_reach() {
    let mut g = with_options(3, &[]);
    begin_hunt(&mut g);
    let now = state(&g).since;
    let id = state(&g).seats[1].id;
    g.player_left(id);
    g.tick(now + 599);
    reconnect(&mut g, 1, 90);
    assert!(state(&g).seats[1].active());
    g.player_left(90);
    g.tick(now + 1199);
    reconnect(&mut g, 1, 91);
    assert_eq!(state(&g).seats[1].life, Life::Left);
    assert_eq!(state(&g).seats[1].dropped, 3);
    assert!(g.mock().take().contains(&Action::Watch(91, true)));
}

#[test]
fn a_reserved_ghost_survives_the_clock_but_an_expired_seat_does_not() {
    for lights_on in [false, true] {
        for (remaining, delay) in [(SECOND, 0), (SECOND, 30 * SECOND), (30 * SECOND, 0)] {
            let mut g = if lights_on {
                lights(2)
            } else {
                let mut g = with_options(2, &[]);
                begin_hunt(&mut g);
                g
            };
            let deadline = state(&g).deadline;
            let ghost = state(&g).seats[0].id;
            g.tick(deadline - remaining);
            g.player_left(ghost);
            g.tick(deadline + delay);
            let verdict = if remaining == 30 * SECOND {
                Verdict::GhostsDead
            } else if lights_on {
                Verdict::SlippedAway
            } else {
                Verdict::NightOver
            };
            assert_eq!(state(&g).verdict, Some(verdict));
            assert_eq!(state(&g).turned() > 0, lights_on);
        }
    }
}

#[test]
fn the_clock_never_accepts_a_late_turn_or_a_second_verdict() {
    let mut g = with_options(2, &[("keys", "1")]);
    begin_hunt(&mut g);
    let deadline = state(&g).deadline;
    g.tick(deadline - 60);
    turn(&mut g, 1, 0);
    g.tick(deadline);
    assert_eq!(state(&g).verdict, Some(Verdict::NightOver));
    assert_eq!(state(&g).turned(), 0);
    let mut g = lights(2);
    g.tick(state(&g).deadline);
    assert_eq!(state(&g).verdict, Some(Verdict::SlippedAway));
    hit(&mut g, 1, 0);
    g.tick(state(&g).since + 1);
    assert_eq!(
        g.mock()
            .take()
            .iter()
            .filter(|a| matches!(a, Action::Commit(_)))
            .count(),
        1
    );
}

#[test]
fn longer_waits_raise_the_odds_without_changing_the_vault_draw() {
    let mut picked = [0; 3];
    for seed in 0..256 {
        let mut specs = info(&[]);
        specs.seed = seed;
        let mut g = Game::create(specs).unwrap();
        for id in 1..=3 {
            g.player_joined(Player {
                id,
                name: format!("Guest{id}"),
            });
        }
        g.mock().stat_ages.insert((1, "ghost_rounds".into()), 0);
        g.mock().stat_ages.insert((2, "ghost_rounds".into()), 5);
        g.round_started(1);
        let r = state(&g);
        picked[r.seats[0].id as usize - 1] += 1;
        if seed == 1 {
            let fresh = with_options(3, &[]);
            assert!(
                r.vaults
                    .iter()
                    .map(|v| v.block())
                    .eq(state(&fresh).vaults.iter().map(|v| v.block()))
            );
        }
    }
    assert!(
        picked[2] > 128 && picked[1] > picked[0] && picked[0] > 0,
        "{picked:?}"
    );
}

#[test]
fn the_deal_caps_every_hand_before_counting_the_quota() {
    let g = with_options(16, &[("keys", "4")]);
    let r = state(&g);
    assert_eq!(
        r.seats.iter().filter(|s| s.keys == 2 && !s.ghost).count(),
        14
    );
    assert_eq!((r.vaults.len(), r.target), (28, 21));
    ledger(r);

    let locks = (0..12)
        .map(|i| format!("{i} 65 30 N"))
        .collect::<Vec<_>>()
        .join(";");
    let mut g = Game::create(info(&[("lock", &locks)])).unwrap();
    for id in 1..=16 {
        g.player_joined(Player {
            id,
            name: format!("Guest{id}"),
        });
    }
    g.round_started(1);
    assert!(g.game().round.is_none());
    assert!(g.mock().take().contains(&Action::FinishRound));
}

fn ledger(r: &Round) {
    assert_eq!(r.vaults.iter().filter(|v| v.open).count(), r.turned());
    assert_eq!(
        r.vaults.len(),
        r.seats
            .iter()
            .map(|s| s.keys + s.dropped + s.completed)
            .sum::<usize>()
    );
}

#[test]
fn keys_and_one_result_survive_random_departures_deaths_and_pickups() {
    for count in 1..=16 {
        for seed in 0..32 {
            let keys = if seed % 2 == 0 { "4" } else { "0" };
            let mut g = create(count, seed, &[("keys", keys), ("turn_seconds", "1")]);
            let ghosts = state(&g).seats.iter().filter(|s| s.ghost).count();
            assert_eq!(
                ghosts,
                if count == 1 {
                    0
                } else {
                    (count as usize).div_ceil(8)
                }
            );
            begin_hunt(&mut g);
            let mut rng = Rng::new(seed);
            let mut now = state(&g).since;
            let mut handle = 100;
            let mut commits = 0;
            while state(&g).phase != Phase::End {
                let r = state(&g);
                let i = rng.below(u64::from(count)) as usize;
                let s = &r.seats[i];
                let id = s.id;
                let step = match rng.below(7) {
                    0 if s.active() => {
                        g.player_left(id);
                        10
                    }
                    1 if s.until.is_some() => {
                        handle += 1;
                        reconnect(&mut g, i, handle);
                        10
                    }
                    2 if s.active() => {
                        g.on_input(InputEvent::Down(DownInfo {
                            player: id,
                            attacker: None,
                        }));
                        1
                    }
                    3 if s.active() && !s.ghost => {
                        if let Some(pile) = r.seats.iter().find(|p| p.dropped > 0) {
                            let at = pile.pos;
                            move_to(&mut g, i, at);
                        }
                        1
                    }
                    4 if s.active() && s.keys > 0 && !r.lights => {
                        if let Some(j) = r.vaults.iter().position(|v| !v.open) {
                            turn(&mut g, i, j);
                        }
                        20
                    }
                    _ => 300,
                };
                ledger(state(&g));
                now += step;
                assert!(now < 15 * 60 * SECOND);
                g.tick(now);
                ledger(state(&g));
                commits += g
                    .mock()
                    .take()
                    .iter()
                    .filter(|a| matches!(a, Action::Commit(_)))
                    .count();
            }
            assert!(state(&g).committed && state(&g).verdict.is_some());
            assert_eq!(commits, 1);
            let end = state(&g).deadline;
            for tick in now + 1..=now + 3 {
                g.tick(tick);
            }
            g.tick(end);
            let calls = g.mock().take();
            assert!(calls.contains(&Action::FinishRound));
            assert!(!calls.iter().any(|a| matches!(a, Action::Commit(_))));
        }
    }
}

#[test]
fn turning_and_attacking_end_vanish_but_mist_blocks_both_directions() {
    use crate::abilities::Kind;
    let mut g = with_options(2, &[("keys", "1")]);
    use_item(&mut g, 0, Kind::Mist.item(), 2);
    use_item(&mut g, 1, Kind::Vanish.item(), 2);
    begin_hunt(&mut g);
    let now = state(&g).since;
    let id = state(&g).seats[1].id;
    use_item(&mut g, 1, Kind::Vanish.item(), 0);
    turn(&mut g, 1, 0);
    let actions = g.mock().take();
    assert!(actions.contains(&Action::Hide(id, None, true)));
    assert!(actions.contains(&Action::Hide(id, None, false)));
    g.tick(now + 60);
    assert_eq!(state(&g).phase, Phase::Lights);
    use_item(&mut g, 0, Kind::Mist.item(), 1);
    hit(&mut g, 0, 1);
    hit(&mut g, 1, 0);
    assert!(state(&g).seats.iter().all(|s| s.hp.current == 20.));
    g.tick(now + 35 * SECOND);
    g.mock().take();
    use_item(&mut g, 1, Kind::Vanish.item(), 0);
    hit(&mut g, 1, 0);
    assert_eq!(state(&g).seats[0].hp.current, 14.);
    assert!(g.mock().take().contains(&Action::Hide(id, None, false)));
}

#[test]
fn the_last_turn_sends_every_survivors_final_health_within_one_callback() {
    let mut g = with_options(16, &[("house", "2"), ("keys", "1"), ("quota", "90")]);
    begin_hunt(&mut g);
    let victim = &state(&g).seats[15];
    let (player, before) = (victim.id, victim.hp);
    g.mock().health.insert(player, before);
    for i in 0..15 {
        turn(&mut g, i, i);
    }
    // The host sample still has full hearts when the damage lands.
    g.on_input(InputEvent::Hit(HitInfo {
        player,
        attacker: None,
        damage: 7.,
    }));
    assert_eq!(state(&g).seats[15].hp.current, 13.);
    g.mock().take();
    g.tick(state(&g).since + 60);
    assert_eq!(state(&g).phase, Phase::Lights);
    assert_eq!(state(&g).seats[15].hp, before);
    let effects = g.mock().take();
    assert!(effects.len() <= 64);
    for s in &state(&g).seats {
        assert!(effects.contains(&Action::Effect(s.id, Status::Darkness, 0, 1)));
        assert!(effects.contains(&Action::SetHealth(s.id, s.hp)));
    }
}

#[test]
fn ghosts_ignore_other_ghosts_and_the_dark_house_protects_them_from_falls() {
    let mut g = with_options(3, &[("ghosts", "2"), ("keys", "1")]);
    begin_hunt(&mut g);
    let ghost = state(&g).seats[0].id;
    let fall = InputEvent::Hit(HitInfo {
        player: ghost,
        attacker: None,
        damage: 8.,
    });
    g.on_input(fall.clone());
    hit(&mut g, 2, 0);
    assert_eq!(state(&g).seats[0].hp.current, 20.);
    turn(&mut g, 2, 0);
    g.tick(state(&g).since + 60);
    assert!(
        g.mock()
            .take()
            .contains(&Action::Effect(ghost, Status::Resistance, 0, 1))
    );
    hit(&mut g, 1, 0);
    assert_eq!(state(&g).seats[0].hp.current, 20.);
    g.on_input(fall);
    hit(&mut g, 2, 0);
    assert_eq!(state(&g).seats[0].hp.current, 6.);
}

#[test]
fn several_piles_are_private_and_reappear_for_a_returning_player() {
    let mut g = with_options(5, &[]);
    begin_hunt(&mut g);
    let now = state(&g).since;
    let viewer = state(&g).seats[3].id;
    for victim in [1, 2] {
        for _ in 0..3 {
            hit(&mut g, 0, victim);
        }
    }
    let count = |g: &mut Game, id| {
        g.mock()
            .take()
            .iter()
            .filter(|a| {
                matches!(a, Action::ShowProp(2..=31, Some(who), key)
            if *who == id && key.full_bright && key.item == assets::KEY)
            })
            .count()
    };
    g.tick(now + 1);
    assert_eq!(count(&mut g, viewer), 2);
    g.player_left(viewer);
    reconnect(&mut g, 3, 100);
    g.tick(now + 2);
    assert_eq!(count(&mut g, 100), 2);
}

#[test]
fn the_last_key_clears_mist_speed_and_vanish_before_the_reveal_even_while_away() {
    use crate::abilities::Kind;
    for away in [false, true] {
        let mut g = with_options(3, &[("keys", "1"), ("quota", "50")]);
        use_item(&mut g, 0, Kind::Mist.item(), 2);
        use_item(&mut g, 1, Kind::Vanish.item(), 2);
        begin_hunt(&mut g);
        let now = state(&g).since;
        let ghost = state(&g).seats[0].id;
        let runner = state(&g).seats[1].id;
        turn(&mut g, 2, 0);
        g.tick(now + 59);
        use_item(&mut g, 0, Kind::Mist.item(), 1);
        use_item(&mut g, 1, Kind::Vanish.item(), 0);
        if away {
            g.player_left(ghost);
            g.player_left(runner);
        }
        g.mock().take();
        g.tick(now + 60);
        assert!(state(&g).lights);
        assert!(
            state(&g)
                .seats
                .iter()
                .all(|s| !crate::abilities::concealed(s, now + 60))
        );
        if away {
            reconnect(&mut g, 0, 99);
            reconnect(&mut g, 1, 100);
            let calls = g.mock().take();
            assert!(!calls.iter().any(|a| matches!(
                a,
                Action::Hide(_, None, true)
                    | Action::Side(_, 3)
                    | Action::Effect(_, Status::Speed, 1.., _)
            )));
        } else {
            let calls = g.mock().take();
            let at = |a| calls.iter().position(|event| *event == a).unwrap();
            let glow = at(Action::Glow(ghost, runner, true));
            assert!(at(Action::Effect(ghost, Status::Speed, 0, 1)) < glow);
            assert!(at(Action::Side(ghost, 1)) < glow);
            assert!(at(Action::Hide(ghost, None, false)) < glow);
            assert!(at(Action::Hide(runner, None, false)) < glow);
            hit(&mut g, 2, 0);
            assert_eq!(state(&g).seats[0].hp.current, 26.);
        }
    }
}

#[test]
fn a_key_completion_cannot_delay_an_expired_hide() {
    use crate::abilities::Kind;
    let mut g = with_options(2, &[]);
    use_item(&mut g, 0, Kind::Mist.item(), 2);
    begin_hunt(&mut g);
    let now = state(&g).since;
    let id = state(&g).seats[0].id;
    use_item(&mut g, 0, Kind::Mist.item(), 1);
    g.tick(now + 40);
    turn(&mut g, 1, 0);
    g.mock().take();
    g.tick(now + 100);
    assert_eq!(state(&g).turned(), 1);
    assert!(g.mock().take().contains(&Action::Hide(id, None, false)));
}

#[test]
fn eight_simultaneous_hides_leave_room_for_the_light_and_every_weapon() {
    use crate::abilities::Kind;
    let mut g = with_options(16, &[("house", "2"), ("keys", "1"), ("quota", "50")]);
    for i in 8..16 {
        use_item(&mut g, i, Kind::Vanish.item(), 2);
    }
    begin_hunt(&mut g);
    let now = state(&g).since;
    for i in 0..8 {
        turn(&mut g, i, i);
    }
    g.tick(now + 59);
    for i in 8..16 {
        use_item(&mut g, i, Kind::Vanish.item(), 0);
    }
    g.mock().take();
    g.tick(now + 60);
    let mut calls = g.mock().take();
    assert!(calls.len() <= 64);
    assert_eq!(
        calls
            .iter()
            .filter(|a| matches!(a, Action::Hide(_, None, false)))
            .count(),
        7
    );
    for s in &state(&g).seats {
        assert!(calls.contains(&Action::Effect(s.id, Status::Darkness, 0, 1)));
        assert!(calls.contains(&Action::SetHealth(s.id, s.hp)));
    }
    // A refused kit must catch up without sending any accepted one twice.
    g.mock()
        .refuse_next
        .set(Some(atoll_game_sdk::HostError::LimitExceeded));
    for elapsed in [61, 62] {
        g.tick(now + elapsed);
        calls.extend(g.mock().take());
    }
    for s in &state(&g).seats {
        assert!(s.equipped);
        assert_eq!(calls.iter().filter(|a| matches!(a, Action::Equip(id, _, items) if *id == s.id && items.iter().any(|e| e.slot == 1 && e.item == assets::CANDLESTICK))).count(), 1);
    }
    assert_eq!(
        calls
            .iter()
            .filter(|a| matches!(a, Action::Hide(_, None, false)))
            .count(),
        8
    );
}

#[test]
fn the_last_sample_counts_a_swing_and_a_candlestick_use_alike() {
    for swing in [false, true] {
        let mut g = lights(1);
        let id = state(&g).seats[0].id;
        let end = state(&g).deadline;
        g.mock().motion.insert(id, (false, false, 0));
        for n in 0..3 {
            let at = end - 1 - (2 - n) * (8 * SECOND + 2);
            g.tick(at - 1);
            let figure = state(&g).hunter.as_ref().unwrap().at.unwrap();
            move_to(&mut g, 0, figure);
            g.tick(at);
            if n == 2 && swing {
                g.mock().motion.insert(id, (false, false, 1));
            } else {
                use_item(&mut g, 0, assets::CANDLESTICK, 1);
            }
            g.tick(at + 1);
            assert_eq!(u64::from(state(&g).hunter.as_ref().unwrap().hits), n + 1);
        }
        assert_eq!(state(&g).verdict, Some(Verdict::GhostsDead));
    }
}

#[test]
fn the_weapon_announcements_match_the_slots_at_night_and_at_lights() {
    for count in [1, 2] {
        let mut g = with_options(count, &[("keys", "1")]);
        let haunted = state(&g).seats.len() - 1;
        g.tick(state(&g).deadline);
        let night = g.mock().take();
        if count == 2 {
            assert!(night.iter().any(|a| matches!(a, Action::Message(None, text)
                if text.contains("sickle in slot 1"))));
            assert!(night.iter().any(|a| matches!(a, Action::Equip(_, _, items)
                if items.iter().any(|e| e.slot == 0 && e.item == assets::SICKLE))));
        }
        turn(&mut g, haunted, 0);
        g.tick(state(&g).since + state(&g).settings.turn);
        let lit = g.mock().take();
        assert!(lit.iter().any(|a| matches!(a, Action::Message(None, text)
            if text.contains("candlestick in slot 2") && (count == 2 || text.contains("three times")))));
        assert!(lit.iter().any(|a| matches!(a, Action::Equip(_, _, items)
            if items.iter().any(|e| e.slot == 1 && e.item == assets::CANDLESTICK))));
    }
}

#[test]
fn the_first_haunted_message_explains_the_configured_turn() {
    for (setting, expected) in [
        ("1", "1 second."),
        ("3", "3 seconds."),
        ("10", "10 seconds."),
    ] {
        let mut g = Game::create(info(&[("turn_seconds", setting)])).unwrap();
        load(&mut g);
        for id in 1..=2 {
            g.player_joined(Player {
                id,
                name: format!("Guest{id}"),
            });
        }
        g.round_started(1);
        let id = state(&g).seats[1].id;
        g.tick(1);
        let first = g
            .mock()
            .take()
            .into_iter()
            .find_map(|a| match a {
                Action::Message(Some(who), text) if who == id => Some(text),
                _ => None,
            })
            .unwrap();
        assert_eq!(
            first,
            format!(
                "You are haunted. Hold the key, right-click a key block and keep still for {expected}"
            )
        );
    }
}

#[test]
fn only_contact_with_the_figure_credits_the_house() {
    for contact in [false, true] {
        let mut g = with_options(1, &[("ghost_damage", "20")]);
        begin_hunt(&mut g);
        let id = state(&g).seats[0].id;
        let now = state(&g).since;
        if contact {
            g.tick(now + 10 * SECOND);
            let figure = state(&g).hunter.as_ref().unwrap().at.unwrap();
            move_to(&mut g, 0, figure);
            let mut tick = now + 10 * SECOND;
            while state(&g).phase == Phase::Night {
                tick += 1;
                g.tick(tick);
            }
        } else {
            g.on_input(InputEvent::Down(DownInfo {
                player: id,
                attacker: None,
            }));
            g.tick(now + 1);
        }
        let seat = &state(&g).seats[0];
        assert_eq!(seat.life, Life::Dead);
        assert_eq!(seat.caught_by.as_deref(), contact.then_some("The house"));
        let name = seat.name.clone();
        g.tick(state(&g).since + SECOND);
        let caught = format!("The house caught {name}");
        assert_eq!(
            g.mock()
                .take()
                .iter()
                .any(|a| matches!(a, Action::Message(_, line) if line.contains(&caught))),
            contact
        );
    }
}
