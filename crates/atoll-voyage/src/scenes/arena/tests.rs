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

#[test]
fn paused_actions_report_the_new_state_without_animation_or_sound() {
    let mut scene = Arena::default();
    let mut out = Out::default();
    scene.step(&Input::default(), &mut out);
    for (name, value, state, checks) in [
        ("game", 1, "Round 1 of 3", "0"),
        ("rule", 7, "Round 1 of 7", "0"),
        ("update", 1, "Round 1 of 7", "3"),
    ] {
        out.clear();
        scene.step(
            &Input {
                calm: true,
                dt: 0.,
                said: &[(name, value)],
                ..Input::default()
            },
            &mut out,
        );
        assert!(out.messages.contains(&("state", state.to_owned())));
        assert!(out.messages.contains(&("checks", checks.to_owned())));
        assert!(out.messages.iter().any(|(key, _)| *key == "score"));
        assert!(out.sounds.is_empty());
        assert!(scene.change.is_none());
        assert!(scene.trial.is_none());
    }
}

#[test]
fn retargeting_during_a_build_preserves_positions_and_lands_on_the_grid() {
    let mut scene = Arena::default();
    let mut out = Out::default();
    for (key, value) in [("game", 1), ("game", 2), ("runs", 3)] {
        let before = scene.tiles();
        let climb = scene.climb();
        let feet = (0..PLAYERS).map(|id| scene.feet(id)).collect::<Vec<_>>();
        scene.controls(
            &Input {
                said: &[(key, value)],
                ..Input::default()
            },
            &mut out,
        );
        for (old, new) in before.into_iter().zip(scene.tiles()) {
            assert_eq!(
                (old.x, old.height, old.width),
                (new.x, new.height, new.width)
            );
        }
        assert_eq!(scene.climb(), climb);
        for (id, foot) in feet.into_iter().enumerate() {
            assert_eq!(scene.feet(id), foot);
        }
        for _ in 0..18 {
            scene.advance(&mut out);
        }
    }
    for _ in 18..42 {
        scene.advance(&mut out);
    }
    assert!(scene.change.is_none());
    assert_eq!(scene.follow, -110.);
    for t in scene.tiles() {
        assert_eq!((t.x - 8.) % 16., 0.);
        assert_eq!(t.height % 16., 0.);
        assert_eq!(t.width, 16.);
    }
}

#[test]
fn the_hill_scores_at_half_second_intervals_and_a_flag_is_ceremonial() {
    let mut m = Match::new(Game::Capture, 3, 73);
    for b in &mut m.bots {
        b.pause = 90;
    }
    m.bots[0].flag = true;
    m.step();
    assert_eq!(m.cheer.map(|c| c.kind), Some(Prize::Flag));
    assert_eq!(m.score, [0, 0]);
    m.bots[7].x = 0.;
    m.step();
    assert_eq!(m.score, [0, 1]);
    for _ in 0..29 {
        m.step();
    }
    assert_eq!(m.score, [0, 1]);
    m.step();
    assert_eq!(m.score, [0, 2]);
}

#[test]
fn the_ring_removes_two_tiles_and_their_support_in_one_tick() {
    let mut scene = Arena {
        play: Match::new(Game::Ring, 3, 73),
        ..Arena::default()
    };
    for b in &mut scene.play.bots {
        b.pause = 300;
    }
    for _ in 0..155 {
        scene.play.step();
    }
    let count = |scene: &Arena| scene.tiles().into_iter().filter(|t| t.width > 0.).count();
    let before = count(&scene);
    assert_eq!(scene.play.bots[0].motion, Motion::Ground);
    scene.play.step();
    assert_eq!(scene.play.retreat_age, 0);
    assert_eq!(before - count(&scene), 2);
    assert_eq!(scene.play.bots[0].motion, Motion::Air);
    assert_eq!(scene.play.bots[4].motion, Motion::Air);
    assert_eq!(scene.play.bots[1].motion, Motion::Ground);
}

#[test]
fn the_middle_pair_lands_first_and_the_last_pair_follows_before_play_resumes() {
    let mut scene = Arena::default();
    let mut out = Out::default();
    scene.controls(
        &Input {
            said: &[("game", 2)],
            ..Input::default()
        },
        &mut out,
    );
    for _ in 0..57 {
        scene.advance(&mut out);
    }
    let blocks = scene.tiles();
    assert_eq!(blocks[8].turn, 1.);
    assert_eq!(blocks[9].turn, 1.);
    for i in [0, TILES - 1] {
        assert!((0.01..0.99).contains(&blocks[i].turn));
    }
    for _ in 57..BUILD - 1 {
        scene.advance(&mut out);
    }
    assert!(scene.tiles().iter().all(|t| t.turn == 1.));
    assert_eq!(scene.play.tick, 0);
    assert_eq!(out.sounds.iter().filter(|&&s| s == Sound::Block).count(), 3);
    scene.advance(&mut out);
    assert!(scene.change.is_none());
    scene.advance(&mut out);
    assert_eq!(scene.play.tick, 1);
}
