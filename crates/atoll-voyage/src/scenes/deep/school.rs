//! A spring toward a moving destination plus local separation and alignment.
//! All pair forces use the previous step, so update order cannot pull the tail along.

use super::{View, course};
use crate::Input;
use std::ops::{Add, Mul, Sub};

pub(super) const COUNT: usize = 200;

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Point {
    pub x: f32,
    pub y: f32,
}

impl Point {
    pub(super) const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }
    pub(super) fn pixel(self) -> (i32, i32) {
        (self.x.round() as i32, self.y.round() as i32)
    }
    pub(super) fn length(self) -> f32 {
        (self.x * self.x + self.y * self.y).sqrt()
    }
}

impl Add for Point {
    type Output = Self;
    fn add(self, rhs: Self) -> Self {
        Self::new(self.x + rhs.x, self.y + rhs.y)
    }
}
impl Sub for Point {
    type Output = Self;
    fn sub(self, rhs: Self) -> Self {
        Self::new(self.x - rhs.x, self.y - rhs.y)
    }
}
impl Mul<f32> for Point {
    type Output = Self;
    fn mul(self, rhs: f32) -> Self {
        Self::new(self.x * rhs, self.y * rhs)
    }
}

#[derive(Clone, Copy, Default)]
pub(super) struct Swimmer {
    pub p: Point,
    pub depth: f32,
    pub left: bool,
    pub bank: f32,
    pub velocity: Point,
}

pub(super) struct School {
    pub swimmers: [Swimmer; COUNT],
    last: Option<f32>,
}

impl Default for School {
    fn default() -> Self {
        Self {
            swimmers: [Swimmer::default(); COUNT],
            last: None,
        }
    }
}

// The largest viewport is 640 × 460. A one-cell border lets us look up
// neighbouring cells without a boundary branch in the inner loop.
const CELL: usize = 12;
const STRIDE: usize = 640_usize.div_ceil(CELL) + 2;
const ROWS: usize = 460_usize.div_ceil(CELL) + 2;
const EMPTY: u8 = u8::MAX;

impl School {
    pub(super) fn reset(&mut self) {
        self.last = None;
    }

    fn neighbours(&self, room: f32) -> [Point; COUNT] {
        let mut heads = [EMPTY; STRIDE * ROWS];
        let mut next = [EMPTY; COUNT];
        let mut forces = [Point::default(); COUNT];
        for (i, a) in self.swimmers.iter().enumerate() {
            let col = (a.p.x as usize / CELL).min(STRIDE - 3) + 1;
            let row = (a.p.y as usize / CELL).min(ROWS - 3) + 1;
            let cell = row * STRIDE + col;
            // Each pair occurs once. Push both partners apart symmetrically.
            for base in [cell - STRIDE, cell, cell + STRIDE] {
                for &first in &heads[base - 1..=base + 1] {
                    let mut link = first;
                    while link != EMPTY {
                        let j = usize::from(link);
                        link = next[j];
                        let b = self.swimmers[j];
                        let delta = a.p - b.p;
                        let distance2 = delta.x * delta.x + delta.y * delta.y;
                        if distance2 >= 144.0 {
                            continue;
                        }
                        let distance = distance2.sqrt().max(0.1);
                        let space = (3.0 + 2.7 * (a.depth + b.depth)) * room;
                        let push = (space - distance).max(0.0) * 132.0 / distance;
                        let alignment = (b.velocity - a.velocity) * 0.65;
                        let force = delta * push + alignment;
                        forces[i] = forces[i] + force;
                        forces[j] = forces[j] - force;
                    }
                }
            }
            next[i] = heads[cell];
            heads[cell] = i as u8;
        }
        forces
    }

    pub(super) fn step(&mut self, view: &View, input: &Input<'_>) {
        let dt = input.dt.clamp(0.0, 0.05);
        let reset = input.calm
            || self.last.is_none_or(|last| {
                let advance = view.at - last;
                // Keep momentum on a slow crossing. Only a flick needs
                // the swimmers to land on the last stroke immediately.
                let fast_entry =
                    advance > dt * 0.32 && last < 0.18 && (0.18..=0.50).contains(&view.at);
                advance.abs() > 0.14 || fast_entry
            });
        self.last = Some(view.at);
        let forces = if reset {
            [Point::default(); COUNT]
        } else {
            self.neighbours((view.size.x / 290.0).clamp(0.35, 1.0))
        };
        for (i, swimmer) in self.swimmers.iter_mut().enumerate() {
            let mut goal = course::goal(view, i);
            if let Some((x, y)) = input.pointer.filter(|_| !input.calm) {
                let away = goal.p - Point::new(x as f32, y as f32);
                let d = away.length();
                let radius = (view.size.x * 0.14).clamp(11.0, 37.0);
                if d < radius {
                    let direction = if d > 0.01 {
                        away * (1.0 / d)
                    } else {
                        Point::new(0.0, 1.0)
                    };
                    goal.p = goal.p + direction * ((radius - d) * 0.93);
                }
            }
            // Even while parting, stay in the water and skim over the lamp.
            let margin = (view.block as f32 * 0.38).max(4.0);
            let across = (goal.p.x - view.pearl.x).abs();
            let beside = (across - view.block as f32 * 0.6).max(0.0);
            let roof = view.pearl.y - view.block as f32 + 0.8 * beside;
            goal.p.x = goal.p.x.clamp(margin, (view.w - margin).max(margin));
            goal.p.y = goal
                .p
                .y
                .clamp(margin, (roof.min(view.pearl.y) - margin).max(margin));
            if reset {
                *swimmer = Swimmer {
                    p: goal.p,
                    depth: goal.depth,
                    left: i % 7 == 0,
                    bank: -0.2,
                    ..Swimmer::default()
                };
                continue;
            }
            // An implicit damped step stays stable even at 20 Hz.
            let acceleration = (goal.p - swimmer.p) * 260.0 + forces[i];
            swimmer.velocity =
                (swimmer.velocity + acceleration * dt) * (1.0 / (1.0 + dt * (26.0 + dt * 260.0)));
            swimmer.p = swimmer.p + swimmer.velocity * dt;
            swimmer.depth += (goal.depth - swimmer.depth) * dt * 9.0;
            if swimmer.velocity.x.abs() > 4.0 {
                swimmer.left = swimmer.velocity.x < 0.0;
            }
            let tilt = swimmer.velocity.y / (9.0 + swimmer.velocity.x.abs());
            swimmer.bank += (tilt.clamp(-1.0, 1.0) - swimmer.bank) * dt * 9.0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn divers_part_and_rejoin_after_the_pointer_leaves() {
        let mut input = Input {
            at: 0.23,
            dt: 1.0 / 60.0,
            ..Input::default()
        };
        let mut school = School::default();
        let size = (480, 270);
        school.step(&View::new(size, &input), &input);
        let spot = school.swimmers[0].p;
        input.pointer = Some(spot.pixel());
        for _ in 0..36 {
            input.time += input.dt;
            school.step(&View::new(size, &input), &input);
        }
        assert!((school.swimmers[0].p - spot).length() > 18.0);
        input.pointer = None;
        for _ in 0..48 {
            input.time += input.dt;
            school.step(&View::new(size, &input), &input);
        }
        assert!((school.swimmers[0].p - spot).length() < 6.0);
    }
}
