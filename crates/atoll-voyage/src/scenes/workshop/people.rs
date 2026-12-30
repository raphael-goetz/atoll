//! Close-up portraits. One head is two blocks wide in the big frame.
//! The smaller figures redraw the same boxes on a coarser pixel grid.

use super::Layout;
use atoll_tide::{Frame, Ink, ink::*};

pub(super) struct Person {
    pub x: i32,
    pub feet: i32,
    pub side: i32,
    pub painter: bool,
    pub style: usize,
}

impl Person {
    fn u(&self, n: i32) -> i32 {
        (n * self.side + 16).div_euclid(32)
    }
    fn px(&self, n: i32) -> i32 {
        self.x
            + if self.painter {
                self.u(n - 16)
            } else {
                -self.u(n - 16)
            }
    }
    fn py(&self, n: i32) -> i32 {
        self.feet - self.u(56 - n)
    }

    fn panel(&self, f: &mut Frame, r: [i32; 4], c: Ink) {
        let [x, y, w, h] = r;
        let x1 = self.px(x);
        let x2 = self.px(x + w);
        f.rect(
            x1.min(x2),
            self.py(y),
            (x2 - x1).abs().max(1),
            (self.py(y + h) - self.py(y)).max(1),
            c,
        );
    }

    pub(super) fn painter(l: Layout) -> Self {
        Self {
            x: l.artist,
            feet: l.feet,
            side: l.head,
            painter: true,
            style: 0,
        }
    }

    pub(super) fn face(&self, f: &mut Frame, blink: bool, joy: bool, nod: i32) {
        let mut paint = |r: [i32; 4], c| self.panel(f, [r[0], r[1] + nod, r[2], r[3]], c);
        let [skin, light, shade, blush] = self.skin();
        let [hair, dark, rim, glint] = if self.painter {
            [GOLD_1, ORANGE_1, ORANGE_2, GOLD_2]
        } else {
            match self.style {
                1 => [WOOD_1, MAGENTA_1, PINK_1, WOOD_3],
                2 => [VIOLET_8, INDIGO_1, INDIGO_7, VIOLET_17],
                _ => [RED_4, PINK_1, RED_2, ORANGE_3],
            }
        };
        if !self.painter {
            match self.style {
                1 => {
                    paint([-4, 3, 7, 23], dark);
                    paint([-4, 3, 6, 19], hair);
                    paint([-3, 20, 4, 4], GOLD_1);
                }
                2 => {
                    paint([-6, 6, 10, 12], dark);
                    paint([-5, 7, 8, 8], hair);
                    paint([-5, 7, 8, 2], glint);
                }
                _ => {
                    paint([-10, 1, 13, 16], dark);
                    paint([-10, 1, 13, 12], rim);
                    paint([-8, 0, 10, 8], hair);
                    paint([-8, 0, 10, 2], glint);
                    paint([-9, 12, 6, 10], dark);
                    paint([-8, 12, 4, 7], rim);
                    paint([-2, 3, 5, 9], SKY_4);
                    paint([-1, 3, 3, 4], TEAL_3);
                }
            }
        }
        paint([0, 0, 32, 32], dark);
        paint([1, 1, 30, 30], rim);
        paint([4, 3, 27, 27], shade);
        paint([7, 5, 24, 24], skin);
        paint([28, 6, 3, 19], light);
        paint([7, 28, 23, 2], shade);
        paint([2, 18, 6, 8], dark);
        paint([3, 18, 5, 7], shade);
        paint([5, 19, 3, 3], skin);
        paint([0, 0, 32, 9], hair);
        paint([0, 0, 32, 2], glint);
        paint([0, 2, 4, 16], rim);
        paint([0, 8, 9, 10], hair);
        paint([7, 8, 3, 13], rim);
        paint([10, 8, 7, 4], hair);
        paint([10, 11, 7, 1], rim);
        paint([29, 7, 3, 5], hair);
        if self.painter {
            paint([0, 22, 6, 7], hair);
            paint([3, 25, 5, 5], rim);
            paint([-3, -4, 34, 10], ORANGE_1);
            paint([-2, -4, 32, 8], GOLD_1);
            paint([-2, -4, 32, 2], GOLD_2);
            paint([3, -6, 22, 4], GOLD_1);
            paint([3, -6, 22, 2], GOLD_2);
            paint([-2, 3, 33, 4], BLUE_10);
            paint([3, 3, 26, 2], BLUE_15);
            paint([27, 5, 8, 3], GOLD_1);
            paint([-4, 4, 6, 6], INDIGO_5);
        } else if self.style == 1 {
            paint([-1, -4, 34, 10], SKY_3);
            paint([-1, -4, 34, 3], TEAL_1);
            paint([0, 3, 35, 4], SKY_1);
            paint([21, -1, 5, 5], GOLD_1);
        } else if self.style == 2 {
            paint([8, -4, 18, 6], rim);
            paint([9, -4, 16, 2], glint);
            paint([2, 5, 4, 4], TEAL_3);
        } else {
            paint([4, 3, 7, 2], ORANGE_2);
            paint([14, 2, 10, 2], ORANGE_3);
        }
        for eye in [13, 24] {
            paint([eye - 1, if joy { 13 } else { 14 }, 6, 2], dark);
            if blink || joy {
                paint([eye, 19, 5, 2], MAGENTA_1);
                if joy {
                    paint([eye + 1, 18, 3, 1], MAGENTA_1);
                }
            } else {
                paint([eye, 18, 5, 4], WHITE_2);
                paint(
                    [eye + 3, 18, 3, 4],
                    if self.painter { BLUE_1 } else { MAGENTA_1 },
                );
            }
            paint([eye - 1, 23, 5, 2], blush);
        }
        paint([19, 25, 5, 2], RED_2);
        if self.painter && nod > 0 {
            paint([18, 24, 2, 2], RED_2);
            paint([23, 24, 2, 2], RED_2);
        }
        if joy {
            paint([18, 24, 7, 4], PINK_1);
            paint([19, 24, 5, 1], WHITE_2);
            paint([20, 27, 4, 1], RED_7);
        }
    }

    fn skin(&self) -> [Ink; 4] {
        if self.style == 1 {
            [WOOD_3, WOOD_4, WOOD_2, RED_3]
        } else {
            [WOOD_8, GOLD_3, WOOD_5, RED_8]
        }
    }

    pub(super) fn clothes(&self, f: &mut Frame, stride: i32) {
        let mut paint = |r, c| self.panel(f, r, c);
        let [skin, light, shade, _] = self.skin();
        let [coat, dark, trim] = if self.painter {
            [BLUE_12, BLUE_3, BLUE_17]
        } else {
            match self.style {
                1 => [LEAF_4, LEAF_1, LEAF_7],
                2 => [PINK_6, PINK_2, PINK_7],
                _ => [SKY_7, SKY_1, TEAL_3],
            }
        };
        for (x, sign) in [(7, -1), (17, 1)] {
            let dx = sign * stride;
            paint([x + dx, 45, 8, 11], PINK_1);
            paint([x + dx, 45, 8, 6], dark);
            paint([x + dx, 49, 8, 2], WOOD_6);
            paint([x + dx, 51, 7, 4], RED_1);
            paint([x + dx + 2, 53, 6, 2], ORANGE_1);
        }
        paint([5, 31, 22, 17], dark);
        paint([7, 32, 19, 14], coat);
        paint([24, 33, 2, 12], trim);
        paint([7, 32, 18, 3], if self.painter { RED_5 } else { dark });
        paint([0, 32, 7, 12], PINK_1);
        paint([0, 32, 7, 6], if self.painter { WHITE_1 } else { coat });
        paint([0, 36, 7, 2], WOOD_6);
        paint([1, 38, 5, 5], shade);
        paint([3, 38, 3, 4], skin);
        paint([5, 39, 1, 3], light);
        if self.painter {
            paint([9, 35, 10, 2], RED_2);
            paint([12, 40, 9, 6], BLUE_10);
            paint([12, 40, 9, 1], BLUE_17);
            for (dx, c) in [(13, GOLD_1), (16, PINK_7), (19, TEAL_3)] {
                paint([dx, 37, 2, 4], ORANGE_2);
                paint([dx, 37, 2, 2], c);
            }
            paint([-5, 40, 13, 9], RED_1);
            paint([-4, 40, 11, 7], ORANGE_2);
            for (dx, dy, c) in [
                (-3, 41, RED_7),
                (1, 41, GOLD_2),
                (-2, 44, LEAF_7),
                (3, 44, BLUE_18),
            ] {
                paint([dx, dy, 3, 2], c);
            }
        } else {
            paint([5, 41, 22, 3], WOOD_1);
            paint([15, 40, 6, 5], GOLD_1);
            paint([16, 41, 4, 3], ORANGE_1);
            paint([7, 32, 3, 10], RED_1);
            paint([-2, 42, 11, 9], PINK_1);
            paint([-1, 42, 9, 7], ORANGE_1);
            paint([-1, 42, 9, 3], ORANGE_2);
            paint([3, 44, 2, 3], GOLD_1);
        }
    }

    pub(super) fn arm_down(&self, f: &mut Frame, stride: i32) {
        let [skin, light, shade, _] = self.skin();
        self.panel(f, [25, 32, 8, 8], WHITE_1);
        self.panel(f, [25, 38, 8, 2], WOOD_5);
        self.panel(f, [26 + stride / 2, 40, 6, 6], shade);
        self.panel(f, [27 + stride / 2, 40, 5, 5], skin);
        self.panel(f, [26 + stride, 44, 7, 5], shade);
        self.panel(f, [27 + stride, 44, 6, 4], skin);
        self.panel(f, [32 + stride, 44, 1, 3], light);
    }

    /// The wrist and the object it carries always share the last joint.
    pub(super) fn arm(&self, f: &mut Frame, lift: i32, reach: i32) -> (i32, i32) {
        let mut paint = |r, c| self.panel(f, r, c);
        let [skin, light, shade, _] = self.skin();
        let length = if self.painter { 10 } else { 20 + reach };
        let end = 26 + length;
        paint([26, 33, 8, 8], PINK_1);
        paint([26, 33, 8, 6], WHITE_1);
        paint([26, 37, 8, 2], WOOD_5);
        paint([33, 34, length - 6, 6], shade);
        paint([33, 34, length - 6, 4], skin);
        paint([end - 3, 32 - lift, 6, 7 + lift], shade);
        paint([end - 3, 32 - lift, 5, 5 + lift], skin);
        paint([end - 4, 31 - lift, 8, 5], shade);
        paint([end - 4, 31 - lift, 8, 3], skin);
        paint([end - 4, 31 - lift, 8, 1], light);
        (self.px(end), self.py(31 - lift))
    }
}
