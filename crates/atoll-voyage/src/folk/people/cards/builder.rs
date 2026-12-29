//! The builder grips the lip of the panel and adds the top block.
use super::*;

impl Actor<'_> {
    pub(super) fn builder(&mut self, tap: bool) {
        let t = self.t.rem_euclid(5.4);
        let step = if tap { 5 } else { (t * 4.) as usize };
        let pull = [0, 1, 2, 4, 5, 6, 6, 5, 3, 1, 0];
        let lean = pull.get(step).copied().unwrap_or(0);
        let lift = [0, 3, 8, 11, 12, 8, 4, 0];
        let dy = if tap {
            0
        } else {
            lift.get(step).copied().unwrap_or(0)
        };
        let c = self.who.shirt;
        // First the masonry. It stays fixed to the card while the builder leans.
        self.brick(23, 18, false);
        self.brick(39, 18, false);
        let bx = if step < 7 { 19 + step as i32 * 3 } else { 39 };
        let by = if step < 7 { 2 - dy } else { 2 };
        self.x += lean;
        self.y += lean / 2;
        self.jacket();
        self.rect(-7, 1, 4, 11, c[0]);
        self.rect(6, 1, 4, 11, c[0]);
        for x in [-6, 7] {
            self.rect(x, 5, 2, 2, GOLD_2);
        }
        let hand = if step < 9 {
            (bx - lean + 1, by - lean / 2 + 9)
        } else {
            (14, 12 - lean / 2)
        };
        self.arm(1, hand);
        self.face(tap);
        self.rect(-10, -5, 27, 6, WOOD_1);
        self.rect(-10, -8, 4, 6, WOOD_1);
        self.rect(13, -8, 4, 6, WOOD_1);
        self.rect(-2, -5, 12, 3, if tap { WHITE_2 } else { WOOD_3 });
        self.rect(-2, -7, 11, 3, MAGENTA_1);
        self.rect(4, -7, 2, 2, WOOD_1);
        // Brass construction helmet, raised ridge and a square pin.
        self.cube(-17, -34, 34, 11, [ORANGE_2, GOLD_1, GOLD_2]);
        self.cube(-20, -25, 41, 4, [ORANGE_1, ORANGE_3, GOLD_2]);
        self.cube(-2, -37, 9, 13, [ORANGE_2, GOLD_2, GOLD_3]);
        self.rect(0, -32, 5, 5, WOOD_2);
        self.rect(1, -31, 3, 3, SKY_9);
        self.arm(-1, (-14 - lean, 13 - lean / 2));
        if step < 20 || tap {
            self.brick(bx - lean, by - lean / 2, tap);
            if step < 8 {
                self.glove(hand);
            }
        }
        if tap || step == 7 || step == 8 {
            self.spark(38 - lean, -2 - lean, GOLD_2);
            self.spark(57 - lean, 7, SKY_10);
        }
    }

    fn brick(&mut self, x: i32, y: i32, precious: bool) {
        let c = if precious {
            [BLUE_11, SKY_8, SKY_10]
        } else {
            [VIOLET_2, INDIGO_11, VIOLET_17]
        };
        self.cube(x, y, 16, 16, c);
        self.rect(x, y + 7, 16, 2, c[0]);
        self.rect(x + 9, y + 1, 1, 6, c[0]);
        self.rect(x + 6, y + 9, 1, 6, c[0]);
        self.rect(x + 5, y + 2, 3, 1, c[2]);
        self.rect(x + 8, y + 9, 6, 1, c[2]);
        self.rect(x + 15, y, 1, 16, c[0]);
        if precious {
            self.rect(x + 6, y + 6, 5, 5, GOLD_2 | GLOW);
        }
    }
}
