//! A relay pennant and a broad sea-glass blade. Each follows the wrist
//! rather than bobbing with the ground contact of the opposite foot.
use super::*;

impl Actor<'_> {
    pub(super) fn race(&mut self, blue: bool, tap: bool) {
        let n = cycle(self.t, 16., 8);
        let bounce = [-2, 0, 0, -1, -2, 0, 0, -1][n];
        let c = self.who.shirt;
        let jump = if tap { 5 } else { 0 };
        self.y += bounce - jump;
        let foot = [
            (16, 20),
            (11, 24),
            (0, 24),
            (-9, 25),
            (-18, 20),
            (-15, 16),
            (-5, 15),
            (9, 17),
        ];
        // The hand and heel on the near side always pass in opposition.
        let hand = [
            (-21, 5),
            (-15, 9),
            (-5, 12),
            (7, 8),
            (13, 4),
            (8, 7),
            (-1, 11),
            (-14, 8),
        ][n];
        let pole = (
            24 + [0, 1, 1, 0, 0, -1, -1, 0][n],
            -3 + [0, 1, 2, 0, -1, 0, 2, 1][n],
        );
        // A two-part scarf, one beat behind the shoulders.
        let trail = [0, -2, -3, -1, 1, 2, 1, 0][n];
        self.cube(-27, -3, 21, 6, [c[1], c[2], c[3]]);
        self.cube(-40, trail - 3, 17, 5, [c[1], c[2], c[3]]);
        self.rect(-44, trail - 3, 6, 2, c[3]);
        self.rect(-43, trail + 1, 5, 2, c[1]);
        self.rect(-34, trail - 3, 2, 5, if blue { SKY_9 } else { GOLD_2 });
        self.boot_to(1, foot[(n + 4) % 8]);
        self.boot_to(-1, foot[n]);
        self.arm(1, pole);
        self.jacket();
        let trim = if blue { SKY_9 } else { GOLD_2 };
        self.rect(-5, 2, 14, 2, c[3]);
        self.rect(-3, 4, 11, 2, trim);
        self.rect(0, 6, 5, 2, c[3]);
        let lean = if n.is_multiple_of(4) { 2 } else { 1 };
        self.x += if blue { -lean } else { lean };
        self.face(tap);
        if blue {
            let h = self.who.hair;
            self.cube(-26, -27, 10, 9, [h[1], h[2], h[3]]);
            self.cube(-32, -23 + trail, 9, 10, [h[1], h[2], h[3]]);
            self.rect(-34, -20 + trail, 6, 4, h[2]);
            self.cube(-21, -26, 5, 10, [c[0], c[2], c[3]]);
            self.rect(-19, -24, 2, 4, SKY_9);
            for (x, y) in [(-6, -6), (-3, -5), (-1, -6), (11, -6), (14, -5)] {
                self.dot(x, y, WOOD_3);
            }
        } else {
            self.rect(-2, -16, 4, 1, self.who.hair[1]);
            self.rect(6, -16, 4, 1, self.who.hair[1]);
            self.rect(-11, -27, 5, 9, self.who.hair[2]);
        }
        self.cube(-18, -24, 36, 5, [c[1], c[2], c[3]]);
        self.rect(3, -24, 5, 5, trim);
        self.rect(4, -23, 3, 3, WHITE_2);
        self.dot(5, -22, c[3]);
        self.x -= if blue { -lean } else { lean };
        if blue {
            self.sword(pole, tap);
        } else {
            self.flag(pole, tap);
        }
        self.glove(pole);
        // Keep the cuff visible in the passing position against the jacket.
        self.band((-6, 4), hand, 7, c[0], c[2]);
        self.rect(-9, 1, 7, 3, c[3]);
        self.rect(hand.0 - 2, hand.1 - 4, 5, 3, trim);
        self.glove(hand);
        for j in 0..3 {
            let d = (n as i32 + j * 3) % 8;
            let (x, y) = (
                -22 - d * 3,
                24 - bounce + jump - [0, 1, 3, 4, 4, 3, 2, 1][d as usize],
            );
            let ink = if tap { trim } else { WHITE_1 };
            self.rect(x, y, 5 - d / 2, 2, ink);
            if d < 3 {
                self.rect(x + 1, y - 2, 2, 2, ink);
            }
            if tap && d == 4 {
                self.spark(x, y - 6, ink);
            }
        }
    }

    fn flag(&mut self, (x, y): Point, tap: bool) {
        let f = cycle(self.t, 10., 6);
        // A little sky between the flag and the cap keeps the silhouette legible.
        // On a leap the wrist slides up the pole.
        let top = (y - 49).max(1 - self.y);
        self.cube(x - 2, top + 2, 4, y + 9 - top, [WOOD_1, WOOD_3, WOOD_5]);
        self.cube(x - 3, top, 6, 6, [ORANGE_2, GOLD_2, GOLD_3]);
        for j in 0..5 {
            let v = top + 6 + [0, -1, -1, 0, 1, 1][(f + j) % 6];
            let u = x - 2 - (j as i32 + 1) * 8;
            self.rect(u, v, 8, 11, RED_5);
            self.rect(u, v, 8, 2, RED_8);
            self.rect(u, v + 9, 8, 2, RED_2);
            if j == 1 {
                self.rect(u, v + 2, 7, 6, GOLD_3);
                self.rect(u + 2, v + 4, 3, 2, RED_5);
            }
            if j == 4 {
                self.rect(u - 6, v, 6, 3, RED_7);
                self.rect(u - 4, v + 7, 4, 4, RED_3);
            }
        }
        if tap {
            self.spark(x + 7, top + 7, GOLD_2);
        }
    }

    fn sword(&mut self, (x, y): Point, tap: bool) {
        self.rect(x - 2, y - 9, 5, 19, WOOD_1);
        self.cube(x - 3, y + 8, 7, 5, [ORANGE_1, GOLD_1, GOLD_3]);
        // Outline the staircase as a whole before inlaying the central
        // ridge so the blade reads as one piece of faceted glass.
        for i in 0..8 {
            let u = x + 2 * i;
            let v = y - 13 - i * 4;
            self.rect(u - 4, v - 1, 11, 6, BLUE_2);
        }
        for i in 0..8 {
            let u = x + 2 * i;
            let v = y - 13 - i * 4;
            self.rect(u - 3, v, 9, 4, BLUE_15);
            self.rect(u - 1, v, 6, 4, SKY_8);
            self.rect(u + 2, v, 3, 4, SKY_10 | GLOW);
            self.rect(u, v, 1, 4, SKY_9);
        }
        self.rect(x + 14, y - 44, 6, 3, BLUE_2);
        self.rect(x + 15, y - 43, 4, 2, SKY_10 | GLOW);
        self.rect(x + 18, y - 45, 3, 4, SKY_10 | GLOW);
        self.cube(x - 6, y - 11, 19, 5, [ORANGE_1, GOLD_1, GOLD_3]);
        self.rect(x + 9, y - 13, 5, 5, GOLD_2);
        self.rect(x + 10, y - 13, 4, 1, GOLD_3);
        self.rect(x - 2, y - 12, 8, 8, BLUE_3);
        self.rect(x - 1, y - 11, 6, 6, SKY_8);
        self.rect(x, y - 10, 4, 4, SKY_9 | GLOW);
        self.rect(x + 2, y - 10, 2, 2, WHITE_2 | GLOW);
        if tap || wave(self.t, 2.1) > 0.88 {
            self.spark(x + 15, y - 40, WHITE_3);
            self.spark(x + 20, y - 29, SKY_9);
        }
    }
}
