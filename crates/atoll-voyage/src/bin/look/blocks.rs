//! A contact sheet over a miniature village, using the same builder as the page.

mod framed;
mod light;

use atoll_tide::{Font, Frame, GLOW, Mood, bayer, ink::*};
use atoll_voyage::{
    Input, Out, Scene, Side,
    world::blocks::{self, Look},
};
use light::Light;

pub(super) struct Village;

impl Scene for Village {
    fn resize(&mut self, _w: i32, _h: i32, _side: Side) {}
    fn step(&mut self, _input: &Input<'_>, _out: &mut Out) {}
    fn draw(&self, f: &mut Frame, input: &Input<'_>) {
        let t = if input.calm { 0.0 } else { input.time };
        let light = Light::at(input.at);
        let look = Look {
            time: t,
            lit: light.lit,
            ..Look::default()
        };
        f.clear(STONE_1);
        if f.w() < 468 || f.h() < 270 {
            framed::draw(f, &look, &light);
            return;
        }
        let x = (f.w() - 480) / 2;
        let y = f.h() - 176;
        sky(f, x, y, &light);
        islands(f, x, y, &look);
        shoreline(f, x, y, &look, &light);
        atlas(f, x, y, &look);
    }
    fn mood(&self, input: &Input<'_>) -> Mood {
        Light::at(input.at).mood
    }
}

fn atlas(f: &mut Frame, x: i32, base: i32, look: &Look) {
    let top = (base - 94) / 2;
    f.rect(0, 0, f.w(), base, STONE_1);
    for (i, c) in blocks::CODES.chars().enumerate() {
        let column = i as i32 % 20;
        let row = i as i32 / 20;
        let left = x + 27 + column * 22;
        let y = top + 3 + row * 28;
        f.rect(left - 2, y - 1, 20, 19, INDIGO_2);
        let mut bytes = [0; 4];
        let name = c.encode_utf8(&mut bytes);
        blocks::build(f, &[name], left, y + 16, 16, look);
        f.text(
            Font::Small,
            left + (16 - Font::Small.width(name)) / 2,
            y + 19,
            name,
            WHITE_1 | GLOW,
        );
        for (size, y) in [(8, top + 69), (4, top + 86)] {
            let u = x + 30 + i as i32 * 11;
            f.rect(u - 1, y - size - 1, size + 2, size + 2, INDIGO_2);
            blocks::build(f, &[name], u, y, size, look);
        }
    }
    for (size, y) in [
        ("16", top + 9),
        ("16", top + 37),
        ("8", top + 63),
        ("4", top + 81),
    ] {
        f.text(Font::Small, x + 9, y, size, GOLD_2 | GLOW);
    }
    f.rect(0, base - 1, f.w(), 1, INDIGO_11);
}

fn sky(f: &mut Frame, x: i32, y: i32, light: &Light) {
    let ramp = &light.sky[1..];
    for (i, &ink) in ramp.iter().enumerate() {
        let top = y + i as i32 * 14;
        f.rect(0, top, f.w(), 14, ink);
        if i != 0 {
            for u in 0..f.w() {
                for v in -2..2 {
                    if bayer(u, v) < (v + 2) as u8 * 4 {
                        f.set(u, top + v, ink);
                    } else {
                        f.set(u, top + v, ramp[i - 1]);
                    }
                }
            }
        }
    }
    light.sun_or_moon(f, y, x + 251, y + 42, 14);
    for (u, v, w) in [
        (2, 60, 45),
        (14, 52, 48),
        (36, 44, 12),
        (90, 72, 48),
        (230, 68, 64),
        (247, 62, 20),
        (312, 38, 64),
        (328, 30, 40),
        (336, 22, 24),
        (429, 51, 60),
    ] {
        f.rect(x + u, y + v, w, 8, light.cloud[1]);
        f.rect(x + u, y + v, w, 2, light.cloud[2]);
    }
}

fn islands(f: &mut Frame, x: i32, y: i32, look: &Look) {
    let far = [
        "      r      ",
        "     rrr  U  ",
        "   u  w  u   ",
        "   bbbwbbb   ",
        "ssggoogggggss",
        "    mccm     ",
    ];
    for (u, v) in [(340, 80), (208, 112)] {
        blocks::build(f, &far, x + u, y + v, 4, look);
    }
    let mill = [
        "      l      ",
        "     rrr     ",
        "    rrrrr    ",
        "   rrrrrrr   ",
        "   nwoowwn   ",
        " M  wwww  L  ",
        "LLL wuuw LLL ",
        " l  woow  l  ",
        "ggggggggggggg",
        " mccsccscmms ",
        "   csmcscs   ",
    ];
    blocks::build(f, &mill, x + 248, y + 136, 8, look);
    blocks::cast_with(f, &mill, x + 248, y + 136, 8, look);
}

fn shoreline(f: &mut Frame, x: i32, y: i32, look: &Look, light: &Light) {
    let bottom = y + 176;
    f.rect(0, y + 121, f.w(), 55, light.water[0]);
    for row in 0..54 {
        let drift = (look.time * 8. + row as f32 * 1.7).sin();
        let start = x + 284 + (drift * 6.) as i32;
        let width = 5 + (row * 23) % 32;
        f.rect(
            start - width / 2,
            y + 122 + row,
            width,
            1,
            light.reflection[row as usize % 4],
        );
        for u in 0..5 {
            let dx = (u * 19 + row * 31) % 120;
            f.rect(
                x + 220 + dx,
                y + 122 + row,
                3 + u * 2,
                1,
                if row % 4 == 0 {
                    light.water[2]
                } else {
                    light.water[1]
                },
            );
        }
    }
    let bank = [
        "ggggggggggggggggg     gggggggg",
        "dddsWddcddmdddsdV     Vddmdssd",
        "ccssWmmccssscccm      cmmssccc",
    ];
    let cottage = [
        "   rrrb  ",
        "  rrrrr  ",
        " rrrrrrr ",
        "rrrrrrrrr",
        " nlwpwln ",
        "  loEol  ",
        "  lwDwl  ",
    ];
    let garden = [
        "  LML  ", " LLLLL ", "MLLLMLL", " LVlVL ", "   l   ", "  *l * ",
    ];
    let gate = [
        "    x    ",
        "   qqq   ",
        "  qqPqq  ",
        "  qPPPq  ",
        "  qPPPq  ",
        "  qPPPq  ",
    ];
    let props = [" *   ff     CB fffffffff*    *"];
    blocks::build(f, &bank, x, bottom, 16, look);
    for (col, width) in [(2, 1), (7, 5), (12, 2), (24, 5)] {
        blocks::shadow(f, x + col * 16, bottom - 48, width * 16, 16);
    }
    for (rows, dx, ground) in [
        (&cottage[..], 80, bottom - 48),
        (&garden[..], -16, bottom - 48),
        (&gate[..], 352, bottom - 48),
        (&props[..], 0, bottom - 48),
        (&["_____"][..], 272, bottom - 32),
    ] {
        blocks::build(f, rows, x + dx, ground, 16, look);
        blocks::cast_with(f, rows, x + dx, ground, 16, look);
    }
    let age = (look.time + 0.65).rem_euclid(5.1);
    if age < 2.8 {
        blocks::place(f, 'y', x + 208, bottom - 64, 16, age);
    } else {
        blocks::break_block(f, 'y', x + 208, bottom - 64, 16, age - 2.8);
    }
    for u in [17, 21] {
        blocks::build(f, &["n"], x + u * 16, bottom - 24, 16, look);
        blocks::cast_with(f, &["n"], x + u * 16, bottom - 24, 16, look);
    }
}

#[test]
fn village_proofs_keep_calm_frames_still_at_every_size() {
    use atoll_tide::Screen;
    let mut screen = Screen::new();
    for (w, h) in [
        (100, 80),
        (130, 110),
        (200, 150),
        (400, 190),
        (170, 230),
        (195, 422),
        (480, 270),
        (640, 460),
    ] {
        let mut frame = Frame::new(w, h);
        for at in [0., 0.5, 1.] {
            let mut proof = |time, calm| {
                let input = Input {
                    time,
                    calm,
                    at,
                    ..Input::default()
                };
                Village.draw(&mut frame, &input);
                let mut rgba = vec![0; (w * h * 4) as usize];
                screen.show(&frame, &Village.mood(&input), &mut rgba);
                rgba
            };
            let first = proof(0., false);
            assert!(first.as_chunks::<4>().0.iter().all(|p| p[3] == 255));
            assert!(
                first == proof(1.25, true),
                "motion in calm proof at {w}×{h}"
            );
            assert!(first != proof(1.25, false), "frozen water at {w}×{h}");
        }
    }
}
