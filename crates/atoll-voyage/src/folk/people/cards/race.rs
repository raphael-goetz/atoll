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
            (16, 21),
            (11, 24),
            (0, 24),
            (-9, 23),
            (-18, 20),
            (-15, 18),
            (-5, 17),
            (9, 17),
        ];
        let hand = [
            (18, 3),
            (12, 7),
            (-1, 11),
            (-12, 10),
            (-20, 6),
            (-16, 9),
            (-5, 11),
            (11, 7),
        ][n];
        let pole = (21, -3 + [0, 1, 2, 0, -1, 0, 2, 1][n]);
        // A two-part scarf, one beat behind the shoulders.
        let trail = [0, -2, -3, -1, 1, 2, 1, 0][n];
        self.cube(-27, 0, 21, 6, [c[1], c[2], c[3]]);
        self.cube(-40, trail, 17, 5, [c[1], c[2], c[3]]);
        self.rect(-44, trail, 6, 2, c[3]);
        self.rect(-43, trail + 4, 5, 2, c[1]);
        self.boot_to(1, foot[(n + 4) % 8]);
        self.boot_to(-1, foot[n]);
        self.arm(1, pole);
        self.jacket();
        self.face(tap);
        if blue {
            let h = self.who.hair;
            self.cube(-26, -27, 10, 9, [h[1], h[2], h[3]]);
            self.cube(-30, -23 + trail, 7, 11, [h[1], h[2], h[3]]);
            self.cube(-21, -26, 5, 10, [c[0], c[2], c[3]]);
        }
        self.cube(-18, -24, 36, 5, [c[1], c[2], c[3]]);
        self.rect(3, -24, 4, 5, GOLD_2);
        self.rect(4, -23, 2, 3, GOLD_3);
        if blue {
            self.sword(pole, tap);
        } else {
            self.flag(pole, tap);
        }
        self.glove(pole);
        self.arm(-1, hand);
        for j in 0..3 {
            let d = (n as i32 + j * 3) % 8;
            self.rect(
                -23 - d * 3,
                23 - bounce + jump - d / 2,
                4 - d / 3,
                2,
                if tap { GOLD_2 } else { WHITE_1 },
            );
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
        for i in 0..8 {
            let u = x + 2 * i;
            let v = y - 12 - i * 4;
            let width = if i == 7 { 5 } else { 9 };
            self.rect(u - 3, v, width, 5, BLUE_3);
            self.rect(u - 2, v, width - 2, 4, SKY_8);
            self.rect(u - 1, v, 2, 4, SKY_10 | GLOW);
        }
        self.cube(x - 7, y - 10, 18, 5, [ORANGE_1, GOLD_1, GOLD_3]);
        self.rect(x - 1, y - 11, 6, 6, BLUE_10);
        self.rect(x, y - 10, 4, 4, SKY_9 | GLOW);
        if tap || wave(self.t, 2.1) > 0.88 {
            self.spark(x + 13, y - 44, WHITE_3);
            self.spark(x + 20, y - 35, SKY_9);
        }
    }
}
