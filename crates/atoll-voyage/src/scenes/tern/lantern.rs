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
    clouds(f, v);
    if v.pan < 1. {
        beam(f, v);
    }
}

// Light travels in four-pixel steps. The same shaft turns blue air to amber
// and catches three different layers of the cloud bank.
fn beam(f: &mut Frame, v: &View) {
    let lens = Lens::new(v);
    let (lx, ly) = lens.center();
    let turn = wave(v.time + 2.45, 12.7) * 0.21 - 0.075;
    let flash = (1. - v.pan) * (0.72 + 0.28 * wave(v.time - 0.7, 12.7));
    let air = [
        INDIGO_4, INDIGO_6, INDIGO_8, VIOLET_4, PINK_3, PINK_5, RED_6, WOOD_5, ORANGE_3, GOLD_2,
        GOLD_3,
    ];
    let reach = v.width * 4 / 5;
    for d in (0..lx.min(reach)).step_by(4) {
        let x = lx - d - 4;
        if x >= v.width {
            continue;
        }
        let mid = ly + mix(0, d, turn) / 4 * 4;
        let half = 4 * ((lens.side / 32).max(2) + d / 32);
        let energy = span(d as f32, reach as f32, (lens.side / 2) as f32) * flash;
        for off in (-half..half).step_by(4) {
            let edge = (off + 2).abs() as f32 / half as f32;
            let density = energy * (1. - edge * 0.39);
            let band = (density * 9.5) as usize;
            if band < 1 {
                continue;
            }
            for y in (mid + off).max(0)..(mid + off + 4).min(v.horizon) {
                for xx in x..x + 4 {
                    let before = f.get(xx, y);
                    let color = match before {
                        WOOD_5 | PINK_8 => [WOOD_5, ORANGE_3, GOLD_2, GOLD_3][band / 3],
                        PINK_4 | PINK_6 => [PINK_6, RED_8, WOOD_5, ORANGE_3][band / 3],
                        VIOLET_5 | VIOLET_7 => [VIOLET_7, PINK_4, PINK_8, RED_8][band / 3],
                        INDIGO_6 | INDIGO_8 | INDIGO_9 if band < 3 => before,
                        VIOLET_17 | PINK_11 => before,
                        _ => air[band],
                    };
                    f.set(xx, y, color);
                    f.light(xx, y, (density * 112.) as u8);
                }
            }
        }
    }
    let mut rng = Rng::new(141);
    for i in 0..18 {
        let d = rng.range(28, reach.max(30)) + mix(0, 7, wave(v.time + i as f32, 13.4));
        let y = ly + rng.range(-25, 26) + mix(0, 7, wave(v.time + i as f32, 6.2));
        if (y - ly - mix(0, d, turn)).abs() < 5 + d / 9
            && flash > 0.38
            && wave(v.time + i as f32, 3.8) > 0.42
        {
            f.set(lx - d, y, WOOD_8 | GLOW);
        }
    }
    // A single moth flutters around the hot pane.
    let x = lens.left - 19 + mix(0, 11, wave(v.time, 3.6));
    let y = lens.top + 10 + mix(0, 5, wave(v.time, 2.17));
    let open = wave(v.time, 0.21) > -0.5;
    let w = if open { 2 } else { 1 };
    f.rect(x - w, y - 1, w, 2, GOLD_2 | GLOW);
    f.rect(x + 1, y - 2, w, 3, GOLD_3 | GLOW);
    f.rect(x, y, 1, 2, ORANGE_2);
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
    f.rect(left, py + 34, 240, 1, WOOD_5);
    f.rect(left, py + 35, 240, 3, VIOLET_8);
    f.rect(left, py + 46, 240, 2, BLUE_1);
    for i in 0..15 {
        let xx = left + 16 * i;
        f.rect(xx, py + 4, 2, 2, BLUE_1);
        f.rect(xx + 2, py + 5, 1, 25, VIOLET_14);
        f.rect(xx, py + 29, 6, 3, BLUE_2);
    }
    // Heavy end posts keep the rail legible in the smallest frame.
    for xx in [left, x + 16] {
        f.rect(xx, py - 3, 10, 35, BLUE_2);
        f.rect(xx + 2, py - 1, 5, 30, INDIGO_6);
        f.rect(xx + 6, py - 1, 2, 30, INDIGO_13);
        f.rect(xx - 1, py - 4, 12, 7, BLUE_1);
        f.rect(xx - 1, py - 4, 11, 4, VIOLET_8);
        f.rect(xx - 1, py - 4, 12, 1, WOOD_5);
        f.rect(xx + 7, py - 3, 3, 3, ORANGE_3);
        f.rect(xx + 1, py + 4, 8, 2, WOOD_3);
        f.rect(xx + 1, py + 5, 6, 1, GOLD_2);
        f.rect(xx - 1, py + 26, 12, 6, BLUE_1);
        f.rect(xx - 1, py + 26, 12, 1, VIOLET_14);
    }
    let offset = mix(0, 15, wave(v.time, 12.7));
    for dx in 0..(v.width - left).max(0) {
        if (dx + offset).rem_euclid(32) >= 7 {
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
    let aperture = cx + mix(0, lens.side / 14, turn);
    let (x, y) = (lens.left, lens.top);
    let side = lens.side;
    let span = (f.w() - x).max(0);
    // Outer prisms are amber and less luminous than the central square.
    // The thin bright return on each prism moves with the optical axis.
    for i in 0..span {
        let dx = (x + i - aperture).abs();
        for j in 0..side {
            let r = dx.max((y + j - cy).abs());
            let scaled = 48 * r / side;
            let ink = match scaled {
                0..=4 => WHITE_2,
                5..=7 | 10 | 15 => GOLD_3,
                8 | 12 | 17 | 22 => GOLD_1,
                9 | 11 | 13..=14 | 16 | 21 => GOLD_2,
                18 | 20 | 23 | 25 => ORANGE_3,
                19 | 24 | 26..=27 => ORANGE_2,
                _ => RED_3,
            };
            f.set(x + i, y + j, ink | GLOW);
        }
    }
    for i in (0..span).step_by(16) {
        for j in (0..side).step_by(16) {
            if (i - side / 2 + 8).abs().max((j - side / 2 + 8).abs()) >= side / 4 {
                f.rect(x + i, y + j, 1, 16, ORANGE_3);
                f.rect(x + i, y + j, 16, 1, WOOD_8);
            }
            if (i / 16 + j / 16) % 4 == 0
                && (i + 4 - side / 2).abs().max((j + 4 - side / 2).abs()) >= side / 5
            {
                f.rect(x + i + 3, y + j + 2, 4, 2, GOLD_3);
                f.rect(x + i + 3, y + j + 4, 2, 2, GOLD_3);
            }
        }
    }
    // Keep the brilliant centre clear between the mullions.
    let inset = side / 48 * 16;
    let bars = |end: i32| {
        (0..end).step_by(16).filter(|&at| {
            at == 0 || at == inset || at == side - inset || (at >= side && (at - side) % 32 == 0)
        })
    };
    let bar = if side <= 64 { 3 } else { 5 };
    for i in bars(span) {
        f.rect(x + i, y, bar, side, BLUE_1);
        f.rect(x + i + 1, y, bar - 2, side, INDIGO_6);
        f.rect(x + i, y, 1, side, ORANGE_3);
        f.rect(x + i + bar, y, 1, side, GOLD_1);
    }
    for j in bars(side + 1) {
        f.rect(x, y + j - bar / 2, span, bar, BLUE_2);
        f.rect(x, y + j - bar / 2, span, bar / 2, INDIGO_9);
        for i in bars(span) {
            f.rect(x + i - 1, y + j - bar / 2 - 2, bar + 3, bar + 4, BLUE_2);
            f.rect(x + i, y + j - bar / 2 - 2, bar + 1, bar + 1, INDIGO_9);
            f.rect(x + i, y + j - bar / 2 - 2, 2, 1, PINK_10);
        }
    }
    f.rect(x, y + side - 3, span, 3, BLUE_1);
    f.rect(x - 4, y + side, span + 4, 3, INDIGO_8);
    f.rect(x - 4, y + side, span + 4, 1, WOOD_5);
    f.rect(x - 4, y + side + 3, span + 4, 2, BLUE_2);
    f.lamp(aperture, cy, side + 20, 169);
}
