//! Each bit of a Tide glyph becomes one block of pale limestone.
use super::PERIOD;
use atoll_tide::{Font, Frame, GLOW, Ink, ease::wave, ink::*};
use atoll_voyage::world::blocks;

pub(super) const WIDTH: usize = 256;
pub(super) const HEIGHT: usize = 90;
const LEFT: i32 = 2;
const TOP_MARGIN: i32 = 3;
const RASTER: i32 = WIDTH as i32 + 2 * LEFT;
const TOP: i32 = 8;
const HOOK: i32 = 102;

pub(super) struct Word {
    // Greys are direct intensities. Only turf and the lantern use the colour palette.
    stone: Frame,
    accents: Frame,
}

impl Word {
    pub(super) fn new() -> Self {
        let spacing = 2;
        let mut mask = Frame::new(31, 10);
        let mut pen = 0;
        for ch in ["A", "t", "o", "l", "l"] {
            pen += mask.text(Font::Big, pen, 0, ch, WHITE_1) + spacing;
        }
        let mut stone = Frame::new(RASTER, 96);
        let mut accents = Frame::new(RASTER, 96);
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
                        stone.rect(px - 1, py - 1, 10, 10, 0x1c);
                    }
                    let side = match (y, depth) {
                        (0..=3, 1..=4) => 0x37,
                        (0..=5, _) => 0x2b,
                        (_, 1..=4) => 0x30,
                        _ => 0x22,
                    };
                    stone.rect(px, py, 8, 7, side);
                    stone.rect(px, py + 7, 8, 1, 0x1c);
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
                if turf {
                    let colour = match ink {
                        LEAF_7 if y % 8 == 0 => LEAF_8,
                        LEAF_4 if y % 8 <= 1 => LEAF_7,
                        WOOD_1 => WOOD_2,
                        WOOD_2 => WOOD_3,
                        _ => ink,
                    };
                    accents.set(x + 3, y + TOP, colour);
                } else {
                    stone.set(x + 3, y + TOP, limestone(&face, x, y, ink));
                }
            }
        }
        lantern(&mut accents);
        Self { stone, accents }
    }

    pub(super) fn draw(&self, t: f32, mut put: impl FnMut(usize, usize, [u8; 4])) {
        let mut accents = self.accents.clone();
        breeze(&mut accents, t);
        let flame = 0.6 * wave(t, PERIOD / 5.) + 0.4 * wave(t + 0.12, PERIOD / 11.);
        // At either end of the loop the highlight is well clear of the type.
        let sweep = (t - 1.) * 82. - 32.;
        for y in TOP_MARGIN..TOP_MARGIN + HEIGHT as i32 {
            for x in LEFT..LEFT + WIDTH as i32 {
                let colour = accents.get(x, y);
                let grey = self.stone.get(x, y);
                let [r, g, b] = if colour != 0 {
                    accent(colour, flame)
                } else if grey != 0 {
                    lit(grey, x, y, flame, sweep)
                } else {
                    continue;
                };
                put(
                    (x - LEFT) as usize,
                    (y - TOP_MARGIN) as usize,
                    [r, g, b, 255],
                );
            }
        }
    }
}

fn accent(ink: Ink, flame: f32) -> [u8; 3] {
    let rgb = RGB[usize::from(ink & !GLOW)];
    let green = RGB[usize::from(LEAF_7)];
    match ink {
        // Keep the sunlit edge of the turf green against the white stone.
        LEAF_8 => mix(green, RGB[usize::from(WHITE_3)], 3, 10),
        LEAF_7 => mix(green, RGB[usize::from(LEAF_4)], 4, 10),
        _ if ink & GLOW != 0 => mix(rgb, [255, 149, 36], ((1. - flame) * 2.).round() as u8, 12),
        _ => rgb,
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

fn lit(grey: u8, x: i32, y: i32, flame: f32, sweep: f32) -> [u8; 3] {
    let dx = x - HOOK;
    let dy = y - TOP - 52;
    let radius = dx * dx + dy * dy;
    if radius < 440 {
        let light = ((440 - radius) as f32 * (1. + 0.21 * flame) / 100.).round() as u8;
        return mix([grey; 3], [255, 174, 66], light, 10);
    }
    if grey <= 0x37 {
        return [grey; 3];
    }
    let offset = (x as f32 + y as f32 * 0.4 - sweep).abs();
    let glint = (4. - offset / 6.).ceil() as u8;
    [grey.saturating_add(glint * 3).min(250); 3]
}

// A few light levels keep the whole loop within one lossless GIF palette.
fn mix(from: [u8; 3], to: [u8; 3], amount: u8, steps: u8) -> [u8; 3] {
    std::array::from_fn(|i| {
        ((u16::from(from[i]) * u16::from(steps - amount) + u16::from(to[i]) * u16::from(amount))
            / u16::from(steps)) as u8
    })
}

// Keep the shared stone texture, with a darker joint between courses.
fn limestone(face: &Frame, x: i32, y: i32, ink: Ink) -> u8 {
    let col = x / 8;
    let row = y / 8;
    let fleck = matches!(
        (col, row),
        (4, 2) | (1, 5) | (4, 8) | (9, 6) | (15, 4) | (18, 9) | (24, 7) | (29, 3) | (28, 8)
    );
    let tone: u8 = [250, 250, 246, 240, 233, 223, 212, 199, 184, 168][row as usize];
    if face.get(x - 1, y) == 0 {
        return (tone + 5).min(250);
    }
    if face.get(x + 1, y) == 0 || face.get(x, y + 1) == 0 {
        return tone - 18;
    }
    match ink {
        INDIGO_2 | VIOLET_2 => tone - 16,
        VIOLET_6 if x % 8 == 7 || y % 8 == 7 => tone - 9,
        VIOLET_6 if fleck => tone - 12,
        VIOLET_17 if fleck || x % 8 == 0 || y % 8 == 0 => (tone + 5).min(250),
        _ => tone,
    }
}
