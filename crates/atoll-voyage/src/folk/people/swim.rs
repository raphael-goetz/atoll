//! Reach, catch, pull, tuck. The far hand enters as the near hand pulls
//! back. Compact swim poses keep each head inside the school spacing.

use super::*;

struct Stroke {
    near: usize,
    far: usize,
    kick: i32,
}

impl Stroke {
    fn new(t: f32) -> Self {
        let near = cycle(t, 12., 8);
        let far = (near + 4) % 8;
        Self {
            near,
            far,
            kick: [0, 1, 2, 1, 0, -1, -2, -1][near],
        }
    }
}

impl Actor<'_> {
    pub(super) fn small_swim(&mut self) {
        let Stroke { near, far, kick } = Stroke::new(self.t);
        let w = self.who;
        let c = w.shirt;
        let h = w.hair;
        for side in [-1, 1] {
            let y = side * kick / 2;
            self.line((-2, 0), (-4, y), w.pants[2]);
            self.dot(-5, y, c[3]);
        }
        let reach = [4, 4, 3, 2, 0, -1, 0, 3];
        self.dot(reach[far], 0, w.skin[2]);
        self.rect(-3, -1, 4, 3, c[2]);
        self.rect(-3, -1, 4, 1, c[3]);
        self.rect(-1, -2, 5, 4, h[2]);
        self.rect(-1, -2, 5, 1, h[3]);
        self.rect(0, 0, 4, 2, w.skin[3]);
        if !self.blink() {
            for x in [0, 2] {
                self.dot(x, 0, WHITE_2);
                self.dot(x + 1, 0, INDIGO_2);
            }
        }
        self.line((-1, 1), (reach[near], 2), c[3]);
        self.dot(reach[near], 2, w.skin[3]);
    }

    pub(super) fn swim(&mut self) {
        let Stroke { near, far, kick } = Stroke::new(self.t);
        let w = self.who;
        let c = w.shirt;
        let h = w.hair;
        let s = w.skin;
        for side in [-1, 1] {
            let y = side * kick;
            self.line((-3, 0), (-7, y), w.pants[1]);
            self.line((-3, 1), (-7, y + 1), w.pants[2]);
            self.rect(-9, y - 1, 2, 2, c[3]);
            self.rect(-8, y, 2, 1, s[2]);
        }
        let reach = [8, 8, 7, 5, 1, -2, -1, 5];
        let ahead = reach[far];
        self.line((0, 1), (ahead, 0), c[1]);
        self.rect(ahead, 0, 2, 2, s[2]);
        self.rect(-5, -1, 8, 4, c[1]);
        self.rect(-5, -1, 8, 3, c[2]);
        self.rect(-5, -1, 8, 1, c[3]);
        self.rect(-4, 0, 2, 2, c[4]);

        self.rect(0, -5, 8, 7, h[1]);
        self.rect(0, -5, 8, 1, h[3]);
        self.rect(1, -4, 7, 1, h[2]);
        self.rect(2, -3, 6, 5, s[2]);
        self.rect(3, -3, 5, 4, s[3]);
        self.rect(2, -4, 2, 2, h[2]);
        if matches!(w.extra, Extra::Bun | Extra::Satchel | Extra::Ponytail) {
            self.rect(-3, -4 + kick / 2, 3, 2, h[2]);
            self.rect(-1, -4 + kick / 2, 1, 2, c[3]);
        }
        self.rect(0, -2, 3, 1, c[0]);
        for x in [3, 6] {
            self.rect(x, -2, 2, 1, h[1]);
            if !self.blink() {
                self.dot(x, -1, WHITE_3);
                self.dot(x + 1, -1, INDIGO_2);
            } else {
                self.rect(x, -1, 2, 1, h[1]);
            }
        }
        let y = [2, 2, 3, 3, 3, 3, 2, 2][near];
        let hand = (reach[near], y);
        self.line((-1, 1), hand, c[3]);
        self.line((-1, 2), offset(hand, (0, 1)), c[2]);
        self.rect(hand.0, y, 2, 2, s[2]);
        self.rect(hand.0, y, 2, 1, s[3]);
    }

    pub(super) fn big_swim(&mut self) {
        let Stroke { near, far, kick } = Stroke::new(self.t);
        let w = self.who;
        let c = w.shirt;
        let p = w.pants;
        let reach = [
            (20, 5),
            (20, 6),
            (17, 7),
            (11, 8),
            (3, 8),
            (-5, 7),
            (-3, 4),
            (12, 5),
        ];
        self.sleeve((3, 1), offset(reach[far], (0, -5)), false);
        for side in [-1, 1] {
            let y = 1 + side * kick * 2;
            self.band((-6, 1), (-17, y), 5, p[0], p[2]);
            self.rect(-19, y - 2, 4, 4, w.skin[2]);
            self.rect(-22, y - 4, 5, 5, c[1]);
            self.rect(-22, y - 4, 5, 3, c[3]);
            self.rect(-22, y - 4, 5, 1, c[4]);
        }
        self.rect(-11, -3, 17, 9, c[1]);
        self.rect(-9, -3, 15, 7, c[2]);
        self.rect(-10, -3, 14, 2, c[3]);
        self.rect(-9, -3, 2, 8, c[4]);
        self.mask(kick);
        self.sleeve((-1, 4), reach[near], true);
    }

    fn mask(&mut self, kick: i32) {
        let w = self.who;
        let h = w.hair;
        let c = w.shirt;
        let s = w.skin;
        self.rect(0, -11, 18, 16, h[0]);
        self.rect(1, -10, 16, 14, h[1]);
        self.rect(4, -8, 14, 12, s[2]);
        self.rect(6, -8, 12, 11, s[3]);
        self.rect(0, -11, 18, 4, h[2]);
        self.rect(0, -11, 18, 1, h[3]);
        self.rect(12, -11, 6, 1, h[4]);
        self.rect(5, -9, 4, 4, h[2]);
        self.rect(13, -8, 3, 2, h[2]);
        self.rect(1, -1, 3, 3, s[2]);
        if matches!(w.extra, Extra::Bun | Extra::Satchel | Extra::Ponytail) {
            self.rect(-7, -10 + kick / 2, 7, 6, h[1]);
            self.rect(-7, -10 + kick / 2, 7, 3, h[2]);
            self.rect(-7, -10 + kick / 2, 5, 1, h[3]);
            self.rect(-2, -10 + kick / 2, 3, 6, c[3]);
        }
        self.rect(0, -5, 18, 3, c[0]);
        self.rect(0, -5, 5, 1, c[3]);
        for a in [5, 12] {
            self.rect(a, -5, 6, 6, SKY_1);
            self.rect(a, -5, 6, 1, SKY_9);
            self.rect(a + 1, -4, 4, 4, SKY_10);
            if self.blink() {
                self.rect(a + 1, -2, 4, 1, INDIGO_2);
            } else {
                self.rect(a + 3, -4, 2, 4, INDIGO_2);
                self.dot(a + 3, -4, WHITE_2);
            }
        }
        self.rect(10, 2, 4, 1, RED_3);
        self.dot(14, 1, RED_3);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_directions_fit_the_spacing_of_a_swimming_school() {
        let mut frame = Frame::new(72, 40);
        let draws = [person_small, person, person_big];
        let ranges = [(-5..=4, -2..=2), (-9..=9, -5..=4), (-22..=22, -11..=10)];
        for (draw, (xs, ys)) in draws.into_iter().zip(ranges) {
            for flip in [false, true] {
                for i in 0..8 {
                    frame.clear(0);
                    draw(
                        &mut frame,
                        &Person::nth(6),
                        Act::Swim,
                        i as f32 / 12.,
                        36,
                        20,
                        flip,
                    );
                    for y in 0..frame.h() {
                        for x in 0..frame.w() {
                            if frame.get(x, y) != 0 {
                                let dx = if flip { 36 - x } else { x - 36 };
                                assert!(
                                    xs.contains(&dx) && ys.contains(&(y - 20)),
                                    "stroke {i} at {dx}, {}",
                                    y - 20
                                );
                            }
                        }
                    }
                }
            }
        }
    }
}
