//! One hand stays on the lip while the other lifts a block into place.
//! After inspecting the wall the builder lifts it back for the next try.
use super::*;

impl Actor<'_> {
    pub(super) fn builder(&mut self, tap: bool) {
        let n = cycle(self.t, 32. / 5.4, 32);
        let throw = [0, 1, 3, 6, 9, 12, 16, 19, 20];
        let lift = [0, 2, 6, 10, 13, 14, 10, 5, 0];
        let reach = if tap { 8 } else { n.min(32 - n).min(8) };
        let lean = if tap {
            6
        } else {
            [0, 0, 1, 2, 3, 4, 5, 6, 6, 5, 3, 1, 0, 0, 0, 0, 0][n.min(32 - n)]
        };
        let c = self.who.shirt;
        self.brick(23, 18, false);
        self.brick(39, 18, false);
        let bx = 19 + throw[reach] - lean;
        let by = 2 - lift[reach] - lean / 2;
        self.x += lean;
        self.y += lean / 2;
        if self.look.is_none() && !(14..=18).contains(&n) {
            self.look = Some((bx, by + 14));
        }
        self.jacket();
        self.rect(-7, 1, 4, 11, c[0]);
        self.rect(6, 1, 4, 11, c[0]);
        for x in [-6, 7] {
            self.rect(x, 5, 2, 2, GOLD_2);
        }
        let grip = tap || !(10..=22).contains(&n);
        let hand = if grip {
            (bx + 1, by + 9)
        } else {
            (14 + lean, 12 - lean / 2)
        };
        self.arm(1, hand);
        self.face(tap);
        self.rect(-10, -5, 27, 6, WOOD_1);
        self.rect(-10, -9, 4, 6, WOOD_1);
        self.rect(14, -8, 3, 5, WOOD_1);
        self.rect(-8, -2, 5, 3, RED_1);
        self.rect(-4, -6, 16, 2, WOOD_1);
        self.rect(-1, -5, 11, 3, MAGENTA_1);
        self.rect(
            1,
            -5,
            7,
            if tap { 2 } else { 1 },
            if tap { WHITE_2 } else { WOOD_5 },
        );
        self.rect(1, -1, 8, 1, WOOD_2);
        // Brass construction helmet, raised ridge and a square pin.
        self.cube(-17, -34, 34, 11, [ORANGE_2, GOLD_1, GOLD_2]);
        self.rect(-16, -32, 5, 8, ORANGE_3);
        self.rect(9, -33, 6, 2, GOLD_2);
        self.rect(12, -33, 3, 1, GOLD_3);
        self.cube(-20, -25, 41, 4, [ORANGE_1, ORANGE_3, GOLD_2]);
        self.cube(-2, -37, 9, 13, [ORANGE_2, GOLD_2, GOLD_3]);
        self.rect(0, -32, 5, 5, WOOD_2);
        self.rect(1, -31, 3, 3, SKY_9);
        self.dot(1, -31, WHITE_2);
        self.arm(-1, (-14 - lean, 13 - lean / 2));
        self.brick(bx, by, tap);
        if grip {
            self.glove(hand);
        }
        if tap || n == 8 || n == 9 {
            self.spark(38 - lean, -2 - lean, GOLD_2);
            self.spark(57 - lean, 7, SKY_10);
            if tap {
                self.spark(49 - lean + (n % 3) as i32, -12, GOLD_3);
            }
        }
    }

    fn brick(&mut self, x: i32, y: i32, precious: bool) {
        let [mortar, shade, stone, rim, glint] = if precious {
            [BLUE_3, BLUE_11, SKY_8, SKY_9, SKY_10]
        } else {
            [INDIGO_2, INDIGO_11, INDIGO_14, VIOLET_17, WHITE_1]
        };
        self.rect(x, y, 16, 16, mortar);
        for (u, v, w) in [(0, 0, 10), (10, 0, 6), (0, 8, 6), (6, 8, 10)] {
            self.rect(x + u, y + v, w - 1, 7, shade);
            self.rect(x + u + 1, y + v, w - 2, 6, stone);
            self.rect(x + u + 1, y + v, w - 2, 2, rim);
            self.rect(x + u + 1, y + v, w / 2, 1, glint);
        }
        self.rect(x + 4, y + 4, 2, 1, shade);
        self.rect(x + 12, y + 11, 1, 2, rim);
        if precious {
            self.rect(x + 4, y + 4, 9, 9, BLUE_11);
            self.rect(x + 5, y + 5, 7, 7, GOLD_2 | GLOW);
            self.rect(x + 6, y + 6, 5, 5, ORANGE_3);
            self.rect(x + 7, y + 7, 3, 3, GOLD_3 | GLOW);
        }
    }
}
