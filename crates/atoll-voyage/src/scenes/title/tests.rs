use super::*;
use atoll_tide::GLOW;

#[test]
fn both_shores_cover_every_viewport_and_calm_freezes_the_camera() {
    for dawn in [false, true] {
        let mut scene = harbour(dawn);
        for (w, h) in [
            (110, 80),
            (130, 110),
            (200, 150),
            (400, 190),
            (195, 150),
            (480, 130),
            (480, 150),
            (480, 190),
            (640, 190),
            (853, 190),
            (853, 130),
            (170, 230),
            (195, 422),
            (480, 270),
            (640, 460),
        ] {
            let mut f = Frame::new(w, h);
            let mut out = Out::new();
            let side = if h <= 190 {
                Side::Middle
            } else if dawn || h > w {
                Side::Top
            } else {
                Side::Left
            };
            scene.resize(w, h, side);
            let mut still = None;
            for calm in [false, true] {
                for at in [0., 0.5, 1.] {
                    let input = Input {
                        time: 4.7 + at * 7.0,
                        dt: 0.03,
                        at,
                        calm,
                        side,
                        pointer: Some((w - 2, h - 5)),
                        tap: true,
                        ..Input::default()
                    };
                    f.clear(0);
                    scene.step(&input, &mut out);
                    scene.draw(&mut f, &input);
                    assert!((0..h).all(|y| f.row(y).iter().all(|ink| ink & !GLOW != 0)));
                    if calm {
                        let pixels = (0..h).flat_map(|y| f.row(y).to_vec()).collect::<Vec<_>>();
                        assert_eq!(still.get_or_insert_with(|| pixels.clone()), &pixels);
                    }
                }
            }
        }
    }
}

#[test]
fn cards_open_above_the_water_and_keep_the_beacon_in_frame() {
    for (w, h) in [
        (110, 80),
        (130, 110),
        (176, 125),
        (187, 137),
        (188, 138),
        (200, 150),
        (287, 151),
        (288, 152),
        (340, 154),
        (359, 181),
        (360, 182),
        (232, 126),
        (400, 190),
        (480, 80),
        (480, 270),
    ] {
        for dawn in [false, true] {
            for at in [0., 0.3, 0.5, 0.7, 1.] {
                let input = Input {
                    side: Side::Middle,
                    at,
                    ..Input::default()
                };
                for drift in [(-6, -6), (6, 6)] {
                    let v = View::from_input(w, h, &input, dawn, drift);
                    let (x, y) = v.beacon();
                    let radius = v.block() * 5 / 2;
                    assert!(x >= radius && x + radius < w && y > radius);
                    assert!(v.gate.1 + 2 * v.block() < h);
                    let (x, y) = v.boat();
                    let half = if v.small_boat() { 21 } else { 33 };
                    assert!(x >= half && x + half < w && y + 2 < h);
                }
            }
        }
    }
}

#[test]
fn a_tap_at_either_edge_sends_the_fish_into_the_frame() {
    for x in [1, 128] {
        let mut f = Frame::new(130, 110);
        jump(&mut f, (x, 95), 0.41);
        let mut included = 0;
        for y in 55..90 {
            included += f.row(y).iter().filter(|&&c| c != 0).count();
        }
        assert!(included > 4);
    }
}

#[test]
fn the_beacon_and_sea_answer_different_taps() {
    let mut scene = Harbour::default();
    scene.resize(480, 270, Side::Left);
    let mut input = Input {
        time: 4.0,
        tap: true,
        ..Input::default()
    };
    let mut out = Out::new();
    input.pointer = Some(scene.view(&input).beacon());
    scene.step(&input, &mut out);
    assert!(scene.reply > 0.0 && scene.fish.is_none());
    input.pointer = Some((220, 230));
    scene.step(&input, &mut out);
    assert_eq!(scene.fish, Some(((220, 230), 4.0)));
    assert_eq!(out.sounds, [Sound::Lamp, Sound::Splash]);
}

#[test]
fn the_skyline_and_skiff_clear_the_page_overlays() {
    for w in [195, 390, 480, 640, 853] {
        for h in 130..=190 {
            if w == 195 && h != 150 {
                continue;
            }
            for at in [0., 0.5, 1.] {
                let input = Input {
                    side: Side::Middle,
                    at,
                    ..Input::default()
                };
                for drift in [(-6, -6), (6, 6), (-6, 6), (6, -6)] {
                    let v = View::from_input(w, h, &input, false, drift);
                    let top = (h + 4) / 5;
                    assert!(v.beacon().1 - 3 * v.block() > top);
                    assert!(v.castle.1 - 36 >= top);
                    let (x, y) = v.boat();
                    if v.phone() {
                        assert!(y + 1 < h - 36);
                    } else {
                        let tree = if v.low_roof() { v.mast_height() } else { 72 };
                        assert!(v.yard.1 - tree.max(v.mast_height() + 1) >= top);
                        assert!(v.yard.1 + 16 <= h - 36);
                        assert!(v.gate.0 + 56 < w / 2 - 60);
                        assert!(x - 37 > w / 2 + 60);
                        assert!((y + 2) * 100 < h * 86);
                    }
                }
            }
        }
    }
}

#[test]
fn the_closing_words_have_open_water_above_the_friends() {
    for w in [480, 640, 853] {
        let mut f = Frame::new(w, 130);
        let half = (w / 6).max(100);
        for at in [0., 0.4, 0.5, 0.53, 0.56, 1.] {
            let input = Input {
                side: Side::Middle,
                at,
                time: 4.,
                ..Input::default()
            };
            for drift in [(-6, -6), (6, 6)] {
                let v = View::from_input(w, 130, &input, true, drift);
                assert!(v.closing() && !v.arena());
                assert!(v.gate.0 + 56 < w / 2 - half);
                assert!(v.yard.0 - 60 > w / 2 + half);
                f.clear(0);
                dawn::foreground(&mut f, &v, at);
                for y in 35..95 {
                    assert!((w / 2 - 100..w / 2 + 100).all(|x| f.get(x, y) == 0));
                }
            }
        }
    }
}
