//! A small perspective rasterizer. It needs no GPU context, draws the same
//! pixels natively and in WASM, and lets tests check exact geometry.
#![cfg_attr(
    not(any(test, target_arch = "wasm32")),
    allow(dead_code, reason = "the native binary only serves the WASM app")
)]

use super::model::{Image, Triangle};

/// Orbit camera around a target point, angles in degrees, distance in blocks.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Camera {
    pub yaw: f64,
    pub pitch: f64,
    pub distance: f64,
    pub target: [f64; 3],
    /// Vertical field of view in degrees.
    pub fov: f64,
}

impl Camera {
    /// Frame every triangle from the default three-quarter view.
    pub(crate) fn framing(triangles: &[Triangle]) -> Self {
        let mut min = [f64::INFINITY; 3];
        let mut max = [f64::NEG_INFINITY; 3];
        for p in triangles.iter().flat_map(|t| t.positions) {
            for i in 0..3 {
                min[i] = min[i].min(p[i]);
                max[i] = max[i].max(p[i]);
            }
        }
        if !min[0].is_finite() {
            (min, max) = ([-0.5; 3], [0.5; 3]);
        }
        let target = std::array::from_fn(|i| (min[i] + max[i]) / 2.);
        let radius = (0..3)
            .map(|i| (max[i] - min[i]) / 2.)
            .map(|r| r * r)
            .sum::<f64>()
            .sqrt()
            .max(0.25);
        let fov = 40.;
        Self {
            yaw: 35.,
            pitch: 25.,
            distance: radius / (fov / 2_f64).to_radians().sin() * 1.15,
            target,
            fov,
        }
    }

    /// The angle of a block in the game's inventory: north on the right, east
    /// on the left and the top above.
    pub(crate) fn inventory(self) -> Self {
        Self {
            yaw: 135.,
            pitch: 30.,
            ..self
        }
    }

    /// Apply a drag in pixels.
    pub(crate) fn orbit(&mut self, dx: f64, dy: f64) {
        self.yaw = (self.yaw - dx * 0.5).rem_euclid(360.);
        self.pitch = (self.pitch + dy * 0.5).clamp(-89., 89.);
    }

    /// Scale the distance, keeping it within sensible bounds.
    pub(crate) fn zoom(&mut self, factor: f64) {
        self.distance = (self.distance * factor).clamp(0.2, 200.);
    }

    fn eye(&self) -> [f64; 3] {
        let (yaw, pitch) = (self.yaw.to_radians(), self.pitch.to_radians());
        [
            self.target[0] + self.distance * pitch.cos() * yaw.sin(),
            self.target[1] + self.distance * pitch.sin(),
            self.target[2] + self.distance * pitch.cos() * yaw.cos(),
        ]
    }
}

/// RGBA pixels, row-major from the top-left. Alpha zero is background.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Frame {
    pub width: usize,
    pub height: usize,
    pub rgba: Vec<u8>,
}

#[cfg(test)]
impl Frame {
    pub(crate) fn pixel(&self, x: usize, y: usize) -> [u8; 4] {
        let i = (y * self.width + x) * 4;
        [
            self.rgba[i],
            self.rgba[i + 1],
            self.rgba[i + 2],
            self.rgba[i + 3],
        ]
    }

    /// Number of pixels covered by geometry.
    pub(crate) fn covered(&self) -> usize {
        self.rgba
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|p| p[3] != 0)
            .count()
    }
}

fn sub(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn normalize(a: [f64; 3]) -> [f64; 3] {
    let length = dot(a, a).sqrt();
    if length == 0. {
        a
    } else {
        a.map(|c| c / length)
    }
}

/// Flat shade from the world normal: top faces brightest, as in game.
pub(crate) fn shade(triangle: &Triangle) -> f64 {
    let [a, b, c] = triangle.positions;
    let n = normalize(cross(sub(b, a), sub(c, a)));
    // Corners run clockwise as seen from outside, so the cross product points inwards.
    let n = n.map(|v| -v);
    let light = normalize([0.35, 1., 0.6]);
    0.55 + 0.45 * dot(n, light).max(0.)
}

const MISSING: [[u8; 3]; 2] = [[0xf8, 0x00, 0xf8], [0x10, 0x10, 0x10]];

/// Camera basis and pinhole projection for one frame size.
struct View {
    eye: [f64; 3],
    forward: [f64; 3],
    right: [f64; 3],
    up: [f64; 3],
    focal: f64,
    cx: f64,
    cy: f64,
}

impl View {
    fn new(camera: &Camera, width: usize, height: usize) -> Self {
        let eye = camera.eye();
        let forward = normalize(sub(camera.target, eye));
        let mut right = cross(forward, [0., 1., 0.]);
        if dot(right, right) < 1e-12 {
            right = [1., 0., 0.];
        }
        let right = normalize(right);
        Self {
            eye,
            forward,
            right,
            up: cross(right, forward),
            focal: height as f64 / 2. / (camera.fov / 2.).to_radians().tan(),
            cx: width as f64 / 2.,
            cy: height as f64 / 2.,
        }
    }

    /// Screen position, or none behind the near plane.
    fn project(&self, p: [f64; 3]) -> Option<[f64; 2]> {
        let v = sub(p, self.eye);
        let z = dot(v, self.forward);
        (z >= 0.05).then(|| {
            [
                self.cx + dot(v, self.right) / z * self.focal,
                self.cy - dot(v, self.up) / z * self.focal,
            ]
        })
    }
}

/// A guide segment in world space, drawn over the model.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Line {
    pub from: [f64; 3],
    pub to: [f64; 3],
    pub color: [u8; 3],
}

/// The twelve edges of an axis-aligned box.
pub(crate) fn box_edges(min: [f64; 3], max: [f64; 3], color: [u8; 3]) -> Vec<Line> {
    let corner = |i: usize| {
        std::array::from_fn(|axis| {
            if i >> axis & 1 == 1 {
                max[axis]
            } else {
                min[axis]
            }
        })
    };
    corner_edges(std::array::from_fn(corner), color)
}

/// The twelve edges of a box that may be turned. Bit 0 of a corner's index is
/// its X side, bit 1 its Y side and bit 2 its Z side.
pub(crate) fn corner_edges(corners: [[f64; 3]; 8], color: [u8; 3]) -> Vec<Line> {
    let mut lines = Vec::with_capacity(12);
    for i in 0..8usize {
        for axis in 0..3 {
            let j = i | 1 << axis;
            if j != i {
                lines.push(Line {
                    from: corners[i],
                    to: corners[j],
                    color,
                });
            }
        }
    }
    lines
}

/// One-block floor grid around the origin at height zero.
pub(crate) fn floor_grid(radius: i32, color: [u8; 3]) -> Vec<Line> {
    let r = f64::from(radius);
    (-radius..=radius)
        .flat_map(|i| {
            let i = f64::from(i);
            [
                Line {
                    from: [i, 0., -r],
                    to: [i, 0., r],
                    color,
                },
                Line {
                    from: [-r, 0., i],
                    to: [r, 0., i],
                    color,
                },
            ]
        })
        .collect()
}

/// Draw guide lines over a frame. Lines crossing the near plane are skipped.
pub(crate) fn overlay(frame: &mut Frame, lines: &[Line], camera: &Camera) {
    let view = View::new(camera, frame.width, frame.height);
    for line in lines {
        let (Some(a), Some(b)) = (view.project(line.from), view.project(line.to)) else {
            continue;
        };
        let steps = (b[0] - a[0])
            .abs()
            .max((b[1] - a[1]).abs())
            .ceil()
            .min(4096.) as usize;
        for step in 0..=steps {
            let t = if steps == 0 {
                0.
            } else {
                step as f64 / steps as f64
            };
            let (x, y) = (a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t);
            if x < 0. || y < 0. || x >= frame.width as f64 || y >= frame.height as f64 {
                continue;
            }
            let o = (y as usize * frame.width + x as usize) * 4;
            frame.rgba[o..o + 3].copy_from_slice(&line.color);
            frame.rgba[o + 3] = 255;
        }
    }
}

/// Draw triangles with a depth buffer, back-face culling and nearest
/// sampling. Texels with less than half alpha are cut out, as in game.
pub(crate) fn render(
    triangles: &[Triangle],
    images: &[Image],
    camera: &Camera,
    width: usize,
    height: usize,
) -> Frame {
    let mut rgba = vec![0u8; width * height * 4];
    let mut depth = vec![0f64; width * height];
    let view = View::new(camera, width, height);
    let eye = view.eye;
    let (forward, right, up, focal, cx, cy) = (
        view.forward,
        view.right,
        view.up,
        view.focal,
        view.cx,
        view.cy,
    );
    for triangle in triangles {
        let mut screen = [[0f64; 3]; 3];
        let mut clipped = false;
        for (out, p) in screen.iter_mut().zip(triangle.positions) {
            let v = sub(p, eye);
            let z = dot(v, forward);
            if z < 0.05 {
                clipped = true;
                break;
            }
            *out = [
                cx + dot(v, right) / z * focal,
                cy - dot(v, up) / z * focal,
                1. / z,
            ];
        }
        if clipped {
            continue;
        }
        let [a, b, c] = screen;
        let area = (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
        if area <= 0. {
            continue;
        }
        let light = shade(triangle);
        let image = triangle.image.and_then(|i| images.get(i));
        let x0 = a[0].min(b[0]).min(c[0]).floor().max(0.) as usize;
        let y0 = a[1].min(b[1]).min(c[1]).floor().max(0.) as usize;
        let x1 = (a[0].max(b[0]).max(c[0]).ceil() as usize).min(width);
        let y1 = (a[1].max(b[1]).max(c[1]).ceil() as usize).min(height);
        let uv = triangle.uvs;
        for y in y0..y1 {
            for x in x0..x1 {
                let (px, py) = (x as f64 + 0.5, y as f64 + 0.5);
                let w0 = (b[0] - px) * (c[1] - py) - (b[1] - py) * (c[0] - px);
                let w1 = (c[0] - px) * (a[1] - py) - (c[1] - py) * (a[0] - px);
                let w2 = area - w0 - w1;
                if w0 < 0. || w1 < 0. || w2 < 0. {
                    continue;
                }
                let (l0, l1, l2) = (w0 / area, w1 / area, w2 / area);
                let inv_z = l0 * a[2] + l1 * b[2] + l2 * c[2];
                let slot = y * width + x;
                // At equal depth the later element wins, as in game. Cut-out
                // overlays share the faces of the element under them.
                if inv_z < depth[slot] {
                    continue;
                }
                let u =
                    (l0 * uv[0][0] * a[2] + l1 * uv[1][0] * b[2] + l2 * uv[2][0] * c[2]) / inv_z;
                let v =
                    (l0 * uv[0][1] * a[2] + l1 * uv[1][1] * b[2] + l2 * uv[2][1] * c[2]) / inv_z;
                let texel = match image {
                    Some(image) => {
                        let tx = ((u * image.width as f64).floor() as i64)
                            .clamp(0, i64::from(image.width) - 1)
                            as usize;
                        let ty = ((v * image.height as f64).floor() as i64)
                            .clamp(0, i64::from(image.height) - 1)
                            as usize;
                        let i = (ty * image.width as usize + tx) * 4;
                        let t = &image.rgba[i..i + 4];
                        if t[3] < 128 {
                            continue;
                        }
                        [t[0], t[1], t[2]]
                    }
                    None => {
                        let odd = |c: f64| (c * 2.).floor().rem_euclid(2.) >= 1.;
                        MISSING[usize::from(odd(u) != odd(v))]
                    }
                };
                depth[slot] = inv_z;
                let o = slot * 4;
                for k in 0..3 {
                    rgba[o + k] = (f64::from(texel[k]) * light).round().clamp(0., 255.) as u8;
                }
                rgba[o + 3] = 255;
            }
        }
    }
    Frame {
        width,
        height,
        rgba,
    }
}
