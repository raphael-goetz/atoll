//! Rendering invariants used by the browser and the preview.

use atoll_tide::{
    Font, Frame, GLOW, How, Mood, NAMES, RGB, Rect, Rng, Screen, Sprite, Strip, bayer, ease,
    ink::*, ramp_swap,
};

#[test]
fn every_palette_entry_roundtrips_with_and_without_glow() {
    let source = include_str!("../palette.txt");
    assert_eq!(RGB.len(), source.lines().count() + 1);
    assert_eq!(RGB.len(), NAMES.len());
    assert!(RGB.len() <= 128);
    let mut frame = Frame::new(256, 1);
    for (i, line) in source.lines().enumerate() {
        let [r, g, b] = RGB[i + 1];
        assert_eq!(line, format!("{} #{r:02X}{g:02X}{b:02X}", NAMES[i + 1]));
        assert!(!RGB[1..=i].contains(&RGB[i + 1]));
    }
    for x in 0..256 {
        frame.set(x, 0, x as u8);
        frame.light(x, 0, x as u8);
    }
    let mut rgba = [[0; 4]; 256];
    Screen::new().show(&frame, &Mood::PLAIN, rgba.as_flattened_mut());
    for (i, pixel) in rgba.into_iter().enumerate() {
        let id = i & 127;
        if id == 0 || id >= RGB.len() {
            assert_eq!(pixel, [0; 4]);
        } else {
            let [r, g, b] = RGB[id];
            assert_eq!(pixel, [r, g, b, 255]);
        }
    }
}

#[test]
fn outside_primitives_clip_even_at_extreme_coordinates() {
    let mut f = Frame::new(5, 4);
    f.rect(-1, -1, 3, 3, 2);
    f.rect(1, 1, -1, 1, 3);
    f.disc(-1, 3, 1, 4);
    f.line(i32::MIN, 2, i32::MAX, 2, 7);
    f.set(5, 0, 11);
    f.set(-1, 1, 12);
    f.lamp(i32::MAX, i32::MIN, 10, 255);
    assert_eq!(f.get(-1, 1), 0);
    assert_eq!(f.row(0), [2, 2, 0, 0, 0]);
    assert_eq!(f.row(1), [2, 2, 0, 0, 0]);
    assert_eq!(f.row(2), [7; 5]);
    assert_eq!(f.row(3), [4, 0, 0, 0, 0]);
    assert!(f.row(4).is_empty());
    assert!(f.row(-1).is_empty());
    let mut empty = Frame::new(-1, 0);
    empty.line(-2, -2, 3, 3, 1);
    empty.disc(1, 1, 5, 1);
    empty.gradient(&[1, 2]);
    assert_eq!(empty.get(0, 0), 0);
}

#[test]
fn mirror_keeps_the_anchor_and_respects_both_clip_edges() {
    let s = Sprite::new(4, 2, vec![1, 2, 3, 4, 5, 0, 7, 8]);
    let mut f = Frame::new(7, 4);
    f.clear(9);
    f.draw(&s, 3, 1);
    assert_eq!(f.row(1), [9, 5, 9, 7, 8, 9, 9]);
    f.draw_with(
        &s,
        3,
        3,
        &How {
            flip: true,
            clip: Some(Rect::new(2, 2, 3, 2)),
            ..How::default()
        },
    );
    assert_eq!(f.row(2), [9, 9, 4, 3, 2, 9, 9]);
    assert_eq!(f.row(3), [9, 9, 8, 7, 9, 9, 9]);
    let part = s.part(Rect::new(-1, -1, 3, 3)).with_anchor(0, 0);
    assert_eq!(part.pixels(), [1, 2, 5, 0]);
    f.draw(&part, 6, 3);
    assert_eq!(f.get(6, 3), 1);
    assert_eq!(part.get(-1, 0), 0);
}

#[test]
fn waterline_halves_join_without_gaps_or_overdraw() {
    let s = Sprite::new(4, 4, vec![2; 16]).with_anchor(0, 0);
    let mut f = Frame::new(4, 4);
    f.draw_above(&s, 0, 0, 2);
    f.draw_with(
        &s,
        0,
        0,
        &How {
            solid: Some(3),
            ..How::default()
        }
        .below(2),
    );
    assert_eq!(f.row(1), [2; 4]);
    assert_eq!(f.row(2), [3; 4]);
    f.draw_below(&s, 0, 0, 3);
    assert_eq!(f.row(3), [2; 4]);
}

#[test]
fn dissolves_are_nested_and_move_with_the_sprite() {
    let s = Sprite::new(4, 4, vec![1; 16]).with_anchor(0, 0);
    for seen in 0..=16 {
        let mut f = Frame::new(7, 8);
        f.draw_with(
            &s,
            1,
            3,
            &How {
                seen,
                ..How::default()
            },
        );
        let mut count = 0;
        for y in 0..4 {
            for x in 0..4 {
                assert_eq!(f.get(x + 1, y + 3), u8::from(bayer(x, y) < seen));
                count += f.get(x + 1, y + 3);
            }
        }
        assert_eq!(count, seen);
    }
}

#[test]
fn row_copy_handles_horizontal_and_vertical_overlap_and_clipping() {
    let mut f = Frame::new(4, 3);
    f.row(0).copy_from_slice(&[1, 2, 3, 4]);
    f.row(1).copy_from_slice(&[5, 6, 7, 8]);
    f.light(1, 1, 190);
    f.copy_rows(Rect::new(0, 0, 4, 2), 1, 1, |i| -2 * i);
    assert_eq!(f.row(1), [5, 1, 2, 3]);
    assert_eq!(f.row(2), [6, 7, 8, 0]);
    assert_eq!(f.light_at(0, 2), 190);
    f.copy_rows(Rect::new(-1, 1, 4, 2), 0, 0, |_| 0);
    assert_eq!(f.row(0), [1, 5, 1, 2]);
    f.copy_rows(Rect::new(0, 0, 3, 1), 1, 0, |_| 0);
    assert_eq!(f.row(0), [1, 1, 5, 1]);
}

#[test]
fn illuminated_ink_and_fog_use_separate_layers() {
    let mut f = Frame::new(4, 1);
    f.clear(GOLD_2);
    f.set(1, 0, GOLD_2 | GLOW);
    f.light(2, 0, 180);
    f.light(2, 0, 100);
    f.set(3, 0, 0);
    let mut screen = Screen::default();
    let mut pixels = [[0; 4]; 4];
    let mut mood = Mood {
        shade: [0.5; 3],
        ..Mood::PLAIN
    };
    screen.show(&f, &mood, pixels.as_flattened_mut());
    assert_eq!(
        pixels,
        [
            [125, 107, 46, 255],
            [250, 214, 92, 255],
            [250, 214, 92, 255],
            [0; 4]
        ]
    );
    mood.haze = [11., 22., 33.];
    mood.fog = 1.0;
    screen.show(&f, &mood, pixels.as_flattened_mut());
    assert_eq!(pixels[0], [11, 22, 33, 255]);
    assert_eq!(pixels[3], [0; 4]);
    screen.show(&f, &mood, &mut [0; 3]);
    f.clear(1);
    assert_eq!(f.light_at(2, 0), 0);
}

#[test]
fn point_and_cone_fade_at_their_edges() {
    let mut f = Frame::new(41, 41);
    f.lamp(20, 20, 20, 255);
    assert_eq!(f.light_at(20, 20), 255);
    assert!(f.light_at(30, 20) > f.light_at(38, 20));
    assert_eq!(f.light_at(40, 20), 0);
    f.clear(1);
    f.beam(20, 20, 0., 0.25, 20, 200);
    assert!(f.light_at(30, 20) > 0);
    assert_eq!(f.light_at(10, 20), 0);
    assert_eq!(f.light_at(30, 10), 0);
    f.shadow(10, 10, 6, 2, 5, 16);
    assert_eq!(f.get(10, 10), 5);
    assert_eq!(f.get(10, 13), 1);
}

#[test]
fn costume_change_preserves_glow_and_other_inks() {
    let table = ramp_swap(
        &[RED_1, RED_2, RED_3],
        &[BLUE_1, BLUE_7, BLUE_12, BLUE_16, BLUE_17],
    );
    assert_eq!(table[RED_1 as usize], BLUE_1);
    assert_eq!(table[(RED_2 | GLOW) as usize], BLUE_12 | GLOW);
    assert_eq!(table[RED_3 as usize], BLUE_17);
    assert_eq!(table[GOLD_3 as usize], GOLD_3);
    assert_eq!(table[0], 0);
}

#[test]
fn every_printable_ascii_mark_fits_its_measured_box() {
    for font in [Font::Small, Font::Big] {
        let render = |ch: char| {
            let width = font.char_width(ch);
            let mut f = Frame::new(width + 2, font.height());
            let mut bytes = [0; 4];
            assert_eq!(f.text(font, 1, 0, ch.encode_utf8(&mut bytes), 1), width);
            let mut rows = Vec::new();
            for y in 0..f.h() {
                let row = f.row(y);
                assert_eq!((row[0], row[width as usize + 1]), (0, 0));
                rows.push(row.to_vec());
            }
            assert!(rows.iter().any(|r| r[1] == 1), "{font:?} left edge of {ch}");
            assert!(
                rows.iter().any(|r| r[width as usize] == 1),
                "{font:?} right edge of {ch}"
            );
            rows
        };
        let missing = render('\u{fffd}');
        for ch in ('!'..='~').chain("…·•–—“”‘’×÷±→←↑↓♥♡".chars()) {
            assert_ne!(render(ch), missing, "{font:?} missing {ch}");
        }
    }
}

#[test]
fn text_metrics_match_the_ink_even_when_drawn_offscreen() {
    for font in [Font::Small, Font::Big] {
        let mut f = Frame::new(256, 12);
        assert_eq!(font.width(""), 0);
        let text = "Atoll 42!";
        let w = f.text(font, 0, 0, text, 1);
        assert_eq!(w, font.width(text));
        assert_eq!(f.text(font, -500, 0, text, 2), w);
        assert!((0..font.height()).any(|y| f.get(w - 1, y) == 1));
        assert!((0..f.h()).all(|y| f.get(w, y) == 0));
        assert!(f.row(font.height()).iter().all(|&ink| ink == 0));
    }
}

#[test]
fn deterministic_loops_and_local_motion() {
    static FRAMES: [Sprite; 2] = [
        Sprite::packed(1, 1, 0, 0, &[0, 2]),
        Sprite::packed(1, 1, 0, 0, &[0, 4]),
    ];
    let strip = Strip::new(&FRAMES);
    assert_eq!(strip.looped(-0.2, 2.).get(0, 0), 4);
    assert_eq!(strip.looped(1., 2.).get(0, 0), 2);
    assert_eq!(strip.at(3).get(0, 0), 4);
    assert_eq!(ease::span(0.75, 1., 0.), 0.25);
    assert_eq!(ease::span(0.25, 0.5, 0.5), 0.);
    let (mut a, mut b) = (Rng::new(0), Rng::new(0));
    for _ in 0..128 {
        assert_eq!(a.next(), b.next());
        assert!((-4..8).contains(&a.range(-4, 8)));
        assert!((0.0..1.0).contains(&b.unit()));
    }
}

#[test]
fn the_colour_cache_follows_new_lights_and_changing_moods() {
    let mut f = Frame::new(1, 1);
    let mut screen = Screen::new();
    let mut pixel = [0; 4];
    let dark = Mood {
        shade: [0.; 3],
        ..Mood::PLAIN
    };
    f.set(0, 0, GOLD_2);
    screen.show(&f, &dark, &mut pixel);
    assert_eq!(pixel, [0, 0, 0, 255]);
    f.light(0, 0, 51);
    screen.show(&f, &dark, &mut pixel);
    assert_eq!(pixel, [50, 43, 18, 255]);
    screen.show(&f, &Mood::PLAIN, &mut pixel);
    assert_eq!(pixel, [250, 214, 92, 255]);
    f.clear(GOLD_2);
    f.light(0, 0, 51);
    screen.show(
        &f,
        &Mood {
            lamp: [0.; 3],
            ..Mood::PLAIN
        },
        &mut pixel,
    );
    assert_eq!(pixel, [200, 171, 74, 255]);
    assert_eq!(Mood::mix(Mood::NIGHT, Mood::DAWN, 1.), Mood::DAWN);
}
