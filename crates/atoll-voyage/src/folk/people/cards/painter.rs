//! A broad flat brush lays down a miniature seascape. Two steps back
//! to look at it, then a fresh sweep of the brush.
use super::*;

impl Actor<'_> {
    pub(super) fn painter(&mut self, tap: bool) {
        let n = cycle(self.t, 6., 32);
        let step = [
            0, 0, 1, 3, 6, 9, 10, 10, 10, 10, 10, 10, 10, 10, 9, 7, 5, 3, 1, 0,
        ]
        .get(n)
        .copied()
        .unwrap_or(0);
        let dab = if tap {
            [ORANGE_2, GOLD_2, GOLD_3]
        } else {
            [PINK_3, PINK_7, PINK_11]
        };
        self.seascape(n, tap);
        self.x -= step;
        // The feet move one at a time, with a pause to take the weight.
        let stride = if (2..=5).contains(&n) {
            -1
        } else if (14..=18).contains(&n) {
            1
        } else {
            0
        };
        self.boot_to(1, (6 + stride * 3, 24 - i32::from(stride > 0) * 2));
        self.boot_to(-1, (-6 + stride * 3, 24 - i32::from(stride < 0) * 2));
        self.jacket();
        self.cube(-8, 3, 16, 10, [BLUE_4, BLUE_11, BLUE_16]);
        for x in [-7, 6] {
            self.rect(x, 0, 3, 6, BLUE_17);
            self.rect(x, 4, 2, 2, GOLD_2);
        }
        self.rect(-2, 7, 5, 3, dab[1]);
        if self.look.is_none() {
            self.look = Some((25, if n < 16 { -18 } else { 0 }));
        }
        self.face(tap);
        self.cube(-20, -35, 35, 10, [INDIGO_4, INDIGO_11, BLUE_17]);
        self.cube(-16, -28, 36, 5, [INDIGO_2, BLUE_10, BLUE_18]);
        self.rect(-7, -38, 6, 4, BLUE_11);
        self.rect(-13, -32, 6, 3, dab[1]);
        self.rect(-10, -30, 2, 2, dab[1]);
        self.rect(11, -6, 4, 2, dab[1]);
        self.dot(9, -5, dab[1]);
        let (hand, tip) = if n < 19 {
            ((21, 4 + step / 2), (28, -17 + step))
        } else {
            let j = n - 19;
            let col = [0, 3, 7, 11, 15, 19, 23, 26, 22, 17, 11, 7, 0][j];
            let dy = [-4, -10, -14, -13, -10, -9, -8, -6, -2, 0, 3, 1, 0][j];
            ((21 + col / 4, dy / 2), (30 + col, -23 + dy))
        };
        self.arm(1, hand);
        self.brush(hand, tip, dab);
        self.arm(-1, (-11, 10));
        self.cube(-23, 6, 21, 10, [WOOD_1, WOOD_4, WOOD_7]);
        for (i, c) in [GOLD_2, PINK_7, TEAL_2, BLUE_17].into_iter().enumerate() {
            let (x, y) = (-21 + i as i32 * 4, 8 + i as i32 % 2 * 3);
            self.rect(x, y, 3, 3, c);
            self.dot(x, y, WHITE_2);
        }
    }

    fn brush(&mut self, hand: Point, (x, y): Point, dab: [Ink; 3]) {
        self.band((hand.0 - 3, hand.1 + 5), (x, y + 3), 5, WOOD_1, WOOD_4);
        self.cube(x - 7, y - 5, 14, 12, [RED_1, ORANGE_2, GOLD_1]);
        self.rect(x - 4, y, 2, 6, ORANGE_3);
        self.rect(x + 3, y, 2, 6, GOLD_1);
        self.cube(x - 8, y + 5, 16, 5, [INDIGO_11, SKY_8, WHITE_3]);
        self.rect(x + 3, y + 6, 3, 3, SKY_10);
        self.cube(x - 7, y - 7, 14, 7, dab);
        self.rect(x + 2, y - 1, 4, 4, dab[1]);
        self.rect(x - 5, y - 2, 3, 3, dab[0]);
        self.glove(hand);
    }

    fn seascape(&mut self, n: usize, tap: bool) {
        // Paint a peach evening in three broad horizontal passes. Tapping
        // changes the time of day, leaving the boat in the same place.
        let [sky, cloud, sunset, sun, sea, foam] = if tap {
            [INDIGO_4, INDIGO_11, BLUE_17, WHITE_3, BLUE_10, SKY_9]
        } else {
            [PINK_7, PINK_11, ORANGE_3, GOLD_3, INDIGO_11, VIOLET_19]
        };
        let width = if tap || n < 16 {
            32
        } else if n < 20 {
            (20 - n as i32) * 8
        } else {
            ((n as i32 - 19) * 4).min(32)
        };
        if width == 0 {
            return;
        }
        let mut stroke = |x: i32, y: i32, w: i32, h: i32, ink: Ink| {
            self.rect(27 + x, -46 + y, w.min(width - x).max(0), h, ink);
        };
        stroke(0, 0, 32, 14, sky);
        stroke(0, -2, 8, 2, sky);
        stroke(10, -1, 13, 2, sky);
        stroke(26, -2, 4, 3, sky);
        stroke(0, 9, 32, 6, sunset);
        stroke(2, 4, 9, 2, cloud);
        stroke(0, 6, 6, 1, cloud);
        stroke(20, 3, 8, 8, sun);
        stroke(0, 14, 32, 9, sea);
        stroke(3, 22, 3, 3, sea);
        stroke(27, 22, 2, 5, sea);
        stroke(2, 15, 5, 1, foam);
        stroke(24, 16, 8, 1, foam);
        stroke(19, 15, 7, 2, sun);
        stroke(21, 19, 5, 1, sun);
        stroke(6, 19, 10, 1, foam);
        stroke(9, 21, 2, 1, foam);
        stroke(12, 5, 1, 11, WOOD_1);
        stroke(7, 8, 5, 6, WHITE_2);
        stroke(13, 7, 4, 6, WHITE_1);
        stroke(13, 5, 4, 2, RED_5);
        stroke(5, 15, 14, 2, MAGENTA_1);
        stroke(7, 17, 10, 1, WOOD_1);
        if tap {
            self.spark(33, -44, GOLD_3);
            self.spark(59, -27, WHITE_3);
            self.spark(23, -36 + (n % 3) as i32, SKY_10);
        }
    }
}
