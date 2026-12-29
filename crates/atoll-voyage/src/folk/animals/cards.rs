//! Close-up companions. The paws and the cat's tail hang over the card's edge.

use atoll_tide::{Frame, GLOW, Sprite, ink};

use super::tick;
use crate::art::folk::{
    ANIMAL_BUD, ANIMAL_CURL, ANIMAL_LEAVES, ANIMAL_PAW, ANIMAL_TABBY, ANIMAL_TAIL,
};

fn place(frame: &mut Frame, sprite: &Sprite, x: i32, y: i32) {
    let (ax, ay) = sprite.anchor();
    frame.draw(sprite, x + ax, y + ay);
}

// Keep a small dead zone around the eyes, then travel by one pixel at a time.
fn gaze(look: Option<(i32, i32)>, x: i32, y: i32) -> (i32, i32) {
    let (px, py) = look.unwrap_or((x, y));
    let dx = (px.saturating_sub(x) / 12).clamp(-2, 2);
    let dy = (py.saturating_sub(y) / 12).clamp(-1, 1);
    (dx, dy)
}

pub(super) fn tabby(frame: &mut Frame, time: f32, look: Option<(i32, i32)>, tap: bool) {
    let curious = look.is_some_and(|(x, y)| (-8..104).contains(&x) && (-12..60).contains(&y));
    let inhale = tick(time, 1., 2);
    let tail = [0, 0, 1, 2, 3, 4, 5, 5, 4, 3, 2, 1][tick(time, if tap { 13. } else { 6. }, 12)];
    let left = look.is_some_and(|(x, _)| x < 70);
    let nearest = if left { 60 } else { 75 };
    let ears = if tap {
        3
    } else if curious {
        if left { 1 } else { 2 }
    } else {
        match tick(time, 10., 53) {
            12 | 14 => 1,
            35..=36 => 2,
            _ => 0,
        }
    };
    place(frame, ANIMAL_CURL.at(inhale), 13, 16);
    place(frame, ANIMAL_TAIL.at(tail), 2, 28);
    place(frame, &ANIMAL_PAW, 72, 35);
    place(frame, &ANIMAL_PAW, 43, 35);
    frame.rect(45, 28, 8, 8, ink::SKY_5);
    frame.rect(46, 28, 7, 5, ink::SKY_8);
    // The chin rises a beat after the shoulders.
    let y = if tap {
        // Leave one clear row above the two startled, upright ears.
        1
    } else {
        2 - tick(time - 0.18, 1., 2) as i32
    };
    place(frame, ANIMAL_TABBY.at(ears), 46, y);
    let (dx, dy) = gaze(look, 70, 24);
    let peek = curious && tick(time, 10., 32) != 31;
    for x in [60, 75] {
        if tap || (peek && x == nearest) {
            frame.rect(x, y + 20, 7, 6, ink::WHITE_2);
            let u = x + 1 + dx.signum();
            let v = y + 20 + dy;
            frame.rect(u, v, 5, 6, ink::BLUE_1);
            frame.rect(u, v, 4, 2, ink::INDIGO_2);
            frame.rect(u + 2, v, 2, 2, ink::WHITE_2);
            frame.rect(u, v + 5, 4, 1, ink::SKY_7);
        } else {
            frame.rect(x, y + 23, 7, 2, ink::RED_1);
            frame.rect(x, y + 22, 2, 1, ink::RED_1);
            frame.rect(x + 5, y + 22, 2, 1, ink::RED_1);
        }
    }
    let bell = 46 + i32::from(tap && tail > 2);
    frame.rect(bell, 33, 7, 7, ink::WOOD_2);
    frame.rect(bell, 33, 7, 5, ink::GOLD_1);
    frame.rect(bell, 33, 6, 4, ink::GOLD_2);
    frame.rect(bell, 33, 3, 2, ink::GOLD_3);
    frame.rect(bell + 3, 36, 1, 3, ink::ORANGE_1);
    if tap {
        frame.rect(69, y + 31, 5, 3, ink::RED_3);
        frame.rect(70, y + 31, 3, 3, ink::PINK_7);
        frame.rect(70, y + 33, 3, 1, ink::PINK_10);
        let v = [5, 4, 3, 2, 2, 3, 4, 5][tick(time, 9., 8)];
        let pink = ink::PINK_7 | GLOW;
        frame.rect(28, v, 4, 2, pink);
        frame.rect(34, v, 4, 2, pink);
        frame.rect(26, v + 2, 14, 4, pink);
        frame.rect(28, v + 6, 10, 2, pink);
        frame.rect(30, v + 8, 6, 2, pink);
        frame.rect(32, v + 10, 2, 2, pink);
        frame.rect(29, v + 2, 2, 2, ink::WHITE_2 | GLOW);
    }
}

pub(super) fn sprig(frame: &mut Frame, time: f32, look: Option<(i32, i32)>, tap: bool) {
    // The stalk stays low on take-off, then overshoots on landing.
    let step = tick(time, if tap { 16. } else { 13. }, if tap { 12 } else { 43 });
    let (height, shape, leaves) = match step {
        2 => (0, 1, 3),
        3 => (4, 2, 3),
        4 => (8, 2, 5),
        5 => (10, 2, 4),
        6 => (10, 0, 4),
        7 => (8, 0, 2),
        8 => (5, 0, 1),
        9 => (0, 1, 4),
        10 => (0, 1, 5),
        11 => (0, 3, 3),
        _ => (0, tick(time, 1.6, 2) * 3, [0, 1, 2, 1][tick(time, 3.5, 4)]),
    };
    let foot = 73 - height;
    let spread = height / 3;
    for x in [24 - spread, 44 + spread] {
        frame.rect(x, foot - 1, 8, 8, ink::ORANGE_2);
        frame.rect(x, foot - 1, 2, 8, ink::ORANGE_1);
        frame.rect(x + 2, foot, 6, 4, ink::ORANGE_3);
        frame.rect(x, foot + 5, 8, 2, ink::WOOD_2);
    }
    let y = foot - 42;
    let inset = [0, 5, 0, 1][shape];
    place(frame, ANIMAL_BUD.at(shape), 12, y);
    place(frame, ANIMAL_LEAVES.at(leaves), 11, y + inset - 20);
    let (dx, dy) = gaze(look, 38, y + 20);
    let eye = y + 17 + inset;
    let joy = height > 7 || tap;
    for x in [29, 43] {
        if joy {
            frame.rect(x - 1, eye + 2, 2, 3, ink::INDIGO_2);
            frame.rect(x + 1, eye, 4, 2, ink::INDIGO_2);
            frame.rect(x + 5, eye + 2, 2, 3, ink::INDIGO_2);
        } else if shape == 1 || step == 29 {
            frame.rect(x - 1, eye + 2, 7, 2, ink::RED_1);
        } else {
            let (u, v) = (x + dx, eye + dy);
            frame.rect(u, v, 5, 7, ink::INDIGO_2);
            frame.rect(u, v, 5, 4, ink::BLUE_1);
            frame.rect(u + 2, v + 1, 2, 2, ink::WHITE_2);
            frame.rect(u + 1, v + 6, 3, 1, ink::TEAL_1);
        }
    }
    if joy {
        frame.rect(36, eye + 7, 5, 5, ink::RED_1);
        frame.rect(37, eye + 10, 3, 2, ink::PINK_7);
    } else {
        frame.rect(37, eye + 8, 3, 1, ink::RED_1);
        frame.set(36, eye + 7, ink::RED_1);
        frame.set(40, eye + 7, ink::RED_1);
    }
    if tap {
        for (x, v) in [(6, 33), (65, 53), (64, 18)] {
            let r = 1 + (step as i32 + v).rem_euclid(4);
            let u = v - height / 2;
            frame.rect(x - r, u, r * 2 + 2, 2, ink::GOLD_2 | GLOW);
            frame.rect(x, u - r, 2, r * 2 + 2, ink::GOLD_2 | GLOW);
            frame.rect(x, u, 2, 2, ink::WHITE_2 | GLOW);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tabby_peeks_with_the_nearer_eye_and_wakes_on_tap() {
        let eyes = |look, tap| {
            let mut frame = Frame::new(96, 64);
            tabby(&mut frame, 0., look, tap);
            [60, 75].map(|x| (18..29).any(|y| (x..x + 7).any(|u| frame.get(u, y) == ink::BLUE_1)))
        };
        assert_eq!(eyes(None, false), [false, false]);
        assert_eq!(eyes(Some((0, 40)), false), [true, false]);
        assert_eq!(eyes(Some((90, 15)), false), [false, true]);
        assert_eq!(eyes(Some((i32::MIN, i32::MAX)), false), [false, false]);
        assert_eq!(eyes(None, true), [true, true]);
    }

    #[test]
    fn sprig_leaves_the_edge_then_lands_on_it() {
        let grounded = |time| {
            let mut frame = Frame::new(72, 80);
            sprig(&mut frame, time, None, false);
            frame.row(79).iter().any(|&pixel| pixel != 0)
        };
        assert!(grounded(0.));
        assert!(!grounded(0.4));
        assert!(grounded(0.8));
    }
}
