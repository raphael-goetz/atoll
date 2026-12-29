//! Boats are layered around the crew so hands and cargo disappear behind the rail.

use atoll_tide::{Frame, GLOW, How, Ink, Sprite, ease::wave, ink};

use super::{Act, Person, person_small};
use crate::art::folk as art;

/// Draw a boat heading right (left if flipped), centred on its waterline.
///
/// Kinds are a rowboat (0), cream, gold and red sailboats (1–3), a floating
/// market (4), a passenger ferry (5) and the two friends' close-up boat (6).
/// Leave the broad wake and reflections to the surrounding sea.
pub fn boat(frame: &mut Frame, kind: u32, time: f32, x: i32, y: i32, flip: bool) {
    let bob = wave(time, 2.7 + 0.09 * (kind % 7) as f32).round() as i32;
    let mut boat = Boat {
        frame,
        x,
        y: y + bob,
        flip,
        time,
    };
    match kind {
        1..=3 => boat.sail(kind),
        4 => boat.market(),
        5 => boat.ferry(),
        6 => boat.friends(),
        _ => boat.row(),
    }
}

struct Boat<'a> {
    frame: &'a mut Frame,
    x: i32,
    y: i32,
    flip: bool,
    time: f32,
}

impl Boat<'_> {
    fn along(&self, x: i32) -> i32 {
        if self.flip { self.x - x } else { self.x + x }
    }

    fn draw(&mut self, sprite: &Sprite, x: i32, y: i32) {
        self.frame.draw_with(
            sprite,
            self.along(x),
            self.y + y,
            &How {
                flip: self.flip,
                ..How::default()
            },
        );
    }

    fn line(&mut self, x: i32, y: i32, end_x: i32, end_y: i32, ink: Ink) {
        self.frame.line(
            self.along(x),
            self.y + y,
            self.along(end_x),
            self.y + end_y,
            ink,
        );
    }

    fn crew(&mut self, n: u32, act: Act, x: i32, y: i32, back: bool) {
        let screen_x = self.along(x);
        person_small(
            self.frame,
            &Person::nth(n),
            act,
            self.time + n as f32 * 0.38,
            screen_x,
            self.y + y,
            self.flip ^ back,
        );
    }

    fn lantern(&mut self, x: i32, y: i32) {
        self.line(x, y, x, y + 3, ink::RED_1);
        self.line(x - 1, y + 1, x, y + 1, ink::GOLD_3 | GLOW);
        self.line(x - 1, y + 2, x, y + 2, ink::ORANGE_3 | GLOW);
        self.frame.lamp(self.along(x), self.y + y + 2, 6, 125);
    }

    fn row(&mut self) {
        // Hand and blade travel in opposite directions around the oarlock.
        let stroke = wave(self.time, 1.8);
        let blade = (stroke * 7.0).round() as i32;
        let hand = -(stroke * 2.0).round() as i32;
        let depth = (wave(self.time + 0.45, 1.8) * 1.4).round() as i32;
        self.crew(3, Act::Sit, hand, -5, true);
        self.draw(&art::BOAT_ROW, 0, -1);
        self.line(hand, -7, blade, depth, ink::WOOD_3);
        self.line(hand, -7, 0, -5, ink::GOLD_2);
        self.line(blade - 1, depth, blade + 1, depth, ink::ORANGE_3);
        if depth > 0 {
            self.line(blade - 2, depth + 1, blade, depth + 1, ink::SKY_10);
        }
        self.lantern(8, -9);
    }

    fn sail(&mut self, kind: u32) {
        // Each colour has three cuts of cloth, from slack to full.
        let wind = wave(self.time, 3.15) + 0.23 * wave(self.time, 1.53);
        let shape = (1.0 + wind).round() as usize;
        self.draw(art::BOAT_SAIL.at((kind - 1) as usize * 3 + shape), 0, -6);
        let tip = wave(self.time, 1.1).round() as i32;
        self.line(-1, -24, -4, -24, ink::RED_7);
        self.line(-3, -23, -6, -23 + tip, ink::RED_3);
        self.crew(kind - 1, Act::Sit, -5, -5, false);
        self.draw(&art::BOAT_YAWL, 0, -1);
        self.lantern(9, -9);
    }

    fn market(&mut self) {
        self.draw(&art::BOAT_AWNING, -1, -7);
        self.crew(6, Act::Wave, -3, -5, false);
        self.crew(2, Act::Sit, -14, -5, false);
        self.draw(&art::BOAT_MARKET, 0, -1);
        self.lantern(11, -14);
    }

    fn ferry(&mut self) {
        self.draw(&art::BOAT_ROOF, 0, -10);
        self.crew(4, Act::Stand, -9, -7, false);
        self.crew(3, Act::Stand, -4, -7, false);
        self.crew(0, Act::Stand, 4, -7, true);
        self.crew(1, Act::Wave, 9, -7, false);
        self.draw(&art::BOAT_FERRY, 0, -1);
        self.lantern(14, -13);
    }

    fn friends(&mut self) {
        let t = self.time;
        self.draw(&art::BOAT_RAIL, 0, -11);
        let belly = 1.0 + wave(t, 3.8) * 0.75 + wave(t, 1.9) * 0.15;
        self.draw(art::BOAT_SILK.at(belly.round() as usize), 6, -38);
        self.draw(art::BOAT_PENNANT.looped(t, 9.0), -4, -68);
        self.draw(&art::BOAT_MAST, 8, -16);

        // A long look at the islands, then the red-coated friend points again.
        let breath = i32::from(wave(t, 3.1) > 0.6);
        let point = ((3.5 - t.rem_euclid(8.7)).abs() * 10.0 - 8.0).clamp(0.0, 4.0);
        self.draw(&art::BOAT_RED, -17, -15 - breath);
        self.draw(&art::BOAT_BLUE, 0, -15 - i32::from(wave(t, 2.6) > 0.7));
        self.draw(art::BOAT_POINT.at(4 - point as usize), -28, -19 - breath);
        self.draw(&art::BOAT_HULL, 0, -1);

        let lamp = 34 + wave(t, 2.05).round() as i32;
        self.draw(&art::BOAT_LANTERN, lamp, -16);
        self.line(lamp - 1, -22, lamp, -22, ink::WHITE_2 | GLOW);
        self.line(lamp - 1, -21, lamp, -21, ink::GOLD_3 | GLOW);
        let strength = (184.0 + 14.0 * wave(t, 0.79) + 10.0 * wave(t, 0.43)) as u8;
        self.frame.lamp(self.along(lamp), self.y - 22, 15, strength);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lantern_and_keel_stay_with_the_hull_on_both_tacks() {
        let mut frame = Frame::new(97, 96);
        for kind in 0..=6 {
            for flip in [false, true] {
                for t in [0.0, 0.65, 1.8, 3.5, 5.25] {
                    frame.clear(0);
                    boat(&mut frame, kind, t, 48, 85, flip);
                    assert!((83..=85).any(|y| frame.get(48, y) != 0));
                    let mut bow = if flip { 0..48 } else { 49..97 };
                    assert!(bow.any(|x| (0..85).any(|y| frame.get(x, y) & GLOW != 0)));
                }
            }
        }
    }
}
