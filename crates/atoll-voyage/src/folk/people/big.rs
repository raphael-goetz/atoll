//! Close figures have a 26 by 24 head, a 16 by 10 jacket and square boots.
//! A rigid arm swings from its shoulder to a hand-set wrist on each beat.

use super::*;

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
        let w = self.who;
        let c = w.shirt;
        let x = p.shoulder.0 * 2;
        let y = -18 + (p.shoulder.1 + 9) * 2;
        let back = self.act.back();
        let striding = matches!(self.act, Act::Run | Act::Walk);
        let moving = matches!(self.act, Act::Run | Act::Jump | Act::Fall);
        let far = joint(p.arms[0]);
        let near = joint(p.arms[1]);
        for (i, foot) in p.legs.into_iter().enumerate() {
            // The six-pixel thigh extends two rows below its axis when
            // seated. Keep the whole block above the supporting surface.
            let from = (
                if striding {
                    0
                } else if i == 0 {
                    4
                } else {
                    -4
                },
                (y + 10).min(-3),
            );
            let mut heel = joint(foot);
            if !moving && self.act != Act::Walk {
                heel.0 = from.0;
            }
            if self.act.seated() {
                heel = (if i == 0 { 9 } else { -9 }, -5);
            }
            self.band(from, heel, 6, w.pants[0], w.pants[2 - i]);
            let (a, b) = heel;
            self.rect(a - 3, b, 6, 3, w.pants[1 - i]);
            self.rect(a - 3, b + 2, 7, 3, MAGENTA_1);
            self.rect(a - 2, b + 2, 6, 2, WOOD_1);
            self.rect(a - 2, b + 2, 6, 1, WOOD_3);
        }
        if moving || w.extra == Extra::Cape {
            let lift = 2 * p.drag;
            self.rect(x - 13, y - 2, 12, 4, c[1]);
            self.rect(x - 22, y - 2 + lift, 12, 4, c[2]);
            self.rect(x - 22, y - 2 + lift, 12, 1, c[3]);
            if w.extra == Extra::Cape {
                self.rect(x - 19, y + 3, 18, 4, c[1]);
                self.rect(x - 16, y + 7, 15, 3, c[0]);
            }
        }
        self.sleeve((if striding { x + 3 } else { x + 10 }, y + 2), far, false);
        self.rect(x - 8, y, 16, 10, c[2]);
        self.rect(x - 8, y, 4, 10, c[1]);
        self.rect(x - 8, y, 16, 2, c[3]);
        self.rect(x - 8, y + 8, 16, 2, c[0]);
        if !back {
            self.rect(x + 1, y + 7, 4, 3, GOLD_2);
            self.rect(x + 2, y + 8, 2, 1, WOOD_2);
            self.rect(x + 2, y + 3, 1, 2, c[4]);
        }
        if matches!(w.extra, Extra::Bun | Extra::Satchel | Extra::Ponytail) {
            self.band((x + 5, y), (x - 7, y + 9), 2, WOOD_1, WOOD_3);
            self.rect(x - 11, y + 6, 8, 6, RED_1);
            self.rect(x - 11, y + 6, 8, 3, WOOD_3);
            self.rect(x - 8, y + 8, 2, 2, GOLD_2);
        }
        self.sleeve((if striding { x - 5 } else { x - 10 }, y + 2), near, true);
        if back && w.extra == Extra::Cape {
            self.rect(x - 10, y, 15, 7, c[1]);
            self.rect(x - 10, y, 15, 3, c[2]);
        }
        let bob = (p.head.1 - p.shoulder.1).clamp(-1, 1);
        self.portrait((p.head.0 * 2, y - 1 + bob), p.drag, &map);
        self.big_tool(far, near);
    }

    pub(super) fn sleeve(&mut self, from: Point, hand: Point, near: bool) {
        let c = self.who.shirt;
        let f = self.who.skin;
        self.band(from, hand, 5, c[0], c[if near { 2 } else { 1 }]);
        self.rect(from.0 - 2, from.1 - 2, 5, 5, c[2]);
        self.rect(from.0 - 2, from.1 - 2, 5, 1, c[3]);
        self.rect(hand.0 - 2, hand.1 - 2, 5, 5, f[1]);
        self.rect(hand.0 - 1, hand.1 - 2, 4, 4, f[2]);
        self.rect(hand.0 - 1, hand.1 - 2, 4, 1, f[3]);
    }

    pub(super) fn portrait(&mut self, (x, y): Point, drag: i32, map: &[Ink; 256]) {
        let w = self.who;
        let back = self.act.back();
        let c = w.shirt;
        let h = w.hair;
        let heads = if back { &art::LOCKS } else { &art::PORTRAIT };
        self.part(heads.at(w.style), (x, y), map);
        if !back {
            let (dx, dy) = self.gaze();
            let blink = self.blink();
            let iris = [SKY_3, INDIGO_5, LEAF_1, WOOD_1, INDIGO_2][w.phase as usize % 5];
            let bearded = matches!(w.extra, Extra::Hat | Extra::Specs);
            if bearded {
                self.rect(x - 7, y - 5, 20, 6, h[1]);
                self.rect(x - 7, y - 9, 3, 6, h[1]);
                self.rect(x + 11, y - 8, 2, 6, h[1]);
                self.rect(x - 4, y - 6, 14, 2, h[2]);
                self.rect(x - 4, y - 4, 14, 3, h[2]);
            }
            for a in [x - 3, x + 6] {
                let b = y - 10;
                self.rect(a - 1, b - 3, 6, 2, h[1]);
                if blink {
                    self.rect(a, b + 2, 5, 1, INDIGO_2);
                } else {
                    self.rect(a, b, 5, 4, WHITE_2);
                    self.rect(a + 1 + dx, b + i32::from(dy >= 0), 3, 3, iris);
                    self.rect(a + 2 + dx, b + i32::from(dy >= 0), 2, 2, STONE_2);
                    self.dot(a + 1 + dx, b + i32::from(dy >= 0), WHITE_3);
                }
            }
            let lip = if bearded { WOOD_6 } else { RED_3 };
            if self.act == Act::Cheer
                || (self.act == Act::Talk && matches!(cycle(self.t, 13., 8), 0 | 1 | 3 | 5 | 6))
            {
                self.rect(x + 1, y - 4, 5, 3, MAGENTA_1);
                self.rect(x + 2, y - 3, 3, 2, RED_8);
            } else {
                self.rect(x + 1, y - 3, 5, 1, lip);
                if matches!(
                    self.act,
                    Act::Wave
                        | Act::Jump
                        | Act::Walk
                        | Act::Run
                        | Act::Carry
                        | Act::Paint
                        | Act::Talk
                        | Act::Stand
                        | Act::Point
                ) {
                    self.rect(x + 6, y - 4, 2, 1, lip);
                }
            }
        }
        match w.extra {
            Extra::Satchel | Extra::Bun | Extra::Ponytail => {
                let a = if back { x - 5 } else { x - 20 };
                let b = y - 20 + drag;
                self.rect(a, b, 9, 8, h[1]);
                self.rect(a + 1, b, 8, 6, h[2]);
                self.rect(a + 1, b, 8, 2, h[3]);
                self.rect(a + 6, b + 1, 3, 8, c[2]);
                self.rect(a + 6, b + 1, 1, 7, c[3]);
                if w.extra == Extra::Ponytail {
                    self.rect(a - 2, b + 4, 6, 8, h[2]);
                    self.rect(a - 2, b + 10, 6, 3, h[1]);
                }
            }
            Extra::Band => {
                self.rect(x - 13, y - 19, 26, 3, c[2]);
                self.rect(x - 13, y - 19, 26, 1, c[3]);
                self.rect(x - 17, y - 18, 5, 4, c[1]);
                self.rect(x - 20, y - 16 + drag, 5, 3, c[2]);
            }
            Extra::Cap | Extra::Hat => {
                let hat = w.extra == Extra::Hat;
                let top = if hat { WOOD_1 } else { c[2] };
                let brim = if hat { MAGENTA_1 } else { c[0] };
                self.rect(x - 13, y - 26, 26, 8, top);
                self.rect(x - 13, y - 26, 26, 1, if hat { WOOD_3 } else { c[3] });
                self.rect(x - 13, y - 20, 26, 2, brim);
                self.rect(x - 16, y - 18, 33, 2, brim);
                self.rect(x + 3, y - 21, 4, 3, GOLD_2);
                self.rect(x + 4, y - 20, 2, 1, WOOD_2);
            }
            Extra::Specs if !back => {
                self.rect(x - 11, y - 11, 6, 2, h[0]);
                for a in [x - 5, x + 4] {
                    self.rect(a, y - 12, 9, 2, h[0]);
                    self.rect(a, y - 6, 9, 2, h[0]);
                    self.rect(a, y - 11, 2, 5, h[0]);
                    self.rect(a + 7, y - 11, 2, 5, h[0]);
                    self.dot(a + 3, y - 10, WHITE_3);
                }
            }
            Extra::Crown => {
                self.rect(x - 13, y - 22, 26, 5, GOLD_1);
                for a in [-13, -2, 8] {
                    self.rect(x + a, y - 26, 5, 5, GOLD_2);
                }
                self.rect(x - 13, y - 18, 26, 1, ORANGE_2);
                self.rect(x - 2, y - 22, 5, 4, RED_5);
                self.rect(x - 1, y - 22, 3, 2, RED_8);
            }
            Extra::Hood | Extra::Helm => {
                let helm = w.extra == Extra::Helm;
                let trim = if helm { VIOLET_17 } else { c[2] };
                self.rect(x - 13, y - 23, 26, 8, trim);
                self.rect(x - 13, y - 23, 26, 2, c[4]);
                self.rect(x - 13, y - 21, 5, 22, c[1]);
                self.rect(x - 13, y - 15, 26, 1, c[0]);
                if helm {
                    self.rect(x + 1, y - 20, 4, 5, GOLD_2);
                    self.rect(x + 2, y - 19, 2, 2, ORANGE_1);
                }
                if back {
                    self.rect(x - 8, y - 15, 21, 16, trim);
                    self.rect(x - 8, y - 2, 21, 3, c[1]);
                }
            }
            _ => {}
        }
    }
    pub(super) fn band(&mut self, from: Point, to: Point, width: i32, dark: Ink, light: Ink) {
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
