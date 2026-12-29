//! A stone oculus. The far view continues past the sill as the camera travels.

use super::{Layout, art};
use atoll_tide::{Frame, GLOW, bayer, ease::wave, ink::*};

fn position(f: &Frame, l: Layout) -> (i32, i32, i32) {
    if l.stacked {
        (f.w() - 21, l.grid.y - 29, 34)
    } else {
        let r = ((f.w() - l.grid.right() - 24) / 3).clamp(28, 45);
        (
            (f.w() - r - 13).min(l.customer + 46),
            (l.feet - 132).max(r + 18),
            r,
        )
    }
}

pub(super) fn draw(f: &mut Frame, l: Layout, t: f32) {
    let (x, y, r) = position(f, l);
    port(f, x, y, r, t, 0.);
}

pub(super) fn through(f: &mut Frame, l: Layout, t: f32, travel: f32) {
    let (x, y, r) = position(f, l);
    let approach = travel * (1.7 - 0.7 * travel);
    let x = x + ((f.w() / 2 - x) as f32 * approach) as i32;
    let y = y + ((f.h() / 2 - y) as f32 * approach) as i32;
    let max = (f.w() as f32).hypot(f.h() as f32) / 2. + 2.;
    port(f, x, y, r + ((max - r as f32) * travel) as i32, t, travel);
}

fn port(f: &mut Frame, cx: i32, cy: i32, r: i32, t: f32, travel: f32) {
    let rim = 10 + (travel * 24.) as i32;
    let outer = r + rim;
    f.disc(cx + 1, cy + 3, outer + 2, VIOLET_1);
    f.disc(cx, cy, outer + 1, PINK_1);
    f.disc(cx, cy, outer, VIOLET_6);
    f.disc(cx - 1, cy - 1, outer - 1, VIOLET_4);
    f.disc(cx - 2, cy - 2, outer - 3, MAGENTA_3);
    f.disc(cx, cy, r + 3, VIOLET_6);
    f.disc(cx, cy, r + 2, GOLD_2);
    f.disc(cx, cy, r + 1, PINK_1);
    for i in 0..18 {
        let theta = (i as f32 + 0.5) * std::f32::consts::TAU / 18.;
        let (s, c) = theta.sin_cos();
        let point = |n: i32| {
            (
                cx + (n as f32 * c).round() as i32,
                cy + (n as f32 * s).round() as i32,
            )
        };
        let (a, b) = point(r + 2);
        let (x, y) = point(outer);
        f.line(a + 1, b, x + 1, y, VIOLET_11);
        f.line(a, b, x, y, VIOLET_1);
    }
    let narrow = art::VIEW.pixels();
    let wide = art::CROSSING.pixels();
    let blend = (travel * 145.).min(16.) as u8;
    let sweep = wave(t + 1., 7.6);
    let beam = (sweep.abs() * r as f32 * 1.6) as i32;
    let shift = (11. * (1. - travel)) as i32;
    let bx = cx - shift;
    let by = cy - 6;
    let w = f.w();
    for y in (cy - r).max(0)..=(cy + r).min(f.h() - 1) {
        let v = y - cy;
        let half = ((r * r - v * v) as f32).sqrt() as i32;
        let water = wave(t + v as f32 * 0.39, 3.8) * 2.5;
        let mut sy = v + 102;
        if sy > 191 {
            sy = 191 - (sy - 192).rem_euclid(49);
        }
        let offset = 242 - bx + if sy >= 139 { water as i32 } else { 0 };
        let base = sy.max(0) * 480;
        let row = f.row(y);
        for x in (cx - half).max(0)..=(cx + half).min(w - 1) {
            let u = x - cx;
            let mut ink = if u.abs() < 46 && v.abs() < 46 && bayer(x, y) >= blend {
                let col = 48 + u + if v > 20 { water as i32 } else { 0 };
                narrow[((48 + v) * 96 + col) as usize]
            } else {
                let sx = (offset + x).abs();
                wide[(base + sx.min(959 - sx)) as usize]
            };
            let dx = if sweep > 0. { x - bx } else { bx - x };
            if dx > 3
                && dx < beam
                && (y - by + dx / 14).abs() <= 1 + dx / 8
                && bayer(x, y) < (12 - 11 * dx / beam) as u8
            {
                ink = if dx < 13 { GOLD_3 } else { VIOLET_19 };
            }
            row[x as usize] = ink | GLOW;
        }
    }
    f.lamp(bx, by, 14, 195);
}
