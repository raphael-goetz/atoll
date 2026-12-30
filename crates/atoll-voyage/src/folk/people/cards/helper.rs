//! Between replies, the headset operator ticks off the next square on a slate.
use super::*;

impl Actor<'_> {
    pub(super) fn helper(&mut self, tap: bool) {
        // Pause over a completed list before waving and taking more notes.
        let n = (cycle(self.t, 5., 48) + 30) % 48;
        let writing = (13..30).contains(&n) && !tap;
        if writing && self.look.is_none() {
            self.look = Some((-10, 18));
        }
        let nod = i32::from(writing || wave(self.t, 3.8) < -0.8);
        self.edge_boot(-1, (-6, 24));
        self.edge_boot(1, (6, 24));
        self.jacket();
        self.rect(-7, 1, 3, 7, TEAL_2);
        self.rect(6, 1, 3, 7, TEAL_2);
        self.y += nod;
        let h = self.who.hair;
        let auburn = [h[1], h[2], h[3]];
        self.cube(-22, -29, 12, 30, auburn);
        self.cube(-27, -13 + nod, 9, 16, auburn);
        self.rect(-22, -27, 4, 19, h[3]);
        self.cube(-21, -27, 6, 6, [SKY_1, TEAL_1, TEAL_2]);
        self.face(tap);
        self.rect(-27, -11 + nod, 3, 12, h[1]);
        self.rect(-24, -7 + nod, 3, 5, h[3]);
        self.rect(-13, -28, 3, 3, h[4]);
        if !writing && !tap {
            self.rect(1, -4, 7, 2, RED_2);
            self.rect(1, -4, 6, 1, WHITE_2);
        }
        self.rect(-15, -29, 4, 11, h[3]);
        self.rect(-7, -22, 5, 4, h[2]);
        self.rect(-3, -22, 9, 2, h[2]);
        // Glossy, square-rimmed spectacles.
        for x in [-7, 5] {
            self.rect(x, -15, 11, 2, WOOD_1);
            self.rect(x, -7, 11, 1, WOOD_1);
            self.rect(x, -14, 2, 8, WOOD_1);
            self.rect(x + 9, -14, 2, 8, WOOD_1);
            self.rect(x + 1, -15, 4, 1, WOOD_5);
        }
        self.rect(3, -13, 3, 2, WOOD_1);
        // Headband, ear cup and articulated microphone.
        self.cube(-16, -35, 31, 5, [INDIGO_1, INDIGO_11, SKY_9]);
        self.rect(13, -33, 4, 10, INDIGO_1);
        self.rect(-18, -33, 5, 21, INDIGO_2);
        self.rect(-17, -31, 2, 15, SKY_7);
        self.cube(-21, -18, 12, 13, [BLUE_2, SKY_3, SKY_9]);
        self.rect(-19, -16, 8, 8, TEAL_2);
        self.rect(-17, -14, 4, 4, SKY_3);
        self.rect(-16, -13, 2, 2, SKY_10 | GLOW);
        self.rect(-14, -7, 2, 6, INDIGO_2);
        self.rect(-13, -3, 10, 2, INDIGO_2);
        self.cube(-6, -5, 6, 4, [INDIGO_1, INDIGO_8, SKY_9]);
        self.y -= nod;
        let hand = if writing {
            (1 + ((n - 13) % 6) as i32, 5 + ((n - 13) / 6) as i32 * 3)
        } else if n < 12 || tap {
            let beat = if tap { cycle(self.t, 12., 8) } else { n % 8 };
            let sway = [0, 2, 4, 2, 0, -2, -3, -1][beat];
            (23 + sway, -9 + sway / 2)
        } else {
            (14, 11)
        };
        self.arm(1, hand);
        self.arm(-1, (-18, 10));
        self.slate(n, writing);
        self.glove((-18, 11));
        if writing {
            self.band(
                (hand.0 + 5, hand.1 - 7),
                (hand.0 - 10, hand.1 + 2),
                3,
                ORANGE_1,
                GOLD_2,
            );
            self.rect(hand.0 - 10, hand.1 + 2, 2, 2, INDIGO_1);
            self.rect(hand.0 + 4, hand.1 - 8, 3, 3, PINK_7);
            self.rect(hand.0 + 4, hand.1 - 8, 3, 1, PINK_11);
            self.glove(hand);
        } else if tap {
            // The chat bubble fills with a pink pixel heart.
            self.cube(19, -38, 22, 17, [SKY_3, SKY_10, WHITE_2]);
            self.rect(21, -22, 6, 4, SKY_3);
            self.rect(22, -22, 4, 3, SKY_10);
            self.rect(25, -34, 5, 5, PINK_7);
            self.rect(32, -34, 5, 5, PINK_7);
            self.rect(25, -31, 12, 3, PINK_7);
            self.rect(27, -28, 8, 2, PINK_7);
            self.rect(29, -26, 4, 2, PINK_7);
            self.rect(26, -33, 2, 2, PINK_11);
        }
    }

    fn slate(&mut self, n: usize, writing: bool) {
        self.cube(-20, 3, 23, 17, [WOOD_1, WOOD_3, WOOD_7]);
        self.rect(-17, 5, 18, 13, WOOD_7);
        self.rect(-16, 5, 17, 12, WHITE_2);
        self.rect(-13, 2, 9, 4, INDIGO_11);
        self.rect(-12, 2, 7, 2, SKY_10);
        let lines = if writing { (n - 13) / 6 + 1 } else { 3 };
        for i in 0..lines {
            let y = 7 + 3 * i as i32;
            self.rect(-14, y, 2, 2, LEAF_4);
            let width = if writing && i + 1 == lines {
                (n - 13) % 6 + 1
            } else if i == 2 {
                5
            } else {
                9
            };
            self.rect(-10, y, width as i32, 1, INDIGO_14);
        }
    }
}
