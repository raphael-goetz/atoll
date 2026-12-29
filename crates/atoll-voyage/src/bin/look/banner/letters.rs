//! Each bit of a Tide glyph becomes one block of pale island limestone.
use super::{BASE, PERIOD};
use atoll_tide::{Font, Frame, Ink, ease::wave, ink::*};
use atoll_voyage::world::blocks;

const TOP: i32 = BASE - 80;

pub(super) struct Word {
    word: Frame,
    left: i32,
    spacing: i32,
    seat: Frame,
}

impl Word {
    pub(super) fn new(social: bool) -> Self {
        let left = if social { 132 } else { 116 };
        let spacing = if social { 1 } else { 2 };
        // The compact card keeps one tile between letters. The wider banner
        // opens that gap to two, including the space for the extrusion.
        let mut mask = Frame::new(31, 10);
        let mut pen = 0;
        for ch in ["A", "t", "o", "l", "l"] {
            pen += mask.text(Font::Big, pen, 0, ch, WHITE_1) + spacing;
        }
        let mut word = Frame::new(260, 90);
        // A stepped extrusion, one hard shadow down and to the right.
        // Work from the back so an inner corner never cuts its neighbour.
        for depth in (0..=6).rev() {
            for y in 0..10 {
                for x in 0..31 {
                    if mask.get(x, y) == 0 {
                        continue;
                    }
                    let px = x * 8 + 3 + depth;
                    let py = y * 8 + 3 + depth * 2 / 3;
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
                word.set(x + 3, y + 3, colour);
            }
        }
        Self {
            word,
            left,
            spacing,
            seat: Frame::new(40, 40),
        }
    }

    pub(super) fn draw(&mut self, f: &mut Frame, t: f32) {
        let Self {
            ref word,
            left,
            spacing,
            ref mut seat,
        } = *self;
        for y in 0..83 {
            for x in 0..word.w() {
                let ink = word.get(x, y);
                if ink != 0 {
                    f.set(left + x - 3, TOP + y - 3, ink);
                }
            }
        }
        super::water::mirror(f, word, left - 3, BASE, t);
        let green = blocks::Look::default();
        let o = left + (11 + 2 * spacing) * 8;
        let first_l = left + (17 + 3 * spacing) * 8;
        blocks::build(f, &["*"], first_l + 3, TOP, 8, &green);
        blocks::build(f, &["V"], first_l - 3, TOP + 9, 8, &green);
        blocks::build(f, &["V"], o + 36, TOP + 33, 8, &green);
        blocks::build(f, &["*"], o + 27, TOP + 24, 8, &green);
        for (x, y) in [(left + 8, TOP + 8), (o + 12, TOP + 24), (first_l + 11, TOP)] {
            f.rect(x, y - 2, 2, 2, LEAF_6);
            f.rect(x + 2, y - 4, 2, 4, LEAF_7);
            f.rect(x + 5, y - 2, 1, 2, LEAF_4);
        }
        let hook = left + (10 + spacing) * 8;
        let swing = (wave(t, PERIOD / 3.) * 1.3).round() as i32;
        let flame = hook + swing;
        f.line(hook, TOP + 40, flame, TOP + 46, INDIGO_1);
        blocks::build(f, &["n"], flame - 4, TOP + 54, 8, &blocks::Look::default());
        f.lamp(
            flame,
            TOP + 50,
            21,
            (213. + wave(t, PERIOD / 9.) * 29.) as u8,
        );
        super::cast::angler(f, seat, t, left + (21 + 4 * spacing) * 8 - 1, TOP);
        super::cast::tern(f, t, left + 24, TOP);
    }
}

// The west edge catches late sun. Shoreward blocks take on progressively
// more blue from the water, with some neighbouring stones in the same band.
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
