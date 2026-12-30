use super::*;

#[test]
fn every_cut_covers_the_canvas() {
    let mut scene = new();
    let mut out = Out::new();
    for (w, h) in [
        (110, 80),
        (480, 80),
        (130, 110),
        (200, 150),
        (400, 190),
        (170, 230),
        (195, 422),
        (480, 270),
        (640, 460),
    ] {
        let side = Side::Middle;
        scene.resize(w, h, side);
        let mut frame = Frame::new(w, h);
        for calm in [false, true] {
            for at in [
                0., 0.22, 0.36, 0.42, 0.5, 0.545, 0.58, 0.61, 0.64, 0.67, 0.7, 0.75, 0.92, 1.,
            ] {
                frame.clear(0);
                let input = Input {
                    side,
                    at,
                    calm,
                    time: 3.,
                    ..Input::default()
                };
                scene.step(&input, &mut out);
                scene.draw(&mut frame, &input);
                assert!(
                    (0..h).all(|y| !frame.row(y).contains(&0)),
                    "{w}x{h} at {at}"
                );
            }
        }
    }
}

#[test]
fn the_plan_waits_for_the_visitor() {
    let mut scene = Gallery::default();
    scene.resize(480, 270, Side::Left);
    let mut out = Out::new();
    let mut input = Input {
        at: 0.54,
        said: &[("talk", 3)],
        ..Input::default()
    };
    scene.step(&input, &mut out);
    input.time = 100.;
    assert!(scene.story(&input) < 0.46);
    input.said = &[("talk", 4)];
    scene.step(&input, &mut out);
    input.time += 2.;
    scene.step(&input, &mut out);
    assert!(flight::airborne(scene.story(&input)));
    input.time += 3.;
    assert!(scene.story(&input) > flight::IGNITION);
    assert!(!flight::airborne(scene.story(&input)));
}

#[test]
fn approval_runs_once_and_can_be_replayed_after_landing() {
    let mut scene = Gallery::default();
    scene.resize(200, 150, Side::Middle);
    let mut out = Out::new();
    let mut input = Input {
        at: 0.5,
        dt: 0.05,
        said: &[("talk", 4)],
        ..Input::default()
    };
    for i in 0..=100 {
        input.time = i as f32 * input.dt;
        scene.step(&input, &mut out);
        input.said = &[];
    }
    assert_eq!(out.sounds, [Sound::Whoosh, Sound::Chime]);
    input.said = &[("talk", 4)];
    scene.step(&input, &mut out);
    assert!(scene.story(&input) < flight::TAKEOFF);
}

#[test]
fn calm_freezes_the_plan_even_after_tapping_the_water() {
    let mut scene = Gallery::default();
    scene.resize(130, 110, Side::Middle);
    let mut out = Out::new();
    let mut input = Input {
        at: 0.5,
        pointer: Some((12, 96)),
        tap: true,
        ..Input::default()
    };
    scene.step(&input, &mut out);
    input.tap = false;
    input.dt = 0.05;
    for _ in 0..5 {
        scene.step(&input, &mut out);
    }
    input.calm = true;
    input.time = 12.;
    input.at = 0.92;
    let mut quiet = Frame::new(130, 110);
    let mut fresh = Frame::new(130, 110);
    scene.draw(&mut quiet, &input);
    Gallery::default().draw(
        &mut fresh,
        &Input {
            calm: true,
            ..Input::default()
        },
    );
    for y in 0..110 {
        assert_eq!(fresh.row(y), quiet.row(y));
    }
}

#[test]
fn taps_cycle_through_four_gestures_without_approving() {
    let mut scene = Gallery::default();
    scene.resize(200, 150, Side::Middle);
    let mut out = Out::new();
    for kind in [0, 1, 2, 3, 0] {
        let input = Input {
            at: 0.5,
            tap: true,
            pointer: Some((94, 64)),
            ..Input::default()
        };
        scene.step(&input, &mut out);
        assert_eq!(scene.reaction, Some((kind, 0.)));
        assert!(scene.story(&input) < 0.46);
    }
    assert_eq!(out.sounds, [Sound::Bird; 5]);
}
