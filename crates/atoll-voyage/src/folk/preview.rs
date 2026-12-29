//! Native contact sheets. The main sheet covers the whole cast, the two
//! endpoints isolate locomotion and Tern's acting for frame-by-frame review.

use super::*;
use crate::{Input, Out, Scene, Side};
use Act::*;
use Animal::{Butterfly, Cat, Chicken, Crab, Dog, Dolphin, Sprig, Turtle, Whale};
use Bird::{Dive, Flap, Glide};
use atoll_tide::{Frame, Mood, ink::*};

/// Preview for the native look tool. Kept out of the nine page chapters.
pub fn cast() -> Box<dyn Scene> {
    Box::new(Cast {
        size: (0, 0),
        pictures: FIGURES
            .iter()
            .filter_map(|name| figure_size(name).map(|(w, h)| Frame::new(w, h)))
            .collect(),
    })
}

struct Cast {
    size: (i32, i32),
    pictures: Vec<Frame>,
}

// At .65 inspect the cutouts in isolation. At .70 seat them on
// alternating light and dark cards to check the edge and silhouette.
fn card_origin(f: &Frame, i: usize, w: i32, h: i32, panels: bool) -> (i32, i32) {
    let col = i as i32 % 5;
    let row = i as i32 / 5;
    let center = (2 * col + 1) * w / 10;
    let bottom = (row + 1) * h / 3;
    let top = if !panels {
        bottom - f.h()
    } else if FIGURES[i] == "lantern" {
        row * h / 3 + 5
    } else {
        let seat = match FIGURES[i] {
            "cat" => 40,
            "builder" | "friends" => 54,
            _ => f.h(),
        };
        bottom - 28 - seat
    };
    (center - f.w() / 2, top)
}

fn panels(f: &mut Frame) {
    f.clear(INDIGO_2);
    for i in 0..15 {
        let x = (i % 5) * f.w() / 5;
        let y = (i / 5) * f.h() / 3;
        let w = (i % 5 + 1) * f.w() / 5 - x;
        let h = (i / 5 + 1) * f.h() / 3 - y;
        let (paper, rail, edge) = if i % 2 == 0 {
            (WHITE_2, INDIGO_11, INDIGO_14)
        } else {
            (BLUE_1, INDIGO_4, INDIGO_12)
        };
        f.rect(x + 3, y + 3, w - 6, h - 6, paper);
        f.rect(x + 3, y + h - 28, w - 6, 25, rail);
        f.rect(x + 3, y + h - 28, w - 6, 2, edge);
        if i == 10 {
            f.rect(x + 3, y + 3, w - 6, 3, rail);
        }
    }
}

const ACTS: [Act; 23] = [
    Stand,
    Walk,
    Run,
    Jump,
    Fall,
    Land,
    Sit,
    SitBack,
    Wave,
    Cheer,
    Carry,
    Point,
    Swim,
    Fish,
    Hammer,
    Paint,
    Sleep,
    Look,
    Talk,
    StandBack,
    PointBack,
    WaveBack,
    SitWaveBack,
];
const BIRDS: [Bird; 12] = [
    Glide,
    Flap,
    Dive,
    Bird::Land,
    Bird::Stand,
    Bird::LookBack,
    Bird::Talk,
    Bird::Think,
    Bird::Preen,
    Bird::Hop,
    Bird::Nod,
    Bird::Sleep,
];
const ANIMALS: [Animal; 10] = [
    Cat,
    Dog,
    Chicken,
    Sprig,
    Crab,
    Butterfly,
    Animal::Fish,
    Turtle,
    Dolphin,
    Whale,
];

impl Scene for Cast {
    fn resize(&mut self, w: i32, h: i32, _side: Side) {
        self.size = (w, h);
    }
    fn step(&mut self, input: &Input<'_>, _out: &mut Out) {
        if (0.6..0.74).contains(&input.at) {
            for (i, (pic, name)) in self.pictures.iter_mut().zip(FIGURES).enumerate() {
                let (x, y) = card_origin(pic, i, self.size.0, self.size.1, input.at >= 0.68);
                let pointer = input
                    .pointer
                    .map(|(a, b)| (a.saturating_sub(x), b.saturating_sub(y)));
                figure(
                    pic,
                    name,
                    if input.calm { 0. } else { input.time },
                    pointer,
                    input.tap,
                );
            }
        }
    }
    fn mood(&self, _input: &Input<'_>) -> Mood {
        Mood::PLAIN
    }
    fn draw(&self, f: &mut Frame, input: &Input<'_>) {
        let t = if input.calm { 0.0 } else { input.time };
        f.clear(INDIGO_7);
        if (0.6..0.74).contains(&input.at) {
            let mounted = input.at >= 0.68;
            if mounted {
                panels(f);
            }
            for (i, pic) in self.pictures.iter().enumerate() {
                let (x, y) = card_origin(pic, i, f.w(), f.h(), mounted);
                for b in 0..pic.h() {
                    for a in 0..pic.w() {
                        let ink = pic.get(a, b);
                        if ink != 0 {
                            f.set(x + a, y + b, ink);
                        }
                    }
                }
            }
        } else if f.w() < 440 {
            phone(f, t, input.at);
        } else if input.at < 0.25 {
            strides(f, t);
        } else if (0.75..0.9).contains(&input.at) {
            landing(f, t);
        } else if input.at >= 0.9 {
            messenger(f, t);
        } else {
            everyone(f, t);
        }
    }
}

fn shelf(f: &mut Frame, y: i32) {
    f.rect(0, y, f.w(), 1, VIOLET_17);
    f.rect(0, y + 1, f.w(), 2, INDIGO_3);
}

fn everyone(f: &mut Frame, t: f32) {
    let w = f.w();
    let cast = [
        Stand, Point, Run, Talk, Wave, Paint, Carry, SitBack, StandBack, PointBack, Cheer,
    ];
    for (i, act) in cast.into_iter().enumerate() {
        let x = (2 * i as i32 + 1) * w / 22;
        let n = [0, 1, 2, 3, 4, 5, 6, 0, 2, 1, 9][i];
        person_big(f, &Person::nth(n), act, t, x, 49, i == 1 || i == 6);
    }
    shelf(f, 49);
    for (i, act) in ACTS.into_iter().enumerate() {
        let x = (2 * i as i32 + 1) * w / 46 - if act == Fish { 3 } else { 0 };
        let who = Person::nth((i % 13) as u32);
        person(f, &who, act, t, x, if act == Swim { 68 } else { 76 }, false);
        person_small(f, &who, act, t, x, if act == Swim { 88 } else { 92 }, false);
    }
    shelf(f, 92);
    for i in 0..8 {
        person(
            f,
            &Person::team(0, true),
            Run,
            t + i as f32 / 16.,
            12 + i * 20,
            117,
            false,
        );
        person(
            f,
            &Person::team(i as u32, false),
            Run,
            t + i as f32 / 16.,
            w - 12 - i * 20,
            117,
            true,
        );
    }
    for i in 0..6 {
        person(
            f,
            &Person::nth(i),
            Swim,
            t + i as f32 * 0.1,
            w / 2 - 62 + i as i32 * 24,
            110,
            false,
        );
    }
    shelf(f, 117);
    f.rect(0, 120, w, 85, INDIGO_5);
    tern_big(f, Bird::Talk, t, 49, 193, true);
    boat(f, 6, t, w - 46, 201, false);
    let span = w - 202;
    for (i, act) in BIRDS.into_iter().enumerate() {
        let x = 106 + (2 * (i as i32 % 6) + 1) * span / 12;
        let y = if i < 3 {
            142
        } else if i < 6 {
            154
        } else {
            181
        };
        tern(f, act, t, x, y, true);
        tern_small(f, act, t, 106 + (2 * i as i32 + 1) * span / 24, 197, true);
    }
    f.rect(0, 205, w, 65, BLUE_8);
    for i in 0..6 {
        boat(f, i, t, 22 + i as i32 * 43, 237, false);
    }
    for (i, a) in ANIMALS.into_iter().enumerate() {
        let x = [14, 44, 72, 98, 126, 150, 180, 216, 253, 301][i];
        animal(f, a, 1, t, x, if i < 6 { 264 } else { 255 }, false);
    }
    for (i, a) in [Cat, Dog, Sprig, Chicken, Whale].into_iter().enumerate() {
        animal(
            f,
            a,
            2,
            t,
            285 + i as i32 * 37,
            if a == Whale { 226 } else { 237 },
            true,
        );
    }
    for i in 0..6 {
        person_small(
            f,
            &Person::nth(i),
            Swim,
            t + i as f32 * 0.07,
            w - 130 + i as i32 * 22,
            255,
            true,
        );
    }
}

fn strides(f: &mut Frame, t: f32) {
    let w = f.w();
    for (row, act) in [Run, Walk, Swim].into_iter().enumerate() {
        let y = 51 + row as i32 * 60;
        for i in 0..8 {
            let x = (2 * i + 1) * w / 16;
            let tick = t + i as f32 / [16., 10., 12.][row];
            let who = Person::nth([0, 1, 6][row]);
            person_big(
                f,
                &who,
                act,
                tick,
                x,
                if act == Swim { y - 24 } else { y },
                false,
            );
        }
        shelf(f, y);
    }
    for (i, act) in [
        Jump, Fall, Land, Point, Fish, Wave, Hammer, Paint, Sleep, Carry,
    ]
    .into_iter()
    .enumerate()
    {
        person_big(
            f,
            &Person::nth((i % 7) as u32),
            act,
            t,
            (2 * i as i32 + 1) * w / 20 - if act == Fish { 6 } else { 0 },
            222,
            false,
        );
    }
    shelf(f, 222);
    for i in 0..24 {
        let who = Person::team(i as u32, i < 12);
        person(
            f,
            &who,
            Run,
            t + i as f32 / 16.,
            (2 * i + 1) * w / 48,
            247,
            i >= 12,
        );
        person_small(
            f,
            &who,
            Run,
            t + i as f32 / 16.,
            (2 * i + 1) * w / 48,
            263,
            i >= 12,
        );
    }
}

fn landing(f: &mut Frame, t: f32) {
    let w = f.w();
    for (i, dt) in [0., 0.17, 0.26, 0.36, 0.44, 0.54, 0.68, 0.94]
        .into_iter()
        .enumerate()
    {
        let x = (2 * (i as i32 % 4) + 1) * w / 8;
        let y = 99 + 115 * (i as i32 / 4);
        tern_big(f, Bird::Land, t + dt, x, y, true);
        tern(
            f,
            Bird::Land,
            t + dt,
            (2 * i as i32 + 1) * w / 16,
            256,
            true,
        );
    }
    for y in [99, 214, 256] {
        shelf(f, y);
    }
}

fn messenger(f: &mut Frame, t: f32) {
    let w = f.w();
    for i in 0..4 {
        tern_big(f, Flap, t + i as f32 / 6., (2 * i + 1) * w / 8, 52, true);
    }
    for (i, act) in BIRDS.into_iter().enumerate() {
        tern(
            f,
            act,
            t,
            (2 * i as i32 + 1) * w / 24,
            if i < 3 { 109 } else { 120 },
            true,
        );
    }
    for (i, act) in BIRDS[4..].iter().enumerate() {
        tern_big(
            f,
            *act,
            t,
            (2 * (i as i32 % 4) + 1) * w / 8,
            189 + 76 * (i as i32 / 4),
            true,
        );
    }
    shelf(f, 189);
    shelf(f, 265);
}

fn phone(f: &mut Frame, t: f32, at: f32) {
    let w = f.w();
    let offset = if at < 0.25 {
        0
    } else if at > 0.75 {
        8
    } else {
        4
    };
    for i in 0..4 {
        let act = [
            Run, Walk, Jump, Land, Stand, Point, Cheer, Paint, StandBack, SitBack, PointBack,
            WaveBack,
        ][i + offset];
        person_big(
            f,
            &Person::nth(i as u32),
            act,
            t,
            (2 * i as i32 + 1) * w / 8,
            49,
            i == 1,
        );
    }
    shelf(f, 49);
    for i in 0..8 {
        let x = (2 * i + 1) * w / 16;
        person(
            f,
            &Person::team(i as u32, i < 4),
            Run,
            t + i as f32 / 16.,
            x,
            74,
            i >= 4,
        );
        person_small(f, &Person::nth(i as u32), Wave, t, x, 88, false);
    }
    shelf(f, 88);
    tern_big(f, BIRDS[4 + offset / 2], t, 52, 169, false);
    boat(f, 6, t, w - 42, 174, false);
    for i in 0..5 {
        animal(f, ANIMALS[i], 1, t, (2 * i as i32 + 1) * w / 10, 202, false);
        animal(
            f,
            ANIMALS[i + 5],
            1,
            t,
            (2 * i as i32 + 1) * w / 10,
            219,
            true,
        );
    }
    shelf(f, 230);
    for i in 0..6 {
        boat(
            f,
            i,
            t,
            (2 * (i % 3) as i32 + 1) * w / 6,
            265 + 36 * (i / 3) as i32,
            false,
        );
    }
    for i in 0..4 {
        tern(f, Flap, t + i as f32 / 6., (2 * i + 1) * w / 8, 328, true);
    }
    for (i, act) in ACTS.into_iter().enumerate() {
        let x = (2 * (i as i32 % 8) + 1) * w / 16;
        person(
            f,
            &Person::nth(i as u32),
            act,
            t,
            x,
            365 + 26 * (i as i32 / 8),
            false,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cast_fits_the_preview_surfaces_and_freezes_in_calm_mode() {
        let mut scene = cast();
        let mut out = Out::new();
        for (w, h) in [(170, 230), (195, 422), (480, 270), (640, 460)] {
            let mut f = Frame::new(w, h);
            let side = if w < h { Side::Top } else { Side::Left };
            scene.resize(w, h, side);
            for at in [0., 0.5, 1.] {
                for calm in [false, true] {
                    let mut input = Input {
                        side,
                        at,
                        calm,
                        time: 0.23,
                        ..Input::default()
                    };
                    scene.step(&input, &mut out);
                    scene.draw(&mut f, &input);
                    assert!(f.row(37).iter().any(|&v| v != INDIGO_7));
                    if calm {
                        let mut still = f.clone();
                        input.time = 4.8;
                        scene.draw(&mut f, &input);
                        for y in 0..h {
                            assert_eq!(f.row(y), still.row(y));
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn each_action_draws_on_either_side_of_a_frame_boundary() {
        let mut f = Frame::new(72, 72);
        for (i, act) in ACTS.into_iter().enumerate() {
            for draw in [person, person_small, person_big] {
                for flip in [false, true] {
                    f.clear(0);
                    draw(
                        &mut f,
                        &Person::nth(i as u32),
                        act,
                        -0.01,
                        if flip { 71 } else { 0 },
                        35,
                        flip,
                    );
                    assert!((0..72).any(|y| f.row(y).iter().any(|&v| v != 0)));
                }
            }
        }
    }
}
