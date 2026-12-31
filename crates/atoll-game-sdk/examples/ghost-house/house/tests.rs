use super::*;
use crate::manor::Sounds;

fn point(x: f64) -> Vec3 {
    Vec3 { x, y: 64., z: 0. }
}

fn manor() -> Manor {
    Manor {
        bounds: Default::default(),
        ghosts: vec![point(-14.), point(14.), point(28.)],
        haunted: vec![point(0.)],
        faces: vec![],
        locks: vec![point(-8.)],
        candles: vec![],
        lamps: vec![],
        lamp_states: vec![],
        doors: vec![],
        sounds: Sounds::default(),
    }
}

fn runner() -> Person {
    Person {
        id: 1,
        pos: point(0.),
        noise: Noise::Run,
        hidden: false,
        clear: true,
        blow: false,
    }
}

#[test]
fn hearing_and_sight_have_hard_boundaries_and_vanish_hides_both() {
    for (noise, clear, range) in [
        (Noise::Walk, false, 8.),
        (Noise::Run, false, 16.),
        (Noise::Turn, false, 24.),
        (Noise::Quiet, true, 12.),
    ] {
        let p = Person {
            noise,
            clear,
            ..runner()
        };
        assert!(p.detectable(point(range), false));
        assert!(!p.detectable(point(range + 0.01), false));
        let hidden = Person { hidden: true, ..p };
        assert!(!hidden.detectable(point(0.), false));
        assert!(!hidden.detectable(point(0.), true));
    }
}

#[test]
fn smoke_walls_and_missing_samples_interrupt_a_touch() {
    let map = manor();
    let mut h = Hunter::new(1, 0);
    h.at = Some(point(0.));
    let people = [runner()];
    for now in 0..=16 {
        assert_eq!(h.step(&map, now, false, false, &people), None);
    }
    h.smoke_until = 77;
    for now in 17..=83 {
        assert_eq!(h.step(&map, now, false, false, &people), None);
    }
    assert_eq!(h.step(&map, 84, false, true, &people), None);
    for now in (85..92).chain(93..100) {
        assert_eq!(h.step(&map, now, false, false, &people), None);
    }
    assert_eq!(h.step(&map, 100, false, false, &people), Some(1));
    assert!(h.at.is_none());
    h.step(&map, 339, false, false, &people);
    assert!(h.at.is_none());
    h.step(&map, 340, false, false, &people);
    assert_eq!(h.at, Some(point(28.)));
}

#[test]
fn a_trail_ends_at_the_last_sound_and_walls_slow_the_house() {
    let map = manor();
    let mut h = Hunter::new(1, 0);
    h.at = Some(point(16.));
    let p = Person {
        clear: false,
        ..runner()
    };
    h.step(&map, 0, false, false, &[p]);
    let quiet = Person {
        noise: Noise::Quiet,
        pos: point(-4.),
        ..p
    };
    h.step(&map, 9, false, false, &[quiet]);
    assert_eq!(h.at, Some(point(16.)));
    h.step(&map, 10, false, true, &[quiet]);
    assert_eq!(h.goal, Some(p.pos));
    let first = h.at.unwrap().x;
    h.step(&map, 11, false, false, &[quiet]);
    assert!(((16. - first) * 2. - (first - h.at.unwrap().x)).abs() < 1e-8);
}

#[test]
fn the_strike_warning_keeps_the_action_bar_until_the_figure_leaves_reach() {
    use crate::tests::{lights, move_to, state};
    use atoll_game_sdk::play::Action;

    let mut g = lights(1);
    let player = state(&g).seats[0].id;
    let now = state(&g).since.next_multiple_of(SECOND) + 10 * SECOND;
    g.tick(now);
    let at = state(&g).hunter.as_ref().unwrap().at.unwrap();
    g.mock().take();
    move_to(&mut g, 0, at);
    for step in 1..=3 {
        if step == 3 {
            move_to(&mut g, 0, Vec3 { z: at.z + 6., ..at });
        }
        // The solo kit line is due on every one of these samples.
        g.tick(now + step * SECOND);
        let last = g
            .mock()
            .take()
            .into_iter()
            .rev()
            .find_map(|action| match action {
                Action::ActionBar(Some(id), text) if id == player => Some(text),
                _ => None,
            })
            .unwrap();
        assert_eq!(last == "Strike now", step < 3);
    }
}

#[test]
fn the_figure_needs_three_clear_hits_and_returns_after_eight_seconds() {
    use crate::{House, Phase, assets, tests};
    use atoll_game_sdk::{
        InputEvent, ItemUse,
        play::{Action, MockGame},
    };
    fn house(g: &MockGame<House>) -> &Hunter {
        g.game().round.as_ref().unwrap().hunter.as_ref().unwrap()
    }
    let mut g = tests::lights(1);
    let r = g.game().round.as_ref().unwrap();
    let mut now = r.since;
    let deadline = r.deadline;
    let player = r.seats[0].id;
    g.mock().motion.insert(player, (false, false, 0));
    let strike = InputEvent::ItemUsed(ItemUse {
        player,
        slot: 1,
        item: assets::CANDLESTICK.into(),
    });
    let mut glided = false;
    for hit in 1..=3 {
        loop {
            now += 1;
            assert!(
                now < deadline,
                "No clear approach before the lights timed out"
            );
            g.tick(now);
            let cues = g.mock().take();
            glided |= cues.iter().any(|a| matches!(a, Action::GlideProp(0, ..)));
            if cues.iter().any(|a| matches!(a, Action::ActionBar(Some(id), text) if *id == player && text == "Strike now")) {
                break;
            }
        }
        g.mock().obstructed = true;
        g.on_input(strike.clone());
        assert_eq!(house(&g).hits, hit - 1);
        g.mock().obstructed = false;
        if hit == 2 {
            // A main-hand swing and a candlestick use share the same reach.
            g.mock().motion.insert(player, (false, false, 1));
            now += 1;
            g.tick(now);
        } else {
            g.on_input(strike.clone());
            g.on_input(strike.clone());
            g.tick(now + 1);
        }
        assert_eq!(house(&g).hits, hit);
        assert!(g.mock().take().contains(&Action::RemoveProp(0)));
        if hit < 3 {
            g.tick(now + 159);
            assert!(house(&g).at.is_none());
            now += 160;
            g.tick(now);
            assert!(house(&g).at.is_some());
        }
    }
    assert!(glided);
    assert_eq!(house(&g).slayer, Some(player));
    assert_eq!(g.game().round.as_ref().unwrap().phase, Phase::End);
}
