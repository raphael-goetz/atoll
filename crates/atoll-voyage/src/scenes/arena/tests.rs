use super::bot::team;
use super::*;

#[test]
fn same_match_at_different_refresh_rates() {
    fn run(fps: u32) -> Arena {
        let mut scene = Arena::default();
        let mut out = Out::default();
        let mut messages = 0;
        for _ in 0..fps * 15 {
            scene.step(
                &Input {
                    dt: 1.0 / fps as f32,
                    ..Input::default()
                },
                &mut out,
            );
            messages += out.messages.len();
            out.clear();
        }
        assert!(messages <= 30);
        scene
    }
    let a = run(20);
    for fps in [30, 60, 120, 144] {
        let b = run(fps);
        assert_eq!(a.play.tick, b.play.tick);
        assert_eq!(a.play.bots, b.play.bots);
        assert_eq!(a.play.score, b.play.score);
    }
}

#[test]
fn bots_play_to_the_objective() {
    for seed in [1, 21, 73, 100] {
        for (game, rule, seconds) in [
            (Game::Capture, 3, 25),
            (Game::Ring, 3, 15),
            (Game::Parkour, 2, 60),
        ] {
            let mut m = Match::new(game, rule, seed);
            for _ in 0..60 * seconds {
                m.step();
                if m.stop > 0 {
                    break;
                }
            }
            assert!(m.stop > 0, "{game:?} seed {seed} {:?}", m.bots);
            match game {
                Game::Capture => assert_eq!(m.score[team(m.winner.unwrap())], rule),
                Game::Ring => assert!(m.score[0] + m.score[1] <= 1),
                Game::Parkour => {
                    assert!(m.bots.iter().all(|b| b.runs == rule && b.best.is_some()));
                    assert_eq!(m.winner, m.fastest().map(|(id, _)| id));
                }
            }
        }
    }
}

#[test]
fn rules_are_bounded_and_remembered_per_game() {
    let mut scene = Arena::default();
    let mut out = Out::new();
    for (name, value) in [
        ("rule", 999),
        ("game", 1),
        ("rounds", 0),
        ("game", 2),
        ("rule", 7),
        ("game", 0),
        ("update", 1),
    ] {
        scene.step(
            &Input {
                said: &[(name, value)],
                ..Input::default()
            },
            &mut out,
        );
    }
    assert_eq!(scene.rules, [100, 1, 7]);
    assert_eq!(scene.play.rule, 100);
    assert_eq!(scene.update, UPDATE);
    for _ in 0..BUILD {
        scene.advance(&mut out);
    }
    assert!(scene.change.is_none());
}

#[test]
fn supports_every_layout_and_motion_preference() {
    for (w, h) in [
        (110, 80),
        (130, 110),
        (200, 150),
        (400, 190),
        (170, 230),
        (195, 422),
        (480, 270),
        (640, 460),
    ] {
        let mut frame = Frame::new(w, h);
        let mut scene = new();
        for side in [Side::Left, Side::Top, Side::Middle] {
            scene.resize(w, h, side);
            for game in 0..3 {
                for calm in [false, true] {
                    for at in [0.0, 0.5, 1.0] {
                        let input = Input {
                            side,
                            at,
                            dt: 0.05,
                            calm,
                            said: &[("game", game)],
                            ..Input::default()
                        };
                        scene.step(&input, &mut Out::new());
                        scene.draw(&mut frame, &input);
                        assert_ne!(frame.get(w / 2, h / 2), 0);
                    }
                }
            }
        }
    }
}
#[test]
fn update_rehearses_the_rules_without_advancing_the_visible_match() {
    for (game, limit) in [(0, 100), (1, 9), (2, 10)] {
        let mut scene = Arena::default();
        let mut out = Out::default();
        scene.controls(
            &Input {
                said: &[("game", game), ("rule", limit), ("update", 1)],
                ..Input::default()
            },
            &mut out,
        );
        let before = scene.play.bots;
        for _ in 0..500 {
            scene.practice(&mut out, false);
            if scene.trial.is_none() {
                break;
            }
        }
        let checks: Vec<_> = out
            .messages
            .iter()
            .filter(|(k, _)| *k == "checks")
            .map(|(_, s)| s.as_str())
            .collect();
        assert_eq!(checks, ["1", "2", "3"]);
        assert_eq!(scene.play.bots, before);
    }
}

#[test]
fn a_plank_carries_weight_until_a_runner_breaks_it() {
    let mut m = Match::opening();
    m.bots[4].x = 35.;
    m.step();
    let plank = m.plank.expect("a runner builds from the lip");
    assert_eq!(plank.surface.middle(), 56.);
    assert_eq!(plank.actor, 4);
    let mut stepped_on = false;
    for _ in 0..27 {
        m.step();
        let builder = m.bots[4];
        stepped_on |= builder.motion == Motion::Ground && builder.x > 49.;
    }
    assert!(stepped_on);
    m.bots[3].x = 56.;
    m.bots[3].y = 0.;
    m.bots[3].motion = Motion::Ground;
    m.bots[3].bump = 0;
    m.bots[3].vx = 0.;
    m.step();
    let debris = m.plank.expect("fragments");
    assert!(debris.broken);
    assert_eq!(debris.actor, 3);
    assert_eq!(m.bots[3].motion, Motion::Air);
    assert!(m.bots[3].y < 0.);
}
