//! The friends sit along the same edge. Their legs keep three separate
//! tempos, with a much faster kick in greeting when the reader taps.
use super::*;

pub(super) fn group(frame: &mut Frame, time: f32, look: Option<Point>, tap: bool) {
    for (i, (x, n)) in [(23, 2), (64, 0), (105, 1)].into_iter().enumerate() {
        let who = Person::nth(n);
        let bias = look.map(|(a, b)| (a.saturating_sub(x), b.saturating_sub(28)));
        Actor {
            frame,
            who: &who,
            act: Act::SitBack,
            t: time,
            x,
            y: 40,
            flip: false,
            look: bias,
        }
        .friend(i, tap);
    }
}

impl Actor<'_> {
    fn friend(&mut self, i: usize, tap: bool) {
        let t = self.t + i as f32 * 0.47;
        let f = if tap { 11. } else { 5. + i as f32 };
        let n = cycle(t, f, 8);
        let swing = [0, 1, 2, 1, 0, -1, -2, -1][n];
        let c = self.who.shirt;
        let h = self.who.hair;
        for side in [-1, 1] {
            self.dangle(side, n, tap);
        }
        let rise = i32::from(wave(t, 3.8) > 0.68) + [0, 3, -1][i];
        self.cube(-11, -1 - rise, 22, 15 + rise, [c[1], c[2], c[3]]);
        self.rect(-10, 11, 21, 3, c[0]);
        for side in [-1, 1] {
            if tap && ((i == 0 && side < 0) || (i == 2 && side > 0)) {
                self.arm(side, (side * 19, -10 + swing));
            } else {
                self.arm(side, (side * 15, 12));
                // Weight goes through the palms onto the same ledge.
                self.rect(side * 15 - 4, 13, 9, 2, self.who.skin[2]);
                self.rect(side * 15 - 3, 13, 6, 1, self.who.skin[3]);
            }
        }
        self.y -= rise;
        if i == 0 {
            self.cube(-13, -1, 24, 12, [c[0], c[1], c[2]]);
            self.cube(-18, 3 + swing / 2, 16, 7, [c[1], c[2], c[3]]);
            self.rect(-14, 4, 10, 1, c[4]);
            self.rect(-4, 1, 12, 2, c[3]);
        } else if i == 1 {
            self.band((-9, 0), (7, 12), 4, WOOD_1, WOOD_3);
            self.cube(2, 7, 12, 9, [RED_1, WOOD_2, WOOD_4]);
            self.rect(2, 9, 12, 2, WOOD_1);
            self.rect(6, 10, 3, 3, GOLD_2);
        } else {
            self.cube(-11, -1, 21, 9, [c[0], c[1], c[3]]);
            self.rect(-6, 8, 11, 2, c[1]);
            self.rect(-5, 7, 9, 1, c[2]);
        }
        if tap && i == 1 {
            self.face(true);
            self.spark(-10, -33, GOLD_2);
            self.spark(13, -31 + swing, SKY_9);
            return;
        }
        let look = self.look.map_or(0, |(x, _)| (x / 18).clamp(-1, 1));
        self.x += look;
        self.cube(-17, -30, 34, 31, [h[0], h[2], h[4]]);
        self.rect(-17, -29, 6, 29, h[1]);
        self.rect(-16, -28, 4, 24, h[2]);
        self.rect(-11, -29, 27, 6, h[3]);
        self.rect(10, -26, 6, 19, h[3]);
        self.rect(14, -28, 3, 14, h[4]);
        self.rect(-9, -25, 7, 4, h[2]);
        self.rect(-11, -9, 21, 9, h[1]);
        self.rect(-7, -12, 7, 7, h[2]);
        self.rect(6, -6, 9, 6, h[1]);
        self.rect(-5, -3, 10, 4, self.who.skin[1]);
        if i == 1 {
            self.cube(-17, -16, 34, 6, [c[1], c[2], c[3]]);
            self.cube(-13, -18, 8, 9, [c[0], c[2], c[3]]);
            self.rect(-15, -10, 5, 7, c[1]);
            self.rect(-10, -10, 4, 5, c[3]);
        } else if i == 2 {
            self.cube(-7, -37, 16, 11, [h[1], h[2], h[4]]);
            self.rect(-3, -34, 11, 4, h[3]);
            self.cube(-8, -31, 17, 5, [c[1], c[2], c[3]]);
            self.rect(-4, -31, 5, 5, GOLD_3);
        } else {
            self.rect(11, -24, 5, 3, h[4]);
            self.rect(12, -5, 4, 5, GOLD_2);
            self.rect(13, -5, 2, 2, GOLD_3);
        }
    }

    fn dangle(&mut self, side: i32, n: usize, tap: bool) {
        let p = self.who.pants;
        // The approaching heel shows its sole and foreshortens the shin.
        let beat = if side > 0 { (n + 4) % 8 } else { n };
        let kick = [0, 2, 5, 7, 5, 3, 1, 0][beat] + i32::from(tap) * 2;
        let x = side * (7 + kick / 3);
        let y = 26 - kick;
        self.band((side * 6, 13), (x, y), 8, p[0], p[2]);
        self.rect(side * 6 - 4, 13, 8, 2, p[1]);
        self.rect(x - 4, y - 2, 8, 3, INDIGO_11);
        self.rect(x - 3, y - 2, 7, 1, INDIGO_14);
        self.cube(x - 5, y, 10, 6, [MAGENTA_1, WOOD_2, WOOD_4]);
        self.rect(x - 5, y + 4, 10, 2, STONE_2);
        if kick >= 4 {
            self.rect(x - 4, y + 1, 8, 4, WOOD_1);
            self.rect(x - 3, y + 1, 6, 1, WOOD_3);
            self.rect(x - 3, y + 3, 6, 1, WOOD_3);
        }
    }
}
