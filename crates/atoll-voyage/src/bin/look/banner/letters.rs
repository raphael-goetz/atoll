//! Each bit of a Tide glyph becomes one block of pale island limestone.
use super::{BASE, PERIOD};
use atoll_tide::{Font, Frame, GLOW, Ink, ease::wave, ink::*};
use atoll_voyage::{
    folk::{self, Act, Bird, Person},
    world::{blocks, fx},
};

const TOP: i32 = BASE - 80;

pub(super) struct Word {
    word: Frame,
    left: i32,
    spacing: i32,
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
        for y in 0..10 {
            for x in 0..31 {
                if mask.get(x, y) == 0 {
                    continue;
                }
                let px = x * 8 + 3;
                let py = y * 8 + 3;
                word.rect(px - 2, py - 2, 12, 12, INDIGO_1);
                word.rect(px, py, 14, 13, VIOLET_6);
                word.rect(px + 2, py + 3, 13, 11, INDIGO_1);
                word.rect(px + 2, py + 1, 11, 11, VIOLET_3);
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
                let edge = face.get(x - 1, y) == 0;
                let block = map[(y / 8) as usize].as_bytes()[(x / 8) as usize];
                let colour = if block == b'g' {
                    match ink {
                        WOOD_1 => WOOD_2,
                        WOOD_2 => WOOD_3,
                        WOOD_3 => WOOD_4,
                        _ => ink,
                    }
                } else if edge {
                    GOLD_3
                } else if face.get(x + 1, y) == 0 {
                    VIOLET_14
                } else if face.get(x, y + 1) == 0 {
                    VIOLET_17
                } else {
                    stone(ink, y / 8)
                };
                word.set(x + 3, y + 3, colour);
            }
        }
        Self {
            word,
            left,
            spacing,
        }
    }

    pub(super) fn draw(&self, f: &mut Frame, t: f32) {
        let Self {
            ref word,
            left,
            spacing,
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
        f.line(hook, TOP + 40, hook, TOP + 47, INDIGO_1);
        blocks::build(f, &["n"], hook - 4, TOP + 55, 8, &blocks::Look::default());
        f.lamp(hook, TOP + 51, 18, 240);
        angler(f, t, left + (21 + 4 * spacing) * 8 - 1, TOP);
        tern(f, t, left + 24, TOP);
    }
}

fn stone(ink: Ink, row: i32) -> Ink {
    let ramp = match row {
        0..=4 => [PINK_10, WOOD_7, WHITE_2, WHITE_2, WHITE_2],
        5..=7 => [VIOLET_17, VIOLET_19, WHITE_1, WHITE_1, WHITE_2],
        _ => [VIOLET_14, VIOLET_17, VIOLET_19, VIOLET_19, WHITE_1],
    };
    ramp[match ink {
        INDIGO_2 => 0,
        VIOLET_2 => 1,
        VIOLET_6 => 2,
        VIOLET_11 => 3,
        _ => 4,
    }]
}

fn angler(f: &mut Frame, t: f32, x: i32, y: i32) {
    folk::person_big(f, &Person::nth(0), Act::Sit, t, x - 5, y + 5, false);
    let tip = y - 24 + (wave(t, PERIOD / 2.) * 1.6).round() as i32;
    f.line(x + 4, y - 1, x + 31, tip, WOOD_1);
    f.line(x + 5, y - 1, x + 31, tip + 1, GOLD_2);
    let bx = x + 32;
    let by = BASE + 13 + (wave(t, PERIOD / 3.) * 1.3).round() as i32;
    f.line(x + 31, tip, bx, by, VIOLET_19);
    f.rect(x + 4, y - 4, 5, 4, WOOD_5);
    f.rect(x + 4, y - 4, 4, 2, WOOD_7);
    f.rect(x + 29, tip, 3, 2, GOLD_2 | GLOW);
    fx::ring(f, bx, by, 10, (t * 2. / PERIOD).fract(), SKY_10);
    f.rect(bx - 1, by - 3, 3, 4, WHITE_2);
    f.rect(bx - 1, by - 1, 3, 3, RED_7 | GLOW);
}

fn tern(f: &mut Frame, t: f32, x: i32, y: i32) {
    let p = (t + 3.4).rem_euclid(PERIOD);
    let (act, time, x, y) = if p < 3.4 {
        let u = p / 3.4;
        let x = x + ((504 - x) as f32 * (1. - u) * (1. - u * 0.36)).round() as i32;
        let y = 18 + (29. * u.powi(4)).round() as i32 + (wave(u, 0.65) * 2.).round() as i32;
        (if p < 1.6 { Bird::Flap } else { Bird::Glide }, p, x, y)
    } else if p < 4. {
        (Bird::Land, p - 3.4, x, y)
    } else if p < 4.9 {
        (Bird::Think, p - 4., x, y + 1)
    } else {
        let u = (p - 4.9) / 1.5;
        (
            Bird::Flap,
            p - 4.9,
            x - (u * 172.) as i32,
            y - 9 - (u.sqrt() * 30.).round() as i32,
        )
    };
    folk::tern(f, act, time, x, y, true);
}
