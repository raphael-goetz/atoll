//! Bridge and arena distance. A sleeve and a boot can be just two pixels wide.

use super::*;

impl Actor<'_> {
    pub(super) fn normal(&mut self) {
        if self.act == Act::Swim {
            return self.swim();
        }
        let p = self.pose();
        let (x, y) = p.shoulder;
        let c = self.who.shirt;
        let hip = (0, y + 4);
        self.leg(hip, p.legs[0], false);
        self.leg(hip, p.legs[1], true);
        let swing = matches!(self.act, Act::Run | Act::Jump | Act::Fall);
        if !swing {
            self.arm((x + 1, y + 1), p.arms[0], false);
        }
        self.rect(-2, y + 2, 5, 3, c[1]);
        self.rect(x - 2, y, 5, 3, c[2]);
        self.rect(0, y + 1, 2, 3, c[2]);
        self.dot(2, y + 2, c[3]);
        self.rect(-2, y + 4, 5, 1, c[0]);
        if !self.act.back() {
            self.dot(1, y + 4, GOLD_2);
        }
        let moving = matches!(self.act, Act::Run | Act::Jump | Act::Fall | Act::Walk);
        match self.who.extra {
            Extra::Cape | Extra::Scarf if moving || self.who.extra == Extra::Cape => {
                let lift = if moving { 0 } else { 2 };
                let tail = (-7, y + p.drag + lift);
                self.line((x - 1, y), tail, c[3]);
                self.line((x - 1, y + 1), offset(tail, (1, 1)), c[2]);
                self.line((x - 1, y + 2), offset(tail, (-1, 1)), c[1]);
                if self.who.extra == Extra::Cape {
                    self.line((x - 1, y + 2), offset(tail, (1, 2)), c[1]);
                    self.line((x - 1, y + 3), offset(tail, (2, 3)), c[0]);
                }
            }
            Extra::Satchel => {
                self.line((x + 2, y), (-2, y + 4), WOOD_1);
                self.rect(-4, y + 3, 3, 3, RED_1);
                self.rect(-4, y + 3, 3, 1, ORANGE_2);
                self.dot(-3, y + 4, GOLD_2);
            }
            _ => {}
        }
        if swing {
            self.arm((x + 1, y + 1), p.arms[0], false);
        }
        self.arm((x - 2, y + 1), p.arms[1], true);
        self.rect(x - 2, y, 5, 1, c[3]);
        self.head(p.head, p.drag);
        self.tool(p.arms[0].1);
    }

    fn leg(&mut self, hip: Point, Limb(knee, heel): Limb, near: bool) {
        let c = self.who.pants;
        self.line(hip, knee, c[0]);
        self.line(
            offset(hip, (0, -1)),
            offset(knee, (0, -1)),
            c[usize::from(near) + 1],
        );
        self.line(knee, heel, c[0]);
        self.line(
            offset(knee, (1, 0)),
            offset(heel, (1, 0)),
            c[usize::from(near)],
        );
        if (knee.0 - heel.0).abs() >= (knee.1 - heel.1).abs() {
            self.line(
                offset(knee, (0, -1)),
                offset(heel, (0, -1)),
                c[usize::from(near)],
            );
        }
        let (x, y) = heel;
        self.rect(x, y, 2, 2, if near { MAGENTA_1 } else { BLUE_1 });
        self.dot(x + 2, y + 1, if near { RED_1 } else { INDIGO_2 });
        self.dot(x + 1, y, if near { WOOD_5 } else { WOOD_3 });
    }

    fn arm(&mut self, origin: Point, Limb(elbow, (x, y)): Limb, near: bool) {
        let c = self.who.shirt;
        let f = self.who.skin;
        self.line(origin, elbow, c[1]);
        self.line(
            offset(origin, (0, -1)),
            offset(elbow, (0, -1)),
            c[2 + usize::from(near)],
        );
        self.line(elbow, (x, y), f[1]);
        self.line(offset(elbow, (0, -1)), (x, y - 1), f[2]);
        self.rect(x, y - 1, 2, 2, f[2]);
        self.dot(x + 1, y - 1, f[3]);
    }

    fn tool(&mut self, (x, y): Point) {
        match self.act {
            Act::Point | Act::PointBack => self.rect(x + 1, y - 1, 2, 1, self.who.skin[3]),
            Act::Carry => {
                self.rect(x - 4, y - 4, 6, 5, WOOD_2);
                self.rect(x - 3, y - 3, 5, 3, WOOD_4);
                self.rect(x - 4, y - 4, 6, 1, GOLD_2);
                self.rect(x - 2, y - 4, 1, 5, RED_5);
                self.rect(x - 4, y - 1, 2, 2, self.who.skin[2]);
            }
            Act::Fish => {
                let top = (x + 7, y - 8);
                self.line((x - 1, y + 1), top, WOOD_4);
                self.line(top, (x + 9, y + 8), VIOLET_18);
                self.rect(x + 8, y + 7, 2, 2, RED_7);
                self.dot(x + 9, y + 7, WHITE_2);
            }
            Act::Paint => {
                self.line((x, y), (x + 2, y - 4), ORANGE_3);
                self.rect(x + 2, y - 5, 2, 2, GOLD_2);
                self.dot(x + 3, y - 5, RED_7);
                self.rect(-5, y + 2, 5, 3, WOOD_3);
                for (i, c) in [GOLD_2, RED_7, SKY_9].into_iter().enumerate() {
                    self.dot(-5 + 2 * i as i32, y + 3, c);
                }
            }
            Act::Hammer => {
                let (dx, dy) = match cycle(self.t, 8., 8) {
                    2 | 3 => (-1, -3),
                    5 | 6 => (3, 0),
                    _ => (2, -3),
                };
                self.line((x, y), (x + dx, y + dy), WOOD_5);
                let (a, b) = (x + dx, y + dy);
                let (w, h) = if dy == 0 { (2, 4) } else { (4, 2) };
                self.rect(a - w / 2, b - h / 2, w, h, INDIGO_2);
                self.rect(a - w / 2, b - h / 2, w, 1, VIOLET_19);
            }
            _ => {}
        }
    }

    fn head(&mut self, (x, y): Point, drag: i32) {
        let w = self.who;
        let c = w.shirt;
        let h = w.hair;
        let back = self.act.back();
        let heads = if back { &art::NAPE } else { &art::HEADS };
        self.part(heads.at(w.style), (x, y), &w.swap());
        if !back {
            let blink = self.blink();
            let eyes = if self.act == Act::Look { -4 } else { -3 };
            self.rect(x - 1, y - 3, 1, 2, w.skin[2]);
            for dx in [0, 2] {
                self.rect(
                    x + dx,
                    y + eyes + i32::from(blink),
                    1,
                    if blink { 1 } else { 2 },
                    STONE_1,
                );
            }
        }
        match w.extra {
            Extra::Bun | Extra::Satchel | Extra::Ponytail => {
                let a = if back { x - 1 } else { x - 5 };
                let b = y - 6 + drag;
                self.rect(a - 1, b - 1, 3, 3, h[2]);
                self.rect(a, b - 2, 2, 2, h[3]);
                self.rect(a, b + 1, 2, 1, h[1]);
                self.line((a + 1, b + 1), (a + 2, b - 1), c[2]);
                if w.extra == Extra::Ponytail {
                    self.line((a - 1, b), (a - 3, b + 2 + drag), h[2]);
                    self.line((a - 1, b + 1), (a - 4, b + 2 + drag), h[1]);
                }
            }
            Extra::Band | Extra::Cap => {
                if w.extra == Extra::Cap {
                    self.rect(x - 3, y - 6, 7, 2, c[2]);
                    self.rect(x - 2, y - 7, 5, 1, c[3]);
                    self.rect(x + 3, y - 5, 3, 1, c[1]);
                }
                self.rect(x - 4, y - 5, 8, 1, c[2]);
                self.dot(x + 2, y - 5, c[4]);
                self.line((x - 3, y - 5), (x - 6, y - 4 + drag), c[1]);
            }
            Extra::Specs if !back => {
                self.rect(x - 2, y - 3, 2, 1, WOOD_1);
                self.dot(x + 1, y - 3, WOOD_1);
                self.dot(x + 1, y - 2, WHITE_3);
                self.dot(x + 3, y - 2, WHITE_3);
            }
            _ => {}
        }
    }

    fn swim(&mut self) {
        let tick = cycle(self.t, 11., 8);
        let c = self.who.shirt;
        let f = self.who.skin;
        let kick = [0, 1, 2, 1, 0, -1, -2, -1][tick];
        for side in [-1, 1] {
            self.line((-3, 1), (-7, 1 + side * kick), self.who.pants[1]);
            self.line((-6, 1 + side * kick), (-8, side * kick), f[2]);
        }
        self.rect(-4, -1, 8, 4, c[1]);
        self.rect(-3, -1, 7, 3, c[2]);
        self.rect(-2, -2, 5, 1, c[3]);
        self.head((4, 1), kick / 2);
        let reach = [8, 8, 7, 5, 2, -1, -3, 3][tick];
        self.line((0, 1), (reach, 3), c[3]);
        self.line((0, 2), (reach, 4), c[2]);
        self.rect(reach, 3, 2, 2, f[3]);
    }
}
