//! Night watch. The brass lantern hangs from a short handle and draws
//! a little paper-white moth when the visitor calls.
use super::*;

impl Actor<'_> {
    pub(super) fn guard(&mut self, tap: bool) {
        let n = cycle(self.t, 6., 36);
        let y = if tap {
            -10
        } else {
            [-3, -3, -4, -5, -6, -6, -5, -4][n / 5]
        };
        let sway = (wave(self.t, 3.8) * 2.).round() as i32;
        let hand = (23 + sway, y);
        let cloth = [INDIGO_1, INDIGO_8, BLUE_17];
        let brass = [ORANGE_2, GOLD_2, GOLD_3];
        self.cube(-19, 0, 14, 9, cloth);
        self.cube(-23, 7 + sway, 17, 8, cloth);
        self.rect(-23, 12 + sway, 15, 2, GOLD_2);
        self.boot_to(-1, (-7, 23));
        self.boot_to(1, (6, 23));
        self.jacket();
        self.arm(1, hand);
        self.rect(-8, 0, 5, 11, INDIGO_2);
        self.rect(6, 0, 4, 11, INDIGO_2);
        for b in [3, 7] {
            self.rect(-3, b, 2, 2, GOLD_2);
            self.rect(5, b, 2, 2, GOLD_2);
        }
        let salute = tap || (15..20).contains(&n);
        if !salute {
            self.arm(-1, (-14, 12));
        }
        if self.look.is_none() && (22..=29).contains(&n) {
            self.look = Some((15, 18));
        }
        self.face(tap);
        // Keep a warm rim in the unlit, transparent poster as well.
        self.rect(15, -13, 1, 11, WOOD_5);
        self.rect(10, -2, 6, 2, WOOD_4);
        self.rect(12, -5, 3, 1, WOOD_4);
        if !tap {
            self.rect(0, -4, 8, 2, WOOD_1);
            self.rect(1, -4, 6, 1, WHITE_2);
            self.rect(7, -5, 2, 1, WOOD_1);
        }
        self.cube(-18, -35, 35, 12, cloth);
        self.cube(-20, -31, 39, 7, cloth);
        self.rect(-18, -26, 36, 3, GOLD_1);
        self.rect(-10, -25, 28, 2, GOLD_2);
        self.cube(-11, -23, 33, 4, [INDIGO_1, INDIGO_4, INDIGO_11]);
        self.cube(-1, -33, 9, 9, brass);
        self.rect(1, -31, 5, 5, SKY_3);
        self.rect(2, -30, 3, 3, SKY_9);
        self.rect(3, -30, 1, 1, WHITE_2);
        self.rect(-16, -32, 7, 1, BLUE_17);
        self.rect(16, -26, 2, 3, GOLD_3);
        self.rect(12, -22, 9, 1, ORANGE_3);
        self.rect(-6, -18, 6, 1, WOOD_3);
        if salute {
            self.arm(-1, (-21, -17));
            self.rect(-21, -21, 6, 3, self.who.skin[2]);
        }
        for x in [-15, 8] {
            self.cube(x, 1, 8, 4, brass);
            self.rect(x + 1, 4, 2, 2, ORANGE_2);
            self.rect(x + 5, 4, 2, 2, ORANGE_2);
        }
        self.watch_light(hand, tap);
        self.glove(hand);
    }

    fn watch_light(&mut self, (x, y): Point, tap: bool) {
        let hot = GOLD_2 | GLOW;
        let gold = [RED_1, ORANGE_2, GOLD_2];
        let sway = (wave(self.t - 0.18, 3.8) * 2.).round() as i32;
        let u = x + sway;
        for side in [-1, 1] {
            self.line((x, y), (u + side * 5, y + 7), WOOD_1);
            self.line((x + 1, y), (u + side * 5 + 1, y + 7), GOLD_2);
        }
        self.cube(u - 8, y + 7, 17, 17, gold);
        self.rect(u - 6, y + 9, 13, 12, ORANGE_3 | GLOW);
        self.rect(u - 5, y + 10, 11, 10, hot);
        self.rect(u - 3, y + 11, 7, 8, GOLD_3 | GLOW);
        let flicker = i32::from(wave(self.t, 0.65) > 0.);
        self.rect(u - 1, y + 12 - flicker, 4, 6 + flicker, WHITE_2 | GLOW);
        self.cube(u - 10, y + 6, 21, 4, gold);
        self.cube(u - 10, y + 21, 21, 4, gold);
        self.rect(u - 7, y + 24, 15, 2, RED_1);
        // Blue steel ribs set the brass caps apart from the flame.
        for a in [-8, 7] {
            self.rect(u + a, y + 9, 2, 13, INDIGO_1);
            self.rect(u + a + 1, y + 10, 1, 11, WOOD_3);
        }
        self.rect(u - 8, y + 7, 17, 2, WOOD_1);
        self.rect(u - 4, y + 4, 9, 3, WOOD_2);
        self.rect(u - 3, y + 4, 6, 1, GOLD_2);
        self.rect(u - 4, y + 7, 8, 1, ORANGE_3);
        self.rect(u - 9, y + 22, 19, 2, WOOD_1);
        self.rect(u - 4, y + 22, 9, 1, ORANGE_3);
        self.rect(u - 8, y + 24, 16, 1, GOLD_1);
        self.rect(u - 4, y + 26, 8, 1, ORANGE_2);
        self.rect(u - 4, y + 12, 2, 5, GOLD_3 | GLOW);
        self.rect(u - 2, y + 11 - flicker, 2, 4, WHITE_2 | GLOW);
        self.frame.lamp(
            self.screen_x(u),
            self.y + y + 15,
            22,
            if tap { 235 } else { 153 },
        );
        if tap {
            let b = (wave(self.t, 1.9) * 4.).round() as i32;
            let v = if cycle(self.t, 12., 2) == 0 { 4 } else { 2 };
            self.rect(u - 1, -20 + b, 2, 5, GOLD_2);
            self.rect(u - 1 - v, -21 + b, v, 4, WHITE_2 | GLOW);
            self.rect(u + 1, -21 + b, v, 4, WHITE_2 | GLOW);
            self.spark(u + 7, -14 + b, GOLD_3);
            self.spark(u - 4, -28 + b, GOLD_2);
        }
    }
}
