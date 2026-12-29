//! All lengths here are CSS pixels except the logical drawing grid. A single
//! logical pixel must occupy an integer square of physical display pixels.

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Grid {
    pub w: i32,
    pub h: i32,
    pub scale: f64,
    pub left: f64,
    pub top: f64,
}

impl Grid {
    pub(super) fn fit(width: f64, height: f64, ratio: f64) -> Self {
        let px = (width * ratio).round().max(1.0);
        let py = (height * ratio).round().max(1.0);
        let target = if py > px { 422.0 } else { 270.0 };
        let zoom = (py / target)
            .round()
            .max((px / 640.0).ceil())
            .max((py / 460.0).ceil())
            .max(1.0);
        let w = ((px / zoom).ceil() as i32).clamp(170, 640);
        let h = ((py / zoom).ceil() as i32).clamp(230, 460);
        // Crop the last partial tile, keeping even the *origin* device-aligned.
        Self {
            w,
            h,
            scale: zoom / ratio,
            left: ((px - f64::from(w) * zoom) / 2.0).ceil() / ratio,
            top: ((py - f64::from(h) * zoom) / 2.0).ceil() / ratio,
        }
    }

    pub(super) fn point(self, x: i32, y: i32) -> (i32, i32) {
        (
            ((f64::from(x) - self.left) / self.scale).floor() as i32,
            ((f64::from(y) - self.top) / self.scale).floor() as i32,
        )
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Section {
    pub top: f64,
    pub travel: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct View {
    pub index: usize,
    pub at: f32,
    pub blend: f32,
}

impl View {
    pub(super) fn locate(sections: &[Section], y: f64) -> Self {
        let index = sections
            .partition_point(|part| part.top <= y)
            .saturating_sub(1);
        let part = sections[index];
        let end = part.top + part.travel;
        let at = ((y - part.top) / part.travel.max(1.0)).clamp(0.0, 1.0) as f32;
        let blend = sections.get(index + 1).map_or(0.0, |next| {
            ((y - end) / (next.top - end).max(1.0)).clamp(0.0, 1.0) as f32
        });
        Self { index, at, blend }
    }

    pub(super) fn active(self) -> usize {
        self.index + usize::from(self.blend >= 0.5)
    }
}

#[derive(Default)]
pub(super) struct Spring {
    position: Option<f64>,
    velocity: f64,
    goal: f64,
    settled_for: f64,
}

impl Spring {
    pub(super) fn follow(&mut self, goal: f64, dt: f64, screen: f64, snap: bool) -> f64 {
        let position = self.position.unwrap_or(goal);
        self.settled_for = if goal == self.goal {
            self.settled_for + dt
        } else {
            0.0
        };
        self.goal = goal;
        let delta = position - goal;
        // Exact solution of a critically damped spring with constant target.
        // Anchor jumps shouldn't animate through every intervening scene.
        let (next, speed) = if snap
            || delta.abs() > 1.5 * screen
            || self.settled_for >= 0.32
            || delta.abs() < 0.1
        {
            (goal, 0.0)
        } else {
            const RATE: f64 = 29.0;
            let decay = (-RATE * dt).exp();
            let step = (self.velocity + RATE * delta) * dt;
            let offset = (delta + step) * decay;
            if offset.signum() != delta.signum() {
                (goal, 0.0)
            } else {
                (goal + offset, (self.velocity - RATE * step) * decay)
            }
        };
        self.velocity = speed;
        self.position = Some(next);
        next
    }

    pub(super) fn moving(&self) -> bool {
        self.position != Some(self.goal)
    }
}

/// A missed frame must not permanently slow the page, nor should a quick
/// frame during a demanding transition switch it straight back to 60 Hz.
#[derive(Default)]
pub(super) struct Cadence {
    slow: bool,
    streak: u8,
    next: f64,
}

impl Cadence {
    pub(super) fn due(&mut self, now: f64) -> bool {
        if now + 1.0 < self.next {
            return false;
        }
        let interval = 1000.0 / if self.slow { 30.0 } else { 60.0 };
        self.next = if now > self.next + interval {
            now
        } else {
            self.next
        } + interval;
        true
    }

    pub(super) fn record(&mut self, ms: f64) {
        let switch = if self.slow { ms < 6.5 } else { ms > 9.0 };
        if !switch {
            self.streak = self.streak.saturating_sub(2);
            return;
        }
        self.streak += 1;
        if self.streak >= if self.slow { 32 } else { 10 } {
            self.slow = !self.slow;
            self.streak = 0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_physical_pixels_cover_every_corner() {
        for (width, height) in [
            (390, 844),
            (1366, 768),
            (3440, 1440),
            (390, 320),
            (393, 852),
            (1920, 1080),
            (768, 1024),
            (320, 720),
        ] {
            for ratio in [1.0, 1.25, 1.5, 2.0, 2.625, 3.0] {
                let (x, y) = (f64::from(width), f64::from(height));
                let g = Grid::fit(x, y, ratio);
                assert!((170..=640).contains(&g.w) && (230..=460).contains(&g.h));
                for css in [g.left, g.top, g.scale] {
                    assert!((css * ratio - (css * ratio).round()).abs() < 1e-6);
                }
                assert!(g.left <= 0.0 && g.top <= 0.0);
                assert!((g.left + f64::from(g.w) * g.scale) * ratio + 0.01 >= (x * ratio).round());
                assert!((g.top + f64::from(g.h) * g.scale) * ratio + 0.01 >= (y * ratio).round());
                let (px, py) = g.point(width - 1, height - 1);
                assert!(px < g.w && py < g.h);
            }
        }
        let g = Grid::fit(390.0, 844.0, 2.0);
        assert_eq!((g.w, g.h, g.scale), (195, 422, 2.0));
    }

    #[test]
    fn sections_hold_then_wipe_for_exactly_one_screen() {
        let sections = [
            Section {
                top: 0.0,
                travel: 240.0,
            },
            Section {
                top: 340.0,
                travel: 100.0,
            },
        ];
        assert_eq!(View::locate(&sections, 120.0).at, 0.5);
        let halfway = View::locate(&sections, 290.0);
        assert_eq!(
            (halfway.index, halfway.at, halfway.blend, halfway.active()),
            (0, 1.0, 0.5, 1)
        );
        assert_eq!(View::locate(&sections, 340.0).at, 0.0);
        assert_eq!(View::locate(&sections, 500.0).at, 1.0);
    }

    #[test]
    fn spring_settles_without_overshoot_at_both_refresh_rates() {
        for hz in [30, 60, 120] {
            let mut s = Spring::default();
            let dt = 1.0 / f64::from(hz);
            assert_eq!(s.follow(0.0, dt, 600.0, false), 0.0);
            for (from, to) in [(0.0, 550.0), (550.0, 10.0)] {
                let mut last = from;
                for _ in 0..=hz / 3 {
                    let y = s.follow(to, dt, 600.0, false);
                    assert!((last..=to).contains(&y) || (to..=last).contains(&y));
                    last = y;
                }
                assert!(!s.moving());
            }
            assert_eq!(s.follow(7000.0, dt, 600.0, false), 7000.0);
        }
    }

    #[test]
    fn changes_rate_only_after_sustained_frame_cost() {
        let mut clock = Cadence::default();
        for n in 0..10 {
            assert!(clock.due(f64::from(n) * 1000.0 / 60.0));
            clock.record(10.0);
        }
        assert!(clock.slow);
        let count = (10..70)
            .filter(|n| clock.due(f64::from(*n) * 1000.0 / 60.0))
            .count();
        assert_eq!(count, 30);
        for _ in 0..32 {
            clock.record(4.0);
        }
        assert!(!clock.slow);
    }
}
