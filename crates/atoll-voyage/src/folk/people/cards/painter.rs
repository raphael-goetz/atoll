//! A broad flat brush lays down a miniature seascape. Two steps back
//! to look at it, then a fresh sweep of the brush.
use super::*;

impl Actor<'_> {
    pub(super) fn painter(&mut self, tap: bool) {
        // Rest on a finished picture, step up, then sweep three rows in
        // alternate directions. The easel stays put as the painter walks.
        let tick = cycle(self.t, 6., 96);
        let n = tick % 48;
        let step = match n {
            0..=13 | 45.. => 10,
            14..=18 => (18 - n) as i32 * 2,
            41..=44 => (n - 40) as i32 * 2,
            _ => 0,
        };
        let pass = (19..40).contains(&n).then(|| (n - 19) as i32);
        let night = (tick >= 48) != (n >= 19);
        let dab = if tap {
            [ORANGE_2, GOLD_2, GOLD_3]
        } else if night {
            [INDIGO_8, BLUE_16, SKY_9]
        } else {
            [PINK_3, PINK_7, PINK_11]
        };
        self.easel(night, pass, tap);
        self.x -= step;
        let stride = match n {
            14..=18 => 1,
            41..=44 => -1,
            _ => 0,
        };
        self.edge_boot(1, (6 + stride * 3, 24 - i32::from(stride > 0) * 2));
        self.edge_boot(-1, (-6 + stride * 3, 24 - i32::from(stride < 0) * 2));
        self.jacket();
        self.cube(-8, 3, 16, 10, [BLUE_4, BLUE_11, BLUE_16]);
        for x in [-7, 6] {
            self.rect(x, 0, 3, 6, BLUE_17);
            self.rect(x, 4, 2, 2, GOLD_2);
        }
        self.rect(-2, 7, 5, 3, dab[1]);
        if self.look.is_none() {
            self.look = Some((25, if pass.is_some() { -18 } else { -8 }));
        }
        self.face(tap);
        self.cube(-20, -35, 35, 10, [INDIGO_4, INDIGO_11, BLUE_17]);
        self.cube(-16, -28, 36, 5, [INDIGO_2, BLUE_10, BLUE_18]);
        self.rect(-7, -38, 6, 4, BLUE_11);
        self.rect(-13, -32, 6, 3, dab[1]);
        self.rect(-10, -30, 2, 2, dab[1]);
        self.rect(11, -6, 4, 2, dab[1]);
        self.dot(9, -5, dab[1]);
        let (hand, tip) = if let Some(i) = pass.filter(|_| !tap) {
            let row = i / 7;
            let col = if row == 1 { 6 - i % 7 } else { i % 7 };
            let tip = (29 + col * 4, -33 + row * 8);
            ((20 + col, -6 + row * 3), tip)
        } else if !tap && (16..19).contains(&n) {
            let lift = n as i32 - 15;
            ((20, 7 - 3 * lift), (25 + lift, -8 - 6 * lift))
        } else if !tap && (40..43).contains(&n) {
            let reach = 43 - n as i32;
            (
                (19 + 2 * reach, 7 - 2 * reach),
                (25 + reach * 7, -8 - 2 * reach),
            )
        } else {
            let lift = i32::from(wave(self.t, 3.2) > 0.6);
            ((19, 7 - lift), (25, -8 - lift))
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

    fn easel(&mut self, night: bool, pass: Option<i32>, tap: bool) {
        let oak = [WOOD_1, WOOD_3, WOOD_5];
        let honey = [WOOD_2, ORANGE_3, WOOD_8];
        self.cube(40, -50, 7, 62, oak);
        self.rect(42, -49, 2, 6, WOOD_5);
        // Splayed legs with a mortised crossbar and brass pins.
        for i in 0..6 {
            for x in [29 - i, 51 + i] {
                self.rect(x, -9 + i * 6, 2, 6, WOOD_2);
                self.rect(x + 2, -9 + i * 6, 3, 6, WOOD_3);
                self.rect(x + 5, -9 + i * 6, 1, 6, WOOD_5);
            }
        }
        for x in [29, 51] {
            self.rect(x, -9, 6, 3, WOOD_1);
            self.rect(x + 1, -6, 2, 4, WOOD_2);
        }
        self.cube(26, 8, 34, 5, honey);
        for x in [28, 42, 56] {
            self.rect(x, 9, 2, 2, WOOD_1);
            self.dot(x, 9, GOLD_3);
        }
        for x in [24, 56] {
            self.rect(x, 24, 6, 3, WOOD_2);
            self.rect(x + 1, 24, 5, 1, WOOD_5);
        }
        self.cube(24, -42, 38, 29, [WOOD_4, WOOD_8, WHITE_2]);
        self.rect(26, -41, 35, 27, WHITE_2);
        self.cube(37, -45, 13, 5, honey);
        self.rect(42, -44, 3, 3, WOOD_2);
        self.dot(43, -44, GOLD_3);
        self.cube(23, -14, 41, 5, honey);
        self.rect(24, -12, 38, 2, WOOD_3);
        self.rect(54, -14, 5, 2, PINK_7);
        self.rect(55, -13, 2, 4, PINK_7);
        self.rect(48, -14, 3, 2, TEAL_2);
        self.seascape(night, if tap { None } else { pass }, tap);
        if tap {
            self.spark(25, -44, GOLD_3);
            self.spark(60, -35, WHITE_3);
            self.spark(54, -46 + cycle(self.t, 5., 3) as i32, SKY_10);
        }
    }

    fn seascape(&mut self, night: bool, pass: Option<i32>, tap: bool) {
        // Clip each mark to the wet edge. Completed rows and the unfinished
        // row share one drawing, with no offscreen buffer or stored history.
        let mut stroke = |x: i32, y: i32, w: i32, h: i32, ink: Ink| {
            let Some(i) = pass else {
                self.rect(27 + x, -39 + y, w, h, ink);
                return;
            };
            let top = i / 7 * 8;
            let width = 8 + i % 7 * 4;
            if y < top {
                self.rect(27 + x, -39 + y, w, h.min(top - y), ink);
            }
            let (left, right) = if top == 8 {
                (32 - width, 32)
            } else {
                (0, width)
            };
            let u = x.max(left);
            let v = y.max(top);
            let dx = (x + w).min(right) - u;
            let dy = (y + h).min(top + 8) - v;
            if dx > 0 && dy > 0 {
                self.rect(27 + u, -39 + v, dx, dy, ink);
            }
        };
        let [sky, cloud, horizon, sun, sea, foam] = if night {
            [INDIGO_4, INDIGO_14, BLUE_16, WHITE_3, BLUE_8, SKY_9]
        } else {
            [PINK_7, PINK_11, ORANGE_3, GOLD_3, INDIGO_11, VIOLET_19]
        };
        stroke(0, 0, 32, 14, sky);
        stroke(0, 9, 32, 5, horizon);
        stroke(2, 4, 9, 2, cloud);
        stroke(0, 6, 6, 1, cloud);
        stroke(20, 3, 8, 8, sun);
        stroke(0, 14, 32, 9, sea);
        stroke(2, 15, 5, 1, foam);
        stroke(24, 16, 8, 1, foam);
        stroke(19, 15, 7, 2, sun);
        stroke(21, 19, 5, 1, sun);
        stroke(6, 19, 10, 1, foam);
        stroke(9, 21, 2, 1, foam);
        if tap {
            // A heart of gold floats above the water, edged in rose.
            stroke(6, 5, 9, 7, RED_3);
            stroke(17, 5, 9, 7, RED_3);
            stroke(6, 9, 20, 6, RED_3);
            stroke(9, 15, 14, 2, RED_3);
            stroke(12, 17, 8, 2, RED_3);
            for (x, y, w, h) in [
                (7, 6, 7, 5),
                (18, 6, 7, 5),
                (7, 10, 18, 4),
                (10, 14, 12, 2),
                (13, 16, 6, 2),
            ] {
                stroke(x, y, w, h, GOLD_2);
            }
            stroke(9, 7, 4, 2, WHITE_2);
        } else if night {
            stroke(22, 3, 6, 6, INDIGO_4);
            stroke(13, 2, 1, 1, WHITE_3);
            stroke(29, 6, 1, 1, WHITE_3);
            stroke(3, 15, 16, 3, INDIGO_2);
            stroke(5, 14, 12, 2, TEAL_2);
            stroke(8, 7, 6, 8, WHITE_2);
            stroke(8, 10, 6, 2, RED_5);
            stroke(7, 7, 8, 2, INDIGO_2);
            stroke(8, 4, 6, 3, GOLD_2);
            stroke(10, 4, 2, 3, WHITE_3);
            stroke(7, 3, 8, 1, RED_5);
            stroke(9, 2, 4, 1, RED_7);
        } else {
            stroke(12, 5, 1, 11, WOOD_1);
            stroke(7, 8, 5, 6, WHITE_2);
            stroke(13, 7, 4, 6, WHITE_1);
            stroke(13, 5, 4, 2, RED_5);
            stroke(5, 15, 14, 2, MAGENTA_1);
            stroke(7, 17, 10, 1, WOOD_1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::folk::figure;

    #[test]
    fn both_pictures_share_one_fixed_easel() {
        let mut frame = Frame::new(100, 80);
        for n in 0..96 {
            figure(&mut frame, "painter", (n as f32 + 0.1) / 6., None, false);
            assert!(frame.row(79)[..55].iter().any(|&p| p != 0));
            for x in [59, 91] {
                assert_eq!(frame.get(x, 79), WOOD_2);
            }
            assert_eq!(frame.get(78, 9), GOLD_3);
            assert_eq!(frame.get(97, 39), WOOD_8);
            match n {
                0 => assert_eq!(frame.get(64, 15), PINK_7),
                19 | 67 => assert_eq!(frame.get(90, 34), WHITE_2),
                48 => assert_eq!(frame.get(64, 15), INDIGO_4),
                _ => {}
            }
        }
    }
}
