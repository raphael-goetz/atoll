//! Java cuboids and item-display rest transforms. One block is one local unit.

use atoll_model::Direction::{self, *};
use serde::Deserialize;
use std::collections::BTreeMap;

pub(super) type Point = [f32; 3];

#[derive(Default, Deserialize)]
#[serde(default)]
pub(super) struct Rotation {
    origin: Point,
    axis: Option<char>,
    angle: f32,
    x: f32,
    y: f32,
    z: f32,
    rescale: bool,
}

#[derive(Deserialize)]
pub(super) struct Element {
    from: Point,
    to: Point,
    #[serde(default)]
    rotation: Rotation,
    pub faces: BTreeMap<Direction, Face>,
}

#[derive(Deserialize)]
pub(super) struct Face {
    uv: Option<[f32; 4]>,
    #[serde(default)]
    rotation: u16,
    pub texture: String,
    cullface: Option<Direction>,
    pub tintindex: Option<i32>,
}

#[derive(Clone, Copy, Default, Deserialize)]
#[serde(default)]
pub(super) struct Orientation {
    x: i32,
    y: i32,
    z: i32,
    uvlock: bool,
}

const AXES: [Point; 3] = [[1., 0., 0.], [0., 1., 0.], [0., 0., 1.]];

fn axis(d: Direction) -> Point {
    match d {
        Up => AXES[1],
        Down => [0., -1., 0.],
        East => AXES[0],
        West => [-1., 0., 0.],
        South => AXES[2],
        North => [0., 0., -1.],
    }
}

// Top-left, bottom-left, bottom-right, top-right as seen from outside.
pub(super) fn corners(d: Direction, [x, y, z]: Point, [u, v, w]: Point) -> [Point; 4] {
    match d {
        North => [[u, v, z], [u, y, z], [x, y, z], [x, v, z]],
        South => [[x, v, w], [x, y, w], [u, y, w], [u, v, w]],
        West => [[x, v, z], [x, y, z], [x, y, w], [x, v, w]],
        East => [[u, v, w], [u, y, w], [u, y, z], [u, v, z]],
        Up => [[x, v, z], [x, v, w], [u, v, w], [u, v, z]],
        Down => [[x, y, w], [x, y, z], [u, y, z], [u, y, w]],
    }
}

fn projection(d: Direction, [x, y, z]: Point) -> [f32; 2] {
    match d {
        North => [1. - x, 1. - y],
        South => [x, 1. - y],
        West => [z, 1. - y],
        East => [1. - z, 1. - y],
        Up => [x, z],
        Down => [x, 1. - z],
    }
}

pub(super) fn turn(mut p: Point, angles: Point) -> Point {
    for (i, degrees) in angles.into_iter().enumerate() {
        let a = (i + 1) % 3;
        let b = (i + 2) % 3;
        let (s, c) = match degrees.rem_euclid(360.) {
            0. => continue,
            90. => (1., 0.),
            180. => (0., -1.),
            270. => (-1., 0.),
            _ => degrees.to_radians().sin_cos(),
        };
        (p[a], p[b]) = (c * p[a] - s * p[b], s * p[a] + c * p[b]);
    }
    p
}

impl Orientation {
    pub(super) fn dependency(self) -> [u8; 4] {
        let [x, y, z] =
            [self.x, self.y, self.z].map(|degrees| (degrees.rem_euclid(360) / 90) as u8);
        [x, y, z, u8::from(self.uvlock)]
    }

    fn rotate(self, p: Point) -> Point {
        // Java block states turn clockwise, unlike element and bone rotations.
        turn(
            p,
            [self.x, self.y, self.z].map(|a| -a.rem_euclid(360) as f32),
        )
    }

    fn lock(self, d: Direction, [u, v]: [f32; 2]) -> [f32; 2] {
        let [a, b, _, c] = corners(d, [0.; 3], [1.; 3]);
        let p = self.rotate(std::array::from_fn(|i| {
            a[i] - 0.5 + u * (c[i] - a[i]) + v * (b[i] - a[i])
        }));
        let normal = self.rotate(axis(d));
        let target = [North, South, East, West, Up, Down]
            .into_iter()
            .find(|side| axis(*side) == normal)
            .unwrap_or(d);
        projection(target, p.map(|x| x + 0.5))
    }
}

pub(super) struct Shape {
    pub positions: [Point; 4],
    pub uv: [[f32; 2]; 4],
    pub cull: Option<[i8; 3]>,
}

impl Element {
    pub(super) fn shape(&self, d: Direction, face: &Face, state: Orientation) -> Option<Shape> {
        if self
            .from
            .iter()
            .chain(&self.to)
            .any(|x| !(-16. ..=32.).contains(x))
            || !face.rotation.is_multiple_of(90)
            || [state.x, state.y, state.z].into_iter().any(|a| a % 90 != 0)
        {
            return None;
        }
        let points = corners(d, self.from.map(|x| x / 16.), self.to.map(|x| x / 16.));
        let mut uv = match face.uv {
            Some(rect) => {
                let [u, v, r, b] = rect.map(|x| x / 16.);
                [[u, v], [u, b], [r, b], [r, v]]
            }
            None => points.map(|p| projection(d, p)),
        };
        uv.rotate_left(usize::from(face.rotation / 90) % 4);
        if state.uvlock {
            uv = uv.map(|uv| state.lock(d, uv));
        }
        let r = &self.rotation;
        let angles = match r.axis {
            Some('x') => [r.angle, 0., 0.],
            Some('y') => [0., r.angle, 0.],
            Some('z') => [0., 0., r.angle],
            None => [r.x, r.y, r.z],
            _ => return None,
        };
        let scale = if r.rescale {
            AXES.map(|axis| {
                turn(axis, angles)
                    .into_iter()
                    .map(f32::abs)
                    .fold(0., f32::max)
                    .recip()
            })
        } else {
            [1.; 3]
        };
        let origin = r.origin.map(|x| x / 16.);
        let positions = points.map(|p| {
            let local = turn(
                std::array::from_fn(|i| (p[i] - origin[i]) * scale[i]),
                angles,
            );
            state
                .rotate(std::array::from_fn(|i| local[i] + origin[i] - 0.5))
                .map(|x| x + 0.5)
        });
        if positions.iter().flatten().any(|v| !(-8. ..=8.).contains(v))
            || uv.iter().flatten().any(|v| !(-16. ..=16.).contains(v))
        {
            return None;
        }
        Some(Shape {
            positions,
            uv,
            cull: face
                .cullface
                .map(|dir| state.rotate(axis(dir)).map(|v| v as i8)),
        })
    }

    pub(super) fn cube(texture: impl Fn(Direction) -> String, height: f32) -> Self {
        Self {
            from: [0.; 3],
            to: [16., height * 16., 16.],
            rotation: Rotation::default(),
            faces: [North, South, West, East, Up, Down]
                .into_iter()
                .map(|d| {
                    (
                        d,
                        Face {
                            texture: texture(d),
                            rotation: 0,
                            uv: None,
                            cullface: Some(d),
                            tintindex: None,
                        },
                    )
                })
                .collect(),
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Transform {
    axes: [Point; 3],
    origin: Point,
}

impl Transform {
    pub(super) fn new(rows: [[f32; 4]; 3]) -> Self {
        Self {
            axes: std::array::from_fn(|i| rows.map(|row| row[i])),
            origin: rows.map(|row| row[3]),
        }
    }

    fn vector(self, p: Point) -> Point {
        std::array::from_fn(|i| {
            self.axes[0][i] * p[0] + self.axes[1][i] * p[1] + self.axes[2][i] * p[2]
        })
    }

    fn point(self, p: Point) -> Point {
        let v = self.vector(p);
        std::array::from_fn(|i| self.origin[i] + v[i])
    }

    pub(super) fn bone(self, pivot: [f64; 3], angles: [f64; 3]) -> Self {
        Self {
            axes: AXES.map(|a| self.vector(turn(a, angles.map(|v| v as f32)))),
            origin: self.point(pivot.map(|v| (v / 16.) as f32)),
        }
    }

    pub(super) fn display(self, shape: &mut Shape, compensation: f32) {
        shape.cull = None;
        shape.positions = shape
            .positions
            .map(|p| self.point(p.map(|x| (x - 0.5) * compensation)));
        let [[a, b, c], [d, e, f], [g, h, i]] = self.axes;
        if a * (e * i - f * h) - b * (d * i - f * g) + c * (d * h - e * g) < 0. {
            shape.positions.reverse();
            shape.uv.reverse();
        }
    }
}
