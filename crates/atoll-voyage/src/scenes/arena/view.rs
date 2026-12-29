//! A fixed 16-pixel grid. Small picture frames follow play instead of
//! resampling the tiles, so a runner's feet always meet the same ledge.

use crate::{
    Input,
    world::{sea, sky},
};
use atoll_tide::{Frame, Rng, ease, ink::*};

use super::{
    Arena,
    bot::{Bot, forward},
    grounds,
    play::{CELEBRATE, Match},
    players, signage,
    stage::{Game, WATER},
};

pub(super) struct View {
    pub mid: i32,
    pub floor: i32,
    pub clock: f32,
    pub pan: i32,
    pub top: i32,
    water: i32,
}

impl View {
    fn new(w: i32, h: i32, input: &Input<'_>, arena: &Arena) -> Self {
        let follow = arena.follow;
        let travel = (200 - w / 2).clamp(0, 125) as f32;
        let mut pan = (follow.abs() - 5.).max(0.).min(travel) * follow.signum();
        // A half-width card can frame the winner's whole keep beside the
        // podium. Ease back to the hill before the next team runs on.
        let m = &arena.play;
        if m.game == Game::Capture
            && w >= 196
            && let Some(id) = m.winner
        {
            let hold = f32::from(m.stop.min(CELEBRATE - m.stop));
            let target = (148 - w / 2).max(0) as f32 * -forward(id);
            pan = ease::lerp(pan, target, ease::smooth(hold / 22.));
        }
        let mut floor = (h * 63 / 100).max(54);
        // Leave room for the timber beam above the finish bell.
        floor += ((104 - floor).max(0) as f32 * arena.climb()).round() as i32;
        let water = floor + (h / 5).clamp(18, 43);
        Self {
            mid: w / 2,
            floor,
            pan: pan.round() as i32,
            water,
            clock: if input.calm { 0.0 } else { input.time },
            top: (h / 8).clamp(7, 38),
        }
    }

    pub(super) fn x(&self, x: f32) -> i32 {
        self.mid - self.pan + x.round() as i32
    }

    pub(super) fn y(&self, y: f32) -> i32 {
        if y >= 0. {
            self.floor - y.round() as i32
        } else {
            self.floor + ((self.water + 6 - self.floor) as f32 * y / WATER).round() as i32
        }
    }
}

impl Arena {
    /// Blend from the camera height we actually reached, even if a rule
    /// change interrupts a switch while the course is still in the air.
    pub(super) fn climb(&self) -> f32 {
        let goal = if self.play.game == Game::Parkour {
            ease::smooth((self.follow + 115.) / 200.)
        } else {
            0.
        };
        self.change.as_ref().map_or(goal, |c| {
            let t = f32::from(c.age) / f32::from(c.duration);
            let base = ease::lerp(c.start_climb, goal, ease::smooth(t));
            // Track the airborne group between the two playable heights.
            let lift = if c.duration == super::BUILD {
                0.64
            } else {
                0.25
            };
            ease::lerp(base, 1., lift * 4. * t * (1. - t))
        })
    }

    pub(super) fn paint(&self, f: &mut Frame, input: &Input<'_>) {
        let v = View::new(f.w(), f.h(), input, self);
        self.sky(f, &v);
        grounds::stage(f, &v, self);
        players::draw(f, &v, self);
        signage::score(f, &v, self);
    }

    fn sky(&self, f: &mut Frame, v: &View) {
        f.clear(BLUE_3);
        sky::gradient(f, v.water, sky::NIGHT);
        sky::stars(f, v.water, sky::NIGHT, v.clock);
        let parallax = if (196..264).contains(&f.w()) && self.play.game == Game::Capture {
            (v.pan / 3).clamp(-7, 17)
        } else {
            v.pan / 24
        };
        let moon_x = if f.w() < 264 && self.play.game == Game::Parkour {
            f.w() / 5
        } else if f.w() < 264 {
            f.w() - (f.w() / 7).max(17)
        } else {
            f.w() * 7 / 10
        } - parallax;
        let moon_y = (f.h() / 6).clamp(13, 50);
        let r = (f.h() / 14).clamp(6, 16);
        sky::moon(f, moon_x, moon_y, r);
        let bank = v.floor - (f.h() / 4).clamp(21, 54);
        let drift = (ease::wave(v.clock, 42.0) * 9.) as i32;
        let center = v.mid - v.pan / 4;
        f.rect(0, bank - 3, f.w(), v.water - bank + 3, INDIGO_9);
        let large = f.w() >= 300;
        let stride = if large { 104 } else { 80 };
        for i in -3_i32..=3 {
            let x = center + i * stride + drift;
            let size = usize::from(large && i != 0 && i != 1);
            sky::cloud(f, x, bank + 1, size, sky::NIGHT, i % 2 == 0);
        }
        let line = v.floor + 7;
        f.rect(0, line, f.w(), v.water - line, INDIGO_12);
        for y in line - 3..line + 2 {
            for x in ((y & 1)..f.w()).step_by(2) {
                f.set(x, y, if y < line { INDIGO_12 } else { INDIGO_9 });
            }
        }
        headlands(f, v);
        self.sea.draw(f, v.water, sky::NIGHT, v.clock);
        sea::glitter(f, moon_x, v.water, r + 4, GOLD_2, v.clock);
        self.sea.rings(f);
    }
}

fn headlands(f: &mut Frame, v: &View) {
    let mut rng = Rng::new(0xacc5);
    for i in -5..=5 {
        let x = v.mid + i * 80 + rng.range(-2, 4) * 4 - v.pan / 3;
        let ridge = rng.range(1, 4) * 4;
        let w = rng.range(6, 14) * 4;
        for dx in (-w..=w).step_by(4) {
            let h = ridge - (dx.abs() * ridge / w) / 4 * 4;
            f.rect(x + dx, v.water - h, 4, h, INDIGO_8);
        }
    }
}

impl Match {
    /// Keep a face and its destination together on a small card. A winner
    /// takes precedence over a raid, then the closest approach to the hill.
    pub(super) fn focus(&self, previous: f32) -> f32 {
        if let Some(id) = self.winner {
            let x = self.bots[id].x;
            return if self.game == Game::Capture && x.abs() <= 48. {
                0.
            } else {
                x
            };
        }
        if self.game == Game::Parkour {
            return self
                .bots
                .iter()
                .filter(|b| b.runs < self.rule && b.live())
                .map(|b| b.x + 14.)
                .reduce(f32::max)
                .unwrap_or(previous);
        }
        if let Some(b) = self.bots.iter().find(|b| b.flag) {
            return b.x + b.face * 8.;
        }
        // A small preference for the current side keeps the camera from
        // hunting between two runners who are racing in from opposite ends.
        let weight = |b: &Bot| b.x.abs() + 0.18 * (previous - b.x).abs();
        let nearest = self
            .bots
            .iter()
            .filter(|b| b.live() && b.y >= 0.)
            .min_by(|a, b| weight(a).total_cmp(&weight(b)));
        nearest.map_or(previous, |b| {
            let lead = if b.x.abs() < 33. {
                0.
            } else {
                b.x - b.x.signum() * 19.
            };
            if self.game == Game::Ring {
                lead * 0.78
            } else {
                lead
            }
        })
    }
}
