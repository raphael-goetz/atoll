//! Islanders at one block high. All the faces share a ten by nine pixel box.

use super::*;

impl Actor<'_> {
    pub(super) fn normal(&mut self) {
        if self.act == Act::Swim {
            return self.swim();
        }
        let p = self.pose();
        let (x, top) = p.shoulder;
        let y = top + 2;
        let w = self.who;
        let c = w.shirt;
        let striding = matches!(self.act, Act::Run | Act::Walk);
        let moving = matches!(self.act, Act::Run | Act::Jump | Act::Fall);
        for (i, heel) in p.legs.into_iter().enumerate() {
            let from = (
                if striding {
                    -1
                } else if i == 0 {
                    1
                } else {
                    -3
                },
                (y + 3).min(-2),
            );
            self.bar(from, heel, w.pants[2 - i]);
            self.rect(heel.0, heel.1, 2, 2, w.pants[1 - i]);
            self.rect(heel.0, heel.1 + 1, 2, 1, MAGENTA_1);
        }
        if moving || w.extra == Extra::Cape {
            let length = if w.extra == Extra::Cape { 6 } else { 3 };
            self.rect(x - 6, y - 1, 5, 2, c[2]);
            self.rect(x - 3 - length, y - 1 + p.drag, length, 2, c[3]);
            if w.extra == Extra::Cape {
                self.rect(x - 7, y + 1, 6, 2, c[1]);
                self.rect(x - 5, y + 3, 4, 1, c[0]);
            }
        }
        let hand = p.arms[0];
        self.block_arm((if striding { x } else { x + 3 }, y), hand, false);
        self.rect(x - 3, y, 6, 4, c[2]);
        self.rect(x - 3, y, 2, 4, c[1]);
        self.rect(x - 3, y, 6, 1, c[3]);
        self.rect(x - 3, y + 3, 6, 1, c[0]);
        if !self.act.back() {
            self.dot(x + 1, y + 3, GOLD_2);
        }
        if w.extra == Extra::Satchel {
            self.rect(x - 4, y + 2, 3, 2, WOOD_2);
            self.dot(x - 3, y + 2, GOLD_2);
        }
        self.block_arm((if striding { x - 2 } else { x - 5 }, y), p.arms[1], true);
        self.head((p.head.0, p.head.1 + 1), p.drag);
        self.tool(hand);
    }

    fn bar(&mut self, from: Point, to: Point, col: Ink) {
        for j in 0..2 {
            for i in 0..2 {
                self.line(offset(from, (i, j)), offset(to, (i, j)), col);
            }
        }
    }

    fn block_arm(&mut self, from: Point, hand: Point, near: bool) {
        let c = self.who.shirt;
        let f = self.who.skin;
        self.bar(from, hand, c[if near { 2 } else { 1 }]);
        self.rect(hand.0, hand.1, 2, 2, f[1]);
        self.rect(hand.0, hand.1, 2, 1, f[3]);
    }

    pub(super) fn head(&mut self, (x, y): Point, drag: i32) {
        let w = self.who;
        let back = self.act.back();
        let h = w.hair;
        let c = w.shirt;
        self.part(
            if back {
                art::NAPE.at(w.style)
            } else {
                art::HEADS.at(w.style)
            },
            (x, y),
            &w.swap(),
        );
        if !back {
            let (dx, dy) = self.gaze();
            let b = y - 3 + dy;
            for a in [x - 2, x + 2] {
                self.rect(a, b - 2, 2, 1, h[1]);
                if self.blink() {
                    self.rect(a, b, 2, 1, h[0]);
                } else {
                    self.rect(a, b, 2, 1, WHITE_3);
                    self.dot(a + i32::from(dx > 0), b, INDIGO_2);
                }
            }
            if matches!(w.extra, Extra::Hat | Extra::Specs) {
                self.rect(x - 3, y - 1, 8, 2, h[1]);
                self.rect(x, y - 1, 2, 1, w.skin[2]);
            }
        }
        match w.extra {
            Extra::Satchel | Extra::Bun | Extra::Ponytail => {
                let a = if back { x - 2 } else { x - 8 };
                let b = y - 7 + drag;
                self.rect(a, b, 3, 3, h[2]);
                self.rect(a, b, 3, 1, h[3]);
                self.rect(a + 2, b, 1, 3, c[2]);
                if w.extra == Extra::Ponytail {
                    self.rect(a - 1, b + 2, 2, 3, h[1]);
                }
            }
            Extra::Band => self.rect(x - 5, y - 7, 10, 1, c[2]),
            Extra::Cap | Extra::Hat => {
                let (top, brim) = if w.extra == Extra::Hat {
                    (WOOD_1, MAGENTA_1)
                } else {
                    (c[2], c[0])
                };
                self.rect(x - 5, y - 9, 10, 3, top);
                self.rect(x - 6, y - 7, 13, 1, brim);
                self.dot(x + 2, y - 8, GOLD_2);
            }
            Extra::Crown => {
                self.rect(x - 5, y - 8, 10, 2, GOLD_1);
                for i in [-5, -1, 3] {
                    self.rect(x + i, y - 9, 2, 2, GOLD_2);
                }
                self.dot(x, y - 8, RED_7);
            }
            Extra::Helm | Extra::Hood => {
                let hood = if w.extra == Extra::Helm {
                    VIOLET_17
                } else {
                    c[2]
                };
                self.rect(x - 5, y - 8, 10, 3, hood);
                self.rect(x - 5, y - 7, 2, 7, hood);
                self.rect(x - 5, y - 8, 10, 1, c[4]);
                if back {
                    self.rect(x - 5, y - 5, 10, 6, c[1]);
                }
            }
            Extra::Specs if !back => {
                self.rect(x - 3, y - 4, 8, 1, WOOD_1);
                self.rect(x - 3, y - 2, 8, 1, WOOD_1);
                self.dot(x + 1, y - 3, WOOD_1);
            }
            _ => {}
        }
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
}
