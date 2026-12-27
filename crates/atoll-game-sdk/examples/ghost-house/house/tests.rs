//! No mock, clock or game instance is needed for the hunter's decisions.

use super::*;
use crate::manor::Sounds;

fn point(x: f64, z: f64) -> Vec3 {
    Vec3 { x, y: 64.0, z }
}

fn manor() -> Manor {
    Manor {
        ghosts: vec![point(-14., 0.), point(14., 0.), point(0., 28.)],
        haunted: vec![],
        faces: vec![],
        keys: vec![],
        locks: vec![point(0., 14.), point(16., 16.)],
        exits: vec![point(0., -14.)],
        candles: vec![point(4., 4.)],
        lamps: vec![],
        doors: vec![point(-6., 6.)],
        sounds: Sounds::default(),
    }
}

fn hunter(seed: u64) -> Hunter {
    Hunter::new(Tuning::read(|_| None), seed, 0)
}

fn runner() -> Person {
    Person {
        id: 1,
        pos: point(0., 0.),
        noise: Noise::Run,
        hidden: false,
        clear: true,
        blow: false,
        lock: None,
    }
}

fn scene(now: u64, people: &[Person]) -> Frame<'_> {
    Frame {
        now,
        lights: false,
        solid: false,
        arrow: false,
        snare: 0,
        people,
    }
}

#[test]
fn hearing_and_sight_have_hard_boundaries_even_for_a_turning_shade() {
    let h = hunter(3);
    let at = point(0., 0.);
    for (noise, clear, range) in [
        (Noise::Walk, false, 8.),
        (Noise::Run, false, 16.),
        (Noise::Turn, false, 24.),
        (Noise::Quiet, true, 12.),
    ] {
        let p = Person {
            noise,
            clear,
            pos: point(range, 0.),
            ..runner()
        };
        assert!(h.senses(at, &p));
        assert!(!h.senses(
            at,
            &Person {
                pos: point(range + 0.01, 0.),
                ..p
            }
        ));
        assert!(!h.senses(at, &Person { hidden: true, ..p }));
    }
    assert!(!h.senses(
        at,
        &Person {
            noise: Noise::Quiet,
            clear: false,
            ..runner()
        }
    ));
}

#[test]
fn a_runner_is_found_but_sneaking_behind_a_wall_leaves_only_the_old_trail() {
    let mut map = manor();
    map.ghosts.truncate(2);
    for seed in 0..96 {
        let mut h = hunter(seed);
        let mut caught = None;
        for t in 0..600 {
            let angle = t as f64 * 0.25;
            let p = Person {
                pos: point(angle.sin(), angle.cos()),
                ..runner()
            };
            if let Some(id) = h.step(&map, scene(t, &[p])) {
                assert!(t >= 207);
                caught = Some(id);
                break;
            }
        }
        assert_eq!(caught, Some(1), "seed {seed}");

        let mut h = hunter(seed);
        h.step(&map, scene(200, &[runner()]));
        h.step(&map, scene(201, &[runner()]));
        for t in 2..=360 {
            let p = Person {
                noise: Noise::Quiet,
                clear: false,
                pos: point(0., (t - 1) as f64 * 0.065),
                ..runner()
            };
            assert_eq!(h.step(&map, scene(200 + t, &[p])), None);
            match (t, h.intent) {
                (2..=80, Intent::Follow { last, when: 201 }) => assert_eq!(last, point(0., 0.)),
                (81..=240, Intent::Search { centre, .. }) => assert_eq!(centre, point(0., 0.)),
                (241.., Intent::Follow { .. } | Intent::Search { .. }) | (..=240, _) => {
                    panic!("seed {seed} tick {t}")
                }
                _ => {}
            }
        }
    }
}

#[test]
fn the_house_stays_away_for_ten_seconds_then_turns_before_it_moves() {
    let mut map = manor();
    map.ghosts.truncate(2);
    let mut h = hunter(7);
    for now in 0..200 {
        h.step(&map, scene(now, &[runner()]));
        assert!(h.at.is_none());
    }
    h.step(&map, scene(200, &[runner()]));
    let at = h.at.unwrap();
    assert!(distance2(at, runner().pos) >= 12. * 12.);
    for now in 201..211 {
        let p = Person {
            pos: point(0., (now - 201) as f64 / 10.),
            ..runner()
        };
        assert_eq!(h.step(&map, scene(now, &[p])), None);
        assert_eq!(h.at, Some(at));
        assert_eq!(h.goal(), Some(p.pos));
    }
    h.step(&map, scene(211, &[runner()]));
    assert!(distance2(h.at.unwrap(), runner().pos) < distance2(at, runner().pos));
}

#[test]
fn no_contact_through_a_wall_and_a_lost_tick_breaks_a_touch() {
    let map = manor();
    let mut h = hunter(5);
    h.at = Some(runner().pos);
    h.first = false;
    for now in 0..=206 {
        assert_eq!(h.step(&map, scene(now, &[runner()])), None);
    }
    let people = [runner()];
    let mut wall = scene(207, &people);
    wall.solid = true;
    assert_eq!(h.step(&map, wall), None);
    for now in (208..215).chain(216..223) {
        assert_eq!(h.step(&map, scene(now, &people)), None);
    }
    assert_eq!(h.step(&map, scene(223, &people)), Some(1));
    for now in 224..463 {
        h.step(&map, scene(now, &people));
        assert!(h.at.is_none());
    }
    h.step(&map, scene(463, &people));
    assert_eq!(h.at, Some(point(0., 28.)));
}

#[test]
fn an_occupied_return_point_is_never_used_even_when_every_site_is_blocked() {
    let map = manor();
    let mut h = hunter(22);
    let occupants = map
        .ghosts
        .iter()
        .map(|&pos| Person { pos, ..runner() })
        .collect::<Vec<_>>();
    h.step(&map, scene(200, &occupants));
    assert_eq!(h.at, None);
    h.step(&map, scene(201, &occupants[..2]));
    assert_eq!(h.at, Some(map.ghosts[2]));
    h.withdraw(202, 12);
    h.step(&map, scene(442, &occupants));
    assert_eq!(h.at, None);
    h.step(&map, scene(443, &occupants[..2]));
    assert_eq!(h.at, Some(map.ghosts[2]));
}

#[test]
fn a_snare_holds_for_three_seconds_and_only_lights_on_allows_banishment() {
    let map = manor();
    for arrow in [true, false] {
        let mut h = hunter(1);
        h.at = Some(point(2., 0.));
        h.first = false;
        let people = [Person {
            blow: !arrow,
            ..runner()
        }];
        for now in 1..=60 {
            let mut f = scene(now, &people);
            f.snare = if now == 1 { 60 } else { 0 };
            f.arrow = arrow;
            h.step(&map, f);
            assert_eq!(h.at, Some(point(2., 0.)));
        }
        h.step(&map, scene(61, &people));
        assert_eq!(h.at, Some(point(2., 0.)));
        h.step(&map, scene(71, &people));
        assert!(h.at.is_some_and(|p| p.x < 2.0));
        let mut f = scene(72, &people);
        f.lights = true;
        f.arrow = arrow;
        h.step(&map, f);
        assert!(h.at.is_none());
        assert_eq!(h.next_spawn, 372);
    }
}

#[test]
fn a_guarded_exit_or_lock_is_vacated_even_during_a_snare() {
    let map = manor();
    for &at in map.exits.iter().chain(&map.locks) {
        let mut h = hunter(4);
        h.at = Some(at);
        for now in 1..=101 {
            let mut f = scene(now, &[]);
            f.snare = 60;
            h.step(&map, f);
        }
        assert_eq!(h.at, None);
    }
}

#[test]
fn mercy_uses_only_the_area_and_solid_blocks_halve_the_step() {
    let map = manor();
    for seed in 0..64 {
        let mut h = hunter(seed);
        h.at = Some(point(-8., -8.));
        let p = Person {
            pos: point(4., 7.),
            noise: Noise::Quiet,
            clear: false,
            ..runner()
        };
        h.step(&map, scene(900, &[p]));
        assert_eq!(
            h.intent,
            Intent::Visit {
                at: point(8., 8.),
                pause: false
            }
        );
        for now in 901..=3000 {
            let before = h.at;
            let prior_spawn = h.first;
            let people = [Person {
                pos: point(4., 7.),
                ..runner()
            }];
            let mut f = scene(now, &people);
            f.solid = now % 3 == 0;
            f.lights = now > 1500;
            let limit = if f.lights { 4.6 } else { 3.9 } / 20.0 * if f.solid { 0.5 } else { 1.0 };
            h.step(&map, f);
            if let Some(at) = h.at {
                if let Some(previous) = before {
                    assert!(distance2(at, previous).sqrt() <= limit + 1e-8);
                } else {
                    assert!(distance2(at, p.pos).sqrt() >= if prior_spawn { 12. } else { 24. });
                }
            }
        }
    }
}

#[test]
fn a_door_pause_gives_time_to_slip_past_without_building_up_a_touch() {
    let map = manor();
    let mut h = hunter(2);
    let at = point(-6., 5.);
    h.at = Some(at);
    h.intent = Intent::Visit {
        at: map.doors[0],
        pause: true,
    };
    h.step(&map, scene(220, &[]));
    let person = Person {
        pos: point(-6., 5.2),
        ..runner()
    };
    for now in 221..280 {
        assert!(h.resting(now));
        assert_eq!(h.step(&map, scene(now, &[person])), None);
        assert_eq!(h.at, Some(at));
    }
    assert!(!h.resting(280));
    for now in 280..297 {
        assert_eq!(h.step(&map, scene(now, &[person])), None);
    }
    assert_eq!(h.step(&map, scene(297, &[person])), Some(1));
}

#[test]
fn a_blocked_return_waits_five_more_seconds_for_the_farthest_unseen_site() {
    let mut map = manor();
    map.ghosts = vec![
        point(11., 0.),
        point(12., 0.),
        point(23., 0.),
        point(0., 18.),
    ];
    let mut h = hunter(9);
    h.first = false;
    h.withdraw(200, 12);
    let people = [runner()];
    for now in [440, 539] {
        h.step(&map, scene(now, &people));
        h.hidden_return(&map, now, &people, |_, _| panic!("too early"));
        assert!(h.at.is_none());
    }
    h.step(&map, scene(540, &people));
    h.hidden_return(&map, 540, &people, |_, _| None);
    assert!(h.at.is_none());
    h.hidden_return(&map, 541, &people, |_, p| Some(p.x == 11.));
    assert!(h.at.is_none());
    h.hidden_return(&map, 542, &people, |_, p| Some(p.x != 23.));
    assert_eq!(h.at, Some(point(0., 18.)));
    h.withdraw(543, 12);
    h.hidden_return(&map, 883, &people, |_, p| Some(p.x == 12.));
    assert_eq!(h.at, Some(point(12., 0.)));
}
