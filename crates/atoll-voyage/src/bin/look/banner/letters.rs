//! Each bit of a Tide glyph becomes one block of pale limestone.
use super::PERIOD;
use atoll_tide::{Font, Frame, GLOW, Ink, ease::wave, ink::*};
use atoll_voyage::world::blocks;

pub(super) const WIDTH: usize = 260;
const TOP: i32 = 8;
const HOOK: i32 = 102;
pub(super) struct Word(Frame);

impl Word {
    pub(super) fn new() -> Self {
        let spacing = 2;
        let mut mask = Frame::new(31, 10);
        let mut pen = 0;
        for ch in ["A", "t", "o", "l", "l"] {
            pen += mask.text(Font::Big, pen, 0, ch, WHITE_1) + spacing;
        }
        let mut word = Frame::new(WIDTH as i32, 96);
        // A stepped extrusion, one hard shadow down and to the right.
        // Work from the back so an inner corner never cuts its neighbour.
        for depth in (0..=6).rev() {
            for y in 0..10 {
                for x in 0..31 {
                    if mask.get(x, y) == 0 {
                        continue;
                    }
                    let px = x * 8 + 3 + depth;
                    let py = y * 8 + TOP + depth * 2 / 3;
                    if depth == 6 || depth == 0 {
                        word.rect(px - 1, py - 1, 10, 10, INDIGO_1);
                    }
                    let side = match (y, depth) {
                        (0..=3, 1..=4) => VIOLET_8,
                        (0..=5, _) => VIOLET_3,
                        (_, 1..=4) => INDIGO_7,
                        _ => INDIGO_3,
                    };
                    word.rect(px, py, 8, 7, side);
                    word.rect(px, py + 7, 8, 1, INDIGO_1);
                }
            }
        }
        let mut face = Frame::new(248, 80);
        let rows: Vec<String> = (0..10)
            .map(|y| {
                (0..31)
                    .map(|x| {
                        if mask.get(x, y) == 0 {
                            ' '
                        } else if mask.get(x, y - 1) == 0 && y <= 4 {
                            'g'
                        } else {
                            's'
                        }
                    })
                    .collect()
            })
            .collect();
        let map = rows.iter().map(String::as_str).collect::<Vec<_>>();
        blocks::build(&mut face, &map, 0, 80, 8, &blocks::Look::default());
        for y in 0..80 {
            for x in 0..248 {
                let ink = face.get(x, y);
                if ink == 0 {
                    continue;
                }
                let turf = map[(y / 8) as usize].as_bytes()[(x / 8) as usize] == b'g';
                let colour = if turf {
                    match ink {
                        LEAF_7 if y % 8 == 0 => LEAF_8,
                        LEAF_4 if y % 8 <= 1 => LEAF_7,
                        WOOD_1 => WOOD_2,
                        WOOD_2 => WOOD_3,
                        _ => ink,
                    }
                } else {
                    limestone(&face, x, y, ink)
                };
                word.set(x + 3, y + TOP, colour);
            }
        }
        lantern(&mut word);
        Self(word)
    }

    pub(super) fn draw(&self, t: f32, mut put: impl FnMut(usize, usize, [u8; 4])) {
        let mut f = self.0.clone();
        breeze(&mut f, t);
        let flame = 0.6 * wave(t, PERIOD / 5.) + 0.4 * wave(t + 0.12, PERIOD / 11.);
        // At either end of the loop the highlight is well clear of the type.
        let sweep = (t - 1.) * 82. - 32.;
        for y in 0..f.h() {
            for x in 0..f.w() {
                let ink = f.get(x, y);
                if ink == 0 {
                    continue;
                }
                let [r, g, b] = lit(ink, x, y, flame, sweep);
                put(x as usize, y as usize, [r, g, b, 255]);
            }
        }
    }
}

// Root each clump in the top row of a grass block. Wind arrives at the A
// first. Only the tips travel the full two pixels.
fn breeze(f: &mut Frame, t: f32) {
    for (x, y, h) in [
        (14, 8, 3),
        (29, 0, 5),
        (79, 8, 4),
        (133, 24, 4),
        (154, 24, 3),
        (193, 0, 5),
        (235, 0, 3),
    ] {
        let gust = wave(t - x as f32 * 0.009, PERIOD / 2.);
        let bend = (gust * 1.65).round() as i32;
        let y = TOP + y;
        f.line(x - 2, y - 1, x - 3 + bend / 2, y - 3, LEAF_4);
        f.set(x - 3 + bend / 2, y - 3, LEAF_7);
        f.rect(x, y - 2, 2, 2, LEAF_6);
        f.line(x, y - 2, x + bend, y - h, LEAF_7);
        f.line(x + 1, y - 2, x + 1 + bend, y - h, LEAF_7);
        f.set(x + bend, y - h, LEAF_8);
        f.line(x + 3, y - 1, x + 4 + bend / 2, y - 3, LEAF_4);
        f.set(x + 4 + bend / 2, y - 3, LEAF_7);
    }
}

fn lantern(f: &mut Frame) {
    let x = HOOK;
    let y = TOP + 52;
    // A brass hook, copper cap, then the glass behind the sill.
    f.rect(x - 1, y - 9, 2, 5, WOOD_2);
    f.rect(x, y - 9, 1, 3, WOOD_5);
    f.rect(x - 2, y - 5, 5, 2, ORANGE_1);
    f.rect(x - 4, y - 3, 9, 8, RED_1);
    f.rect(x - 3, y - 4, 7, 1, WOOD_5);
    f.rect(x - 4, y - 3, 9, 1, ORANGE_1);
    f.rect(x - 3, y - 2, 7, 6, ORANGE_3 | GLOW);
    f.rect(x - 2, y - 2, 5, 5, GOLD_2 | GLOW);
    f.rect(x - 1, y - 1, 3, 4, WHITE_2 | GLOW);
    f.rect(x - 3, y + 4, 7, 1, ORANGE_1);
    f.rect(x - 2, y + 5, 5, 1, RED_1);
}

fn lit(ink: Ink, x: i32, y: i32, flame: f32, sweep: f32) -> [u8; 3] {
    let rgb = RGB[usize::from(ink & !GLOW)];
    if ink & GLOW != 0 {
        return mix(rgb, [255, 149, 36], ((1. - flame) * 2.).round() as u8, 12);
    }
    let dx = x - HOOK;
    let dy = y - TOP - 52;
    let radius = dx * dx + dy * dy;
    // Only the masonry catches the warm light. Keep the fixture in silhouette.
    if radius < 440 && (dx < -4 || !(-9..=5).contains(&dy)) {
        let light = ((440 - radius) as f32 * (1. + 0.21 * flame) / 100.).round() as u8;
        return mix(rgb, [255, 174, 66], light, 9);
    }
    let offset = (x as f32 + y as f32 * 0.4 - sweep).abs();
    if offset < 24. && ink != INDIGO_1 {
        let depth = match ink {
            INDIGO_3 | INDIGO_7 | VIOLET_3 | VIOLET_8 => 26,
            LEAF_4 | LEAF_6 | LEAF_7 | LEAF_8 | WOOD_2 | WOOD_3 => 22,
            _ => 12,
        };
        return mix(rgb, [255, 255, 249], (4. - offset / 6.).ceil() as u8, depth);
    }
    rgb
}

// A few light levels keep the whole loop within one lossless GIF palette.
fn mix(from: [u8; 3], to: [u8; 3], amount: u8, steps: u8) -> [u8; 3] {
    std::array::from_fn(|i| {
        ((u16::from(from[i]) * u16::from(steps - amount) + u16::from(to[i]) * u16::from(amount))
            / u16::from(steps)) as u8
    })
}

// Vary the seams in a row of stone. Lower courses pick up violet from the shadow.
fn limestone(face: &Frame, x: i32, y: i32, ink: Ink) -> Ink {
    let col = x / 8;
    let row = y / 8;
    let variation = (col * 5 + row * 3 + col * row) % 11;
    let fleck = matches!(
        (col, row),
        (4, 2) | (1, 5) | (4, 8) | (9, 6) | (15, 4) | (18, 9) | (24, 7) | (29, 3) | (28, 8)
    );
    let height = y + if variation < 2 { 4 } else { 0 };
    if face.get(x - 1, y) == 0 {
        return if height < 54 { GOLD_3 } else { WHITE_1 };
    }
    if face.get(x + 1, y) == 0 {
        return if height < 50 { PINK_9 } else { VIOLET_14 };
    }
    if face.get(x, y + 1) == 0 {
        return VIOLET_11;
    }
    let ramp = match height {
        0..=29 => [PINK_9, WOOD_7, WOOD_8, WHITE_2, WHITE_2],
        30..=41 => [PINK_10, WOOD_7, WHITE_2, WHITE_2, WHITE_2],
        42..=55 => [VIOLET_17, PINK_10, WHITE_1, WHITE_2, WHITE_2],
        56..=67 => [VIOLET_14, VIOLET_17, VIOLET_19, WHITE_1, WHITE_2],
        _ => [VIOLET_8, VIOLET_14, VIOLET_17, VIOLET_19, WHITE_1],
    };
    ramp[match ink {
        INDIGO_2 => 0,
        VIOLET_2 => 1,
        VIOLET_6 if fleck || x % 8 == 7 || y % 8 == 7 => 2,
        VIOLET_17 if fleck || x % 8 == 0 || y % 8 == 0 => 4,
        _ => 3,
    }]
}
