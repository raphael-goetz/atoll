//! Shared camera, bounds and snapped projection for terrain and billboards.

use super::Model;

/// Orthographic camera. All angles are radians.
#[derive(Clone, Copy)]
pub struct Camera {
    /// World point at the centre of the composition.
    pub target: [f32; 3],
    /// Where that point falls on the screen.
    pub centre: [f32; 2],
    /// Pixels per block.
    pub scale: f32,
    /// Azimuth, measured from +Z towards +X.
    pub yaw: f32,
    /// Elevation above the horizon.
    pub pitch: f32,
}

impl Camera {
    /// Pixel under a world point, even before the terrain has been drawn.
    /// This lets scenery behind a model share its snapped projection.
    pub fn project(self, at: [f32; 3]) -> [i32; 2] {
        Projection::new(self).pixel(at)
    }

    /// Keep a section inside [left, top, right, bottom]. Retain the requested
    /// scale and pivot whenever possible so a rotating model stays still.
    pub fn framed(mut self, model: &Model, cut: u8, bounds: [f32; 4]) -> Self {
        let [left, top, right, bottom] = bounds;
        let (s, c) = self.yaw.sin_cos();
        let (up, out) = self
            .pitch
            .clamp(0.01, std::f32::consts::FRAC_PI_2)
            .sin_cos();
        let [tx, ty, tz] = self.target;
        let mut x0 = f32::INFINITY;
        let mut y0 = f32::INFINITY;
        let mut x1 = f32::NEG_INFINITY;
        let mut y1 = f32::NEG_INFINITY;
        for (height, layer) in model.layers.iter().take(usize::from(cut)).enumerate() {
            let y = height as f32 + 0.5 - ty;
            for &[start, end, z, anchor] in &layer.rows {
                if anchor > cut {
                    continue;
                }
                let [start, end, z] = [start, end, z].map(f32::from);
                let x = (start + end) * 0.5 - tx;
                let z = z + 0.5 - tz;
                let width = end - start;
                let cx = c * x - s * z;
                let cy = up * (s * x + c * z) - out * y;
                let dx = (c.abs() * width + s.abs()) * 0.5;
                let dy = (up * (s.abs() * width + c.abs()) + out) * 0.5;
                x0 = x0.min(cx - dx);
                x1 = x1.max(cx + dx);
                y0 = y0.min(cy - dy);
                y1 = y1.max(cy + dy);
            }
        }
        if x1 > x0 && y1 > y0 {
            self.scale = self
                .scale
                .min((right - left) / (x1 - x0))
                .min((bottom - top) / (y1 - y0))
                .max(0.1);
            self.centre[0] = self.centre[0]
                .max(left - x0 * self.scale)
                .min(right - x1 * self.scale);
            self.centre[1] = self.centre[1]
                .max(top - y0 * self.scale)
                .min(bottom - y1 * self.scale);
        }
        self
    }
}

/// A position or step in screen space, with depth increasing towards the eye.
#[derive(Clone, Copy, Default)]
pub(super) struct Point {
    pub(super) x: f32,
    pub(super) y: f32,
    pub(super) depth: f32,
}

impl Point {
    pub(super) fn offset(self, by: Self, amount: f32) -> Self {
        Self {
            x: self.x + by.x * amount,
            y: self.y + by.y * amount,
            depth: self.depth + by.depth * amount,
        }
    }

    // Fix the projected lattice at 1/256 px. Every tile sharing a vertex
    // then gets exactly the same x and y, even after turning or zooming.
    fn snapped(self) -> Self {
        Self {
            x: (self.x * 256.).round() / 256.,
            y: (self.y * 256.).round() / 256.,
            ..self
        }
    }
}

#[derive(Default)]
pub(super) struct Projection {
    pub(super) origin: Point,
    pub(super) steps: [Point; 3],
}

impl Projection {
    pub(super) fn new(camera: Camera) -> Self {
        let (s, c) = camera.yaw.sin_cos();
        let (up, out) = camera
            .pitch
            .clamp(0.01, std::f32::consts::FRAC_PI_2)
            .sin_cos();
        let zoom = camera.scale.clamp(0.1, 512.);
        let steps = [
            Point {
                x: c * zoom,
                y: s * up * zoom,
                depth: s * out,
            },
            Point {
                x: 0.,
                y: -out * zoom,
                depth: up,
            },
            Point {
                x: -s * zoom,
                y: c * up * zoom,
                depth: c * out,
            },
        ]
        .map(Point::snapped);
        let mut origin = Point {
            x: camera.centre[0],
            y: camera.centre[1],
            depth: 0.,
        };
        for (axis, distance) in steps.iter().zip(camera.target) {
            origin = origin.offset(*axis, -distance);
        }
        Self {
            origin: origin.snapped(),
            steps,
        }
    }

    pub(super) fn project(&self, [x, y, z]: [f32; 3]) -> Point {
        self.origin
            .offset(self.steps[0], x)
            .offset(self.steps[1], y)
            .offset(self.steps[2], z)
    }

    pub(super) fn pixel(&self, at: [f32; 3]) -> [i32; 2] {
        let p = self.project(at);
        [p.x.floor() as i32, p.y.floor() as i32]
    }
}
