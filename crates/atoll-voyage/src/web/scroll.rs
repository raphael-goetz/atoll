//! Geometry, progress and scheduling independent of the DOM.

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Grid {
    pub w: i32,
    pub h: i32,
    pub scale: f64,
    pub left: f64,
    pub top: f64,
}

impl Grid {
    /// Full-bleed views use the same CSS grid as their responsive PNG.
    /// Keep a partially visible edge column when a width isn't divisible
    /// by the zoom (1280 and 2560 are both common examples).
    pub(super) fn panorama(width: f64, height: f64, phone: bool) -> Self {
        let scale = if phone {
            2.
        } else if width <= 2560. {
            3.
        } else {
            4.
        };
        // Bound memory on very large displays without changing the crop.
        let scale = f64::max(scale, (width / 1280.).ceil()).max((height / 460.).ceil());
        let w = (width / scale).ceil() as i32;
        let h = (height / scale).ceil() as i32;
        Self {
            w,
            h,
            scale,
            left: ((width - f64::from(w) * scale) / 2.).ceil(),
            top: ((height - f64::from(h) * scale) / 2.).ceil(),
        }
    }

    /// A wrapped heading may steal a few rows from the hero. When the
    /// browser has cropped the poster, preserve its camera and clip the
    /// same rows from the canvas instead of composing a shorter scene.
    pub(super) fn poster(mut self, height: f64, w: i32, h: i32) -> Self {
        if self.w == w && (self.h..=240).contains(&h) {
            self.h = h;
            self.top = ((height - f64::from(h) * self.scale) / 2.).ceil();
        }
        self
    }

    /// Measure physical pixels before rounding the zoom. A fractional device
    /// ratio then changes the number of logical pixels, never their sharpness.
    pub(super) fn fit(
        width: f64,
        height: f64,
        ratio: f64,
        phone: bool,
        figure: Option<(i32, i32)>,
    ) -> Self {
        let px = (width * ratio).round().max(1.0);
        let py = (height * ratio).round().max(1.0);
        // The small ledges can use one-pixel figures even on a wide page.
        // Match their actual CSS box so a narrow perch never clips the cast.
        let preferred = match figure {
            Some((w, h)) => (px / f64::from(w)).min(py / f64::from(h)),
            None if phone => ratio * 2.0,
            None => ratio * 3.0,
        };
        let zoom = preferred
            .round()
            .max((px / 640.0).ceil())
            .max((py / 460.0).ceil())
            .max(1.0);
        let (w, h) = figure.unwrap_or_else(|| {
            (
                ((px / zoom).ceil() as i32).clamp(100, 640),
                ((py / zoom).ceil() as i32).clamp(80, 460),
            )
        });
        Self {
            w,
            h,
            scale: zoom / ratio,
            left: ((px - f64::from(w) * zoom) / 2.0).ceil() / ratio,
            top: ((py - f64::from(h) * zoom) / 2.0).ceil() / ratio,
        }
    }

    pub(super) fn point(self, x: f64, y: f64) -> (i32, i32) {
        (
            ((x - self.left) / self.scale).floor() as i32,
            ((y - self.top) / self.scale).floor() as i32,
        )
    }
}

/// At dawn the friends notice a fully visible visitor, even when scrolling
/// stops exactly at the lower fold. Backing away reverses the turn.
pub(super) fn greeting(at: f32, top: f64, height: f64, window: f64, dt: f32) -> f32 {
    let visible = ((top + height).min(window) - top.max(0.)).max(0.);
    let full = height.min(window).max(1.);
    let target = if visible >= full - 1. { 0.72 } else { 0.5 };
    at + (target - at).clamp(-dt * 0.36, dt * 0.36)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Progress {
    Play,
    Scroll,
    Fixed(f32),
}

impl Progress {
    pub(super) fn parse(text: Option<&str>) -> Self {
        if text == Some("scroll") {
            return Self::Scroll;
        }
        match text.and_then(|s| s.parse::<f32>().ok()) {
            Some(at) if at.is_finite() => Self::Fixed(at.clamp(0.0, 1.0)),
            _ => Self::Play,
        }
    }

    pub(super) fn at(self, time: f32, top: f64, height: f64, window: f64) -> f32 {
        match self {
            Self::Fixed(at) => at,
            Self::Play => {
                // Fourteen seconds forward, a two-second hold, then a soft
                // six-second return and a short rest before the next passage.
                let t = time.rem_euclid(24.0);
                let u = if t < 14.0 {
                    t / 14.0
                } else {
                    1.0 - ((t - 16.0) / 6.0).clamp(0.0, 1.0)
                };
                0.2 + 0.6 * u * u * (3.0 - 2.0 * u)
            }
            Self::Scroll => {
                let travel = window - height;
                let at = if travel <= 1.0 {
                    (window - top) / (window + height).max(1.0)
                } else if top > travel {
                    0.2 * (window - top) / height.max(1.0)
                } else if top < 0.0 {
                    0.8 - 0.2 * top / height.max(1.0)
                } else {
                    0.8 - 0.6 * top / travel
                };
                at.clamp(0.0, 1.0) as f32
            }
        }
    }
}

pub(super) const LIMIT: usize = 3;

/// A button can be on screen when the match is below the fold. A requested
/// result may occupy one slot for a single step, without advancing animation.
pub(super) fn participation(ratio: f64, paused: bool, dirty: bool, trial: bool) -> Option<f64> {
    if trial {
        Some(1.0)
    } else if paused && !dirty {
        None
    } else {
        Some(ratio)
    }
}

/// Select only visible boxes. Interaction wins a slot even beside a busy
/// hero. Stable document order breaks ties without flickering between peers.
pub(super) fn select(candidates: impl Iterator<Item = (usize, f64, u8)>) -> [Option<usize>; LIMIT] {
    let mut chosen = [None; LIMIT];
    let mut ranks = [0.0; LIMIT];
    for (index, ratio, priority) in candidates {
        if ratio < 1.0 / 3.0 {
            continue;
        }
        let rank = f64::from(priority) * 2.0 + ratio;
        if let Some(slot) = ranks.iter().position(|&old| rank > old) {
            ranks[slot..].rotate_right(1);
            chosen[slot..].rotate_right(1);
            ranks[slot] = rank;
            chosen[slot] = Some(index);
        }
    }
    chosen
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
    fn panorama_matches_the_opening_art_and_covers_partial_columns() {
        for (width, height, phone, expected) in [
            (320, 300, true, (160, 150)),
            (390, 300, true, (195, 150)),
            (768, 300, true, (384, 150)),
            (1024, 450, false, (342, 150)),
            (1280, 420, false, (427, 140)),
            (1440, 450, false, (480, 150)),
            (1440, 570, false, (480, 190)),
            (1920, 570, false, (640, 190)),
            (2560, 570, false, (854, 190)),
            (3840, 570, false, (960, 143)),
        ] {
            let g = Grid::panorama(width.into(), height.into(), phone);
            assert_eq!((g.w, g.h), expected);
            assert!(g.left <= 0. && g.top <= 0.);
            assert!(g.left + g.scale * f64::from(g.w) >= f64::from(width));
            assert!(g.top + g.scale * f64::from(g.h) >= f64::from(height));
        }
    }

    #[test]
    fn the_band_can_wave_without_an_extra_scroll_or_a_jump() {
        let mut at = 0.5;
        for _ in 0..60 {
            at = greeting(at, 522., 390., 900., 1. / 60.);
        }
        assert_eq!(at, 0.5);
        for _ in 0..60 {
            at = greeting(at, 510., 390., 900., 1. / 60.);
        }
        assert_eq!(at, 0.72);
        assert_eq!(greeting(at, 610., 390., 900., 0.), at);
        assert!(greeting(at, 610., 390., 900., 0.05) < at);
    }

    #[test]
    fn wrapped_copy_crops_the_same_rows_from_the_still_and_canvas() {
        let desktop = Grid::panorama(1440., 390., false).poster(390., 480, 140);
        assert_eq!((desktop.w, desktop.h, desktop.top), (480, 140, -15.));
        let phone = Grid::panorama(390., 330., true).poster(330., 195, 180);
        assert_eq!((phone.w, phone.h, phone.top), (195, 180, -15.));
        let changed = Grid::panorama(320., 300., true);
        assert_eq!(changed.poster(300., 195, 180), changed);
    }

    #[test]
    fn exact_physical_pixels_cover_every_corner() {
        for (width, height, phone) in [
            (1200, 570, false),
            (600, 450, false),
            (390, 330, false),
            (390, 300, true),
            (355, 197, true),
        ] {
            for ratio in [1.0, 1.25, 1.5, 2.0, 2.625, 3.0] {
                let (x, y) = (f64::from(width), f64::from(height));
                let g = Grid::fit(x, y, ratio, phone, None);
                for css in [g.left, g.top, g.scale] {
                    assert!((css * ratio - (css * ratio).round()).abs() < 1e-6);
                }
                assert!(g.left <= 0.0 && g.top <= 0.0);
                let (px, py) = g.point(x - 1.0, y - 1.0);
                assert!(px < g.w && py < g.h);
            }
        }
        let g = Grid::fit(1200., 570., 1., false, None);
        assert_eq!((g.w, g.h, g.scale), (400, 190, 3.0));
        let g = Grid::fit(220., 168., 2., true, Some((110, 84)));
        assert_eq!((g.w, g.h, g.scale), (110, 84, 2.0));
        let perch = Grid::fit(96., 64., 2., true, Some((96, 64)));
        assert_eq!((perch.scale, perch.left, perch.top), (1., 0., 0.));
    }

    #[test]
    fn scroll_and_play_land_on_their_marks() {
        for (top, expected) in [(900., 0.), (600., 0.2), (300., 0.5), (0., 0.8), (-300., 1.)] {
            assert_eq!(
                Progress::parse(Some("scroll")).at(0., top, 300., 900.),
                expected
            );
        }
        for (time, expected) in [
            (0., 0.2),
            (7., 0.5),
            (14., 0.8),
            (16., 0.8),
            (19., 0.5),
            (23., 0.2),
            (24., 0.2),
        ] {
            assert_eq!(Progress::parse(None).at(time, 0., 0., 0.), expected);
        }
        assert_eq!(Progress::parse(Some("0.38")).at(50., 0., 0., 0.), 0.38);
        assert_eq!(Progress::parse(Some("NaN")), Progress::Play);
    }

    #[test]
    fn three_slots_prioritise_input_and_ignore_hidden_views() {
        let views = [
            (0, 0.3, 9),
            (1, 1.0, 1),
            (2, 0.5, 1),
            (3, 0.5, 1),
            (4, 1.0 / 3.0, 3),
        ];
        assert_eq!(select(views.into_iter()), [Some(4), Some(1), Some(2)]);
        assert_eq!(select(std::iter::empty()), [None; 3]);
    }

    #[test]
    fn idle_pause_has_no_work_but_requested_results_get_one_slot() {
        for paused in [true, false] {
            let below_fold = participation(0.0, paused, true, true);
            assert_eq!(below_fold, Some(1.0));
            let finished = participation(0.0, paused, false, false);
            let remaining = select(finished.into_iter().map(|ratio| (0, ratio, 4)));
            assert_eq!(remaining, [None; 3]);
        }
        assert_eq!(participation(0.9, true, false, false), None);
        assert_eq!(participation(0.9, true, true, false), Some(0.9));
        assert_eq!(participation(0.9, false, false, false), Some(0.9));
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
