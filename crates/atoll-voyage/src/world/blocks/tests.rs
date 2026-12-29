//! Artwork and map contracts shared by all nine scenes.

use super::*;
use atoll_tide::{NAMES, Rect};
use std::collections::BTreeSet;

fn colours(frame: &Frame) -> BTreeSet<Ink> {
    let mut set = BTreeSet::new();
    for y in 0..frame.h() {
        for x in 0..frame.w() {
            set.insert(frame.get(x, y));
        }
    }
    set.remove(&0);
    set
}

#[test]
fn the_three_distances_cover_the_same_alphabet() {
    assert_eq!(CODES.len(), 39);
    assert_eq!(CODES.bytes().collect::<BTreeSet<_>>().len(), 39);
    for size in [4, 8, 16] {
        let Some(strip) = strip(size) else {
            panic!("missing {size}px art");
        };
        assert_eq!(strip.len(), 56);
        for id in 0..strip.len() {
            let sprite = strip.at(id);
            assert_eq!((sprite.w(), sprite.h()), (size, size));
            assert_eq!(sprite.anchor(), (size / 2, size - 1));
            let inks: BTreeSet<_> = sprite
                .pixels()
                .iter()
                .copied()
                .filter(|&i| i != 0)
                .collect();
            assert!(
                !inks.is_empty() && inks.len() <= 5,
                "{size}px tile {id}: {inks:?}"
            );
            assert!(inks.iter().all(|i| usize::from(i & !GLOW) < NAMES.len()));
        }
        for which in CODES.chars() {
            assert!(tile(which, size).is_some());
        }
        assert!(tile(' ', size).is_none());
        assert!(tile('☀', size).is_none());
    }
    assert!(tile('g', 9).is_none());
}

#[test]
fn three_patterns_per_material_follow_the_island_instead_of_the_camera() {
    for size in [4, 8, 16] {
        for &code in b"gspL" {
            let Some(strip) = strip(size) else {
                panic!("missing art");
            };
            let variants: BTreeSet<_> = (0..24)
                .map(|col| {
                    let index = picture(code, col, 0, &Look::default());
                    strip.at(index).pixels()
                })
                .collect();
            assert_eq!(variants.len(), 3, "{} at {size}px", char::from(code));
            let look = Look::default();
            for row in 0..24 {
                for col in 0..24 {
                    let id = picture(code, col, row, &look);
                    assert_ne!(id, picture(code, col + 1, row, &look));
                    assert_ne!(id, picture(code, col, row + 1, &look));
                }
            }
        }
    }
    let mut a = Frame::new(32, 16);
    let mut b = Frame::new(40, 24);
    let rows = ["LLpg", "gssp"];
    build(&mut a, &rows, 0, 16, 8, &Look::default());
    build(&mut b, &rows, 5, 19, 8, &Look::default());
    for y in 0..16 {
        for x in 0..32 {
            assert_eq!(a.get(x, y), b.get(x + 5, y + 3));
        }
    }
}

#[test]
fn only_placed_neighbours_affect_the_surface() {
    let mut f = Frame::new(24, 16);
    let rows = ["s  ", "g g"];
    let mut look = Look {
        shown: 1,
        ..Look::default()
    };
    build(&mut f, &rows, 0, 16, 8, &look);
    assert_eq!(f.get(0, 8), LEAF_7);
    assert_eq!(f.get(16, 8), 0);
    look.shown = 2;
    build(&mut f, &rows, 0, 16, 8, &look);
    assert_eq!(f.get(16, 8), LEAF_7);
    assert_eq!(f.get(0, 7), 0);
    look.shown = 3;
    build(&mut f, &rows, 0, 16, 8, &look);
    assert_ne!(f.get(0, 8), LEAF_7);
    assert_ne!(f.get(0, 7), 0);
    assert_eq!(f.get(16, 8), LEAF_7);
    assert_eq!(f.get(12, 13), 0);
}

#[test]
fn extinguished_and_unbuilt_lights_are_dark() {
    let mut f = Frame::new(48, 16);
    let rows = ["ont"];
    for look in [
        Look {
            lit: false,
            ..Look::default()
        },
        Look {
            shown: 0,
            ..Look::default()
        },
    ] {
        f.clear(0);
        build(&mut f, &rows, 0, 16, 16, &look);
        cast_with(&mut f, &rows, 0, 16, 16, &look);
        assert!(colours(&f).iter().all(|ink| ink & GLOW == 0));
        for x in 0..48 {
            assert_eq!(f.light_at(x, 8), 0);
        }
    }
    build(&mut f, &rows, 0, 16, 16, &Look::default());
    cast(&mut f, &rows, 0, 16, 16);
    assert!(colours(&f).iter().any(|ink| ink & GLOW != 0));
    for x in [8, 24, 40] {
        assert!(f.light_at(x, 8) > 0);
    }
    f.clear(0);
    cast(&mut f, &["n"], 0, 0, 16);
    assert!(f.light_at(8, 0) > 0);
}

#[test]
fn a_waterfall_streak_moves_across_cell_boundaries() {
    for size in [4, 8, 16] {
        let mut f = Frame::new(size, size * 3);
        let rows = ["W", "W", "W"];
        for step in 0..4 {
            let y = size - 2 + step;
            let look = Look {
                time: (y as f32 + 0.5) / (size as f32 * 2.25),
                ..Look::default()
            };
            build(&mut f, &rows, 0, size * 3, size, &look);
            assert_eq!(f.get(size / 4, y), SKY_10);
            assert_eq!(f.get(size / 4, y - 1), SKY_10);
        }
    }
}

#[test]
fn flowing_tiles_have_four_distinct_phases_and_a_seamless_loop() {
    for size in [4, 8, 16] {
        let Some(strip) = strip(size) else {
            panic!("missing art");
        };
        for (code, rate) in [(b'P', 6.), (b'W', 9.)] {
            let at = |i: f32| {
                let look = Look {
                    time: (i + 0.1) / rate,
                    ..Look::default()
                };
                strip.at(picture(code, 0, 0, &look)).pixels()
            };
            assert_eq!(
                (0..4).map(|i| at(i as f32)).collect::<BTreeSet<_>>().len(),
                4
            );
            assert_eq!(at(4.), at(0.));
        }
    }
}

#[test]
fn ground_shadows_never_brighten_a_material_or_dull_a_light() {
    let mut f = Frame::new(257, 2);
    for ink in 0..=u8::MAX {
        f.set(i32::from(ink) + 1, 0, ink);
    }
    shadow(&mut f, 0, 0, 256, 8);
    let luma = |ink: Ink| {
        let [r, g, b] = RGB[usize::from(ink)].map(u32::from);
        2126 * r + 7152 * g + 722 * b
    };
    for ink in 0..=u8::MAX {
        let shade = f.get(i32::from(ink) + 1, 0);
        if ink == 0 || ink & GLOW != 0 || usize::from(ink) >= RGB.len() {
            assert_eq!(ink, shade);
        } else {
            assert!(luma(shade) <= luma(ink), "ink {ink} brightened to {shade}");
        }
    }
}

#[test]
fn fragments_fit_the_original_tile_exactly_at_impact() {
    for size in [4, 8, 16] {
        let mut f = Frame::new(size, size);
        for code in CODES.chars() {
            let Some(sprite) = tile(code, size) else {
                panic!("missing tile")
            };
            f.clear(0);
            break_block(&mut f, code, 0, size, size, 0.);
            for y in 0..size {
                for x in 0..size {
                    assert_eq!(f.get(x, y), sprite.get(x, y), "{code} at {size}px");
                }
            }
        }
    }
}

#[test]
fn placement_overshoots_one_pixel_and_chips_use_the_original_ink() {
    let mut f = Frame::new(64, 64);
    for (time, top) in [(0.15, 23), (0.31, 24)] {
        f.clear(0);
        place(&mut f, 'y', 24, 40, 16, time);
        assert_eq!(f.get(24, top - 1), 0);
        assert_ne!(f.get(24, top), 0);
    }
    let source = colours(&f);
    f.clear(0);
    break_block(&mut f, 'y', 24, 40, 16, 0.2);
    let debris = colours(&f);
    assert!(!debris.is_empty() && debris.is_subset(&source));
    f.clear(0);
    break_block(&mut f, 'y', 24, 40, 16, 0.55);
    assert!(colours(&f).is_empty());
    let bounds = Rect::new(3, 8, 16, 4);
    f.rect(bounds.x, bounds.y, bounds.w, bounds.h, LEAF_7);
    f.set(6, 9, GOLD_2 | GLOW);
    shadow(&mut f, 3, 8, 24, 16);
    assert_eq!(f.get(6, 9), GOLD_2 | GLOW);
    assert_eq!(f.get(10, 9), LEAF_4);
    assert_eq!(f.get(22, 9), 0);
}

#[test]
fn the_current_stays_inside_the_glass_when_scrolled_or_partly_built() {
    let rows = [" qqq ", "qqPqq", "qPPPq", "qPPPq", "qPPPq"];
    let mut full = Frame::new(80, 80);
    let mut crop = Frame::new(30, 26);
    for shown in [1, 8, 12, 16, 19, usize::MAX] {
        let look = Look {
            shown,
            time: 1.75,
            ..Look::default()
        };
        full.clear(0);
        crop.clear(0);
        build(&mut full, &rows, 0, 80, 16, &look);
        build(&mut crop, &rows, -29, 36, 16, &look);
        for y in 0..crop.h() {
            for x in 0..crop.w() {
                assert_eq!(
                    crop.get(x, y),
                    full.get(x + 29, y + 44),
                    "crop at {x},{y}, shown={shown}"
                );
            }
        }
        if shown == 8 {
            assert_eq!(full.get(51, 48), 0);
        }
    }
}

#[test]
fn distant_gates_keep_their_border_and_a_moving_highlight() {
    for (rows, width) in [(&["PP", "PP"][..], 8), (&["PPP", "PPP", "PPP"][..], 12)] {
        let mut f = Frame::new(width + 2, width + 2);
        let mut highlights = BTreeSet::new();
        for time in [0., 0.2, 0.4] {
            f.clear(0);
            build(
                &mut f,
                rows,
                1,
                width + 1,
                4,
                &Look {
                    time,
                    ..Look::default()
                },
            );
            let mut glints = Vec::new();
            for y in 1..=width {
                assert_eq!(f.get(0, y), 0);
                assert_eq!(f.get(width + 1, y), 0);
                assert_eq!(f.get(y, 0), 0);
                assert_eq!(f.get(y, width + 1), 0);
                assert!(f.get(1, y) & GLOW != 0 && f.get(width, y) & GLOW != 0);
                for x in 2..width {
                    if f.get(x, y) == SKY_10 | GLOW {
                        glints.push((x, y));
                    }
                }
            }
            assert!(colours(&f).contains(&BLUE_11));
            highlights.insert(glints);
        }
        assert_eq!(highlights.len(), 3);
    }
}
