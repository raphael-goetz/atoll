//! A broad flat brush lays down little dabs, then the painter steps
//! away from the work. The paint stays fixed while the brush moves.
use super::*;

impl Actor<'_> {
    pub(super) fn painter(&mut self, tap: bool) {
        let n = cycle(self.t, 5., 24);
        let back = [0, 2, 5, 8, 9, 9, 9, 9, 9, 9, 7, 4, 2, 0];
        let step = back.get(n.saturating_sub(10)).copied().unwrap_or(0);
        let lift = [
            0, 3, 7, 4, 1, 0, 3, 6, 6, 1, -2, -5, -9, -11, -11, -11, -11, -11, -11, -11, -8, -6,
            -3, 0,
        ][n];
        let paint = if tap {
            [GOLD_2, GOLD_3, WHITE_2]
        } else {
            [PINK_3, PINK_7, PINK_11]
        };
        let column = if n < 5 { 0 } else { 1 };
        for i in 0..=column {
            let width = if n > 20 { (24 - n) as i32 * 3 } else { 11 };
            let height = if n < 5 {
                11 + n as i32 * 2
            } else if i == 1 && n < 10 {
                11 + (n as i32 - 5) * 2
            } else {
                19
            };
            let x = 38 + 11 * i;
            self.rect(x, -37 - i * 4, width, height, paint[1]);
            self.rect(x, -37 - i * 4, width, 3, paint[2]);
            self.rect(x, -39 - i * 4, 4, 3, paint[2]);
            self.rect(x + 3, -38 - i * 4 + height, 3, 5, paint[0]);
        }
        self.x -= step;
        self.boot_to(1, (6 - step / 3, 23));
        self.boot_to(-1, (-6 + step / 3, 23));
        self.jacket();
        self.cube(-8, 3, 16, 10, [BLUE_4, BLUE_11, BLUE_16]);
        for x in [-7, 6] {
            self.rect(x, 0, 3, 6, BLUE_17);
            self.rect(x, 4, 2, 2, GOLD_2);
        }
        self.rect(-2, 7, 5, 3, paint[1]);
        self.face(tap);
        self.cube(-20, -35, 35, 10, [INDIGO_4, INDIGO_11, BLUE_17]);
        self.cube(-16, -28, 36, 5, [INDIGO_2, BLUE_10, BLUE_18]);
        self.rect(-7, -38, 6, 4, BLUE_11);
        self.rect(-13, -32, 6, 3, paint[1]);
        self.rect(11, -9, 4, 2, paint[1]);
        if tap {
            for (i, (x, y)) in [(32, -44), (49, -47), (60, -14), (41, -6), (25, -32)]
                .into_iter()
                .enumerate()
            {
                self.spark(
                    x,
                    y + [0, 1, 2, 1][(n + i) % 4],
                    [TEAL_2, PINK_10, GOLD_2][i % 3],
                );
            }
        }
        let hand = (21 + column * 3, 2 - lift);
        self.arm(1, hand);
        let tip = (hand.0 + 15 + column * 5, hand.1 - 29);
        self.band((hand.0 - 3, hand.1 + 5), tip, 5, WOOD_1, WOOD_4);
        self.cube(tip.0 - 7, tip.1 - 5, 15, 12, [RED_1, ORANGE_2, GOLD_1]);
        self.cube(tip.0 - 8, tip.1 + 3, 16, 6, [INDIGO_11, SKY_9, WHITE_3]);
        self.cube(tip.0 - 7, tip.1 - 7, 15, 7, paint);
        self.rect(tip.0 + 2, tip.1 - 1, 4, 4, paint[1]);
        self.glove(hand);
        self.arm(-1, (-11, 10));
        self.cube(-22, 6, 20, 10, [WOOD_1, WOOD_4, WOOD_7]);
        for (i, c) in [GOLD_2, PINK_7, TEAL_2, BLUE_17].into_iter().enumerate() {
            self.rect(-20 + i as i32 * 4, 8 + i as i32 % 2 * 3, 3, 3, c);
        }
    }
}
