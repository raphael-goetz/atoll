//! Larger portraits drawn for the card margins. Local origin is the centre
//! of the bottom row of the head, so hands can reach below a card edge.

mod builder;
mod friends;
mod guard;
mod helper;
mod painter;
mod race;

use super::*;
use atoll_tide::{GLOW, ease::wave};

pub(in crate::folk) fn card(
    frame: &mut Frame,
    name: &str,
    time: f32,
    look: Option<Point>,
    tap: bool,
) {
    let (who, x, y, flip) = match name {
        "builder" => (Person::nth(7), 32, 41, false),
        "runner-red" => (Person::team(0, true), 51, 57, false),
        "runner-blue" => (Person::team(1, false), 49, 57, true),
        "friends" => return friends::group(frame, time, look, tap),
        "helper" => (Person::nth(8), 41, 49, false),
        "guard" => (Person::nth(10), 36, 54, false),
        "painter" => (Person::nth(5), 35, 53, false),
        _ => return,
    };
    let look = look.map(|(px, py)| {
        let dx = px.saturating_sub(x);
        (
            if flip { dx.saturating_neg() } else { dx },
            py.saturating_sub(y - 12),
        )
    });
    let mut hero = Actor {
        frame,
        who: &who,
        act: Act::Stand,
        t: time,
        x,
        y,
        flip,
        look,
    };
    match name {
        "builder" => hero.builder(tap),
        "painter" => hero.painter(tap),
        "helper" => hero.helper(tap),
        "guard" => hero.guard(tap),
        _ => hero.race(flip, tap),
    }
}

impl Actor<'_> {
    /// A recessed left face and a one-pixel sunlit lip on a solid block.
    fn cube(&mut self, x: i32, y: i32, w: i32, h: i32, ramp: [Ink; 3]) {
        self.rect(x, y, w, h, ramp[1]);
        self.rect(x, y, (w / 4).max(1), h, ramp[0]);
        self.rect(x, y, w, 1, ramp[2]);
        self.rect(x, y + h - 1, w, 1, ramp[0]);
    }

    fn face(&mut self, tap: bool) {
        let w = self.who;
        let f = w.skin;
        let h = w.hair;
        let hair = [h[1], h[2], h[3]];
        self.rect(-17, -30, 34, 31, h[0]);
        self.rect(-16, -29, 32, 29, f[2]);
        self.rect(-9, -27, 25, 26, f[3]);
        self.rect(-16, -22, 7, 22, f[1]);
        self.rect(-16, -13, 6, 9, f[2]);
        self.rect(-15, -11, 3, 4, f[1]);
        self.rect(-9, -2, 25, 2, f[2]);
        self.rect(-9, -22, 25, 2, f[2]);
        self.cube(-17, -30, 34, 9, hair);
        self.rect(-16, -23, 8, 10, h[1]);
        self.rect(-10, -23, 5, 7, h[2]);
        self.rect(-6, -23, 7, 4, h[2]);
        self.rect(8, -23, 5, 3, h[2]);
        self.rect(-5, -28, 13, 2, h[3]);
        self.rect(11, -30, 5, 1, h[4]);
        let (dx, dy) = self.gaze();
        let brow_lift = i32::from(tap || self.look.is_some());
        let iris = [SKY_7, LEAF_3, INDIGO_14, WOOD_3][w.style % 4];
        for (i, a) in [-5, 7].into_iter().enumerate() {
            let brow = -17 - if i == 1 { brow_lift } else { 0 };
            self.rect(a - 1, brow, 8, 2, h[1]);
            self.rect(a - 1, -14, 8, 1, f[2]);
            if self.blink() && !tap {
                self.rect(a, -10, 7, 2, INDIGO_2);
            } else {
                self.rect(a, -13, 7, 6, WHITE_2);
                let u = a + 1 + dx;
                let v = -12 + dy;
                self.rect(u, v, 4, 4, iris);
                self.rect(u, v, 4, 3, INDIGO_2);
                self.rect(u + 1, v, 3, 3, STONE_2);
                self.dot(u, v, WHITE_3);
                self.dot(u + 3, v + 3, SKY_3);
            }
            self.rect(a - 1, -7, 4, 1, f[2]);
        }
        self.rect(3, -7, 2, 1, f[2]);
        self.rect(5, -7, 1, 1, f[4]);
        let smile = if tap { MAGENTA_1 } else { RED_2 };
        self.rect(1, -4, 6, 1, smile);
        self.rect(7, -5, 2, 1, smile);
        if tap {
            self.rect(0, -5, 9, 3, smile);
            self.rect(1, -5, 7, 1, WHITE_2);
            self.rect(3, -3, 4, 1, RED_8);
        }
    }

    fn jacket(&mut self) {
        let c = self.who.shirt;
        self.cube(-10, 0, 20, 14, [c[1], c[2], c[3]]);
        self.rect(-10, 0, 20, 3, c[1]);
        self.rect(0, 0, 6, 3, self.who.skin[2]);
        self.rect(1, 3, 4, 2, c[4]);
        self.rect(2, 5, 2, 6, c[1]);
        self.rect(-10, 11, 20, 3, WOOD_1);
        self.rect(0, 10, 6, 5, GOLD_2);
        self.rect(1, 11, 4, 3, ORANGE_1);
        self.rect(2, 12, 3, 1, GOLD_2);
    }

    fn glove(&mut self, (x, y): Point) {
        let s = self.who.skin;
        self.cube(x - 3, y - 3, 7, 7, [s[1], s[2], s[3]]);
        self.rect(x + 2, y, 2, 3, s[3]);
    }

    fn arm(&mut self, side: i32, hand: Point) {
        let c = self.who.shirt;
        let start = (side * 11, 4);
        self.band(start, hand, 7, c[0], c[2]);
        self.cube(start.0 - 3, 1, 7, 6, [c[1], c[2], c[3]]);
        self.glove(hand);
    }

    fn boot_to(&mut self, side: i32, (x, y): Point) {
        let p = self.who.pants;
        self.band(
            (side * 5, 12),
            (x, y - 1),
            8,
            p[0],
            if side < 0 { p[2] } else { p[1] },
        );
        self.cube(x - 4, y - 2, 9, 5, [MAGENTA_1, WOOD_1, WOOD_3]);
        self.rect(x + 2, y, 4, 2, WOOD_3);
        self.rect(x - 4, y + 2, 10, 1, STONE_2);
    }

    // A leather sole and a little reflected light keep the boots legible
    // against the dark section backgrounds, even at their native scale.
    fn edge_boot(&mut self, side: i32, (x, y): Point) {
        self.boot_to(side, (x, y));
        if side > 0 {
            self.line((8, 12), (x + 3, y - 2), self.who.pants[2]);
        }
        self.rect(x - 4, y - 2, 2, 4, WOOD_2);
        self.rect(x - 4, y + 2, 10, 1, WOOD_2);
        self.rect(x + 2, y, 4, 1, WOOD_5);
        self.rect(x - 3, y - 2, 3, 1, WOOD_4);
    }

    fn spark(&mut self, x: i32, y: i32, c: Ink) {
        self.rect(x - 2, y, 5, 1, c | GLOW);
        self.rect(x, y - 2, 1, 5, c | GLOW);
        self.dot(x, y, WHITE_2 | GLOW);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::folk::figure_size;

    #[test]
    fn headgear_tools_and_boot_soles_stay_inside_the_card() {
        for name in [
            "builder",
            "runner-red",
            "runner-blue",
            "painter",
            "helper",
            "guard",
            "friends",
        ] {
            let (w, h) = figure_size(name).unwrap();
            let mut f = Frame::new(w + 10, h + 10);
            for tap in [false, true] {
                for i in 0..32 {
                    f.clear(0);
                    let rate = if name.starts_with("runner") { 16. } else { 6. };
                    card(&mut f, name, i as f32 / rate, None, tap);
                    let right = (0..h).any(|y| f.row(y)[w as usize..].iter().any(|&v| v != 0));
                    let below = (h..f.h()).any(|y| f.row(y).iter().any(|&v| v != 0));
                    assert!(!right && !below, "{name} at key {i}, tap {tap}");
                }
            }
        }
    }
}
