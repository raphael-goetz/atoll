//! At eight pixels a five-square head leaves two rows of jacket and
//! one row for shoes. Keep hands outside the silhouette for gestures.

use super::*;

impl Actor<'_> {
    pub(super) fn small(&mut self) {
        use Act::*;
        if self.act == Swim {
            return self.small_swim();
        }
        let w = self.who;
        let c = w.shirt;
        let s = w.skin;
        let running = self.act == Run;
        let stride = matches!(self.act, Walk | Run);
        let tick = cycle(self.t, if running { 16. } else { 10. }, 8);
        let y = match self.act {
            a if a.seated() => 1,
            Land => 1,
            Jump => -1,
            Run if tick.is_multiple_of(4) => -1,
            Walk if tick % 4 == 2 => -1,
            Cheer if tick < 3 => -1,
            _ => 0,
        };
        let feet = if matches!(self.act, Walk) {
            0
        } else {
            y.min(0)
        };
        let shoe = |step: usize| {
            let (x, y): super::Point = [
                (2, -1),
                (1, -1),
                (0, -1),
                (-1, -1),
                (-2, -1),
                (-2, -2),
                (0, -2),
                (1, -2),
            ][step];
            (if running { x } else { x.clamp(-1, 1) }, y)
        };
        let (near, far) = if stride {
            (shoe(tick), shoe((tick + 4) % 8))
        } else {
            ((-1, -1), (1, -1))
        };
        self.rect(-1, feet - 2, 3, 1, w.pants[1]);
        self.dot(far.0, feet + far.1, INDIGO_1);
        self.dot(near.0, feet + near.1, MAGENTA_1);
        let mut dest = match self.act {
            Wave | SitWaveBack | WaveBack => (3 + i32::from(tick < 4), -6),
            Cheer | Jump => (4, -6),
            Fall => (3, -4),
            Point | PointBack | Carry | Fish => (4, -4),
            Hammer | Paint => (3, if tick < 4 { -6 } else { -3 }),
            Walk | Run => (
                if running { 4 } else { 3 },
                -3 - i32::from(tick.is_multiple_of(4)),
            ),
            _ => (2, -2),
        };
        dest.1 += y;
        self.line((1, y - 3), dest, c[1]);
        self.dot(dest.0, dest.1, s[3]);
        self.rect(-1, y - 3, 3, if y > 0 { 1 } else { 2 }, c[2]);
        self.dot(-1, y - 3, c[1]);
        self.dot(1, y - 3, c[3]);
        let hand = match self.act {
            Cheer | Fall => (-3, y - 5),
            Walk | Run => ([-3, -2, 0, 1, 3, 2, 0, -2][tick], y - 3),
            _ => (-2, (y - 2).min(-1)),
        };
        self.line((-1, y - 3), hand, c[3]);
        self.dot(hand.0, hand.1, s[2]);
        self.small_head(i32::from(running), y, tick);
        match self.act {
            Carry => {
                self.rect(2, y - 5, 3, 3, WOOD_3);
                self.rect(2, y - 5, 3, 1, GOLD_2);
                self.dot(3, y - 4, RED_7);
            }
            Fish | Hammer | Paint => {
                let tip = if self.act == Fish { 6 } else { 4 };
                self.line(dest, (tip, dest.1 - 3), WOOD_4);
                self.dot(
                    tip,
                    dest.1 - 3,
                    if self.act == Paint { GOLD_2 } else { WHITE_1 },
                );
                if self.act == Fish {
                    self.line((tip, dest.1 - 2), (tip, -2), WHITE_1);
                    self.dot(tip, -1, RED_7);
                }
            }
            _ => {}
        }
    }

    fn small_head(&mut self, x: i32, y: i32, tick: usize) {
        let w = self.who;
        let h = w.hair;
        let c = w.shirt;
        let f = w.skin;
        self.rect(x - 2, y - 8, 5, 5, h[1]);
        self.rect(x - 2, y - 8, 5, 1, h[3]);
        self.rect(x - 1, y - 7, 4, 3, h[2]);
        if !self.act.back() {
            self.rect(x - 1, y - 6, 4, 3, f[3]);
            self.rect(x - 1, y - 4, 4, 1, f[2]);
            self.dot(x - 1, y - 6, h[2]);
            let (dx, _) = self.gaze();
            for a in [x - 1, x + 1] {
                if self.blink() {
                    self.dot(a + 1, y - 5, h[0]);
                } else {
                    self.rect(a, y - 5, 2, 1, WHITE_2);
                    self.dot(a + i32::from(dx > 0), y - 5, INDIGO_2);
                }
            }
        }
        match w.extra {
            Extra::Ponytail | Extra::Bun | Extra::Satchel => {
                let knot = if self.act.back() { -1 } else { x - 4 };
                self.rect(knot, y - 8, 2, 2, h[2]);
                self.dot(knot + 1, y - 8, c[2]);
            }
            Extra::Cap | Extra::Band | Extra::Helm => self.rect(x - 2, y - 7, 6, 1, c[3]),
            Extra::Hat => {
                self.rect(x - 2, y - 8, 5, 1, WOOD_1);
                self.rect(x - 3, y - 7, 7, 1, MAGENTA_1);
            }
            Extra::Scarf | Extra::Cape => {
                let drag = if self.act == Act::Run {
                    i32::from(tick % 4 < 2)
                } else {
                    0
                };
                self.rect(-4, y - 4 - drag, 3, 1, c[2]);
                self.dot(-2, y - 4, c[3]);
            }
            Extra::Crown => self.rect(x - 2, y - 8, 5, 1, GOLD_2),
            Extra::Hood => self.rect(x - 2, y - 8, 5, 2, c[3]),
            _ => {}
        }
    }
}
