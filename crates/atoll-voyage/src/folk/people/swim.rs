//! Reach, catch, pull, tuck. The far hand enters as the near hand pulls
//! back, leaving at least one hand ahead of the face in the school.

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
        let Stroke { near, kick, .. } = Stroke::new(self.t);
        let w = self.who;
        let f = w.skin;
        let c = w.shirt;
        let h = w.hair;
        for side in [-1, 1] {
            let y = side * kick / 2;
            self.line((-2, 0), (-4, y), w.pants[2]);
            self.dot(-5, y, f[2]);
        }
        self.rect(-2, -1, 4, 3, c[2]);
        self.rect(-2, -1, 3, 1, c[3]);
        self.rect(0, -2, 4, 3, f[3]);
        self.rect(0, -3, 3, 1, h[3]);
        self.rect(-1, -2, 4, 1, h[2]);
        self.dot(0, -1, h[1]);
        if !self.blink() {
            self.dot(1, -1, STONE_1);
            self.dot(3, -1, STONE_1);
        }
        let reach = [4, 4, 3, 2, 1, 1, 2, 3][near];
        self.line((0, 1), (reach, 1), c[3]);
        self.dot(reach + 1, 1, f[2]);
        if reach < 3 {
            self.dot(4, 0, f[3]);
        }
    }

    pub(super) fn swim(&mut self) {
        let Stroke { near, far, kick } = Stroke::new(self.t);
        let w = self.who;
        let c = w.shirt;
        let s = w.skin;
        let p = w.pants;
        for side in [-1, 1] {
            let y = 1 + side * kick;
            self.line((-3, 1), (-7, y), p[1]);
            self.line((-3, 0), (-7, y - 1), p[2]);
            self.line((-7, y), (-9, y - 1), s[2]);
            self.dot(-9, y - 2, s[3]);
        }
        let reach = [8, 8, 7, 5, 1, -2, -1, 5];
        let ahead = reach[far];
        self.line((0, 1), (ahead, 1), c[1]);
        self.rect(ahead, 0, 2, 2, s[2]);
        self.rect(-5, -1, 8, 4, c[1]);
        self.rect(-4, -1, 8, 3, c[2]);
        self.rect(-3, -2, 6, 1, c[3]);
        self.head((4, 1), kick / 2);
        let hand = (reach[near], [2, 2, 3, 3, 4, 3, 2, 3][near]);
        let elbow = (
            [4, 4, 3, 2, 0, -2, -3, 0][near],
            [2, 2, 2, 3, 3, 3, 2, 3][near],
        );
        self.line((-1, 1), elbow, c[3]);
        self.line((-1, 2), offset(elbow, (0, 1)), c[2]);
        self.line(elbow, hand, s[3]);
        self.line(offset(elbow, (0, 1)), offset(hand, (0, 1)), s[2]);
        self.dot(hand.0 + 1, hand.1, s[3]);
    }

    pub(super) fn big_swim(&mut self, map: &[Ink; 256]) {
        let Stroke { near, far, kick } = Stroke::new(self.t);
        let w = self.who;
        let c = w.shirt;
        let p = w.pants;
        let reach = [
            (20, 6),
            (20, 7),
            (17, 9),
            (12, 10),
            (5, 11),
            (-3, 9),
            (-2, 6),
            (12, 7),
        ];
        self.sleeve((3, 1), offset(reach[far], (0, -4)), false);
        for side in [-1, 1] {
            let foot = (-18, 2 + side * kick * 2);
            let knee = (-13, 3 + side * kick);
            self.band((-6, 2), knee, 6, p[0], p[1]);
            self.band(knee, foot, 4, p[1], p[2]);
            self.band(foot, offset(foot, (-4, -2)), 3, w.skin[1], w.skin[2]);
            self.rect(foot.0 - 4, foot.1 - 3, 2, 2, w.skin[3]);
        }
        self.rect(-10, -2, 19, 9, c[1]);
        self.rect(-9, -3, 18, 8, c[2]);
        self.rect(-7, -4, 15, 3, c[3]);
        self.line((-10, -1), (-10, 5), c[0]);
        self.line((-7, -4), (-4, -5), c[4]);
        self.portrait((9, 4), kick / 2, map);
        self.sleeve((0, 3), reach[near], true);
    }
}
