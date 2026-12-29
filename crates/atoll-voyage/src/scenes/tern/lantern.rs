//! Three depths of light: dust in air, a bank of cloud and the Fresnel glass.
use super::{View, mix};
use crate::art::tern as art;
use atoll_tide::{
    Frame, GLOW, How, Rect, Rng, bayer,
    ease::{span, wave},
    ink::*,
};

pub(super) fn sky(f: &mut Frame, v: &View) {
    f.clear(INDIGO_4);
    let colors = [INDIGO_4, INDIGO_4, INDIGO_4, INDIGO_6, INDIGO_8, INDIGO_9];
    for y in 0..v.horizon {
        let k = (y * 5 * 16 / v.horizon).clamp(0, 79);
        let i = k as usize / 16;
        let frac = ((k % 16) * 3 - 16).clamp(0, 16);
        for (x, pixel) in f.row(y).iter_mut().enumerate() {
            *pixel = colors[i + usize::from(frac > i32::from(bayer(x as i32, y)))];
        }
    }
    let mut rng = Rng::new(8451);
    for i in 0..80 {
        let x = (rng.range(0, 640) + mix(0, 51, v.pan)) % 640;
        let y = rng.range(0, 180) + mix(0, v.horizon - f.h() * 70 / 100, 0.35);
        if y >= v.horizon - 14 || x > f.w() {
            continue;
        }
        let shine = wave(v.time + i as f32, 2.7 + rng.unit() * 5.1);
        let c = if shine > 0.86 {
            PINK_11
        } else if shine > 0.2 {
            VIOLET_17
        } else {
            INDIGO_11
        };
        f.set(x, y, c);
        if i % 7 == 0 && shine > 0.55 {
            f.line(x - 1, y, x + 1, y, VIOLET_17);
            f.line(x, y - 2, x, y + 2, VIOLET_17);
            f.set(x, y, WHITE_2 | GLOW);
        }
    }
    let cx = mix(v.perch.0 - 305, f.w() - 170, v.pan) + mix(0, 6, wave(v.time, 38.));
    let cy = v.horizon - 149 - if v.tall { 22 } else { 0 };
    f.draw(&art::LAYER_CLOUD, cx, cy);
    // A lower bank enters behind the moving cloud. Its crest stays below the copy.
    let west = mix(-104, f.w() * 38 / 100, v.pan);
    crate::world::sky::cloud(f, west, v.horizon - 14, 1, crate::world::sky::NIGHT, false);
    crate::world::sky::cloud(
        f,
        west - 120,
        v.horizon - 11,
        0,
        crate::world::sky::NIGHT,
        true,
    );
    beam(f, v);
}

fn beam(f: &mut Frame, v: &View) {
    let (px, py) = v.perch;
    let (lx, ly) = (px + 150, py - 79);
    let slope = wave(v.time - 0.38, 12.7) * 0.27;
    let strength = (1. - v.pan) * (0.65 + 0.35 * wave(v.time + 2.6, 12.7));
    let ramp = [
        INDIGO_4, INDIGO_6, INDIGO_8, VIOLET_4, PINK_3, PINK_5, RED_6, RED_8, WOOD_5, ORANGE_3,
        GOLD_2, GOLD_3,
    ];
    for x in (lx - 480).max(0)..lx.min(f.w()) {
        let d = lx - x;
        let mid = ly + mix(0, d, slope);
        let width = 11 + d / 8;
        let energy = span(d as f32, 465., 63.) * strength;
        for y in (mid - width).max(0)..(mid + width).min(v.horizon) {
            let edge = (mid - y).abs() as f32 / width as f32;
            let density = energy * (1. - edge.powi(6)) * (1. - edge * 0.23);
            if density < 0.035 {
                continue;
            }
            let scattered = (density * 9. + f32::from(bayer(x, y)) / 24.) as usize;
            let c = f.get(x, y);
            if matches!(c, BLUE_2 | INDIGO_4 | INDIGO_6 | INDIGO_8 | INDIGO_9) && scattered > 0 {
                f.set(x, y, ramp[scattered.min(11)]);
            }
            f.light(x, y, (density * 140.) as u8);
        }
    }
    let mut rng = Rng::new(812);
    for i in 0..48 {
        let d = rng.range(80, 349) + mix(0, 8, wave(v.time + i as f32, 13.4));
        let y = ly + rng.range(-45, 46) + mix(0, 7, wave(v.time + i as f32, 6.2));
        if (y - ly - mix(0, d, slope)).abs() < 10 + d / 9
            && strength > 0.38
            && wave(v.time + i as f32, 3.8) > 0.42
        {
            f.set(lx - d, y, WOOD_8 | GLOW);
        }
    }
}

pub(super) fn gallery(f: &mut Frame, v: &View) {
    let (x, y) = (v.perch.0 - 45, v.perch.1 - 192);
    if x >= f.w() {
        return;
    }
    // The top and base continue beyond the 270-row composition on tall canvases.
    f.draw(&art::LAYER_CUPOLA, x + 103, y - 116);
    if !v.tall {
        f.draw(&art::LAYER_PLINTH, x, y + 303);
    }
    if v.tall {
        f.draw_with(
            &art::LAYER_TOWER,
            x,
            y,
            &How {
                clip: Some(Rect::new(x, y, 202, 188)),
                ..How::default()
            },
        );
        balcony(f, x, y + 192);
    } else {
        f.draw(&art::LAYER_TOWER, x, y);
    }
    let turn = wave(v.time + 2.6, 12.7);
    let light_x = x + 190 + mix(0, 19, turn);
    let light_y = y + 110;
    f.lamp(light_x, light_y, 104, 155);
    for j in 40..189 {
        for i in 104..(f.w() - x).min(202) {
            let c = f.get(x + i, y + j);
            if !matches!(c,ORANGE_2..=GOLD_3|WOOD_5..=WOOD_8|WHITE_2) {
                continue;
            }
            let dx = light_x - x - i;
            let dy = light_y - y - j;
            let r = (dx * dx + dy * dy).isqrt();
            let color = match r {
                0..=13 => WHITE_2,
                14..=56 => [
                    GOLD_3, GOLD_2, GOLD_2, GOLD_1, ORANGE_3, ORANGE_2, GOLD_1, GOLD_2,
                ][(r % 8) as usize],
                _ => c,
            };
            f.set(x + i, y + j, color | GLOW);
        }
    }
    // Project the shadow of each glazing bar over the inside of the balcony.
    for j in 191..if v.tall { 235 } else { 303 } {
        let offset = mix(-21, 32, turn) + ((j - 191) * 3) / 5;
        for i in 0..(f.w() - x).min(202) {
            if art::LAYER_TOWER.get(i, j) != 0 && (i - offset).rem_euclid(59) > 9 {
                f.light(x + i, y + j, 76);
            }
        }
    }
    for i in 0..3 {
        let t = v.time + 5.4 * i as f32;
        let mx = x + 106 + mix(0, 27, wave(t, 6.12)) + mix(0, 6, wave(t, 1.24));
        let my = y + 77 + mix(0, 29, wave(t, 4.35)) + mix(0, 21, wave(t, 2.8));
        let beat = mix(0, 2, wave(t, 0.19).abs());
        f.set(mx, my, RED_1);
        f.line(mx - 1, my, mx - 2, my - beat, GOLD_3 | GLOW);
        f.line(mx + 1, my, mx + 2, my - beat, WHITE_2 | GLOW);
    }
}

// On a narrow screen we see the gallery in profile. The corbels turn
// in underneath it, leaving the water visible directly below the bird.
fn balcony(f: &mut Frame, x: i32, y: i32) {
    let span = f.w() - x;
    for i in 99..span {
        let start = y - 4;
        f.rect(x + i, start, 1, 39, INDIGO_4);
        let rim = (i - 99) / 8;
        f.rect(x + i, start + 4 + rim, 1, 26, VIOLET_8);
        f.rect(x + i, start + 4 + rim, 1, 9, VIOLET_16);
        f.rect(x + i, start + 4 + rim, 1, 2, PINK_10);
        f.rect(x + i, start + 13 + rim, 1, 3, VIOLET_3);
    }
    for i in 0..(f.h() - y - 41).max(0) {
        let start = x + 98 + (i.min(50) * 2);
        f.rect(start, y + 41 + i, span, 1, BLUE_2);
        f.rect(start, y + 41 + i, 8, 1, INDIGO_7);
        f.rect(start, y + 41 + i, 2, 1, VIOLET_16);
    }
    for i in 10..span {
        let rise = if i < 70 { (70 - i).pow(2) / 420 } else { 0 };
        let low = y + 27 + rise;
        f.rect(x + i, low, 1, 10, BLUE_2);
        f.rect(x + i, low, 1, 5, INDIGO_8);
        f.set(x + i, low, WOOD_5);
        f.set(x + i, low + 1, PINK_8);
        if i >= 32 {
            let drop = ((i - 32) / 3).min(20);
            f.rect(x + i, low + 9, 1, drop, BLUE_2);
            f.set(x + i, low + 9 + drop, INDIGO_8);
        }
    }
    for i in [13, 34, 58, 86, 118, 154] {
        let top = y + (70_i32 - i).max(0).pow(2) / 420;
        f.rect(x + i - 3, top, 7, 29, BLUE_2);
        f.rect(x + i - 3, top, 1, 28, WOOD_5);
        f.rect(x + i - 2, top, 2, 28, INDIGO_8);
        for j in [7, 20, 25] {
            f.rect(x + i - 4, top + j, 9, 4, BLUE_1);
            f.rect(x + i - 4, top + j, 8, 1, INDIGO_9);
            f.rect(x + i - 4, top + j, 1, 3, GOLD_2);
        }
    }
    for i in 7..span {
        let top = y + (70 - i).max(0).pow(2) / 420 - 2;
        f.rect(x + i, top, 1, 10, BLUE_1);
        f.rect(x + i, top, 1, 6, INDIGO_6);
        f.rect(x + i, top, 1, 4, VIOLET_7);
        f.rect(x + i, top, 1, 2, PINK_8);
        f.set(x + i, top, GOLD_2);
    }
    f.disc(x + 11, y + 4, 6, INDIGO_3);
    f.disc(x + 10, y + 3, 5, VIOLET_7);
    f.disc(x + 9, y + 1, 3, ORANGE_3);
    f.disc(x + 8, y, 2, GOLD_3);
}
