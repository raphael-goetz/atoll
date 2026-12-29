//! Drive the public callbacks with a virtual clock. No tests mutate a round
//! behind the game's back. Positions, hands and damage come from the mock.

mod arrival;
mod balance;
mod body;
mod wishes;

use super::{House, Life, Phase, Round, abilities::Kind, assets, gear::KEY_SLOT, rules::Verdict};
use atoll_game_sdk::{
    BlockPos, BlockUse, DownInfo, HitInfo, HostError, InputEvent, ItemUse, MatchInfo, Player,
    Setting, Vec3,
    play::{Action, MockGame},
};

type Game = MockGame<House>;

const SOUTH: Vec3 = Vec3 {
    x: 0.0,
    y: 0.0,
    z: 1.0,
};

fn info(options: &[(&str, &str)]) -> MatchInfo {
    let line = |start: i32, count: i32, z: i32| {
        (start..start + count)
            .map(|i| format!("{} 64 {z}", i * 4))
            .collect::<Vec<_>>()
            .join(";")
    };
    let mut settings: Vec<_> = [
        ("haunted", line(0, 12, 10)),
        ("ghost", line(0, 3, -10)),
        (
            "lock",
            line(0, 16, 30)
                .split(';')
                .map(|p| format!("{p} N"))
                .collect::<Vec<_>>()
                .join(";"),
        ),
        ("key", line(0, 24, 20)),
        ("exit", line(0, 2, 40)),
    ]
    .into_iter()
    .map(|(k, value)| Setting {
        key: k.into(),
        value,
    })
    .collect();
    // Most pressure cases isolate one simultaneous turn. Ask for zero in
    // tests of the adaptive route, just like the template's default.
    if !options.iter().any(|(key, _)| *key == "turns") {
        settings.push(Setting {
            key: "turns".into(),
            value: "1".into(),
        });
    }
    settings.extend(options.iter().map(|(k, v)| Setting {
        key: (*k).into(),
        value: (*v).into(),
    }));
    MatchInfo {
        match_id: 1,
        game: "ghost-house".into(),
        version: "1".into(),
        seed: 1,
        settings,
    }
}

fn state(g: &Game) -> &Round {
    let Some(round) = g.game().round.as_ref() else {
        panic!("The mock host did not start a round");
    };
    round
}

fn just_started(count: u32, options: &[(&str, &str)]) -> Game {
    // These tests measure from the start of hiding. Exercise the gathering
    // separately with the actual defaults in tests/wishes.rs.
    let mut setup = info(options);
    setup.settings.push(Setting {
        key: "wish_seconds".into(),
        value: "0".into(),
    });
    let mut g = Game::create(setup)
        .unwrap_or_else(|error| panic!("Could not start the test manor. {error}"));
    for id in 1..=count {
        g.player_joined(Player {
            id,
            name: format!("Guest{id}"),
        });
        g.mock().look.insert(id, SOUTH);
    }
    g.round_started(1);
    let actions = g.mock().take();
    assert!(actions.len() <= 64);
    for a in actions {
        if let Action::Teleport(id, p) = a {
            g.mock().positions.insert(id, p);
        }
    }
    g
}

fn with_options(count: u32, options: &[(&str, &str)]) -> Game {
    let mut g = just_started(count, options);
    for tick in 1..=10 {
        g.tick(tick);
        assert!(g.mock().take().len() <= 64);
    }
    g
}

pub(super) fn round(count: u32) -> Game {
    with_options(count, &[("keys", "hidden")])
}

fn use_item(g: &mut Game, i: usize, item: &str, slot: u8) {
    let player = state(g).seats[i].id;
    g.on_input(InputEvent::ItemUsed(ItemUse {
        player,
        item: item.into(),
        slot,
    }));
}

fn begin_hunt(g: &mut Game) {
    for i in 0..state(g).seats.len() {
        if !state(g).seats[i].ghost {
            use_item(g, i, Kind::Runner.item(), 0);
        }
    }
    g.tick(900);
    assert_eq!(state(g).phase, Phase::Hunt);
    g.mock().take();
}

fn hunt(count: u32) -> Game {
    let mut g = round(count);
    begin_hunt(&mut g);
    g
}

fn down(g: &mut Game, victim: usize, attacker: usize) {
    let player = state(g).seats[victim].id;
    let attacker = Some(state(g).seats[attacker].id);
    g.on_input(InputEvent::Down(DownInfo { player, attacker }));
}

fn move_to(g: &mut Game, i: usize, p: Vec3) {
    let id = state(g).seats[i].id;
    g.mock().positions.insert(id, p);
}

fn find_keys(g: &mut Game, indices: &[usize]) {
    for &i in indices {
        let p = state(g).seats[i].key_at;
        move_to(g, i, p);
    }
    g.tick(901);
    for &i in indices {
        use_item(g, i, Kind::Runner.item(), 0);
        assert!(state(g).seats[i].has_key());
    }
}

fn aim(g: &mut Game, i: usize) {
    let p = state(g).seats[i].lock_at;
    move_to(
        g,
        i,
        Vec3 {
            x: p.x,
            y: p.y - 1.5,
            z: p.z - 1.0,
        },
    );
}

fn turn_key(g: &mut Game, i: usize) {
    let key = assets::KEY[state(g).seats[i].colour];
    use_item(g, i, key, KEY_SLOT);
    assert!(state(g).seats[i].opening.is_some());
}

fn open_together(g: &mut Game, indices: &[usize]) {
    find_keys(g, indices);
    for &i in indices {
        aim(g, i);
    }
    g.tick(902);
    for &i in indices {
        turn_key(g, i);
    }
    g.tick(961);
    assert!(indices.iter().all(|&i| !state(g).seats[i].opened));
    g.tick(962);
}

fn escape(count: u32) -> Game {
    let mut g = hunt(count);
    open_together(&mut g, &(1..count as usize).collect::<Vec<_>>());
    assert_eq!(state(&g).phase, Phase::Escape);
    g.mock().take();
    g
}

fn exit(g: &mut Game, i: usize) {
    move_to(
        g,
        i,
        Vec3 {
            x: 0.0,
            y: 64.0,
            z: 40.0,
        },
    );
}

fn won(g: &mut Game, reason: Verdict, label: &str) {
    assert_eq!(state(g).phase, Phase::End);
    assert_eq!(state(g).verdict, Some(reason));
    let end = state(g).deadline;
    g.tick(end - 1);
    let calls = g.mock().take();
    assert!(!calls.contains(&Action::FinishRound));
    let winners: Vec<_> = calls
        .iter()
        .filter_map(|a| match a {
            Action::Commit(v) => v.winning(),
            _ => None,
        })
        .collect();
    assert_eq!(winners, [label]);
    g.tick(end);
    assert_eq!(g.mock().take(), [Action::FinishRound]);
}

#[test]
fn the_ghost_victory_belongs_to_the_side() {
    let mut g = escape(2);
    let seats = &state(&g).seats;
    let expected = atoll_game_sdk::progress::Outcome::team("ghost")
        .place(seats[0].id, 1, 1)
        .place(seats[1].id, 2, 0)
        .summary(Verdict::LockedIn.reason());
    g.tick(3362);
    g.tick(state(&g).deadline - 1);
    assert!(g.mock().take().contains(&Action::Commit(expected)));
}

#[test]
fn killing_every_ghost_wins_for_the_haunted() {
    let mut g = escape(2);
    down(&mut g, 0, 1);
    g.tick(963);
    won(&mut g, Verdict::GhostsDead, "haunted");
}

#[test]
fn the_last_living_player_escapes_for_everyone() {
    let mut g = escape(3);
    down(&mut g, 2, 0);
    exit(&mut g, 1);
    g.tick(963);
    won(&mut g, Verdict::Out, "haunted");
}

#[test]
fn one_escape_is_enough_at_the_deadline() {
    let mut g = escape(3);
    exit(&mut g, 1);
    g.tick(963);
    assert_eq!(state(&g).phase, Phase::Escape);
    g.tick(3362);
    won(&mut g, Verdict::EscapedInTime, "haunted");
}

#[test]
fn escape_time_runs_out_before_anyone_escapes() {
    let mut g = escape(2);
    g.tick(3362);
    won(&mut g, Verdict::LockedIn, "ghost");
}

#[test]
fn killing_every_haunted_player_wins_for_the_ghost() {
    let mut g = hunt(2);
    down(&mut g, 1, 0);
    down(&mut g, 1, 0);
    assert_eq!(state(&g).seats[0].kills, 1);
    g.tick(901);
    won(&mut g, Verdict::HauntedDead, "ghost");
}

#[test]
fn hunt_time_runs_out_with_carried_keys_at_each_table_size() {
    for (count, ghosts, plates, target) in [
        (2, 1, 1, 3),
        (3, 1, 2, 4),
        (4, 1, 3, 5),
        (5, 1, 4, 4),
        (8, 1, 4, 6),
        (16, 2, 4, 12),
    ] {
        let mut g = with_options(count, &[("turns", "0")]);
        begin_hunt(&mut g);
        let r = state(&g);
        assert_eq!(r.seats.iter().filter(|s| s.ghost).count(), ghosts);
        let mut locks = Vec::new();
        for seat in r.seats.iter().filter(|s| !s.ghost) {
            assert!(seat.has_key());
            if !locks.contains(&seat.lock_at) {
                locks.push(seat.lock_at);
            }
        }
        assert_eq!(locks.len(), plates);
        assert_eq!(r.locks(), (0, target));
        assert_eq!(r.deadline, 900 + 6 * 60 * 20);
        g.tick(8099);
        assert_eq!(state(&g).phase, Phase::Hunt);
        g.tick(8100);
        won(&mut g, Verdict::HuntOver, "ghost");
    }
}

#[test]
fn the_last_ghost_leaves_and_its_reservation_expires() {
    let mut g = hunt(2);
    g.player_left(state(&g).seats[0].id);
    g.tick(1499);
    assert_eq!(state(&g).phase, Phase::Hunt);
    g.tick(1500);
    won(&mut g, Verdict::GhostsGone, "haunted");
}

#[test]
fn the_last_haunted_player_leaves() {
    let mut g = round(2);
    g.player_left(state(&g).seats[1].id);
    g.tick(609);
    assert_eq!(state(&g).phase, Phase::Hiding);
    g.tick(610);
    won(&mut g, Verdict::HauntedGone, "ghost");
}

#[test]
fn simultaneous_ghost_death_and_last_escape_both_count() {
    let mut g = escape(2);
    exit(&mut g, 1);
    down(&mut g, 0, 1);
    g.tick(963);
    assert_eq!(state(&g).seats[1].life, Life::Escaped);
    assert_eq!(state(&g).seats[1].kills, 1);
    won(&mut g, Verdict::GhostsDead, "haunted");
}

#[test]
fn simultaneous_final_keys_are_both_counted_before_lights_on() {
    let mut g = hunt(3);
    open_together(&mut g, &[1, 2]);
    assert_eq!(state(&g).locks(), (2, 2));
    assert_eq!(state(&g).phase, Phase::Escape);
    let calls = g.mock().take();
    assert_eq!(
        calls
            .iter()
            .filter(|a| matches!(a,Action::Message(None,text) if text.starts_with("Lights on")))
            .count(),
        1
    );
    assert!(!calls.iter().any(|a| matches!(a, Action::Title(..))));
    assert!(calls.contains(&Action::AllowDamage(2, 1, true)));
    assert_eq!(
        calls
            .iter()
            .filter(|a| matches!(a,Action::Equip(_ ,id,_) if id=="escape"))
            .count(),
        2
    );
}

#[test]
fn a_dead_owner_cannot_block_a_survivor_or_leave_a_usable_key() {
    let mut g = hunt(3);
    find_keys(&mut g, &[1]);
    down(&mut g, 1, 0);
    g.tick(902);
    assert!(!state(&g).seats[1].has_key());
    assert_eq!(state(&g).locks(), (0, 1));
    assert_eq!(state(&g).phase, Phase::Hunt);
    let dead = state(&g).seats[1].id;
    assert!(g.mock().take().iter().any(|a|matches!(a,Action::Equip(id,kit,slots) if *id==dead && kit=="lost" && slots.iter().all(|s|!assets::KEY.contains(&s.item.as_str())))));
    let p = state(&g).seats[2].key_at;
    move_to(&mut g, 2, p);
    g.tick(903);
    use_item(&mut g, 2, Kind::Runner.item(), 0);
    aim(&mut g, 2);
    g.tick(904);
    turn_key(&mut g, 2);
    g.tick(964);
    assert_eq!(state(&g).phase, Phase::Escape);
}

#[test]
fn a_spent_key_stays_counted_when_its_owner_dies() {
    let mut g = hunt(3);
    open_together(&mut g, &[1]);
    down(&mut g, 1, 0);
    g.tick(963);
    assert_eq!(state(&g).locks(), (1, 2));
    assert_eq!(state(&g).phase, Phase::Hunt);
}

#[test]
fn the_only_unspent_key_dies_and_the_quota_falls_immediately() {
    let mut g = hunt(3);
    find_keys(&mut g, &[1, 2]);
    aim(&mut g, 1);
    g.tick(902);
    turn_key(&mut g, 1);
    g.tick(962);
    assert_eq!(state(&g).phase, Phase::Hunt);
    down(&mut g, 2, 0);
    g.tick(963);
    assert_eq!(state(&g).locks(), (1, 1));
    assert_eq!(state(&g).phase, Phase::Escape);
}

#[test]
fn a_stranger_cannot_pick_up_or_turn_another_players_key() {
    let mut g = hunt(3);
    let p = state(&g).seats[1].key_at;
    move_to(&mut g, 2, p);
    g.tick(901);
    use_item(&mut g, 2, Kind::Runner.item(), 0);
    assert!(!state(&g).seats[2].found);
    aim(&mut g, 2);
    g.tick(902);
    use_item(&mut g, 2, assets::KEY[1], KEY_SLOT);
    assert!(state(&g).seats[2].opening.is_none());
}

#[test]
fn a_refused_key_can_be_picked_up_from_the_floor_during_a_cooldown() {
    let mut g = hunt(2);
    let seat = state(&g).seats[1].clone();
    use_item(&mut g, 1, Kind::Runner.item(), 0);
    assert!(
        g.mock()
            .take()
            .iter()
            .any(|a| matches!(a, Action::ItemCooldown(..)))
    );
    move_to(&mut g, 1, seat.key_at);
    let click = || {
        InputEvent::BlockUsed(BlockUse {
            player: seat.id,
            pos: BlockPos {
                x: seat.key_at.x.floor() as i32,
                y: seat.key_at.y.floor() as i32 - 1,
                z: seat.key_at.z.floor() as i32,
            },
        })
    };
    g.mock().refuse_next.set(Some(HostError::LimitExceeded));
    g.on_input(click());
    assert!(!state(&g).seats[1].found);
    g.tick(901);
    g.on_input(click());
    g.on_input(click());
    assert!(state(&g).seats[1].has_key());
    let calls = g.mock().take();
    assert_eq!(
        calls
            .iter()
            .filter(|a| matches!(a,
                Action::Message(Some(id), text) if *id == seat.id && text.starts_with("Key found")
            ))
            .count(),
        1
    );
}

#[test]
fn clicks_see_fresh_positions_before_the_tick_callback() {
    let mut g = hunt(2);
    let key = state(&g).seats[1].key_at;
    let start = state(&g).seats[1].pos;
    move_to(&mut g, 1, key);
    g.tick(901);
    move_to(&mut g, 1, start);
    use_item(&mut g, 1, Kind::Runner.item(), 0);
    assert!(!state(&g).seats[1].found);
    move_to(&mut g, 1, key);
    use_item(&mut g, 1, Kind::Runner.item(), 0);
    assert!(state(&g).seats[1].has_key());
    aim(&mut g, 1);
    turn_key(&mut g, 1);
}

#[test]
fn a_returning_player_cannot_teleport_to_a_key_via_the_arrival_tile() {
    let mut g = hunt(2);
    let seat = state(&g).seats[1].clone();
    g.player_left(seat.id);
    g.mock().positions.insert(90, seat.key_at);
    g.player_joined(Player {
        id: 90,
        name: seat.name,
    });
    use_item(&mut g, 1, Kind::Runner.item(), 0);
    g.tick(901);
    assert_eq!(state(&g).seats[1].pos, seat.pos);
    assert!(!state(&g).seats[1].found);
    move_to(&mut g, 1, seat.key_at);
    use_item(&mut g, 1, Kind::Runner.item(), 0);
    assert!(state(&g).seats[1].has_key());
}

#[test]
fn damage_on_the_deadline_cancels_the_lock_even_before_the_hit_event() {
    let mut g = hunt(2);
    find_keys(&mut g, &[1]);
    aim(&mut g, 1);
    g.tick(902);
    turn_key(&mut g, 1);
    let seat = &state(&g).seats[1];
    let (id, mut hp) = (seat.id, seat.hp);
    hp.current -= 1.0;
    g.mock().health.insert(id, hp);
    g.tick(962);
    assert_eq!(state(&g).phase, Phase::Hunt);
    assert!(state(&g).seats[1].opening.is_none());
    assert!(state(&g).seats[1].has_key());
}

#[test]
fn walking_turning_taking_damage_or_using_another_item_interrupts_the_lock() {
    for interrupt in 0..4 {
        let mut g = hunt(2);
        find_keys(&mut g, &[1]);
        aim(&mut g, 1);
        g.tick(902);
        turn_key(&mut g, 1);
        let s = &state(&g).seats[1];
        let (id, at) = (s.id, s.pos);
        match interrupt {
            0 => move_to(
                &mut g,
                1,
                Vec3 {
                    x: at.x + 1.01,
                    ..at
                },
            ),
            1 => {
                g.mock().look.insert(id, Vec3 { z: -1.0, ..SOUTH });
            }
            2 => g.on_input(InputEvent::Hit(HitInfo {
                player: id,
                attacker: None,
                damage: 1.0,
            })),
            _ => use_item(&mut g, 1, Kind::Runner.item(), 0),
        }
        g.tick(903);
        g.tick(962);
        assert!(state(&g).seats[1].opening.is_none());
        assert_eq!(state(&g).locks(), (0, 1));
    }
}

#[test]
fn a_round_started_before_the_roster_includes_the_whole_arrival_batch() {
    let mut g = Game::create(info(&[])).unwrap();
    g.round_started(1);
    g.player_joined(Player {
        id: 1,
        name: "First".into(),
    });
    g.tick(1);
    assert!(g.game().round.is_none());
    for id in 2..=16 {
        g.player_joined(Player {
            id,
            name: format!("Guest{id}"),
        });
    }
    g.tick(2);
    assert!(g.game().round.is_none());
    g.tick(162);
    let r = state(&g);
    assert_eq!(r.seats.len(), 16);
    assert_eq!(r.seats.iter().filter(|s| s.ghost).count(), 2);
    assert_eq!(r.started, 162);
    assert!(
        !g.mock()
            .take()
            .iter()
            .any(|a| matches!(a, Action::Watch(_, true)))
    );
    g.player_joined(Player {
        id: 17,
        name: "Late".into(),
    });
    assert!(g.mock().take().contains(&Action::Watch(17, true)));
}

#[test]
fn each_phase_keeps_or_closes_a_disconnected_seat_and_late_joiners_watch() {
    for phase in [Phase::Hiding, Phase::Hunt, Phase::Escape, Phase::End] {
        let mut g = match phase {
            Phase::Hiding => round(2),
            Phase::Hunt => hunt(2),
            Phase::Escape => escape(2),
            Phase::End => {
                let mut g = escape(2);
                exit(&mut g, 1);
                g.tick(963);
                g
            }
        };
        let seat = state(&g).seats[1].clone();
        let now = state(&g).since.max(10);
        g.player_left(seat.id);
        g.tick(now + 1);
        g.mock().take();
        g.player_joined(Player {
            id: 90,
            name: seat.name,
        });
        let calls = g.mock().take();
        if phase == Phase::End {
            assert!(calls.contains(&Action::Watch(90, true)));
        } else {
            assert_eq!(state(&g).seats[1].id, 90);
            assert_eq!(state(&g).seats[1].kind, seat.kind);
            assert_eq!(state(&g).seats[1].opened, seat.opened);
            assert!(calls.contains(&Action::Teleport(90, seat.pos)));
        }
        g.player_joined(Player {
            id: 91,
            name: "Late".into(),
        });
        assert!(g.mock().take().contains(&Action::Watch(91, true)));
        assert_eq!(state(&g).seats.len(), 2);
        assert_eq!(state(&g).phase, phase);
    }
}

#[test]
fn returning_does_not_refill_the_quiver() {
    let mut g = escape(2);
    for (id, left, now) in [(90, 1, 963), (91, 0, 964)] {
        use_item(&mut g, 1, assets::BOW, 2);
        let seat = state(&g).seats[1].clone();
        g.player_left(seat.id);
        g.mock().positions.insert(id, seat.pos);
        g.player_joined(Player {
            id,
            name: seat.name,
        });
        let actions = g.mock().take();
        let slots = actions
            .iter()
            .find_map(|a| match a {
                Action::Equip(player, _, slots) if *player == id => Some(slots),
                _ => None,
            })
            .unwrap();
        assert_eq!(
            slots
                .iter()
                .find(|s| s.item == assets::ARROW)
                .map_or(0, |s| s.count),
            left
        );
        g.tick(now);
    }
}

#[test]
fn joining_callbacks_share_the_setup_ticks_item_limit() {
    let mut g = just_started(16, &[("ghosts", "1"), ("keys", "carried")]);
    g.tick(1);
    g.mock().take();
    g.tick(2);
    let roster = state(&g).seats.clone();
    for seat in &roster {
        g.player_left(seat.id);
    }
    for seat in roster {
        g.player_joined(Player {
            id: seat.id + 100,
            name: seat.name,
        });
    }
    let locks = g
        .mock()
        .take()
        .iter()
        .filter(|a| matches!(a, Action::LockSlot(..)))
        .count();
    assert!((110..=128).contains(&locks));
}

#[test]
fn a_full_return_keeps_every_key_slot_locked_with_room_for_cooldowns() {
    let mut g = with_options(16, &[("ghosts", "3"), ("keys", "carried")]);
    begin_hunt(&mut g);
    let roster = state(&g).seats.clone();
    for seat in &roster {
        g.player_left(seat.id);
    }
    for seat in &roster {
        g.player_joined(Player {
            id: seat.id + 100,
            name: seat.name.clone(),
        });
    }
    let actions = g.mock().take();
    let locks = actions
        .iter()
        .filter(|a| matches!(a, Action::LockSlot(..)))
        .count();
    let cooldowns = 3 * 4 + 13;
    assert!(locks + cooldowns <= 128);
    for seat in &roster[3..] {
        assert!(actions.contains(&Action::LockSlot(seat.id + 100, KEY_SLOT, true)));
    }
}

#[test]
fn returning_during_a_turn_keeps_the_key_but_cancels_the_turn() {
    let mut g = hunt(2);
    find_keys(&mut g, &[1]);
    aim(&mut g, 1);
    g.tick(902);
    turn_key(&mut g, 1);
    let seat = state(&g).seats[1].clone();
    g.player_left(seat.id);
    g.tick(962);
    g.player_joined(Player {
        id: 90,
        name: seat.name,
    });
    assert!(state(&g).seats[1].has_key());
    assert!(state(&g).seats[1].opening.is_none());
    assert_eq!(state(&g).phase, Phase::Hunt);
}

#[test]
fn two_players_can_choose_a_locksmith_and_escape_with_the_default_key() {
    let mut g = with_options(2, &[("ghosts", "3")]);
    assert!(state(&g).seats[1].has_key());
    assert!(!state(&g).seats[0].has_key());
    let k = Kind::Locksmith;
    use_item(&mut g, 1, k.item(), k as u8);
    aim(&mut g, 1);
    g.tick(900);
    assert_eq!(state(&g).seats[0].hp.maximum, 28.0);
    turn_key(&mut g, 1);
    g.tick(929);
    assert_eq!(state(&g).phase, Phase::Hunt);
    g.tick(930);
    assert_eq!(state(&g).phase, Phase::Escape);
    exit(&mut g, 1);
    g.tick(931);
    won(&mut g, Verdict::Out, "haunted");
}

#[test]
fn all_three_ghosts_lose_sight_during_hiding_even_after_rejoining() {
    let mut g = with_options(
        16,
        &[
            ("ghosts", "3"),
            ("choice_seconds", "20"),
            ("hide_seconds", "20"),
        ],
    );
    let ghost = state(&g).seats[0].clone();
    g.player_left(ghost.id);
    g.player_joined(Player {
        id: 90,
        name: ghost.name,
    });
    let join = g.mock().take();
    for seat in &state(&g).seats[3..] {
        assert!(join.contains(&Action::Hide(seat.id, Some(90), true)));
    }
    g.tick(400);
    let hunt = g.mock().take();
    assert!(hunt.len() <= 64);
    assert_eq!(state(&g).phase, Phase::Hunt);
    for ghost in &state(&g).seats[..3] {
        for seat in &state(&g).seats[3..] {
            assert!(hunt.contains(&Action::Hide(seat.id, Some(ghost.id), false)));
            assert!(seat.kind.is_some());
        }
    }
}

#[test]
fn sixteen_players_draw_balanced_colours_distinct_keys_and_shared_plates() {
    let mut g = hunt(16);
    let replay = hunt(16);
    let seats = &state(&g).seats;
    assert_eq!(seats.iter().filter(|s| s.ghost).count(), 2);
    assert_eq!(seats[0].hp.maximum, 132.0);
    assert_eq!(state(&g).locks(), (0, 12));
    let mut counts = [0; 4];
    for (i, s) in seats.iter().enumerate() {
        let other = &state(&replay).seats[i];
        assert_eq!(
            (s.id, s.key_at, s.lock_at),
            (other.id, other.key_at, other.lock_at)
        );
        if s.ghost {
            continue;
        }
        counts[s.colour] += 1;
        for previous in seats[2..i].iter() {
            assert_ne!(s.key_at, previous.key_at);
            assert_eq!(s.colour == previous.colour, s.lock_at == previous.lock_at);
        }
    }
    assert_eq!(counts, [4, 4, 3, 3]);
    open_together(&mut g, &(2..16).collect::<Vec<_>>());
    assert_eq!(state(&g).locks(), (14, 12));
    assert_eq!(state(&g).phase, Phase::Escape);
}

#[test]
fn weighted_draw_remembers_who_waited_between_rounds() {
    let mut g = round(4);
    for n in 2..12 {
        let old = g.game().history.clone();
        let ghost = state(&g).seats[0].name.clone();
        assert_eq!(old[&ghost], 0);
        g.round_ended(n - 1, atoll_game_sdk::RoundOutcome::Aborted);
        g.round_started(n);
        for s in &state(&g).seats {
            assert_eq!(
                g.game().history[&s.name],
                if s.ghost { 0 } else { old[&s.name] + 1 }
            );
        }
    }
}

#[test]
fn scoreboard_names_must_fit_the_host_and_keep_the_five_counts_separate() {
    let create = |names| Game::create(info(&[("scoreboard", names)]));
    assert!(create("found opened out caught fell").is_ok());
    assert!(create("found opened out caught caught").is_err());
    assert!(create("found opened out caught").is_err());
    assert!(create("found opened out caught Fell").is_err());
}

#[test]
fn an_invalid_map_is_rejected_before_play() {
    let mut bad = info(&[]);
    bad.settings.retain(|s| s.key != "lock");
    assert!(Game::create(bad).is_err());
}

#[test]
fn the_screen_only_prompts_for_available_actions() {
    let mut g = with_options(3, &[("keys", "carried"), ("quota", "50")]);
    use_item(&mut g, 1, Kind::Locksmith.item(), Kind::Locksmith as u8);
    g.tick(20);
    g.tick(21);
    let hiding = g.mock().take();
    assert!(
        hiding
            .iter()
            .any(|a| matches!(a,Action::ActionBar(_, text) if text.contains("Locksmith")))
    );
    assert!(
        !hiding
            .iter()
            .any(|a| matches!(a,Action::ActionBar(_, text) if text.contains("ready")))
    );
    aim(&mut g, 2);
    begin_hunt(&mut g);
    turn_key(&mut g, 2);
    g.tick(960);
    assert_eq!(state(&g).phase, Phase::Escape);
    use_item(&mut g, 1, Kind::Locksmith.item(), 0);
    g.tick(961);
    let calls = g.mock().take();
    assert!(!calls.iter().any(|a| matches!(a, Action::ItemCooldown(..))));
    assert!(
        calls
            .iter()
            .any(|a| matches!(a, Action::ActionBar(_, text) if text.contains("garden gate")))
    );
    down(&mut g, 0, 1);
    assert!(
        !g.mock()
            .take()
            .iter()
            .any(|a| matches!(a, Action::Message(_, text) if text.contains("knock")))
    );
}

#[test]
fn each_side_gets_instructions_and_a_catch_finishes_before_the_verdict() {
    let mut g = just_started(2, &[("end_seconds", "4")]);
    let ghost = state(&g).seats[0].id;
    let haunted = state(&g).seats[1].id;
    g.tick(1);
    let start = g.mock().take();
    assert!(
        start
            .iter()
            .any(|a| matches!(a, Action::Title(Some(id), Some(card))
        if *id == ghost && card.text == "Ghost" && card.subtitle.contains("slot 1")))
    );
    assert!(
        start
            .iter()
            .any(|a| matches!(a, Action::Title(Some(id), Some(card))
        if *id == haunted && card.text.contains("lock") && card.subtitle.contains("1–6")))
    );
    assert!(
        start
            .iter()
            .any(|a| matches!(a, Action::Message(Some(id), text)
        if *id == haunted && text.contains("At zero") && text.contains("slot 9")))
    );
    assert!(start.iter().any(|a| matches!(a, Action::Message(Some(id), text)
        if *id == haunted && text == "1 Runner · Dash   2 Shade · Vanish   3 Medium · Sense   4 Locksmith · Trail   5 Medic · Mend   6 Trapper · Snare")));
    g.tick(120);
    g.tick(121);
    let hints = g.mock().take();
    for seat in [ghost, haunted] {
        assert!(
            hints
                .iter()
                .any(|a| matches!(a, Action::ActionBar(Some(id), text)
            if *id == seat && text.contains("/pictures off")))
        );
    }
    begin_hunt(&mut g);
    down(&mut g, 1, 0);
    g.tick(901);
    g.tick(920);
    let before = g.mock().take();
    assert!(
        before
            .iter()
            .any(|a| matches!(a, Action::Picture(Some(id), _, _, 16) if *id == haunted))
    );
    assert!(!before.iter().any(|a| matches!(a, Action::Title(None, _))));
    g.tick(921);
    g.tick(980);
    let shown = g.mock().take();
    assert_eq!(
        shown
            .iter()
            .filter(|a| matches!(a, Action::Title(None, Some(card))
        if card.text == "The ghosts win" && card.stay >= 60))
            .count(),
        1
    );
    assert!(!shown.contains(&Action::FinishRound));
    g.tick(981);
    assert_eq!(g.mock().take(), [Action::FinishRound]);
}

#[test]
fn a_catch_has_one_private_scare_and_respects_the_switch() {
    for face in [false, true] {
        let mut g = with_options(3, &[("face", if face { "true" } else { "false" })]);
        begin_hunt(&mut g);
        let id = state(&g).seats[1].id;
        down(&mut g, 1, 0);
        down(&mut g, 1, 0);
        let calls = g.mock().take();
        assert_eq!(
            calls
                .iter()
                .filter(|a| matches!(a,Action::Picture(Some(p), hud, text, 16) if *p==id && hud == assets::CAUGHT && text == "Caught"))
                .count(),
            usize::from(face)
        );
        assert_eq!(calls.iter().filter(|a|matches!(a,Action::Sound(Some(p),clip) if *p==id && clip.name==assets::SCREAM)).count(),usize::from(face));
        assert!(calls.contains(&Action::Watch(id, true)));
        assert!(!calls.contains(&Action::Hide(id, None, true)));
    }
}

#[test]
fn a_lost_soul_knocks_at_its_own_position_once_per_gesture_and_cooldown() {
    let mut g = hunt(3);
    down(&mut g, 1, 0);
    let id = state(&g).seats[1].id;
    assert!(g.mock().take().iter().any(|a| matches!(a,
        Action::Message(Some(player), text) if *player == id && text.contains("knock"))));
    let floor = Vec3 {
        x: 0.0,
        y: -1.0,
        z: 0.0,
    };
    let pos = Vec3 {
        x: 1.5,
        y: 65.0,
        z: 8.5,
    };
    move_to(&mut g, 1, pos);
    g.mock().look.insert(id, floor);
    for now in [901, 920, 921, 922, 1322] {
        g.tick(now);
    }
    let knocks = |game: &mut Game| {
        game.mock().take().iter().filter(|a|matches!(a,Action::Sound(None,clip) if clip.name==assets::RAP && clip.at==Some(pos))).count()
    };
    assert_eq!(knocks(&mut g), 1);
    g.mock().look.insert(id, SOUTH);
    g.tick(1323);
    g.mock().look.insert(id, floor);
    g.tick(1324);
    g.tick(1344);
    assert_eq!(knocks(&mut g), 1);
}

#[test]
fn a_full_house_stays_in_budget_through_the_lamp_wave_and_mass_escape() {
    let mut g = with_options(16, &[("ghosts", "1"), ("keys", "carried")]);
    for i in 1..16 {
        aim(&mut g, i);
    }
    for now in 11..=900 {
        g.tick(now);
        let calls = g.mock().take();
        assert!(calls.len() <= 64, "tick {now}");
        let samples: u16 = calls
            .iter()
            .filter_map(|a| match a {
                Action::Particles(_, d) => Some(d.count),
                _ => None,
            })
            .sum();
        assert!(samples <= 128);
    }
    for i in 1..16 {
        turn_key(&mut g, i);
    }
    g.mock().take();
    // Advance all the turns in one observation, including the fast ones.
    g.tick(960);
    let lights = g.mock().take();
    assert_eq!(state(&g).phase, Phase::Escape);
    assert!(lights.contains(&Action::Sky(18_000, atoll_game_sdk::Weather::Clear)));
    // Raw scoreboard writes are not recorded by the native mock.
    assert!(lights.len() + 15 <= 64);
    for i in 1..16 {
        exit(&mut g, i);
    }
    g.tick(961);
    let end = g.mock().take();
    assert!(end.len() + 15 <= 64);
    assert_eq!(state(&g).verdict, Some(Verdict::Out));
    let mut watched = std::collections::BTreeSet::new();
    let mut batch = end;
    for tick in 962..=964 {
        let mut count = 0;
        for action in batch {
            if let Action::Watch(id, true) = action {
                assert!(watched.insert(id));
                count += 1;
            }
        }
        assert!(count <= 6);
        g.tick(tick);
        batch = g.mock().take();
    }
    assert_eq!(watched.len(), 15);
    assert!(!state(&g).seats.iter().any(|s| s.pending_body));
}

fn released_house() -> Game {
    let mut g = just_started(2, &[]);
    let id = |n: usize| format!("cnt_{n:026}");
    g.mock().items.insert(assets::HEAD.into(), id(99));
    for (i, (_, key)) in assets::ITEMS.iter().enumerate() {
        g.mock().items.insert((*key).into(), id(i + 1));
    }
    g.tick(1);
    g
}

#[test]
fn a_released_mask_key_and_dash_keep_their_ids_after_returning() {
    let mut g = released_house();
    let id = |n: usize| format!("cnt_{n:026}");
    let ghost = state(&g).seats[0].id;
    let actions = g.mock().take();
    assert!(
        actions
            .iter()
            .any(|a| matches!(a, Action::Equip(p, _, stacks) if *p == ghost
        && stacks.iter().any(|s| s.slot == 39 && s.item == id(99))
        && stacks.iter().any(|s| s.slot == 0 && s.item == id(5))))
    );
    assert!(actions.contains(&Action::LockSlot(ghost, 39, true)));
    assert!(actions.contains(&Action::Effect(
        ghost,
        atoll_game_sdk::Status::Invisibility,
        72_000,
        1
    )));
    use_item(&mut g, 1, Kind::Runner.item(), 0);
    assert!(state(&g).seats[1].kind.is_none());
    use_item(&mut g, 1, &id(8), 0);
    assert_eq!(state(&g).seats[1].kind, Some(Kind::Runner));
    g.tick(900);
    g.tick(901);
    use_item(&mut g, 1, &id(8), 0);
    let seat = state(&g).seats[1].clone();
    g.player_left(seat.id);
    g.player_joined(Player {
        id: 90,
        name: seat.name,
    });
    let actions = g.mock().take();
    assert!(
        actions
            .iter()
            .any(|a| matches!(a, Action::ItemCooldown(90, item, _) if item == &id(8)))
    );
    assert!(
        actions
            .iter()
            .any(|a| matches!(a, Action::Equip(90, _, stacks)
        if stacks.iter().any(|s| s.slot == u32::from(KEY_SLOT) && s.item == id(1))))
    );
    g.mock().look.insert(90, SOUTH);
    aim(&mut g, 1);
    g.tick(903);
    use_item(&mut g, 1, &id(1), KEY_SLOT);
    assert!(state(&g).seats[1].opening.is_some());
}

#[test]
fn an_incomplete_release_keeps_the_ghost_visible_and_the_original_kits_playable() {
    let mut g = just_started(2, &[]);
    g.mock()
        .items
        .insert(assets::HEAD.into(), format!("cnt_{:026}", 1));
    g.tick(1);
    assert!(!g.game().gear.released());
    assert!(
        !g.mock()
            .take()
            .iter()
            .any(|a| matches!(a, Action::LockSlot(_, 39, _)))
    );
    begin_hunt(&mut g);
    aim(&mut g, 1);
    turn_key(&mut g, 1);
}

#[test]
fn a_nearby_lock_glints_on_the_viewers_side_of_the_copper() {
    let mut g = with_options(2, &[]);
    begin_hunt(&mut g);
    let seat = state(&g).seats[1].clone();
    g.tick(901);
    assert!(
        !g.mock()
            .take()
            .iter()
            .any(|a| matches!(a, Action::Particles(Some(id), _) if *id == seat.id))
    );
    aim(&mut g, 1);
    g.tick(906);
    assert!(g.mock().take().iter().any(|a| matches!(a, Action::Particles(Some(id), dust)
        if *id == seat.id && dust.start.z < seat.lock_at.z - 0.5 && dust.start.y == seat.lock_at.y)));
}

#[test]
fn the_house_whispers_before_the_hunt_and_the_loop_stops_at_the_lights() {
    let mut g = released_house();
    let listener = state(&g).seats[1].id;
    g.tick(100);
    assert!(
        g.mock()
            .take()
            .iter()
            .any(|a| matches!(a, Action::Sound(None, clip)
        if clip.name == assets::sound(assets::BEHIND[3], true)))
    );
    g.tick(280);
    assert!(
        g.mock()
            .take()
            .iter()
            .any(|a| matches!(a, Action::Sound(Some(id), clip)
        if *id == listener && clip.name == assets::sound(assets::BEHIND[0], true)
        && clip.at.is_some_and(|p| p.z < state(&g).seats[1].pos.z)))
    );
    g.tick(900);
    for now in [901, 1140, 1141] {
        g.tick(now);
        assert_eq!(
            g.mock()
                .take()
                .iter()
                .any(|a| matches!(a, Action::Sound(None, clip)
            if clip.name == assets::HUNT && clip.pitch == 1.0)),
            now != 1140
        );
    }
    aim(&mut g, 1);
    use_item(&mut g, 1, &format!("cnt_{:026}", 1), KEY_SLOT);
    g.tick(1201);
    assert_eq!(state(&g).phase, Phase::Escape);
    let calls = g.mock().take();
    assert!(
        calls
            .iter()
            .any(|a| matches!(a, Action::StopSound(None, Some(name), _) if name == assets::HUNT))
    );
    for cue in [assets::LOCK, assets::CLOCK] {
        assert!(calls.iter().any(
            |a| matches!(a, Action::Sound(None, clip) if clip.name == assets::sound(cue, true))
        ));
    }
}

#[test]
fn the_next_turn_needs_a_different_key_and_another_plate() {
    for mode in ["hidden", "carried"] {
        let mut g = with_options(2, &[("turns", "0"), ("keys", mode)]);
        begin_hunt(&mut g);
        let mut plates = Vec::new();
        let mut keys = Vec::new();
        for turn in 0..3 {
            let at = 901 + turn * 70;
            let seat = &state(&g).seats[1];
            assert_eq!(seat.has_key(), mode == "carried");
            assert!(!plates.contains(&seat.lock_at));
            assert!(!keys.contains(&seat.key_at));
            plates.push(seat.lock_at);
            keys.push(seat.key_at);
            if mode == "hidden" {
                move_to(&mut g, 1, keys[turn as usize]);
                g.tick(at);
                use_item(&mut g, 1, Kind::Runner.item(), 0);
            }
            aim(&mut g, 1);
            g.tick(at + 1);
            turn_key(&mut g, 1);
            g.tick(at + 61);
            assert_eq!(state(&g).locks(), (turn as usize + 1, 3));
        }
        assert_eq!(state(&g).phase, Phase::Escape);
    }
}

#[test]
fn death_keeps_completed_turns_but_removes_unreachable_ones() {
    let mut g = with_options(3, &[("turns", "3"), ("keys", "hidden")]);
    begin_hunt(&mut g);
    open_together(&mut g, &[1, 2]);
    assert_eq!(state(&g).locks(), (2, 5));
    down(&mut g, 1, 0);
    assert_eq!(state(&g).locks(), (2, 4));
}

#[test]
fn solo_starts_within_five_seconds_with_one_real_seat_and_three_turns() {
    let mut g = Game::create(info(&[("turns", "0")])).unwrap();
    g.player_joined(Player {
        id: 1,
        name: "First".into(),
    });
    g.round_started(1);
    g.tick(59);
    assert!(g.game().round.is_none());
    assert!(
        g.mock()
            .take()
            .iter()
            .any(|a| matches!(a, Action::Message(Some(1), line) if line.contains("3 seconds")))
    );
    g.tick(60);
    g.tick(61);
    let r = state(&g);
    assert_eq!(r.seats.len(), 1);
    assert!(r.hunter.is_some() && !r.seats[0].ghost);
    assert_eq!(r.locks(), (0, 3));
    let calls = g.mock().take();
    let first = calls
        .iter()
        .find_map(|a| match a {
            Action::Title(_, Some(card)) => Some(card),
            _ => None,
        })
        .unwrap();
    assert_eq!(first.text, "You are alone");
    assert_eq!(first.subtitle, "The house is not");
    assert!(
        calls
            .iter()
            .any(|a| matches!(a, Action::BossBar(None, _, Some(bar))
        if bar.text == "Hunt starts in 0:45 · Turns 0/3"))
    );
    g.tick(80);
    assert!(
        g.mock()
            .take()
            .iter()
            .any(|a| matches!(a, Action::ActionBar(Some(1), line)
        if line.contains("4 shows the way")))
    );
    g.player_joined(Player {
        id: 2,
        name: "Late".into(),
    });
    assert!(g.mock().take().contains(&Action::Watch(2, true)));
    g.player_left(1);
    g.tick(120);
    g.player_joined(Player {
        id: 3,
        name: "First".into(),
    });
    assert_eq!(state(&g).seat(3), Some(0));
    assert!(state(&g).hunter.is_some());
}

#[test]
fn the_host_can_require_a_human_or_let_all_sixteen_work_together() {
    let mut g = just_started(1, &[("house", "0")]);
    g.tick(201);
    assert!(g.game().round.is_none());
    g.player_joined(Player {
        id: 2,
        name: "Second".into(),
    });
    g.tick(202);
    assert!(state(&g).hunter.is_none());
    assert!(state(&g).seats[0].ghost);

    let mut g = with_options(16, &[("house", "2"), ("turns", "0")]);
    assert!(state(&g).seats.iter().all(|s| !s.ghost && s.equipped));
    assert_eq!(state(&g).locks(), (0, 39));
    begin_hunt(&mut g);
    for now in 901..=1240 {
        g.tick(now);
        let calls = g.mock().take();
        let samples = calls
            .iter()
            .filter_map(|a| match a {
                Action::Particles(_, d) => Some(d.count),
                _ => None,
            })
            .sum::<u16>();
        assert!(samples <= 128 && calls.len() <= 64, "{now}: {calls:?}");
    }
    g.tick(8100);
    won(&mut g, Verdict::HuntOver, "ghost");
}

fn house_hunt(kind: Kind) -> Game {
    let mut g = just_started(1, &[("hide_seconds", "35")]);
    g.tick(100);
    let start = state(&g).seats[0].pos;
    move_to(&mut g, 0, start);
    g.tick(101);
    use_item(&mut g, 0, kind.item(), kind as u8);
    g.tick(800);
    g.tick(1001);
    assert_eq!(state(&g).phase, Phase::Hunt);
    g.mock().take();
    g
}

fn presence(g: &Game) -> Option<Vec3> {
    state(g).hunter.as_ref().and_then(|h| h.at)
}

#[test]
fn three_touches_use_the_same_catch_without_a_killer() {
    let mut g = house_hunt(Kind::Runner);
    let mut now = 1200;
    for damage in 1..=3 {
        let at = presence(&g).unwrap();
        move_to(&mut g, 0, at);
        // Ten ticks to turn, then eight consecutive ticks of contact.
        for t in now..now + 18 {
            g.tick(t);
        }
        let calls = g.mock().take();
        assert_eq!(
            calls
                .iter()
                .filter(|a| matches!(a,Action::Sound(Some(1),clip) if clip.name==assets::SCREAM))
                .count(),
            1
        );
        assert!(presence(&g).is_none());
        if damage == 3 {
            assert!(calls.contains(&Action::Watch(1, true)));
            assert!(!calls.iter().any(|a| matches!(a,
                Action::Message(Some(1), text) if text.contains("knock"))));
            assert!(
                calls
                    .iter()
                    .any(|a| matches!(a, Action::Picture(Some(1), ..)))
            );
            assert_eq!(state(&g).verdict, Some(Verdict::HauntedDead));
            assert_eq!(state(&g).seats[0].kills, 0);
        } else {
            assert_eq!(state(&g).seats[0].hp.current, (20 - damage * 7) as f32);
            assert!(calls.contains(&Action::Effect(1, atoll_game_sdk::Status::Darkness, 40, 1)));
            assert!(calls.iter().any(|a| matches!(a, Action::Push(1, _))));
            move_to(
                &mut g,
                0,
                Vec3 {
                    x: 48.,
                    y: 64.,
                    z: 10.,
                },
            );
            now += 257;
            g.tick(now - 1);
            assert!(presence(&g).is_none());
            g.tick(now);
            now += 1;
        }
    }
}

#[test]
fn disabling_the_capture_scare_also_applies_to_the_house() {
    let mut g = just_started(1, &[("face", "false"), ("touch_damage", "20")]);
    g.tick(60);
    let at = state(&g).seats[0].pos;
    move_to(&mut g, 0, at);
    g.tick(61);
    g.tick(960);
    g.tick(1160);
    let ghost = presence(&g).unwrap();
    move_to(&mut g, 0, ghost);
    g.mock().take();
    for tick in 1161..1179 {
        g.tick(tick);
    }
    let calls = g.mock().take();
    assert_eq!(state(&g).verdict, Some(Verdict::HauntedDead));
    assert!(calls.contains(&Action::Watch(1, true)));
    assert!(!calls.iter().any(|a| matches!(a, Action::Picture(..))));
    assert!(
        !calls
            .iter()
            .any(|a| matches!(a, Action::Sound(_, clip) if clip.name == assets::SCREAM))
    );
}

#[test]
fn the_wall_knocks_privately_and_occludes_the_dust() {
    let mut g = house_hunt(Kind::Medium);
    let at = presence(&g).unwrap();
    move_to(&mut g, 0, Vec3 { x: at.x + 3., ..at });
    g.mock().obstructed = true;
    g.tick(1002);
    let calls = g.mock().take();
    assert!(calls.iter().any(|a| matches!(a, Action::Sound(Some(1), sound) if sound.name == assets::RAP && sound.at.is_some())));
    assert!(
        !calls
            .iter()
            .any(|a| matches!(a, Action::Particles(_, d) if d.color == 0xd4eff2))
    );
    for tick in 1003..=1022 {
        g.tick(tick);
        let knocks = g.mock().take().into_iter()
            .filter(|a| matches!(a, Action::Sound(Some(1), sound) if sound.name == assets::RAP && sound.at.is_some()))
            .count();
        assert_eq!(knocks, usize::from(tick == 1022));
    }
    g.mock().obstructed = false;
    use_item(&mut g, 0, Kind::Medium.item(), 0);
    g.tick(1023);
    let calls = g.mock().take();
    assert!(
        calls
            .iter()
            .any(|a| matches!(a, Action::Particles(Some(1), d) if d.color == 0xd4eff2))
    );
    assert!(super::abilities::status(&state(&g).seats[0], 1023).contains("blocks"));
}

#[test]
fn a_real_death_waits_for_respawn_and_never_credits_a_second_kill() {
    for protected in [true, false] {
        let mut g = round(3);
        if !protected {
            begin_hunt(&mut g);
        }
        let now = if protected { 11 } else { 901 };
        let s = &state(&g).seats[1];
        let (id, mut hp, place) = (s.id, s.hp, s.pos);
        hp.current = 0.0;
        g.mock().health.insert(id, hp);
        down(&mut g, 1, 0);
        down(&mut g, 1, 0);
        g.tick(now);
        assert!(state(&g).seats[1].pending_body);
        assert!(!state(&g).seats[1].active());
        assert!(!g.mock().take().iter().any(|a| matches!(
            a,
            Action::Watch(..) | Action::Revive(..) | Action::SetHealth(..)
        )));
        hp.current = hp.maximum;
        g.mock().health.insert(id, hp);
        g.tick(now + 1);
        let calls = g.mock().take();
        assert!(!state(&g).seats[1].pending_body);
        if protected {
            assert!(calls.contains(&Action::Revive(id, place)));
            assert!(state(&g).seats[1].active());
            assert_eq!(state(&g).seats[0].kills, 0);
        } else {
            assert!(calls.contains(&Action::Watch(id, true)));
            assert_eq!(state(&g).seats[1].life, Life::Dead);
            assert_eq!(state(&g).seats[0].kills, 1);
        }
        g.tick(now + 2);
        assert!(
            !g.mock()
                .take()
                .iter()
                .any(|a| matches!(a, Action::Watch(..) | Action::Revive(..)))
        );
    }
}

#[test]
fn a_close_viewer_does_not_starve_every_fourth_person_of_dust() {
    let mut g = with_options(16, &[("house", "2")]);
    begin_hunt(&mut g);
    g.tick(1100);
    let at = presence(&g).unwrap();
    let mut viewers = std::collections::BTreeSet::new();
    for i in 0..16 {
        let x = if i == 0 { at.x } else { at.x + 3.0 };
        move_to(&mut g, i, Vec3 { x, ..at });
    }
    for now in 1101..1117 {
        g.tick(now);
        let mut draws = 0;
        for action in g.mock().take() {
            if let Action::Particles(Some(id), dust) = action
                && dust.color == 0xd4eff2
            {
                viewers.insert(id);
                draws += 1;
            }
        }
        assert!(draws <= 4);
    }
    assert_eq!(viewers.len(), 16);
}

#[test]
fn solo_search_hints_follow_the_players_storey() {
    let mut g = house_hunt(Kind::Locksmith);
    for (tick, y, hint) in [
        (1020, 58., "Go up"),
        (1040, 64., "Search this floor"),
        (1060, 69., "Go down"),
    ] {
        move_to(&mut g, 0, Vec3 { x: 0., y, z: 0. });
        g.tick(tick);
        assert!(g.mock().take().iter().any(|a| matches!(a,
            Action::ActionBar(Some(1), line) if line.contains(hint))));
    }
}

#[test]
fn the_house_cannot_track_two_different_routes_while_the_shade_is_hidden() {
    let mut left = house_hunt(Kind::Shade);
    let mut right = house_hunt(Kind::Shade);
    for g in [&mut left, &mut right] {
        use_item(g, 0, Kind::Shade.item(), 0);
        g.mock().motion.insert(1, (false, true, 0));
    }
    for now in 1002..=1111 {
        let at = presence(&left).unwrap();
        for (g, dx) in [(&mut left, -3.), (&mut right, 3.)] {
            move_to(g, 0, Vec3 { x: at.x + dx, ..at });
            g.tick(now);
            g.mock().take();
        }
        if now < 1111 {
            assert_eq!(presence(&left), presence(&right));
        } else {
            assert!(presence(&left).unwrap().x < at.x);
            assert!(presence(&right).unwrap().x > at.x);
        }
    }
}

#[test]
fn a_trapper_can_pin_the_house_then_leave_the_snare() {
    let mut g = house_hunt(Kind::Trapper);
    let at = presence(&g).unwrap();
    move_to(&mut g, 0, at);
    use_item(&mut g, 0, Kind::Trapper.item(), 0);
    move_to(&mut g, 0, Vec3 { x: at.x + 5., ..at });
    for now in 1002..1062 {
        g.tick(now);
        assert_eq!(presence(&g), Some(at));
    }
    g.tick(1062);
    assert_eq!(presence(&g), Some(at));
    g.tick(1072);
    assert!(presence(&g).unwrap().x > at.x);
}

#[test]
fn an_aimed_swing_or_arrow_can_only_banish_in_the_open_after_lights_on() {
    for arrow in [false, true] {
        let mut g = house_hunt(Kind::Runner);
        let at = presence(&g).unwrap();
        g.mock().motion.insert(1, (false, false, 1));
        g.mock().arrow_crossed = true;
        aim(&mut g, 0);
        g.tick(1002);
        assert!(presence(&g).is_some());
        turn_key(&mut g, 0);
        g.tick(1062);
        assert_eq!(state(&g).phase, Phase::Escape);
        g.mock().arrow_crossed = arrow;
        g.mock().obstructed = true;
        g.mock().motion.insert(1, (false, false, 2));
        move_to(
            &mut g,
            0,
            Vec3 {
                z: at.z - 1.5,
                ..at
            },
        );
        g.tick(1063);
        let near = presence(&g).unwrap();
        g.mock().obstructed = false;
        g.mock()
            .motion
            .insert(1, (false, false, if arrow { 2 } else { 3 }));
        move_to(
            &mut g,
            0,
            Vec3 {
                z: near.z - 1.5,
                ..near
            },
        );
        g.mock().take();
        g.tick(1064);
        assert!(presence(&g).is_none());
        assert!(g.mock().take().contains(&Action::RemoveProp(0)));
        move_to(
            &mut g,
            0,
            Vec3 {
                x: 48.,
                y: 64.,
                z: 10.,
            },
        );
        g.tick(1363);
        assert!(presence(&g).is_none());
        assert!(
            !g.mock()
                .take()
                .iter()
                .any(|a| matches!(a, Action::ShowProp(..)))
        );
        g.tick(1364);
        assert!(presence(&g).is_some());
        assert!(
            g.mock()
                .take()
                .iter()
                .any(|a| matches!(a, Action::ShowProp(0, None, _)))
        );
        assert_eq!(state(&g).phase, Phase::Escape);
    }
}

#[test]
fn the_room_face_glints_from_the_side_but_never_through_the_panel() {
    let mut g = with_options(2, &[]);
    begin_hunt(&mut g);
    let s = state(&g).seats[1].clone();
    assert_eq!(s.lock_face, Some([0., -1.]));
    let at = s.lock_at;
    move_to(
        &mut g,
        1,
        Vec3 {
            x: at.x - 2.,
            y: at.y - 1.5,
            z: at.z - 1.,
        },
    );
    g.tick(901);
    assert!(
        g.mock()
            .take()
            .iter()
            .any(|a| matches!(a, Action::Particles(Some(id), dust)
        if *id == s.id && dust.start.x == at.x && dust.start.z < at.z - 0.5))
    );
    move_to(
        &mut g,
        1,
        Vec3 {
            y: at.y - 1.5,
            z: at.z + 2.,
            ..at
        },
    );
    g.mock().look.insert(s.id, Vec3 { z: -1., ..SOUTH });
    g.tick(906);
    use_item(&mut g, 1, assets::KEY[s.colour], KEY_SLOT);
    assert!(state(&g).seats[1].opening.is_none());
    assert!(
        !g.mock()
            .take()
            .iter()
            .any(|a| matches!(a, Action::Particles(Some(id), dust)
        if *id == s.id && dust.color == super::rules::COLOURS[s.colour].1))
    );
}

#[test]
fn a_shelf_hides_the_key_and_a_door_interrupts_the_turn() {
    let mut g = hunt(2);
    let s = state(&g).seats[1].clone();
    move_to(
        &mut g,
        1,
        Vec3 {
            x: s.key_at.x - 2.,
            ..s.key_at
        },
    );
    g.mock().obstructed = true;
    g.tick(901);
    use_item(&mut g, 1, Kind::Runner.item(), 0);
    assert!(!state(&g).seats[1].found);
    assert!(
        !g.mock()
            .take()
            .iter()
            .any(|a| matches!(a, Action::ActionBar(_, line)
        if line.contains("Key nearby")))
    );
    g.mock().obstructed = false;
    use_item(&mut g, 1, Kind::Runner.item(), 0);
    aim(&mut g, 1);
    g.tick(902);
    turn_key(&mut g, 1);
    g.mock().obstructed = true;
    g.tick(961);
    g.mock().obstructed = false;
    g.tick(962);
    assert!(state(&g).seats[1].opening.is_none());
    assert_eq!(state(&g).seats[1].completed, 0);
}

#[test]
fn a_turn_must_finish_before_the_bell() {
    for late in [false, true] {
        let mut g = with_options(2, &[]);
        begin_hunt(&mut g);
        let due = state(&g).deadline - u64::from(!late);
        let id = state(&g).seats[1].id;
        aim(&mut g, 1);
        g.tick(due - 60);
        turn_key(&mut g, 1);
        g.mock().take();
        g.tick(due);
        let calls = g.mock().take();
        assert_eq!(state(&g).seats[1].completed, usize::from(!late));
        assert_eq!(
            state(&g).phase,
            if late { Phase::End } else { Phase::Escape }
        );
        assert_eq!(
            calls.iter().any(|a| matches!(a, Action::Sound(_, sound)
            if sound.name == assets::LOCK)),
            !late
        );
        assert_eq!(
            calls.iter().any(|a| matches!(a, Action::Sound(_, sound)
            if sound.name == assets::SLAM)),
            late
        );
        assert_eq!(
            calls
                .iter()
                .any(|a| matches!(a, Action::Message(Some(p), text)
            if *p == id && text.contains("Too late"))),
            late
        );
    }
}

#[test]
fn late_arrivals_only_hear_about_watching_after_the_host_switches_them() {
    let mut g = hunt(10);
    for id in 11..=16 {
        g.mock().refuse_next.set(Some(HostError::LimitExceeded));
        g.player_joined(Player {
            id,
            name: format!("Late{id}"),
        });
    }
    assert!(g.mock().take().is_empty());
    g.player_left(16);
    let mut confirmed = Vec::new();
    for tick in 901..=904 {
        g.tick(tick);
        let mut switched = Vec::new();
        for call in g.mock().take() {
            match call {
                Action::Watch(id, true) => switched.push(id),
                Action::Message(Some(id), line) if line.contains("can watch") => {
                    assert!(switched.contains(&id));
                    confirmed.push(id);
                }
                Action::Hide(_, None, true) => panic!("a watcher was hidden twice"),
                _ => {}
            }
        }
    }
    assert_eq!(confirmed, [11, 12, 13, 14, 15]);
}

#[test]
fn a_caught_player_learns_to_knock_only_after_the_watcher_switch() {
    let mut g = hunt(3);
    let id = state(&g).seats[1].id;
    g.mock().refuse_next.set(Some(HostError::LimitExceeded));
    down(&mut g, 1, 0);
    assert!(
        !g.mock()
            .take()
            .iter()
            .any(|a| matches!(a, Action::Message(Some(p), text)
        if *p == id && text.contains("knock")))
    );
    g.tick(901);
    let calls = g.mock().take();
    assert!(calls.contains(&Action::Watch(id, true)));
    assert!(
        calls
            .iter()
            .any(|a| matches!(a, Action::Message(Some(p), text)
        if *p == id && text.contains("knock")))
    );
}

#[test]
fn the_clock_settles_absent_seats_even_during_the_reconnect_window() {
    for escape_phase in [false, true] {
        for ghost in [false, true] {
            let mut g = if escape_phase { escape(2) } else { hunt(2) };
            let end = state(&g).deadline;
            g.tick(end - 200);
            let i = usize::from(!ghost);
            g.player_left(state(&g).seats[i].id);
            g.tick(end - 1);
            assert!(state(&g).verdict.is_none());
            g.tick(end);
            assert_eq!(state(&g).seats[i].life, Life::Left);
            if ghost {
                won(&mut g, Verdict::GhostsGone, "haunted");
            } else {
                won(&mut g, Verdict::HauntedGone, "ghost");
            }
        }
    }
}

#[test]
fn returning_before_the_hunt_deadline_still_counts() {
    let mut g = hunt(2);
    let ghost = state(&g).seats[0].clone();
    let end = state(&g).deadline;
    g.tick(end - 200);
    g.player_left(ghost.id);
    g.tick(end - 1);
    g.player_joined(Player {
        id: 99,
        name: ghost.name,
    });
    g.tick(end);
    won(&mut g, Verdict::HuntOver, "ghost");
}

#[test]
fn waiting_in_the_gate_is_not_an_escape_until_you_step_back_and_cross() {
    let mut g = hunt(6);
    exit(&mut g, 5);
    open_together(&mut g, &[1, 2, 3, 4]);
    assert_eq!(state(&g).phase, Phase::Escape);
    let id = state(&g).seats[5].id;
    g.tick(963);
    g.tick(964);
    assert_eq!(state(&g).seats[5].life, Life::Alive);
    assert_eq!(
        g.mock()
            .take()
            .iter()
            .filter(|a| matches!(a, Action::Message(Some(p), text)
        if *p == id && text.contains("Step back")))
            .count(),
        1
    );
    move_to(
        &mut g,
        5,
        Vec3 {
            x: 0.,
            y: 64.,
            z: 38.,
        },
    );
    g.tick(965);
    exit(&mut g, 5);
    g.tick(966);
    assert_eq!(state(&g).seats[5].life, Life::Escaped);
    g.tick(3362);
    won(&mut g, Verdict::EscapedInTime, "haunted");
}

#[test]
fn the_house_can_return_behind_a_wall_after_every_normal_site_is_covered() {
    let mut g = house_hunt(Kind::Runner);
    let at = presence(&g).unwrap();
    move_to(&mut g, 0, at);
    for now in 1200..=1217 {
        g.tick(now);
    }
    assert!(presence(&g).is_none());
    // Each site is 20–22 blocks away. No shorter return while visible.
    move_to(
        &mut g,
        0,
        Vec3 {
            x: 1.,
            y: 64.,
            z: 10.,
        },
    );
    g.tick(1457);
    g.tick(1556);
    assert!(presence(&g).is_none());
    g.tick(1557);
    assert!(presence(&g).is_none());
    // Stepping behind the wall changes the viewing ray.
    g.mock().obstructed = true;
    move_to(
        &mut g,
        0,
        Vec3 {
            x: 0.,
            y: 64.,
            z: 10.,
        },
    );
    g.tick(1558);
    assert_eq!(
        presence(&g),
        Some(Vec3 {
            x: 8.,
            y: 64.,
            z: -10.
        })
    );
}

#[test]
fn guarding_one_unfinished_lock_or_exit_warns_then_removes_the_ghost_for_two_seconds() {
    for gate in [false, true] {
        let mut g = if gate { escape(2) } else { hunt(2) };
        let id = state(&g).seats[0].id;
        let goal = if gate {
            g.game().manor.exits[0]
        } else {
            state(&g).seats[1].lock_at
        };
        move_to(&mut g, 0, goal);
        g.tick(1000);
        g.tick(1119);
        let warning = |a: &Action| {
            matches!(a, Action::Message(Some(p), line)
            if *p == id && line.contains("Move away"))
        };
        assert!(!g.mock().take().iter().any(warning));
        g.tick(1120);
        g.tick(1199);
        let calls = g.mock().take();
        assert_eq!(calls.iter().filter(|a| warning(a)).count(), 1);
        assert!(!calls.contains(&Action::Watch(id, true)));
        g.tick(1200);
        assert!(g.mock().take().contains(&Action::Watch(id, true)));
        use_item(&mut g, 0, assets::GHOST_ITEMS[2], 3);
        g.tick(1239);
        let calls = g.mock().take();
        assert!(!calls.contains(&Action::Watch(id, false)));
        assert!(!calls.iter().any(|a| matches!(a, Action::ItemCooldown(..))));
        g.tick(1240);
        let calls = g.mock().take();
        assert!(calls.contains(&Action::Watch(id, false)));
        let destination = state(&g).seats[0].pos;
        assert!(g.game().manor.ghosts.contains(&destination));
        assert!(super::manor::distance2(goal, destination) > 9.);
        assert!(calls.contains(&Action::Teleport(id, destination)));
        assert!(
            !calls
                .iter()
                .any(|a| matches!(a, Action::Revive(..) | Action::SetHealth(..)))
        );
    }
}

#[test]
fn leaving_the_plate_resets_the_warning_and_a_refused_return_is_retried() {
    let mut g = hunt(2);
    let id = state(&g).seats[0].id;
    let plate = state(&g).seats[1].lock_at;
    move_to(&mut g, 0, plate);
    g.tick(901);
    move_to(
        &mut g,
        0,
        Vec3 {
            x: plate.x + 5.,
            ..plate
        },
    );
    g.tick(1099);
    move_to(&mut g, 0, plate);
    g.tick(1100);
    g.tick(1299);
    assert!(!g.mock().take().contains(&Action::Watch(id, true)));
    g.tick(1300);
    assert!(g.mock().take().contains(&Action::Watch(id, true)));
    g.mock().refuse_next.set(Some(HostError::LimitExceeded));
    g.tick(1340);
    assert!(state(&g).seats[0].camp.fading());
    g.tick(1341);
    assert!(g.mock().take().contains(&Action::Watch(id, false)));
    assert!(!state(&g).seats[0].camp.fading());
}

#[test]
fn results_distinguish_issued_keys_pickups_and_finished_turns() {
    let mut g = with_options(2, &[]);
    begin_hunt(&mut g);
    down(&mut g, 1, 0);
    g.tick(901);
    let calls = g.mock().take();
    assert!(calls.contains(&Action::Message(None, "Turns · none".into())));
    assert!(
        !calls
            .iter()
            .any(|a| matches!(a, Action::Message(None, line) if line.starts_with("Keys ·")))
    );

    let mut g = with_options(2, &[("keys", "hidden"), ("turns", "3")]);
    begin_hunt(&mut g);
    open_together(&mut g, &[1]);
    let seat = state(&g).seats[1].clone();
    move_to(&mut g, 1, seat.key_at);
    g.tick(963);
    use_item(&mut g, 1, Kind::Runner.item(), 0);
    down(&mut g, 1, 0);
    g.tick(964);
    let calls = g.mock().take();
    assert!(calls.contains(&Action::Message(None, format!("Turns · {} (1)", seat.name))));
    assert!(calls.contains(&Action::Message(None, format!("Keys · {} (2)", seat.name))));
}

#[test]
fn the_hunt_retries_a_refused_release_but_never_targets_a_departed_handle() {
    for leaves in [false, true] {
        let mut g = with_options(2, &[]);
        let ghost = state(&g).seats[0].clone();
        g.tick(899);
        g.mock().take();
        g.mock().refuse_next.set(Some(HostError::LimitExceeded));
        g.tick(900);
        assert_eq!(state(&g).phase, Phase::Hunt);
        assert!(!g.mock().take().contains(&Action::Hold(ghost.id, false)));
        if leaves {
            g.player_left(ghost.id);
            g.player_joined(Player {
                id: 90,
                name: ghost.name,
            });
        }
        g.tick(901);
        assert_eq!(
            g.mock().take().contains(&Action::Hold(ghost.id, false)),
            !leaves
        );
        g.tick(902);
        assert!(!g.mock().take().contains(&Action::Hold(ghost.id, false)));
    }
}

#[test]
fn a_missing_position_cannot_finish_a_turn_from_the_last_known_tile() {
    let mut g = with_options(2, &[]);
    begin_hunt(&mut g);
    aim(&mut g, 1);
    g.tick(901);
    turn_key(&mut g, 1);
    let seat = state(&g).seats[1].clone();
    g.mock().positions.remove(&seat.id);
    g.tick(961);
    assert_eq!(state(&g).locks(), (0, 1));
    assert!(state(&g).seats[1].opening.is_none());
    aim(&mut g, 1);
    g.tick(962);
    turn_key(&mut g, 1);
    g.tick(1022);
    assert_eq!(state(&g).phase, Phase::Escape);
}

#[test]
fn a_refused_verdict_gets_another_tick_without_repeating_the_score() {
    let mut g = hunt(2);
    down(&mut g, 1, 0);
    g.tick(901);
    g.mock().refuse_next.set(Some(HostError::LimitExceeded));
    g.tick(921);
    assert!(!state(&g).result_shown);
    g.tick(922);
    g.tick(923);
    let calls = g.mock().take();
    assert_eq!(
        calls
            .iter()
            .filter(|a| matches!(a, Action::Title(None, Some(_))))
            .count(),
        1
    );
    assert_eq!(
        calls
            .iter()
            .filter(|a| matches!(a, Action::Commit(_)))
            .count(),
        1
    );
}
