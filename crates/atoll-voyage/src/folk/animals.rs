//! Small island creatures and sea life. Strips contain the drawings, while
//! the timing below holds key poses and lets faster actions reuse the same art.

use atoll_tide::{Frame, How, Sprite};

use crate::art::folk::{
    ANIMAL_BUTTERFLY, ANIMAL_CAT, ANIMAL_CHICKEN, ANIMAL_CRAB, ANIMAL_DOG, ANIMAL_DOLPHIN,
    ANIMAL_FISH, ANIMAL_SPOUT, ANIMAL_SPRIG, ANIMAL_TURTLE, ANIMAL_WHALE,
};

/// Wildlife, companions and one curious seedling.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Animal {
    /// Tabby with a bell. Curls up to sleep on action 2.
    Cat,
    /// Dog with a red neckerchief. Bows on action 2.
    Dog,
    /// Shore crab. Raises a claw on action 2.
    Crab,
    /// Sea turtle with a coral shell.
    Turtle,
    /// Humpback. Blows a plume on action 2.
    Whale,
    /// Small striped reef fish.
    Fish,
    /// Turquoise dolphin.
    Dolphin,
    /// Sunset butterfly.
    Butterfly,
    /// Hen. Pecks on action 2.
    Chicken,
    /// Leafy workshop visitor. Hops for joy on action 2.
    Sprig,
}

/// Draw one animal facing right, or left when flipped. Actions 0, 1 and 2
/// select idle, travel and a special gesture. Time is in seconds.
///
/// Swimmers are centered on `(x, y)`. Other creatures sit just above `y`.
pub fn animal(frame: &mut Frame, which: Animal, act: u32, time: f32, x: i32, y: i32, flip: bool) {
    let how = How {
        flip,
        ..How::default()
    };
    let sprite = pose(which, act, time);
    let offset = match which {
        Animal::Whale | Animal::Turtle | Animal::Dolphin | Animal::Fish => sprite.h() / 2,
        _ => -1,
    };
    frame.draw_with(sprite, x, y + offset, &how);
    if which == Animal::Whale && act == 2 {
        let drop = tick(time, 11., 49);
        if drop < ANIMAL_SPOUT.len() {
            let blowhole = if flip { x - 10 } else { x + 10 };
            frame.draw_with(ANIMAL_SPOUT.at(drop), blowhole, y - 7, &how);
        }
    }
}

fn tick(time: f32, hz: f32, frames: usize) -> usize {
    (time * hz).floor().rem_euclid(frames as f32) as usize % frames
}

fn pose(which: Animal, act: u32, time: f32) -> &'static Sprite {
    let cycle = |hz: f32, poses: &[usize]| poses[tick(time, hz, poses.len())];
    let pace = |idle, travel, quick| match act {
        1 => travel,
        2 => quick,
        _ => idle,
    };
    match which {
        Animal::Cat => ANIMAL_CAT.at(match act {
            1 => 4 + tick(time, 12., 8),
            2 => cycle(2.5, &[12, 12, 13, 13, 12]),
            _ => cycle(
                7.,
                &[
                    0, 0, 1, 2, 2, 1, 0, 0, 0, 0, 0, 1, 2, 2, 2, 2, 1, 0, 0, 3, 0, 0,
                ],
            ),
        }),
        Animal::Dog => ANIMAL_DOG.at(match act {
            1 => 4 + tick(time, 14., 8),
            2 => cycle(6., &[12, 12, 13, 12, 12, 12, 1, 0, 1]),
            _ => cycle(
                8.,
                &[
                    0, 1, 2, 1, 0, 1, 2, 1, 0, 0, 1, 2, 1, 0, 1, 2, 3, 2, 1, 0, 0,
                ],
            ),
        }),
        Animal::Crab => ANIMAL_CRAB.at(match act {
            1 => cycle(10., &[0, 1, 2, 3]),
            2 => cycle(9., &[0, 4, 5, 4, 4, 5, 4, 0, 0, 1]),
            _ => cycle(4., &[0, 0, 1, 2, 2, 3, 0, 0, 0, 1]),
        }),
        Animal::Turtle => {
            ANIMAL_TURTLE.at(cycle(pace(4., 7., 10.), &[0, 0, 1, 2, 3, 4, 4, 4, 5, 6, 7]))
        }
        Animal::Whale => ANIMAL_WHALE.at(tick(time, pace(3.2, 5., 3.8), 8)),
        Animal::Fish => ANIMAL_FISH.at(tick(time, pace(6., 11., 16.), 4)),
        Animal::Dolphin => {
            ANIMAL_DOLPHIN.at(cycle(pace(5., 8., 12.), &[0, 1, 2, 3, 4, 4, 3, 2, 1]))
        }
        Animal::Butterfly => {
            ANIMAL_BUTTERFLY.at(cycle(pace(10., 17., 22.), &[0, 1, 2, 3, 4, 0, 0]))
        }
        Animal::Chicken => ANIMAL_CHICKEN.at(match act {
            1 => tick(time, 9., 4),
            2 => cycle(9., &[0, 6, 7, 7, 6, 7, 6, 0, 0, 0]),
            _ => cycle(4., &[0, 0, 0, 4, 4, 0, 0, 0, 0, 0, 6, 7, 6]),
        }),
        Animal::Sprig => ANIMAL_SPRIG.at(match act {
            1 => 12 + tick(time, 9., 4),
            2 => cycle(13., &[4, 5, 6, 7, 8, 9, 10, 11, 0, 0, 1, 1]),
            _ => cycle(
                7.,
                &[0, 0, 1, 1, 2, 2, 1, 0, 0, 0, 0, 1, 2, 3, 2, 1, 0, 0, 0, 0],
            ),
        }),
    }
}

mod cards;

/// Draw the tabby over the edge at y=40, or Sprig on the frame baseline.
pub(super) fn card(frame: &mut Frame, cat: bool, time: f32, look: Option<(i32, i32)>, tap: bool) {
    if cat {
        cards::tabby(frame, time, look, tap);
    } else {
        cards::sprig(frame, time, look, tap);
    }
}
