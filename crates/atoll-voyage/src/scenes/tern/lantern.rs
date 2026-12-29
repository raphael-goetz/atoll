//! The chamber and rail share a sixteen-pixel grid. Only the glass moves.
use super::{View, mix};
use crate::world::blocks;
use atoll_tide::{
    Frame, GLOW, Ink, Rng, bayer,
    ease::{span, wave},
    ink::*,
};

const NIGHT: [Ink; 256] = {
    let mut swap = [0; 256];
    let mut i = 0;
    while i < 256 {
        swap[i] = i as Ink;
        i += 1;
    }
    swap[PINK_1 as usize] = BLUE_1;
    swap[WOOD_1 as usize] = BLUE_2;
    swap[WOOD_2 as usize] = INDIGO_4;
    swap[WOOD_3 as usize] = INDIGO_8;
    swap[WOOD_5 as usize] = VIOLET_16;
    swap[BLUE_7 as usize] = BLUE_2;
    swap[BLUE_13 as usize] = BLUE_4;
    swap[BLUE_18 as usize] = INDIGO_9;
    swap[SKY_10 as usize] = INDIGO_13;
    swap[WHITE_2 as usize] = PINK_11;
    swap
};

struct Lens {
    left: i32,
    top: i32,
    side: i32,
}
impl Lens {
    fn new(v: &View) -> Self {
        let (px, py) = v.perch;
        let side = ((py - 21) / 16).clamp(2, 8) * 16;
        Self {
            left: px + if v.width < 170 { 32 } else { 48 },
            top: py - side - 16,
            side,
        }
    }
    fn center(&self) -> (i32, i32) {
        (self.left + self.side / 2, self.top + self.side / 2)
    }
}

pub(super) fn sky(f: &mut Frame, v: &View) {
    f.clear(INDIGO_4);
    let colors = [BLUE_3, INDIGO_4, INDIGO_4, INDIGO_6, INDIGO_8, INDIGO_9];
    for y in 0..v.horizon {
        let k = y * 5 * 16 / v.horizon;
        let i = k as usize / 16;
        let frac = ((k % 16) * 3 - 16).clamp(0, 16);
        if frac == 0 || colors[i] == colors[i + 1] {
            f.row(y).fill(colors[i]);
        } else {
            for (x, pixel) in f.row(y).iter_mut().enumerate() {
                *pixel = colors[i + usize::from(frac > i32::from(bayer(x as i32, y)))];
            }
        }
    }
    let mut rng = Rng::new(8451);
    for i in 0..f.w() / 11 {
        let x = (rng.range(0, f.w()) + mix(0, 45, v.pan)).rem_euclid(f.w().max(1));
        let y = rng.range(0, v.horizon - 8);
        let shine = wave(v.time + i as f32, 2.7 + rng.unit() * 5.1);
        let c = if shine > 0.86 {
            PINK_11
        } else if shine > 0.2 {
            VIOLET_17
        } else {
            INDIGO_11
        };
        f.set(x, y, c);
        if i % 7 == 0 && shine > 0.35 {
            f.rect(x, y, 2, 2, VIOLET_17);
            f.set(x, y, WHITE_2 | GLOW);
        }
    }
    let lens = Lens::new(v);
    let (lx, ly) = lens.center();
    let turn = wave(v.time - 0.38, 12.7);
    let flash = (1. - v.pan) * (0.71 + 0.29 * wave(v.time + 2.6, 12.7));
    // Four-pixel rows of mist emerge from the rotating square lens.
    let colors = [
        INDIGO_4, INDIGO_6, INDIGO_8, VIOLET_4, PINK_3, PINK_5, RED_6, RED_8, WOOD_5, ORANGE_3,
        GOLD_2, GOLD_3,
    ];
    for k in 0..(lx + 3) / 4 {
        let d = k * 4;
        let x = lx - d - 4;
        let mid = ly + mix(0, d, turn * 0.19) / 4 * 4;
        let half = lens.side / 10 + 4 * (d / 36);
        let energy = span(d as f32, v.width as f32 * 0.89, 20.) * flash;
        for off in (-half..=half).step_by(4) {
            let t = off as f32 / half.max(1) as f32;
            let density = energy * (1. - t.abs() * 0.32);
            let band = (density * 9.) as usize;
            if band < 1 {
                continue;
            }
            f.rect(x, mid + off, 4, 4, colors[band]);
        }
    }
    clouds(f, v);
    if flash > 0.04 {
        let reach = (v.width * 4 / 5).max(1);
        for d in (0..reach).step_by(4) {
            let x = lx - d - 4;
            if x >= v.width {
                continue;
            }
            let mid = ly + mix(0, d, turn * 0.19) / 4 * 4;
            let half = lens.side / 10 + 4 * (d / 36);
            let amount = span(d as f32, reach as f32, 15.) * flash;
            for y in (mid - half).max(0)..(mid + half + 4).min(v.horizon) {
                for i in 0..4 {
                    f.light(x + i, y, (amount * 152.) as u8);
                }
            }
        }
    }
    for i in 0..16 {
        let d = rng.range(44, 225) + mix(0, 8, wave(v.time + i as f32, 13.4));
        let y = ly + rng.range(-30, 31) + mix(0, 7, wave(v.time + i as f32, 6.2));
        if (y - ly - mix(0, d, turn * 0.19)).abs() < 7 + d / 9
            && flash > 0.38
            && wave(v.time + i as f32, 3.8) > 0.42
        {
            f.set(lx - d, y, WOOD_8 | GLOW);
        }
    }
}

fn clouds(f: &mut Frame, v: &View) {
    let x = mix(v.width / 2, v.width - 28, v.pan) + mix(0, 7, wave(v.time, 38.));
    let y = v.horizon - 12;
    // Slabs at two depths, with a warm top edge and a violet underside.
    for (a, b, w, h) in [
        (-40, 0, 9, 1),
        (-30, -1, 12, 2),
        (-19, -3, 26, 4),
        (-12, -5, 18, 3),
        (-7, -8, 17, 5),
        (2, -10, 11, 8),
        (10, -13, 15, 12),
        (15, -16, 10, 8),
        (25, -12, 32, 12),
    ] {
        let xx = x + a * 4;
        let yy = y + b * 4;
        f.rect(xx, yy, w * 4, h * 4, VIOLET_5);
        f.rect(xx, yy, w * 4, h * 2, PINK_4);
        f.rect(xx, yy, w * 4, 2, if b < -6 { WOOD_5 } else { PINK_8 });
    }
    f.rect(x - 48, y - 4, 164, 8, INDIGO_8);
    f.rect(x - 17, y - 13, 98, 11, VIOLET_5);
    f.rect(x + 36, y - 24, 72, 16, VIOLET_7);
    f.rect(x - 4, y - 15, 62, 2, PINK_6);
}

pub(super) fn gallery(f: &mut Frame, v: &View) {
    let (px, py) = v.perch;
    let lens = Lens::new(v);
    let x = lens.left;
    let y = lens.top;
    let look = blocks::Look {
        time: v.time,
        swap: Some(&NIGHT),
        ..blocks::Look::default()
    };
    blocks::build(
        f,
        &["   uuuuuu", "  uuuuuuuu", " uuuuuuuuuu", "uuuuuuuuuuuu"],
        x - 16,
        y,
        16,
        &look,
    );
    blocks::build(
        f,
        &[
            "uuuuuuuuuuuu",
            "wwwwwwwwwwww",
            "wwwwwwwwwwww",
            "uuuuuuuuuuuu",
            "uuuuuuuuuuuu",
            "wwwwwwwwwwww",
            "wwwwwwwwwwww",
            "uuuuuuuuuuuu",
            "uuuuuuuuuuuu",
            "wwwwwwwwwwww",
            "wwwwwwwwwwww",
            "uuuuuuuuuuuu",
            "uuuuuuuuuuuu",
            "wwwwwwwwwwww",
            "wwwwwwwwwwww",
        ],
        x,
        py + 14 * 16,
        16,
        &look,
    );
    glass(f, v, &lens);
    // Fences on a projecting gallery. The cap catches a moving line of fire.
    let left = px - 32;
    blocks::build(
        f,
        &[
            "fffffffffffffff",
            "fffffffffffffff",
            "ppppppppppppppp",
            " uuuuuuuuuuuuuu",
            "  wwwwwwwwwwwww",
        ],
        left,
        py + 80,
        16,
        &look,
    );
    f.rect(left, py, 240, 6, BLUE_2);
    f.rect(left, py, 240, 3, VIOLET_8);
    f.rect(left, py, 240, 1, GOLD_2);
    f.rect(left, py + 32, 240, 2, PINK_8);
    for i in 0..15 {
        let xx = left + 16 * i;
        f.rect(xx, py + 4, 2, 2, BLUE_1);
        f.rect(xx + 2, py + 5, 1, 25, VIOLET_14);
        f.rect(xx, py + 29, 6, 3, BLUE_2);
    }
    let offset = mix(0, 32, wave(v.time, 12.7));
    for dx in 0..(v.width - left).max(0) {
        if (dx + offset).rem_euclid(43) >= 8 {
            for j in 0..6 {
                f.light(left + dx, py + j, 142);
            }
            for j in 32..47 {
                f.light(left + dx, py + j, 84);
            }
        }
    }
}

fn glass(f: &mut Frame, v: &View, lens: &Lens) {
    let (cx, cy) = lens.center();
    let turn = wave(v.time + 2.6, 12.7);
    let aperture = cx + mix(0, lens.side / 9, turn);
    let (x, y) = (lens.left, lens.top);
    let side = lens.side;
    let span = (f.w() - x).max(side);
    f.rect(x, y, span, side, RED_3);
    for i in 0..span {
        let dx = (x + i - aperture).abs();
        for j in 0..side {
            let r = dx.max((y + j - cy).abs());
            let ink = if r < side / 8 {
                WHITE_2
            } else if r < side / 2 {
                [
                    ORANGE_2, ORANGE_3, GOLD_1, GOLD_2, GOLD_3, GOLD_2, GOLD_1, ORANGE_3,
                ][(r % 8) as usize]
            } else {
                RED_4
            };
            f.set(x + i, y + j, ink | GLOW);
        }
    }
    for i in (0..span).step_by(16) {
        for j in (0..side).step_by(16) {
            f.rect(x + i, y + j, 1, 16, ORANGE_3);
            f.rect(x + i, y + j, 16, 1, WOOD_8);
            f.rect(x + i + 3, y + j + 2, 4, 2, GOLD_3);
            f.rect(x + i + 3, y + j + 4, 2, 2, GOLD_3);
        }
    }
    for i in (0..span).step_by(48) {
        f.rect(x + i, y, 6, side, BLUE_1);
        f.rect(x + i + 1, y, 3, side, INDIGO_6);
        f.rect(x + i, y, 1, side, ORANGE_3);
    }
    for j in (0..=side).step_by(48) {
        f.rect(x, y + j - 2, span, 5, BLUE_2);
        f.rect(x, y + j - 2, span, 2, INDIGO_9);
        for i in (0..span).step_by(48) {
            f.rect(x + i - 1, y + j - 4, 8, 9, BLUE_2);
            f.rect(x + i, y + j - 4, 6, 6, INDIGO_9);
            f.rect(x + i, y + j - 4, 2, 1, PINK_10);
        }
    }
    f.rect(x, y + side - 3, span, 3, BLUE_1);
    f.lamp(aperture, cy, side + 20, 169);
}
