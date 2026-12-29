//! Close figures share the choreography, but use their own drawings, longer
//! cuffs, separate boot soles and independently animated faces.

use super::*;

// Project joint centres only. All contours and accessories are drawn in
// whole pixels at this distance.
fn joint((x, y): Point) -> Point {
    (x * 5 / 2, y * 5 / 2)
}

impl Actor<'_> {
    pub(super) fn big(&mut self) {
        let map = self.who.swap();
        if self.act == Act::Swim {
            return self.big_swim(&map);
        }
        let p = self.pose();
        let back = self.act.back();
        let (x, y) = joint(p.shoulder);
        let y = y - 1;
        let hip = (0, y + 10);
        let long = !self.act.seated()
            && matches!(
                self.who.extra,
                Extra::Bun | Extra::Ponytail | Extra::Hood | Extra::Band
            );
        let turning = matches!(self.act, Act::Run | Act::Walk | Act::Jump);
        let arm = joint(p.arms[0].1);
        let far_elbow = joint(p.arms[0].0);
        let near_elbow = joint(p.arms[1].0);
        // In profile the shoulder of the reaching arm travels forward.
        // Leave the cuff clear of the chin at the front of the swing.
        let twist = if turning {
            (near_elbow.0 / 3).clamp(-2, 3)
        } else {
            0
        };
        if !back {
            self.train(x, y, &map);
        }
        self.boot(hip, p.legs[0], false);
        self.boot(hip, p.legs[1], true);
        self.sleeve((x + 5 - twist, y + 4), far_elbow, arm, false);
        let index = usize::from(long) + 2 * usize::from(back);
        self.part(
            art::COAT.at(index),
            (x, y + if long { 16 } else { 13 }),
            &map,
        );
        let c = self.who.shirt;
        let bag = matches!(
            self.who.extra,
            Extra::Satchel | Extra::Ponytail | Extra::Bun | Extra::Scarf
        );
        if matches!(self.who.extra, Extra::Satchel | Extra::Ponytail) {
            for j in 0..2 {
                self.line(
                    (x + 4 + j, y + 1),
                    (x - 7 + j, y + 11),
                    if j == 0 { WOOD_1 } else { ORANGE_1 },
                );
            }
        }
        if bag {
            let at = if back && self.who.extra == Extra::Scarf {
                x + 5
            } else {
                x - 7
            };
            self.part(
                art::POUCH.at(usize::from(self.who.extra == Extra::Bun)),
                (at, (y + 16).min(-1)),
                &map,
            );
        }

        if matches!(
            self.who.extra,
            Extra::Scarf | Extra::Cape | Extra::Bun | Extra::Hood
        ) {
            self.mantle(x, y);
        } else {
            self.line((x - 4, y), (x + 1, y + 2), c[3]);
            self.line((x + 1, y + 2), (x + 5, y), c[4]);
        }
        let sleeve = (x - 5 + twist, y + 4);
        let elbow = if turning {
            ((near_elbow.0 + sleeve.0) / 2, near_elbow.1 + 1)
        } else {
            near_elbow
        };
        self.sleeve(sleeve, elbow, joint(p.arms[1].1), true);
        if back {
            self.train(x, y, &map);
        }
        self.portrait(joint(p.head), p.drag, &map);
        self.big_tool(arm, joint(p.arms[1].1));
    }

    fn boot(&mut self, hip: Point, leg: Limb, near: bool) {
        let (mut x, mut y) = joint(leg.1);
        let mut knee = joint(leg.0);
        if !matches!(
            self.act,
            Act::Run | Act::Walk | Act::Jump | Act::Land | Act::Fall | Act::Cheer
        ) {
            x = if near { -4 } else { 4 };
            knee.0 = x;
        }
        if self.act.seated() {
            x = joint(leg.1).0;
            y = -5;
            if self.act.back() {
                x = if near { -9 } else { 8 };
            }
            knee.1 = -7;
        }
        let c = self.who.pants;
        let shade = usize::from(near);
        self.band(
            offset(hip, (if near { -2 } else { 2 }, 0)),
            knee,
            6,
            c[0],
            c[shade],
        );
        self.band(knee, (x, y), 5, c[0], c[shade]);
        self.rect(knee.0 - 2, knee.1 - 2, 5, 4, c[shade]);
        self.rect(knee.0, knee.1 - 2, 3, 1, c[shade + 1]);
        self.rect(x - 2, y - 1, 5, 1, if near { WOOD_6 } else { WOOD_3 });
        self.rect(x - 3, y, 6, 4, MAGENTA_1);
        self.rect(x - 2, y, 5, 3, if near { RED_1 } else { WOOD_1 });
        self.rect(x - 2, y, 5, 1, if near { WOOD_3 } else { ORANGE_1 });
        self.rect(x - 1, y + 2, 5, 2, if near { ORANGE_1 } else { RED_1 });
        self.rect(x + 2, y + 2, 2, 1, if near { WOOD_4 } else { WOOD_3 });
        self.rect(x - 3, y + 4, 7, 1, STONE_2);
        self.dot(x + 4, y + 3, WOOD_2);
        self.dot(x + 4, y + 4, MAGENTA_1);
    }

    fn band(&mut self, from: Point, to: Point, width: i32, dark: Ink, light: Ink) {
        let lateral = (to.0 - from.0).abs() > (to.1 - from.1).abs();
        for i in 0..width {
            let d = i - width / 2;
            let (delta, shade) = if lateral {
                ((0, d), i >= width - 2)
            } else {
                ((d, 0), i < 2)
            };
            self.line(
                offset(from, delta),
                offset(to, delta),
                if shade { dark } else { light },
            );
        }
    }

    fn sleeve(&mut self, from: Point, elbow: Point, hand: Point, near: bool) {
        let c = self.who.shirt;
        let f = self.who.skin;
        let linen = matches!(
            self.who.extra,
            Extra::Scarf | Extra::Bun | Extra::Cape | Extra::Band
        );
        let (dark, light) = if linen {
            (PINK_9, if near { WHITE_2 } else { WOOD_6 })
        } else {
            (c[1], c[if near { 3 } else { 2 }])
        };
        self.band(from, elbow, 6, dark, light);
        self.rect(from.0 - 2, from.1 - 2, 5, 4, light);
        self.band(elbow, hand, 4, f[1], f[2]);
        self.rect(elbow.0 - 3, elbow.1 - 1, 6, 3, dark);
        self.rect(elbow.0 - 2, elbow.1 - 2, 5, 3, light);
        let (x, y) = hand;
        self.rect(x - 2, y - 1, 5, 3, f[1]);
        self.rect(x - 1, y - 2, 4, 3, f[2]);
        self.rect(x, y - 2, 2, 2, f[3]);
        self.dot(x + 2, y - 1, f[3]);
        self.rect(x - 1, y + 2, 3, 1, f[1]);
    }

    fn train(&mut self, x: i32, y: i32, map: &[Ink; 256]) {
        let moving = matches!(self.act, Act::Run | Act::Jump | Act::Fall);
        let t = self.t;
        if self.who.extra == Extra::Cape {
            let frame = cycle(t, if moving { 13. } else { 5.2 }, 6);
            let behind = if self.act.back() { -9 } else { -14 };
            self.part(art::CAPE.at(frame), (x + behind, y + 13), map);
        } else if moving && matches!(self.who.extra, Extra::Bun | Extra::Scarf) {
            let frame = cycle(t - 1. / 16., 16., 4);
            self.part(art::SILK.at(frame), (x - 11, y + 4), map);
        }
    }

    fn mantle(&mut self, x: i32, y: i32) {
        let c = self.who.shirt;
        for j in 0..4 {
            let fold = (x + if self.act.back() { 0 } else { 2 }, y + j + 2);
            let col = c[[3, 2, 2, 1][j as usize]];
            self.line((x - 7, y + j - 1), fold, col);
            self.line(fold, (x + 6, y + j), col);
        }
    }

    fn portrait(&mut self, (x, y): Point, drag: i32, map: &[Ink; 256]) {
        let w = self.who;
        let c = w.shirt;
        let back = self.act.back();
        let heads = if back { &art::LOCKS } else { &art::PORTRAIT };
        self.part(heads.at(w.style), (x, y), map);
        if !back {
            let blink = self.blink();
            let look = self.act == Act::Look || cycle(self.t, 2., 17) == 10;
            for dx in [3, 7] {
                let a = x + dx - i32::from(look);
                let b = y - 5 - i32::from(self.act == Act::Look);
                if blink {
                    self.rect(a - 1, b + 2, 2, 1, STONE_2);
                } else {
                    self.rect(a, b, 1, 3, STONE_1);
                    self.dot(a, b + 2, INDIGO_2);
                }
                self.rect(a - 1, b - 2, 2, 1, w.skin[1]);
            }
            if self.act == Act::Talk && matches!(cycle(self.t, 13., 8), 0 | 1 | 3 | 5 | 6) {
                self.rect(x + 4, y - 2, 2, 2, RED_1);
                self.dot(x + 5, y - 1, RED_8);
            } else if matches!(self.act, Act::Wave | Act::Cheer | Act::Paint) {
                self.rect(x + 4, y - 1, 2, 1, RED_3);
                self.dot(x + 6, y - 2, RED_3);
            }
        }
        match w.extra {
            Extra::Bun | Extra::Satchel | Extra::Ponytail => {
                let a = if back { x - 1 } else { x - 10 };
                let b = if back { y - 10 } else { y - 9 } + drag;
                self.part(art::KNOT.at(0), (a, b), map);
                if w.extra == Extra::Ponytail {
                    self.part(art::KNOT.at(1), (a - 5, b + 6 + drag), map);
                }
                for j in 0..3 {
                    let col = c[1 + j as usize];
                    self.line((a - 1, b + 2 - j), (a + 5, b - 5 - j), col);
                }
                let end = (a - 7, b + 5 + drag);
                self.band((a + 1, b), end, 3, c[1], c[2]);
                self.band((a + 1, b), (a - 2, b + 7), 3, c[1], c[2]);
            }
            Extra::Cap | Extra::Band => {
                if w.extra == Extra::Cap {
                    self.rect(x - 9, y - 14, 18, 5, c[2]);
                    self.rect(x - 7, y - 16, 14, 2, c[3]);
                    self.rect(x + 4, y - 10, 10, 2, c[1]);
                }
                for j in 0..3 {
                    self.line((x - 9, y - 8 - j), (x + 8, y - 12 - j), c[1 + j as usize]);
                }
                self.band((x - 8, y - 9), (x - 13, y - 4 + drag), 3, c[1], c[2]);
            }
            Extra::Specs if !back => {
                let a = x + if self.act == Act::Look { 1 } else { 2 };
                self.line((x - 2, y - 5), (a + 7, y - 5), WOOD_1);
                for dx in [a, a + 4] {
                    self.rect(dx, y - 7, 3, 1, WOOD_1);
                    self.rect(dx, y - 3, 3, 1, WOOD_1);
                    self.rect(dx - 1, y - 6, 1, 3, WOOD_1);
                    self.rect(dx + 3, y - 6, 1, 3, WOOD_1);
                    self.dot(dx + 1, y - 5, STONE_1);
                    self.dot(dx + 2, y - 6, WHITE_3);
                }
            }
            _ => {}
        }
    }

    fn big_swim(&mut self, map: &[Ink; 256]) {
        let tick = cycle(self.t, 12., 8);
        let kick = [0, 3, 4, 2, 0, -3, -4, -2][tick];
        let c = self.who.shirt;
        let p = self.who.pants;
        for side in [-1, 1] {
            self.band((-4, 3), (-17, 3 + kick * side), 5, p[0], p[1]);
            self.band(
                (-17, 3 + kick * side),
                (-21, side * kick),
                3,
                self.who.skin[1],
                self.who.skin[2],
            );
        }
        self.rect(-9, -2, 17, 9, c[1]);
        self.rect(-8, -3, 15, 7, c[2]);
        self.rect(-5, -4, 11, 2, c[3]);
        self.portrait((9, 4), kick / 3, map);
        let reach = [20, 19, 17, 12, 6, 0, -6, 9][tick];
        self.sleeve((0, 3), (reach / 2, 7), (reach, 8), true);
    }

    fn big_tool(&mut self, (x, y): Point, (a, b): Point) {
        match self.act {
            Act::Point | Act::PointBack => self.rect(x + 1, y - 2, 6, 2, self.who.skin[3]),
            Act::Carry => {
                let left = x - 11;
                self.rect(left, y - 8, 14, 10, WOOD_1);
                self.rect(left + 1, y - 7, 12, 8, WOOD_3);
                self.rect(left + 4, y - 7, 9, 7, WOOD_4);
                self.rect(left, y - 8, 14, 1, GOLD_2);
                self.rect(left + 1, y - 6, 13, 1, WOOD_2);
                self.rect(left + 7, y - 8, 2, 9, RED_3);
                self.rect(left + 8, y - 8, 1, 8, RED_7);
                self.line((left + 5, y - 10), (left + 10, y - 8), RED_5);
                self.line((left + 10, y - 10), (left + 6, y - 8), RED_5);
                self.rect(a - 1, b - 2, 4, 4, self.who.skin[2]);
                self.rect(a, b - 2, 3, 2, self.who.skin[3]);
            }
            Act::Fish => {
                let tip = (x + 15, y - 20);
                self.band((x - 2, y + 2), tip, 2, WOOD_2, WOOD_5);
                self.line(tip, (x + 18, -1), VIOLET_19);
                self.rect(x + 17, -3, 3, 3, RED_7);
                self.rect(x + 17, -3, 3, 1, WHITE_2);
            }
            Act::Paint => {
                self.band((x, y + 1), (x + 4, y - 8), 2, RED_1, ORANGE_3);
                self.rect(x + 2, y - 7, 3, 2, INDIGO_2);
                self.rect(x + 3, y - 7, 2, 1, WHITE_1);
                self.rect(x + 3, y - 10, 4, 3, GOLD_2);
                self.rect(x + 5, y - 12, 2, 2, RED_7);
                self.rect(x + 4, y - 11, 3, 2, RED_7);
                self.rect(a - 8, b - 3, 14, 6, RED_1);
                self.rect(a - 7, b - 4, 12, 8, ORANGE_1);
                self.rect(a - 5, b + 4, 8, 1, RED_1);
                self.rect(a - 8, b - 2, 14, 3, ORANGE_3);
                self.rect(a - 6, b - 5, 10, 8, ORANGE_3);
                self.rect(a - 4, b - 6, 6, 1, WOOD_8);
                self.rect(a + 3, b - 3, 2, 2, WOOD_2);
                self.rect(a - 4, b + 2, 2, 1, WOOD_8);
                for (dx, dy, i) in [
                    (-5, -2, LEAF_4),
                    (-3, -4, RED_7),
                    (0, -4, GOLD_2),
                    (1, 0, BLUE_15),
                ] {
                    self.rect(a + dx, b + dy, 2, 2, i);
                }
            }
            Act::Hammer => {
                let (dx, dy) = match cycle(self.t, 8., 8) {
                    2 | 3 => (-3, -8),
                    5 | 6 => (8, 0),
                    _ => (5, -7),
                };
                self.band((x, y), (x + dx, y + dy), 2, WOOD_2, WOOD_5);
                let (a, b) = (x + dx, y + dy);
                let (w, h) = if dy == 0 { (5, 9) } else { (9, 5) };
                self.rect(a - w / 2, b - h / 2, w, h, INDIGO_2);
                self.rect(a - w / 2, b - h / 2, w, 2, VIOLET_14);
                self.rect(a - w / 2, b - h / 2, w, 1, VIOLET_19);
                self.rect(a - 1, b - 1, 2, 2, WOOD_2);
                self.dot(a, b - 1, WOOD_4);
                self.dot(a + w / 2, b - h / 2, WHITE_1);
            }
            _ => {}
        }
    }
}
