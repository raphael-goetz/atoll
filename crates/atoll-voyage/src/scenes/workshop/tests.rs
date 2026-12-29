use super::*;
use atoll_tide::{GLOW, ink::*};

fn step(scene: &mut Workshop, said: &[(&str, i32)]) -> Out {
    let mut out = Out::default();
    scene.step(
        &Input {
            at: 0.5,
            said,
            ..Input::default()
        },
        &mut out,
    );
    out
}

#[test]
fn framed_layouts_keep_the_whole_drawing_visible() {
    let mut scene = Workshop::new();
    for (w, h) in [
        (110, 80),
        (130, 110),
        (200, 150),
        (400, 190),
        (170, 230),
        (195, 422),
        (480, 270),
        (640, 460),
        (290, 230),
        (320, 422),
        (640, 230),
    ] {
        scene.resize(w, h, Side::Middle);
        let mut frame = Frame::new(w, h);
        let grid = grid(w, h);
        assert!(grid.w >= 48);
        assert!(scene.layout.pots.bottom() <= h);
        assert!(scene.layout.pots.x >= 0);
        assert!(scene.layout.pots.right() <= w);
        assert!(grid.x >= 0 && grid.right() <= w && grid.y >= 0 && grid.bottom() < h);
        assert_eq!(grid.w % 16, 0);
        let mut out = Out::default();
        for at in [0., 0.3, 0.5, 0.7, 1.] {
            for calm in [false, true] {
                let input = Input {
                    at,
                    calm,
                    time: 5.,
                    ..Input::default()
                };
                scene.step(&input, &mut out);
                scene.draw(&mut frame, &input);
                assert_ne!(frame.get(0, 0), 0);
                assert_ne!(frame.get(w - 1, h - 1), 0);
                if calm || at == 0.5 {
                    assert_eq!(frame.get(grid.x + grid.w - 1, grid.y) & !GLOW, TEAL_3);
                }
            }
        }
        let reports: Vec<_> = out.messages.iter().filter(|(k, _)| *k == "grid").collect();
        assert_eq!(reports.len(), 1);
        assert_eq!(
            reports[0].1,
            format!("{},{},{},{}", grid.x, grid.y, grid.w, grid.h)
        );
    }
}

#[test]
fn a_quick_mirrored_pointer_stroke_is_one_undo_action() {
    let mut scene = Workshop::new();
    step(&mut scene, &[("clear", 1), ("colour", 3), ("mirror", 1)]);
    let rect = scene.layout.grid;
    let mut out = Out::new();
    for (x, y, tap, down) in [
        (0, 0, true, true),
        (4, 9, false, true),
        (7, 15, false, false),
    ] {
        let pointer = Some((rect.x + x * rect.w / 16, rect.y + y * rect.h / 16));
        scene.step(
            &Input {
                at: 0.5,
                pointer,
                tap,
                down,
                ..Input::default()
            },
            &mut out,
        );
    }
    for y in 0..16 {
        let row: Vec<_> = (0..16)
            .filter(|&x| scene.edit.paper.get(x, y) == RED_7)
            .collect();
        assert_eq!(row.len(), 2);
        assert_eq!(row[0] + row[1], 15);
    }
    assert!(!scene.edit.paper.fits_as_hat());
    assert_eq!(
        out.messages
            .iter()
            .filter(|(name, _)| *name == "held")
            .count(),
        1
    );
    step(&mut scene, &[("undo", 1)]);
    assert_eq!(scene.edit.paper, Picture::EMPTY);
}

#[test]
fn keyboard_eraser_pots_and_undo_share_the_same_canvas() {
    let mut scene = Workshop::new();
    step(
        &mut scene,
        &[
            ("clear", 0),
            ("move", 0),
            ("move", 1),
            ("colour", 9),
            ("paint", 1),
        ],
    );
    assert_eq!(scene.edit.paper.get(6, 6), TEAL_1);
    let tray = scene.layout.pots;
    let mut out = Out::default();
    scene.step(
        &Input {
            at: 0.5,
            pointer: Some((tray.right() - 2, tray.y + 3)),
            tap: true,
            ..Input::default()
        },
        &mut out,
    );
    assert!(out.messages.contains(&("colour", "12".to_owned())));
    step(&mut scene, &[("paint", 1)]);
    assert_eq!(scene.edit.paper, Picture::EMPTY);
    step(&mut scene, &[("undo", 1), ("move", 3), ("move", 2)]);
    assert_eq!(scene.edit.paper.get(6, 6), TEAL_1);
    assert_eq!(scene.edit.cursor, (7, 7));
    assert!(!scene.edit.demo);
}

#[test]
fn customer_holds_each_design_and_shelf_keeps_an_independent_copy() {
    let mut scene = Workshop::new();
    let mut frame = Frame::new(480, 270);
    for id in 0..6 {
        let out = step(&mut scene, &[("item", id)]);
        assert!(out.messages.iter().any(|(name, _)| *name == "item"));
        assert!(
            out.messages
                .contains(&("held", "The customer holds your drawing".to_owned()))
        );
        assert_eq!(scene.edit.paper, Picture::item(id as usize));
        assert!(
            scene
                .edit
                .paper
                .0
                .iter()
                .all(|ink| editor::PAINT.contains(ink))
        );
        scene.draw(
            &mut frame,
            &Input {
                at: 0.5,
                ..Input::default()
            },
        );
    }
    let hat = scene.edit.paper;
    for _ in 0..210 {
        scene.step(
            &Input {
                dt: 0.05,
                at: 0.5,
                ..Input::default()
            },
            &mut Out::default(),
        );
    }
    assert_eq!(scene.guest, 1);
    step(&mut scene, &[("clear", 1)]);
    assert_eq!(scene.keepsake, hat);
}

#[test]
fn wide_pictures_fit_the_seedling_and_first_touch_stops_the_demo() {
    let mut scene = Workshop::new();
    let start = scene.edit.paper;
    assert_ne!(start, Picture::item(0));
    assert_ne!(start, Picture::EMPTY);
    step(&mut scene, &[("colour", 1)]);
    scene.step(
        &Input {
            at: 0.5,
            time: 9.,
            ..Input::default()
        },
        &mut Out::new(),
    );
    assert_eq!(scene.edit.paper, start);
    step(&mut scene, &[("clear", 1), ("paint", 1)]);
    for _ in 0..6 {
        step(&mut scene, &[("move", 2), ("paint", 1)]);
    }
    assert!(scene.edit.paper.fits_as_hat());
}

#[test]
fn a_stroke_reaches_the_edge_without_crossing_the_sheet_on_return() {
    let mut scene = Workshop::new();
    scene.resize(130, 110, Side::Middle);
    step(&mut scene, &[("clear", 0), ("colour", 7)]);
    let grid = scene.layout.grid;
    let n = grid.w / 16;
    for (x, y, tap, down) in [
        (7, 5, true, true),
        (24, 5, false, true),
        (2, 1, false, false),
    ] {
        let pointer = Some((grid.x + n * x + n / 2, grid.y + n * y + n / 2));
        scene.step(
            &Input {
                pointer,
                tap,
                down,
                ..Input::default()
            },
            &mut Out::new(),
        );
    }
    for x in 7..16 {
        assert_eq!(scene.edit.paper.get(x, 5), BLUE_18);
    }
    assert_eq!(scene.edit.paper.get(2, 1), BLUE_18);
    assert_eq!(scene.edit.paper.0.iter().filter(|&&c| c != 0).count(), 10);
    step(&mut scene, &[("undo", 0)]);
    assert_eq!(scene.edit.paper, Picture::EMPTY);
}

#[test]
fn selecting_ink_after_the_demo_does_not_send_the_customer_away() {
    let mut scene = Workshop::new();
    for i in 0..180 {
        scene.step(
            &Input {
                time: i as f32 * 0.05,
                dt: 0.05,
                ..Input::default()
            },
            &mut Out::new(),
        );
    }
    step(&mut scene, &[("colour", 3)]);
    assert_eq!(scene.edit.idle, 0.);
    assert_eq!(scene.keepsake, Picture::EMPTY);
    let out = step(
        &mut scene,
        &[("clear", 0), ("paint", 0), ("colour", 12), ("paint", 0)],
    );
    assert_eq!(
        out.messages.last(),
        Some(&("held", "The canvas is empty.".into()))
    );
}

#[test]
fn every_sample_and_paint_slot_can_be_picked_directly() {
    let mut scene = Workshop::new();
    for (w, h) in [(110, 80), (130, 110), (200, 150), (300, 160), (400, 190)] {
        scene.resize(w, h, Side::Middle);
        let l = scene.layout;
        let tap = |scene: &mut Workshop, x, y| {
            let mut out = Out::new();
            scene.step(
                &Input {
                    pointer: Some((x, y)),
                    tap: true,
                    ..Input::default()
                },
                &mut out,
            );
            out
        };
        for index in 0..6 {
            let r = l.item_slot(index);
            let out = tap(&mut scene, r.x + r.w / 2, r.y + r.h / 2);
            assert!(out.messages.contains(&("preset", index.to_string())));
            assert_eq!(scene.edit.paper, Picture::item(index as usize));
        }
        let pitch = l.pots.w / 13;
        for index in 0..13 {
            let out = tap(
                &mut scene,
                l.pots.x + index * pitch + pitch / 2,
                l.pots.y + pitch / 2,
            );
            assert!(out.messages.contains(&("colour", index.to_string())));
            assert_eq!(scene.edit.colour, index as usize);
        }
    }
}

#[test]
fn the_demo_brush_predicts_each_new_pixel_and_leaves_the_sample_intact() {
    let mut scene = Workshop::new();
    let sword = Picture::item(0);
    for i in 1..=31 {
        let mut predicted = scene.edit.paper;
        if let Some((x, y)) = scene.edit.tip {
            let colour = scene.edit.brush_ink();
            assert_ne!(colour, 0);
            assert_eq!(colour, sword.get(x, y));
            assert_eq!(predicted.get(x, y), 0);
            predicted.0[(y * 16 + x) as usize] = colour;
        }
        scene.step(
            &Input {
                time: (i as f32 + 0.01) / 10.,
                ..Input::default()
            },
            &mut Out::new(),
        );
        assert_eq!(scene.edit.paper, predicted);
    }
    assert_eq!(scene.edit.paper, sword);
}

#[test]
fn the_actors_leave_every_cell_clear_during_the_celebration_and_swing() {
    let mut scene = Workshop::new();
    step(&mut scene, &[("clear", 0)]);
    scene.edit.paper = Picture(std::array::from_fn(|i| editor::PAINT[i % 12]));
    for (w, h) in [
        (110, 80),
        (130, 110),
        (170, 230),
        (195, 422),
        (200, 150),
        (300, 160),
        (320, 180),
        (400, 190),
        (480, 270),
    ] {
        scene.resize(w, h, Side::Middle);
        let mut frame = Frame::new(w, h);
        let r = scene.layout.grid;
        let cell = r.w / 16;
        for pause in [0.92, 3.13] {
            scene.edit.idle = pause;
            scene.draw(
                &mut frame,
                &Input {
                    time: pause,
                    ..Input::default()
                },
            );
            for y in r.y..r.bottom() {
                for x in r.x..r.right() {
                    assert_eq!(
                        frame.get(x, y),
                        scene.edit.paper.get((x - r.x) / cell, (y - r.y) / cell) | GLOW,
                        "{w}x{h} at {pause}, ({x},{y})"
                    );
                }
            }
        }
    }
}

#[test]
fn rapid_palette_changes_continue_from_the_visible_slot_and_calm_skips_the_slide() {
    let mut scene = Workshop::new();
    step(&mut scene, &[("colour", 12)]);
    scene.step(
        &Input {
            dt: 0.05,
            ..Input::default()
        },
        &mut Out::new(),
    );
    let partial = scene.edit.selection(false).0;
    assert!((0.1..11.9).contains(&partial));
    step(&mut scene, &[("colour", 1)]);
    assert!((scene.edit.selection(false).0 - partial).abs() < 0.001);
    scene.step(
        &Input {
            calm: true,
            said: &[("colour", 8)],
            ..Input::default()
        },
        &mut Out::new(),
    );
    assert_eq!(scene.edit.selection(true), (8., 0.));
    assert_eq!(scene.edit.selection(false), (8., 0.));
}
