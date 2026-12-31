use super::*;
use crate::tests::{Game, begin_hunt, move_to, state, use_item as click, with_options};
use atoll_game_sdk::{Player, play::Action};

const HALL: Vec3 = Vec3 {
    x: 0.5,
    y: 64.,
    z: 0.5,
};
const EAST: Vec3 = Vec3 {
    x: 1.,
    y: 0.,
    z: 0.,
};

fn start(ghost: Kind, haunted: Kind, distance: f64) -> (Game, u64) {
    let mut g = with_options(2, &[]);
    for (i, kind) in [ghost, haunted].into_iter().enumerate() {
        let id = state(&g).seats[i].id;
        move_to(
            &mut g,
            i,
            Vec3 {
                x: HALL.x + i as f64 * distance,
                ..HALL
            },
        );
        g.mock().look.insert(id, EAST);
        click(&mut g, i, kind.item(), kind as u8 % 4);
        assert_eq!(state(&g).seats[i].kind, Some(kind));
    }
    let night = state(&g).deadline;
    begin_hunt(&mut g);
    g.tick(night + 1);
    g.mock().take();
    (g, night + 1)
}

#[test]
fn kit_confirmation_survives_the_next_two_status_updates() {
    for (i, kind, reminder) in [
        (0, Kind::Dash, "Wait for the door slam"),
        (1, Kind::Sprint, "Hide before the night begins"),
    ] {
        let mut g = with_options(2, &[]);
        let player = state(&g).seats[i].id;
        let status_at = SECOND + i as u64;
        g.tick(status_at - 1);
        g.mock().take();
        click(&mut g, i, kind.item(), 0);
        g.tick(status_at);
        g.tick(status_at + SECOND);
        let lines: Vec<_> = g
            .mock()
            .take()
            .into_iter()
            .filter_map(|action| match action {
                Action::ActionBar(Some(id), text) if id == player => Some(text),
                _ => None,
            })
            .collect();
        assert_eq!(lines, [kind.name()]);
        g.tick(status_at + 2 * SECOND);
        assert!(
            g.mock()
                .take()
                .contains(&Action::ActionBar(Some(player), reminder.into()))
        );
    }
}

#[test]
fn the_hand_and_the_clock_both_have_to_match() {
    for (ghost, haunted, ghost_rest, haunted_rest) in [
        (Kind::Rush, Kind::Sprint, 28, 20),
        (Kind::Dash, Kind::Leap, 14, 14),
        (Kind::Mist, Kind::Vanish, 35, 35),
        (Kind::Shriek, Kind::Smoke, 30, 35),
    ] {
        let (mut g, now) = start(ghost, haunted, 2.);
        g.mock().destination = Some(Vec3 { x: 1.5, ..HALL });
        for (i, kind, slot, seconds) in [(0, ghost, 1, ghost_rest), (1, haunted, 0, haunted_rest)] {
            let id = state(&g).seats[i].id;
            click(&mut g, i, kind.item(), 1 - slot);
            click(&mut g, i, assets::KEY, slot);
            assert_eq!(state(&g).seats[i].power.ready, 0);
            click(&mut g, i, kind.item(), slot);
            click(&mut g, i, kind.item(), slot);
            let delay = seconds * SECOND;
            let calls = g.mock().take();
            let cooldown = Action::ItemCooldown(id, kind.item().into(), delay as u32);
            assert_eq!(calls.iter().filter(|a| **a == cooldown).count(), 1);
            assert_eq!(state(&g).seats[i].power.ready, now + delay);
            assert_eq!(kind.rest(50), delay / 2);
            assert_eq!(kind.rest(200), delay * 2);
        }
    }
}

#[test]
fn sprint_and_rush_begin_ready_and_rest_independently() {
    let (mut g, now) = start(Kind::Rush, Kind::Sprint, 2.);
    let ghost = state(&g).seats[0].id;
    let runner = state(&g).seats[1].id;
    click(&mut g, 0, Kind::Rush.item(), 1);
    click(&mut g, 1, Kind::Sprint.item(), 0);
    let sprint = Action::Effect(runner, Status::Speed, 80, 4);
    let calls = g.mock().take();
    assert!(calls.contains(&sprint));
    assert!(calls.contains(&Action::Effect(ghost, Status::Speed, 120, 2)));
    assert!(rushing(&state(&g).seats[0], now + 119));
    assert!(!rushing(&state(&g).seats[0], now + 120));
    for elapsed in [399, 400] {
        g.tick(now + elapsed);
        click(&mut g, 1, Kind::Sprint.item(), 0);
        assert_eq!(g.mock().take().contains(&sprint), elapsed == 400);
    }
}

#[test]
fn a_wall_stops_the_glide_and_a_blocked_launch_costs_nothing() {
    let (mut g, now) = start(Kind::Dash, Kind::Leap, 2.);
    let ghost = state(&g).seats[0].id;
    let jumper = state(&g).seats[1].id;
    g.mock().destination = Some(HALL);
    for _ in 0..16 {
        click(&mut g, 0, Kind::Dash.item(), 1);
    }
    let blocked = g.mock().take();
    assert_eq!(
        blocked
            .iter()
            .filter(|a| matches!(a, Action::FreeWay(..)))
            .count(),
        1
    );
    assert!(
        !blocked
            .iter()
            .any(|a| matches!(a, Action::Push(..) | Action::ItemCooldown(..)))
    );
    g.tick(now + 1);
    g.mock().destination = Some(Vec3 {
        x: HALL.x + 1.75,
        ..HALL
    });
    click(&mut g, 0, Kind::Dash.item(), 1);
    click(&mut g, 1, Kind::Leap.item(), 0);
    let calls = g.mock().take();
    assert!(calls.contains(&Action::FreeWay(HALL, EAST, 10.)));
    assert!(calls.contains(&Action::Push(ghost, Vec3 { x: 1.75, ..EAST })));
    assert!(
        calls
            .iter()
            .any(|a| matches!(a, Action::Leap(id, v) if *id == jumper && v.x > 1. && v.y > 1.))
    );
    // Only the engine knows whether a hit came from this landing.
    g.on_input(atoll_game_sdk::InputEvent::Hit(atoll_game_sdk::HitInfo {
        player: jumper,
        attacker: None,
        damage: 4.,
    }));
    assert_eq!(state(&g).seats[1].hp.current, 16.);
    g.tick(now + 3);
    assert!(
        g.mock()
            .take()
            .contains(&Action::Push(ghost, Vec3 { x: 0., ..EAST }))
    );
}

#[test]
fn a_dash_moves_for_each_interval_before_the_stop_reaches_the_engine() {
    for (distance, steps) in [(1.75, 1), (2., 1), (10., 5)] {
        let (mut g, now) = start(Kind::Dash, Kind::Leap, 2.);
        let ghost = state(&g).seats[0].id;
        g.mock().destination = Some(Vec3 {
            x: HALL.x + distance,
            ..HALL
        });
        click(&mut g, 0, Kind::Dash.item(), 1);
        // The server drains effects only after both the input and tick.
        for elapsed in 1..=steps + 1 {
            g.tick(now + elapsed);
            let pushes: Vec<_> = g
                .mock()
                .take()
                .into_iter()
                .filter(|a| matches!(a, Action::Push(id, _) if *id == ghost))
                .collect();
            let x = if elapsed <= steps {
                distance / steps as f64
            } else {
                0.
            };
            assert_eq!(pushes, [Action::Push(ghost, Vec3 { x, ..EAST })]);
        }
        assert_eq!(state(&g).seats[0].power.ready, now + 14 * SECOND);
    }
}

#[test]
fn the_last_key_neither_extends_nor_interrupts_a_dash() {
    for (distance, expected) in [(2., 0.), (4., 2.)] {
        let mut g = with_options(2, &[("keys", "1")]);
        let ghost = state(&g).seats[0].id;
        click(&mut g, 0, Kind::Dash.item(), 0);
        begin_hunt(&mut g);
        crate::tests::turn(&mut g, 1, 0);
        let lights = state(&g).since + state(&g).settings.turn;
        g.tick(lights - 2);
        move_to(&mut g, 0, HALL);
        g.mock().look.insert(ghost, EAST);
        g.mock().destination = Some(Vec3 {
            x: HALL.x + distance,
            ..HALL
        });
        click(&mut g, 0, Kind::Dash.item(), 1);
        g.tick(lights - 1);
        assert!(
            g.mock()
                .take()
                .contains(&Action::Push(ghost, Vec3 { x: 2., ..EAST }))
        );
        g.tick(lights);
        assert_eq!(state(&g).phase, Phase::Lights);
        assert!(g.mock().take().contains(&Action::Push(
            ghost,
            Vec3 {
                x: expected,
                ..EAST
            }
        )));
        g.tick(lights + 1);
        assert_eq!(
            g.mock()
                .take()
                .contains(&Action::Push(ghost, Vec3 { x: 0., ..EAST })),
            distance == 4.
        );
    }
}

#[test]
fn mist_and_vanish_hide_equipment_and_expire_on_the_original_seat_clock() {
    let (mut g, now) = start(Kind::Mist, Kind::Vanish, 2.);
    let ghost = state(&g).seats[0].id;
    let runner = state(&g).seats[1].id;
    click(&mut g, 0, Kind::Mist.item(), 1);
    click(&mut g, 1, Kind::Vanish.item(), 0);
    let calls = g.mock().take();
    assert!(calls.contains(&Action::Side(ghost, 3)));
    assert!(calls.contains(&Action::Effect(ghost, Status::Speed, 100, 2)));
    for id in [ghost, runner] {
        assert!(calls.contains(&Action::Hide(id, None, true)));
    }
    let name = state(&g).seats[0].name.clone();
    g.player_left(ghost);
    g.tick(now + 20);
    g.player_joined(Player { id: 101, name });
    let calls = g.mock().take();
    assert!(calls.contains(&Action::Hide(101, None, true)));
    assert!(calls.contains(&Action::Side(101, 3)));
    assert!(calls.contains(&Action::ItemCooldown(101, Kind::Mist.item().into(), 680)));
    assert!(immune(&state(&g).seats[0], now + 99));
    g.tick(now + 100);
    let calls = g.mock().take();
    assert!(calls.contains(&Action::Side(101, 1)));
    assert!(calls.contains(&Action::Hide(101, None, false)));
    assert!(calls.contains(&Action::Hide(runner, None, false)));
}

#[test]
fn smoke_and_shriek_use_their_own_radius_and_stop_at_walls() {
    for (distance, wall) in [(6., false), (8., false), (8.1, false), (1., true)] {
        let (mut g, _) = start(Kind::Shriek, Kind::Smoke, distance);
        g.mock().obstructed = wall;
        let ghost = state(&g).seats[0].id;
        let runner = state(&g).seats[1].id;
        click(&mut g, 1, Kind::Smoke.item(), 0);
        click(&mut g, 0, Kind::Shriek.item(), 1);
        let calls = g.mock().take();
        for (id, ticks, reach) in [(ghost, 60, 6.), (runner, 40, 8.)] {
            for (status, level) in [(Status::Blindness, 1), (Status::Slowness, 3)] {
                assert_eq!(
                    calls.contains(&Action::Effect(id, status, ticks, level)),
                    distance <= reach && !wall
                );
            }
        }
        assert_eq!(
            calls.contains(&Action::Push(runner, Vec3 { y: 0.35, ..EAST })),
            distance <= 8. && !wall
        );
        assert!(
            !calls
                .iter()
                .any(|a| matches!(a, Action::Push(id, _) if *id == ghost))
        );
    }
}

#[test]
fn a_published_kit_keeps_the_key_count_and_the_same_choice_slots() -> Result<(), String> {
    use crate::tests::{info, load};
    for full in [false, true] {
        let mut g = Game::create(info(&[
            ("kit.ghost", "sickle=minecraft:iron_hoe@0"),
            ("kit.haunted", "light=minecraft:iron_sword@1"),
        ]))?;
        load(&mut g);
        for (index, (_, key)) in assets::ITEMS.into_iter().chain(assets::POWERS).enumerate() {
            if full || index == 0 {
                g.mock()
                    .items
                    .insert(key.into(), format!("cnt_{index:026}"));
            }
        }
        for id in 1..=2 {
            g.player_joined(Player {
                id,
                name: format!("Guest{id}"),
            });
        }
        g.round_started(1);
        for tick in 1..=10 {
            g.tick(tick);
        }
        let material = |key: &str| g.game().gear.item(key).to_owned();
        assert_eq!(material(assets::SKULL).starts_with("cnt_"), full);
        let head = material(assets::SKULL);
        let sickle = material(assets::SICKLE);
        let candlestick = material(assets::CANDLESTICK);
        let key = material(assets::KEY);
        let dash = material(Kind::Dash.item());
        let sprint = material(Kind::Sprint.item());
        let ghost = state(&g).seats[0].id;
        let haunted = state(&g).seats[1].id;
        let calls = g.mock().take();
        assert!(calls.contains(&Action::RequireWeapon(ghost, Some(sickle.clone()))));
        assert!(calls.contains(&Action::RequireWeapon(haunted, Some(candlestick))));
        let given =
            |id, slot, item: &str, count| {
                calls.iter().any(|a| matches!(a,
            Action::Equip(p, _, stacks) if *p == id &&
                stacks.iter().any(|s| s.slot == slot && s.item == item && s.count == count)
        ))
            };
        assert!(given(ghost, 0, &dash, 1));
        assert!(given(ghost, 4, &sickle, 1));
        assert!(given(ghost, 39, &head, 1));
        assert!(given(haunted, 0, &sprint, 1));
        assert!(given(haunted, 8, &key, 4));
        click(&mut g, 0, &sprint, 0);
        assert!(state(&g).seats[0].kind.is_none());
        click(&mut g, 0, &dash, 0);
        assert!(g.mock().take().iter().any(|a| matches!(a,
            Action::Equip(p, _, slots) if *p == ghost && slots.len() == 3 &&
                slots[0].item == sickle && slots[1].item == dash && slots[2].item == head
        )));
    }
    assert!(Game::create(info(&[("kit.ghost", "blade=minecraft:iron_hoe@1")])).is_err());
    Ok(())
}

#[test]
fn the_sickle_cannot_cut_a_sprint_short() {
    use atoll_game_sdk::{HitInfo, InputEvent};
    let (mut g, now) = start(Kind::Rush, Kind::Sprint, 2.);
    let ghost = state(&g).seats[0].id;
    let runner = state(&g).seats[1].id;
    click(&mut g, 1, Kind::Sprint.item(), 0);
    g.tick(now + 70);
    g.mock().take();
    g.on_input(InputEvent::Hit(HitInfo {
        player: runner,
        attacker: Some(ghost),
        damage: 1.,
    }));
    assert!(
        !g.mock()
            .take()
            .iter()
            .any(|a| matches!(a, Action::Effect(_, Status::Speed, _, _)))
    );
    g.tick(now + 80);
    assert!(
        g.mock()
            .take()
            .contains(&Action::Effect(runner, Status::Speed, 20, 2))
    );
}

#[test]
fn shriek_reaches_another_ghost_only_in_the_light() {
    for light in [false, true] {
        let mut g = with_options(3, &[("keys", "1"), ("ghosts", "2")]);
        click(&mut g, 0, Kind::Shriek.item(), 3);
        begin_hunt(&mut g);
        if light {
            crate::tests::turn(&mut g, 2, 0);
            g.tick(state(&g).since + 60);
        }
        let caster = state(&g).seats[0].id;
        let other = state(&g).seats[1].id;
        move_to(&mut g, 0, HALL);
        move_to(
            &mut g,
            1,
            Vec3 {
                x: HALL.x + 8.,
                ..HALL
            },
        );
        g.mock().take();
        click(&mut g, 0, Kind::Shriek.item(), 1);
        let actions = g.mock().take();
        assert_eq!(
            actions.contains(&Action::Effect(other, Status::Blindness, 40, 1)),
            light
        );
        assert_eq!(
            actions.contains(&Action::Effect(other, Status::Slowness, 40, 3)),
            light
        );
        assert_eq!(
            actions.contains(&Action::Push(other, Vec3 { y: 0.35, ..EAST })),
            light
        );
        assert!(
            !actions.iter().any(
                |a| matches!(a, Action::Push(id, _) | Action::Effect(id, ..) if *id == caster)
            )
        );
    }
}

#[test]
fn neither_power_launches_towards_an_unsafe_landing_or_beyond_the_estate() {
    for bounded in [false, true] {
        let mut g = with_options(2, &[("bounds", "-30 0 -30 5 99 30")]);
        for (i, kind) in [Kind::Dash, Kind::Leap].into_iter().enumerate() {
            let player = state(&g).seats[i].id;
            click(&mut g, i, kind.item(), kind as u8 % 4);
            move_to(&mut g, i, HALL);
            g.mock().look.insert(player, EAST);
        }
        begin_hunt(&mut g);
        g.mock().unsafe_ground = !bounded;
        g.mock().destination = Some(Vec3 {
            x: if bounded { 10.5 } else { 4.5 },
            ..HALL
        });
        click(&mut g, 0, Kind::Dash.item(), 1);
        click(&mut g, 1, Kind::Leap.item(), 0);
        assert!(state(&g).seats.iter().all(|s| s.power.ready == 0));
        assert!(
            !g.mock()
                .take()
                .iter()
                .any(|a| matches!(a, Action::Leap(..) | Action::Push(..)))
        );
    }
}
