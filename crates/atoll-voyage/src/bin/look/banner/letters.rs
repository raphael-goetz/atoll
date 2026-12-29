//! Each bit of a Tide glyph becomes one block of pale limestone.
use super::PERIOD;
use atoll_tide::{Font, Frame, GLOW, Ink, ease::wave, ink::*};
use atoll_voyage::world::blocks;

const TOP: i32 = 8;
const HOOK: i32 = 99;
pub(super) struct Word(Frame);

impl Word {
    pub(super) fn new() -> Self {
        let spacing = 2;
        let mut mask = Frame::new(31, 10);
        let mut pen = 0;
        for ch in ["A", "t", "o", "l", "l"] {
            pen += mask.text(Font::Big, pen, 0, ch, WHITE_1) + spacing;
        }
        let mut word = Frame::new(260, 96);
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
        word.line(HOOK, TOP + 40, HOOK, TOP + 46, VIOLET_6);
        blocks::build(
            &mut word,
            &["n"],
            HOOK - 4,
            TOP + 54,
            8,
            &blocks::Look::default(),
        );
        Self(word)
    }

    pub(super) fn draw(&self, t: f32, mut put: impl FnMut(usize, usize, [u8; 4])) {
        let mut f = self.0.clone();
        for (x, y) in [
            (12, 8),
            (31, 0),
            (78, 8),
            (136, 24),
            (153, 24),
            (197, 0),
            (232, 0),
        ] {
            let gust = wave(t - x as f32 * 0.006, PERIOD / 2.);
            let tip = (gust * 1.4).round() as i32;
            f.rect(x, TOP + y - 2, 2, 2, LEAF_6);
            f.rect(x + 2, TOP + y - 3, 2, 3, LEAF_7);
            f.rect(x + 2 + tip, TOP + y - 5, 2, 2, LEAF_8);
            f.rect(x + 5, TOP + y - 2, 1, 2, LEAF_4);
        }
        let flicker = wave(t, PERIOD / 7.) * 0.12 + wave(t, PERIOD / 13.) * 0.07;
        let sweep = (t - 1.1) * 84. - 30.;
        for y in 0..f.h() {
            for x in 0..f.w() {
                let ink = f.get(x, y);
                if ink == 0 {
                    continue;
                }
                let mut rgb = RGB[usize::from(ink & !GLOW)];
                let distance = (x - HOOK).abs() + (y - TOP - 50).abs();
                if distance < 24 {
                    let power = ((24 - distance) as f32 * (0.8 + flicker) / 4.).round() as u8;
                    rgb = mix(rgb, [255, 180, 56], power, 8);
                }
                let offset = (x as f32 + y as f32 * 0.4 - sweep).abs();
                if offset < 22. && ink != INDIGO_1 {
                    rgb = mix(rgb, [255, 255, 245], (4. - offset / 5.5).ceil() as u8, 14);
                }
                put(x as usize, y as usize, [rgb[0], rgb[1], rgb[2], 255]);
            }
        }
    }
}

fn mix(from: [u8; 3], to: [u8; 3], amount: u8, steps: u8) -> [u8; 3] {
    std::array::from_fn(|i| {
        ((u16::from(from[i]) * u16::from(steps - amount) + u16::from(to[i]) * u16::from(amount))
            / u16::from(steps)) as u8
    })
}

// Vary the seams in a row of stone. Lower courses pick up violet from the shadow.
fn limestone(face: &Frame, x: i32, y: i32, ink: Ink) -> Ink {
    let variation = ((x / 8) * 17 + (y / 8) * 3) % 7;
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
        VIOLET_6 if variation == 0 || x % 8 == 7 || y % 8 == 7 => 2,
        VIOLET_17 => 4,
        _ => 3,
    }]
}
