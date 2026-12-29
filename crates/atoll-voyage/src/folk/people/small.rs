//! Distant walkers. Keep eyes and the gap between boots even at eight pixels.

use super::*;

impl Actor<'_> {
    pub(super) fn small(&mut self) {
        use Act::*;
        let w = self.who;
        let h = w.hair;
        let c = w.shirt;
        let f = w.skin;
        let t = self.t;
        if self.act == Swim {
            return self.small_swim();
        }
        let tick = cycle(t, if self.act == Run { 16. } else { 10. }, 8);
        let gait = matches!(self.act, Walk | Run);
        let spread = if gait {
            [2, 1, 0, 1, 2, 1, 0, 1][tick]
        } else {
            1
        };
        let y = match self.act {
            a if a.seated() => 2,
            Land => 1,
            Jump => -1,
            Run if tick.is_multiple_of(4) => -1,
            Cheer if tick < 3 => -1,
            _ => 0,
        };
        let feet = y.min(0);
        self.rect(-1, feet - 2, 3, 1, w.pants[1]);
        self.dot(-spread, feet - 1, MAGENTA_1);
        self.dot(spread, feet - 1, INDIGO_1);
        self.rect(-1, y - 5, 3, 3, c[2]);
        self.rect(-1, y - 4, 1, 2, c[1]);
        let hand_y = y + match self.act {
            Wave | Cheer | WaveBack | SitWaveBack | Jump | Fall => -6,
            Point | PointBack | Carry | Fish => -5,
            Hammer | Paint => {
                if tick < 4 {
                    -6
                } else {
                    -4
                }
            }
            _ => -3,
        };
        let dest = match self.act {
            Wave | SitWaveBack | WaveBack => 2 + (tick < 4) as i32,
            Point | PointBack | Fish | Hammer | Paint => 3,
            _ => 2,
        };
        self.line((1, y - 4), (dest, hand_y), c[3]);
        self.dot(dest, hand_y, f[3]);
        if matches!(self.act, Cheer | Fall) {
            self.line((-1, y - 4), (-2, y - 6), c[3]);
            self.dot(-2, y - 6, f[3]);
        } else {
            self.dot(-2, y - 3 - i32::from(gait && spread > 1), f[2]);
        }
        if self.act == Carry {
            self.rect(2, y - 5, 3, 3, WOOD_3);
            self.rect(2, y - 5, 3, 1, GOLD_2);
            self.dot(3, y - 4, RED_7);
        }
        if matches!(self.act, Fish | Hammer | Paint) {
            let tip = if self.act == Fish { 6 } else { 4 };
            self.line((dest, hand_y), (tip, hand_y - 3), WOOD_4);
            self.dot(
                tip,
                hand_y - 3,
                if self.act == Paint { GOLD_2 } else { WHITE_1 },
            );
        }
        let x = i32::from(self.act == Run);
        self.rect(x - 2, y - 8, 5, 4, h[1]);
        self.rect(x - 2, y - 8, 5, 1, h[3]);
        self.rect(x - 1, y - 7, 4, 1, h[2]);
        if !self.act.back() {
            self.rect(x - 1, y - 6, 4, 2, f[3]);
            if !self.blink() {
                for a in [x - 1, x + 1] {
                    self.dot(a, y - 6, WHITE_2);
                    self.dot(a + 1, y - 6, INDIGO_2);
                }
            }
        }
        match w.extra {
            Extra::Ponytail | Extra::Bun | Extra::Satchel => self.rect(x - 4, y - 8, 2, 2, h[2]),
            Extra::Cap | Extra::Band | Extra::Hat | Extra::Helm => {
                self.rect(x - 2, y - 7, 6, 1, c[3])
            }
            Extra::Scarf | Extra::Cape => self.rect(-3, y - 4, 3, 1, c[2]),
            Extra::Crown => self.rect(x - 2, y - 8, 5, 1, GOLD_2),
            _ => {}
        }
    }
}
