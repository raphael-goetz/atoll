use super::*;

#[test]
fn every_viewport_has_an_opaque_chart_and_a_still_mode() {
    for (w, h, side) in [
        (110, 80, Side::Middle),
        (130, 110, Side::Middle),
        (130, 130, Side::Middle),
        (160, 120, Side::Middle),
        (200, 130, Side::Middle),
        (200, 150, Side::Middle),
        (400, 190, Side::Middle),
        (480, 270, Side::Middle),
        (170, 230, Side::Top),
        (195, 422, Side::Top),
        (480, 270, Side::Left),
        (640, 460, Side::Left),
    ] {
        let mut scene = new();
        scene.resize(w, h, side);
        let mut frame = Frame::new(w, h);
        let mut still = Vec::new();
        for calm in [false, true] {
            for at in [0.0, 0.5, 1.0] {
                let input = Input {
                    at,
                    time: at * 4.0,
                    dt: 0.05,
                    side,
                    calm,
                    ..Input::default()
                };
                scene.step(&input, &mut Out::new());
                scene.draw(&mut frame, &input);
                let pixels = inks(&mut frame);
                assert!(!pixels.contains(&0));
                if calm {
                    if !still.is_empty() {
                        assert_eq!(pixels, still);
                    }
                    still = pixels;
                }
            }
        }
    }
}

#[test]
fn list_focus_persists_until_reset_and_accepts_all_nine_sites() {
    let mut scene = new();
    scene.resize(480, 270, Side::Left);
    let mut frame = Frame::new(480, 270);
    let mut out = Out::new();
    for n in 1..=9 {
        out.clear();
        let input = Input {
            at: 0.5,
            dt: 0.05,
            said: &[("look", n), ("look", 10)],
            ..Input::default()
        };
        scene.step(&input, &mut out);
        assert_eq!(out.sounds.len(), 1);
        let idle = Input { said: &[], ..input };
        for _ in 0..15 {
            scene.step(&idle, &mut out);
        }
        scene.draw(&mut frame, &idle);
        assert_eq!(out.sounds.len(), 1);
        if n > 6 {
            assert!(frame.light_at(340, 135) > 0);
        }
    }
    let reset = Input {
        said: &[("look", 0)],
        dt: 0.05,
        at: 0.5,
        ..Input::default()
    };
    for _ in 0..16 {
        scene.step(&reset, &mut out);
    }
    scene.draw(&mut frame, &reset);
    assert_eq!(frame.light_at(340, 135), 0);
}
fn inks(frame: &mut Frame) -> Vec<u8> {
    let mut pixels = Vec::with_capacity((frame.w() * frame.h()) as usize);
    for y in 0..frame.h() {
        pixels.extend_from_slice(frame.row(y));
    }
    pixels
}

#[test]
fn calm_focus_is_immediate_silent_and_still_on_the_smallest_card() {
    let mut scene = new();
    scene.resize(110, 80, Side::Middle);
    let mut frame = Frame::new(110, 80);
    let mut out = Out::new();
    let idle = Input {
        side: Side::Middle,
        calm: true,
        ..Input::default()
    };
    scene.draw(&mut frame, &idle);
    let overview = inks(&mut frame);
    let mut choices = Vec::new();
    for n in 1..=9 {
        scene.step(
            &Input {
                said: &[("look", n)],
                ..idle
            },
            &mut out,
        );
        scene.draw(&mut frame, &idle);
        let selected = inks(&mut frame);
        assert!(selected != overview && !choices.contains(&selected));
        assert!(!selected.contains(&0));
        let later = Input {
            time: 23.0,
            dt: 0.05,
            at: 1.0,
            pointer: Some((102, 42)),
            ..idle
        };
        scene.step(&later, &mut out);
        scene.draw(&mut frame, &later);
        assert!(inks(&mut frame) == selected);
        choices.push(selected);
    }
    scene.step(
        &Input {
            said: &[("look", 0)],
            ..idle
        },
        &mut out,
    );
    scene.draw(&mut frame, &idle);
    assert!(inks(&mut frame) == overview);
    assert!(out.sounds.is_empty());
}

#[test]
fn lantern_exposes_ink_then_the_bank_closes() {
    let mut scene = new();
    scene.resize(200, 150, Side::Middle);
    let mut frame = Frame::new(200, 150);
    let mut out = Out::new();
    let idle = Input {
        side: Side::Middle,
        at: 0.5,
        dt: 0.05,
        time: 4.0,
        ..Input::default()
    };
    scene.draw(&mut frame, &idle);
    let blank = inks(&mut frame);
    let p = (182, 73);
    scene.step(
        &Input {
            pointer: Some(p),
            ..idle
        },
        &mut out,
    );
    scene.draw(&mut frame, &idle);
    assert!(frame.light_at(p.0, p.1) > 0);
    scene.step(&idle, &mut out);
    scene.draw(&mut frame, &idle);
    assert!(
        inks(&mut frame) != blank,
        "the opening should outlive the lamp"
    );
    for _ in 0..14 {
        scene.step(&idle, &mut out);
    }
    scene.draw(&mut frame, &idle);
    assert!(inks(&mut frame) == blank);
    assert_eq!(frame.light_at(p.0, p.1), 0);
}

#[test]
fn changing_course_mid_glide_does_not_jump_or_replay_a_cue() {
    let mut scene = new();
    scene.resize(200, 150, Side::Middle);
    let mut out = Out::new();
    let mut frame = Frame::new(200, 150);
    let mut input = Input {
        side: Side::Middle,
        at: 0.5,
        dt: 0.05,
        time: 4.0,
        said: &[("look", 3)],
        ..Input::default()
    };
    for _ in 0..5 {
        scene.step(&input, &mut out);
    }
    scene.draw(&mut frame, &input);
    let before = inks(&mut frame);
    input.dt = 0.0;
    input.said = &[("look", 0), ("look", 9)];
    scene.step(&input, &mut out);
    scene.draw(&mut frame, &input);
    assert!(inks(&mut frame) == before);
    assert_eq!(out.sounds, [Sound::Lamp, Sound::Wind]);
}
