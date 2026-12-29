use crate::{Frame, Ink, bayer};

use super::{
    Block, Model, Style, Texture,
    mesh::{AXES, Face, NORMAL, TOP, adjacent, lift},
};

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
struct Point {
    x: f32,
    y: f32,
    depth: f32,
}

impl Point {
    fn offset(self, by: Self, amount: f32) -> Self {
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
struct Projection {
    origin: Point,
    steps: [Point; 3],
}

impl Projection {
    fn new(camera: Camera) -> Self {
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

    fn project(&self, [x, y, z]: [f32; 3]) -> Point {
        self.origin
            .offset(self.steps[0], x)
            .offset(self.steps[1], y)
            .offset(self.steps[2], z)
    }

    fn pixel(&self, at: [f32; 3]) -> [i32; 2] {
        let p = self.project(at);
        [p.x.floor() as i32, p.y.floor() as i32]
    }
}

/// One of three visible face orientations. All blocks share its four
/// edge slopes and the plane's depth gradient.
struct Plane {
    dir: usize,
    start: Point,
    left: Point,
    right: Point,
    slopes: [f32; 2],
    // Screen dx/dy to distances along the left and right edges.
    du: [f32; 2],
    dv: [f32; 2],
    dz: [f32; 2],
    corners: [usize; 4],
    area: f32,
    sun: f32,
}

impl Plane {
    fn new(view: &Projection, dir: usize, sun: f32) -> Option<Self> {
        let [a, b] = AXES[dir];
        let mut start = Point::default();
        for (axis, sign) in NORMAL[dir].iter().enumerate() {
            if *sign > 0 {
                start = start.offset(view.steps[axis], 1.);
            }
        }
        let mut left = view.steps[a];
        let mut right = view.steps[b];
        let mut flip = 0;
        // Walk from the topmost corner to the bottommost. Reverse an
        // edge's AO indices too when making it point down the screen.
        if left.y < 0. {
            start = start.offset(left, 1.);
            left = Point::default().offset(left, -1.);
            flip |= 1;
        }
        if right.y < 0. {
            start = start.offset(right, 1.);
            right = Point::default().offset(right, -1.);
            flip |= 2;
        }
        let mut det = left.x * right.y - left.y * right.x;
        if det.abs() < 0.0001 {
            return None;
        }
        let mut corners = [0, 1, 2, 3].map(|i| i ^ flip);
        if det > 0. {
            std::mem::swap(&mut left, &mut right);
            corners.swap(1, 2);
            det = -det;
        }
        let du = [right.y / det, -right.x / det];
        let dv = [-left.y / det, left.x / det];
        let dz = std::array::from_fn(|i| du[i] * left.depth + dv[i] * right.depth);
        let slopes = [left, right].map(|p| if p.y > 0. { p.x / p.y } else { 0. });
        Some(Self {
            dir,
            start,
            left,
            right,
            slopes,
            du,
            dv,
            dz,
            corners,
            area: -det,
            sun,
        })
    }

    fn span(&self, y: f32) -> [f32; 2] {
        let [l, r] = self.slopes;
        let left = if y < self.left.y {
            y * l
        } else {
            self.left.x + (y - self.left.y) * r
        };
        let right = if y < self.right.y {
            y * r
        } else {
            self.right.x + (y - self.right.y) * l
        };
        [left, right]
    }

    fn texel(&self, texture: &Texture, u: f32, v: f32) -> u8 {
        // Undo the edge sorting used by the span walker. This restores
        // the block's original coordinates through every quadrant.
        let origin = self.corners[0];
        let (s, t) = if self.corners[1] ^ origin == 1 {
            (u, v)
        } else {
            (v, u)
        };
        let s = if origin & 1 == 0 { s } else { 1. - s };
        let t = if (origin & 2 == 0) == (self.dir == TOP) {
            t
        } else {
            1. - t
        };
        let tile = if self.dir == TOP {
            &texture.top
        } else {
            &texture.side
        };
        tile[((t * 8.) as usize).min(7)][((s * 8.) as usize).min(7)]
    }
}

/// Reusable depth buffer and current projection, shared by terrain and sprites.
#[derive(Default)]
pub struct Renderer {
    width: i32,
    depth: Vec<f32>,
    projection: Projection,
    dither_origin: [i32; 2],
}

impl Renderer {
    /// Allocate once when the viewport changes.
    pub fn resize(&mut self, w: i32, h: i32) {
        self.width = w.max(0);
        self.depth
            .resize(self.width as usize * h.max(0) as usize, f32::NEG_INFINITY);
    }

    /// Convert a point to a pixel in the current view.
    pub fn project(&self, at: [f32; 3]) -> [i32; 2] {
        self.projection.pixel(at)
    }

    /// Test a projected point against the last render, for glints or lights.
    pub fn visible(&self, at: [f32; 3]) -> bool {
        let p = self.projection.project(at);
        let x = p.x.floor() as i32;
        let y = p.y.floor() as i32;
        (0..self.width).contains(&x)
            && y >= 0
            && self
                .depth
                .get(y as usize * self.width as usize + x as usize)
                .is_some_and(|z| p.depth >= *z)
    }

    /// Paint a screen-facing pixel sprite with its feet at a world point.
    /// Transparent texels leave the depth buffer untouched.
    pub fn billboard<const W: usize>(
        &mut self,
        frame: &mut Frame,
        at: [f32; 3],
        rows: &[[Ink; W]],
    ) {
        let p = self.projection.project(at);
        let x0 = p.x.floor() as i32 - W as i32 / 2;
        let y0 = p.y.floor() as i32 - rows.len() as i32;
        for (j, row) in rows.iter().enumerate() {
            let y = y0 + j as i32;
            if !(0..frame.h()).contains(&y) {
                continue;
            }
            for (i, &ink) in row.iter().enumerate() {
                let x = x0 + i as i32;
                if ink == 0 || !(0..self.width).contains(&x) {
                    continue;
                }
                if let Some(depth) = self
                    .depth
                    .get_mut(y as usize * self.width as usize + x as usize)
                    && p.depth >= *depth
                {
                    *depth = p.depth;
                    frame.set(x, y, ink);
                }
            }
        }
    }

    /// Draw onto the existing frame, starting a fresh depth buffer.
    pub fn draw(&mut self, frame: &mut Frame, model: &Model, camera: Camera, style: Style) {
        self.resize(frame.w(), frame.h());
        self.depth.fill(f32::NEG_INFINITY);
        self.projection = Projection::new(camera);
        // The dither moves with a floating model. Only its low bits
        // matter because the Bayer matrix repeats every four pixels.
        self.dither_origin = camera.centre.map(|v| v.floor() as i32 & 3);
        let (s, c) = camera.yaw.sin_cos();
        // Moon over the viewer's left shoulder. Its angle slides continuously
        // around the tower instead of flipping brightness at cardinal views.
        let planes = [
            Plane::new(&self.projection, TOP, 4.),
            Plane::new(
                &self.projection,
                if s >= 0. { 1 } else { 2 },
                2. + s.signum() * (0.5 * s - 1.15 * c),
            ),
            Plane::new(
                &self.projection,
                if c >= 0. { 3 } else { 4 },
                2. + c.signum() * (0.5 * c + 1.15 * s),
            ),
        ];
        let layers = style
            .built
            .max(0.)
            .min(f32::from(style.cut))
            .min(model.layers.len() as f32);
        let complete = layers as usize;
        let fraction = layers.fract();
        let surface = &model.grid;
        for plane in planes.iter().flatten() {
            for layer in &model.layers[..complete] {
                for face in &layer.faces[plane.dir] {
                    self.paint(frame, plane, face, style);
                }
            }
            if plane.dir == TOP && complete > 0 {
                for &[x, z] in &model.layers[complete - 1].caps {
                    let p = [i32::from(x), complete as i32 - 1, i32::from(z)];
                    if fraction == 0.
                        || lift(adjacent(p, TOP), surface.size(), fraction) != Some(0.)
                    {
                        let original = surface.get(p);
                        let face = Face {
                            cell: p.map(|a| a as u8),
                            block: if original.anchor == 0 {
                                style.section.unwrap_or(original)
                            } else {
                                original
                            },
                            light: 0.,
                            lift: 0.,
                            ao: [0; 4],
                        };
                        self.paint(frame, plane, &face, style);
                    }
                }
            }
            // Only an unfinished layer can expose sides buried in the baked mesh.
            if fraction > 0. {
                let [w, _, d] = surface.size();
                for z in 0..d {
                    for x in 0..w {
                        let cell = [x, complete as u8, z];
                        let p = cell.map(i32::from);
                        let block = surface.get(p);
                        if block == Block::AIR {
                            continue;
                        }
                        let Some(rise) = lift(p, surface.size(), fraction) else {
                            continue;
                        };
                        let q = adjacent(p, plane.dir);
                        if plane.dir == TOP
                            || surface.get(q) == Block::AIR
                            || lift(q, surface.size(), fraction) != Some(rise)
                        {
                            self.paint(
                                frame,
                                plane,
                                &Face {
                                    cell,
                                    block,
                                    light: 0.,
                                    lift: rise,
                                    ao: [0; 4],
                                },
                                style,
                            );
                        }
                    }
                }
            }
        }
    }

    fn paint(&mut self, frame: &mut Frame, plane: &Plane, face: &Face, style: Style) {
        let anchor = face.block.anchor;
        if anchor > style.cut || f32::from(anchor) > style.built {
            return;
        }
        let cell = face.cell.map(f32::from);
        let p = self
            .projection
            .project(cell)
            .offset(plane.start, 1.)
            .offset(self.projection.steps[1], face.lift);
        // Sample pixel centres on half-open spans. Neighbours meet without
        // outlines or cracks, even when a side is thinner than a pixel.
        let y0 = ((p.y - 0.5).ceil() as i32).max(0);
        let y1 = ((p.y + plane.left.y + plane.right.y - 0.5).ceil() as i32).min(frame.h());
        if y0 >= y1
            || p.x + plane.left.x.max(0.) + plane.right.x.max(0.) <= 0.
            || p.x + plane.left.x.min(0.) + plane.right.x.min(0.) >= self.width as f32
        {
            return;
        }

        let mut ramp = face.block.ramp;
        // Below four pixels across, the lines of an eight-sample tile
        // alias into isolated dots instead of brick courses and mullions.
        let mut texture = face.block.texture.filter(|_| plane.area >= 13.);
        let mut light = plane.sun + face.light;
        if let Some(reveal) = style.reveal {
            let distance = reveal.distance_squared(cell.map(|v| v + 0.5));
            if reveal.radius < 0. || distance > reveal.radius * reveal.radius {
                if anchor > 0 {
                    return;
                }
                ramp = reveal.tint;
                texture = None;
                if face.block.ramp[3] & crate::GLOW != 0 || cell[1] + 1. >= style.built {
                    light = 5.;
                } else if reveal.radius > 0. && distance < (reveal.radius + 1.5).powi(2) {
                    light += 2.5;
                } else if (cell[1] - style.time * 7.).rem_euclid(23.) < 1. {
                    light += 1.;
                }
            }
        }
        if face.block.water {
            let [x, y, z] = face.cell.map(i32::from);
            if plane.dir == TOP {
                let phase = x / 3 + z * 3 - (style.time * 4.) as i32;
                if phase.rem_euclid(7) < 2 {
                    light += 1.5;
                }
            } else {
                // Offset neighbouring currents, so the whitewater moves
                // down the cliff in broken lines rather than diagonally.
                let lane = x + z;
                let speed = 10. + (lane % 3) as f32 * 2.;
                let phase = y + lane * 5 + (style.time * speed) as i32;
                if phase.rem_euclid(11) < 3 {
                    light += 1.25;
                }
            }
        }
        let [a, b, c, d] = plane.corners.map(|i| f32::from(face.ao[i]) * 0.55);
        let width = self.width as usize;
        for y in y0..y1 {
            let dy = y as f32 + 0.5 - p.y;
            let [left, right] = plane.span(dy);
            let lo = ((p.x + left - 0.5).ceil() as i32).max(0);
            let hi = ((p.x + right - 0.5).ceil() as i32).min(self.width);
            if lo >= hi {
                continue;
            }
            let dx = lo as f32 + 0.5 - p.x;
            let mut u = dx * plane.du[0] + dy * plane.du[1];
            let mut v = dx * plane.dv[0] + dy * plane.dv[1];
            let mut depth = p.depth + dx * plane.dz[0] + dy * plane.dz[1];
            let row = frame.row(y);
            let start = y as usize * width;
            let z = &mut self.depth[start..start + width];
            for x in lo..hi {
                let i = x as usize;
                if depth > z[i] {
                    z[i] = depth;
                    let top = a + u * (b - a);
                    let bottom = c + u * (d - c);
                    let mut shade = light - (top + v * (bottom - top));
                    let mut inks = &ramp;
                    if let Some(texture) = texture {
                        let mark = plane.texel(texture, u, v);
                        if matches!(mark, b'x' | b'X' | b'o' | b'O') {
                            inks = &texture.accent;
                        }
                        shade += match mark {
                            b'+' | b'X' => 1.,
                            b'-' | b'o' => -1.,
                            b'=' | b'O' => -2.,
                            _ => 0.,
                        };
                    }
                    // Reserve the ordered pattern for transitions between
                    // shades. Large lit faces should read as solid clusters.
                    let [ox, oy] = self.dither_origin;
                    let threshold = (f32::from(bayer(x - ox, y - oy)) - 7.5) * 0.024;
                    let level = (shade + 0.5 + threshold) as usize;
                    row[i] = inks[level.min(5)];
                }
                u += plane.du[0];
                v += plane.dv[0];
                depth += plane.dz[0];
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::voxel::Grid;
    use std::f32::consts::TAU;

    const CAMERA: Camera = Camera {
        target: [2., 2., 2.],
        centre: [32., 32.],
        scale: 8.,
        yaw: 0.,
        pitch: 0.41,
    };

    fn cube() -> Model {
        let mut grid = Grid::new([4; 3]);
        for x in 0..4 {
            for y in 0..4 {
                for z in 0..4 {
                    grid.set([x, y, z], Block::solid([y as u8 + 1; 6]));
                }
            }
        }
        grid.bake()
    }

    #[test]
    fn a_tall_off_centre_tower_stays_in_frame_after_a_cut_or_turn() {
        let mut grid = Grid::new([50, 40, 50]);
        let stone = Block::solid([1; 6]);
        let occupied = [[2, 0, 0], [5, 39, 49], [47, 13, 48], [48, 0, 1]];
        for cell in occupied {
            grid.set(cell, stone);
        }
        let model = grid.bake();
        for cut in [1, 14, 40] {
            for i in 0..24 {
                let camera = Camera {
                    target: [24.5, 17., 24.5],
                    yaw: i as f32 * TAU / 24.,
                    pitch: 0.3 + i as f32 * 0.04,
                    ..CAMERA
                }
                .framed(&model, cut, [4., 5., 106., 75.]);
                let view = Projection::new(camera);
                for [x, y, z] in occupied {
                    if y >= i32::from(cut) {
                        continue;
                    }
                    for corner in 0..8 {
                        let at = [x + (corner & 1), y + (corner >> 1 & 1), z + (corner >> 2)];
                        let p = view.project(at.map(|n| n as f32));
                        // Allow for the projection's 1/256-pixel lattice.
                        assert!((3.8..106.2).contains(&p.x));
                        assert!((4.8..75.2).contains(&p.y));
                    }
                }
            }
        }
    }

    #[test]
    fn painted_faces_keep_their_world_axes_through_a_turn() {
        let texture = Texture {
            top: [
                b"abcdefgh",
                b"ijklmnop",
                b"qrstuvwx",
                b"yzABCDEF",
                b"GHIJKLMN",
                b"OPQRSTUV",
                b"WXYZ0123",
                b"456789!?",
            ],
            side: [
                b"01234567",
                b"89abcdef",
                b"ghijklmn",
                b"opqrstuv",
                b"wxyzABCD",
                b"EFGHIJKL",
                b"MNOPQRST",
                b"UVWXYZ!?",
            ],
            accent: [0; 6],
        };
        for step in 0..16 {
            let yaw = step as f32 * TAU / 16.;
            let view = Projection::new(Camera { yaw, ..CAMERA });
            for (dir, &[a, b]) in AXES.iter().enumerate() {
                let Some(plane) = Plane::new(&view, dir, 0.) else {
                    continue;
                };
                let mut world = NORMAL[dir].map(|n| n.max(0) as f32);
                world[a] = 0.1875;
                world[b] = 0.6875;
                let point = view.project(world);
                let dx = point.x - view.origin.x - plane.start.x;
                let dy = point.y - view.origin.y - plane.start.y;
                let u = dx * plane.du[0] + dy * plane.du[1];
                let v = dx * plane.dv[0] + dy * plane.dv[1];
                let expected = if dir == TOP {
                    texture.top[5][1]
                } else {
                    texture.side[2][1]
                };
                assert_eq!(
                    plane.texel(&texture, u, v),
                    expected,
                    "face {dir}, yaw {yaw}"
                );
            }
        }
    }

    #[test]
    fn solid_cube_has_no_cracks_at_any_heading() {
        let model = cube();
        let mut frame = Frame::new(64, 64);
        let mut painter = Renderer::default();
        for step in 0..64 {
            let yaw = step as f32 * TAU / 64.;
            frame.clear(0);
            painter.draw(
                &mut frame,
                &model,
                Camera { yaw, ..CAMERA },
                Style::default(),
            );
            assert_ne!(frame.get(32, 32), 0);
            for y in 0..64 {
                let row = frame.row(y);
                if let Some(first) = row.iter().position(|&i| i > 0) {
                    let end = row.iter().rposition(|&i| i > 0).unwrap();
                    assert!(!row[first..=end].contains(&0), "yaw {yaw}, row {y}");
                }
            }
        }
    }

    #[test]
    fn cut_and_construction_reveal_the_same_lower_floor() {
        let model = cube();
        let mut frame = Frame::new(64, 64);
        let mut painter = Renderer::default();
        let overhead = Camera {
            pitch: TAU / 4.,
            ..CAMERA
        };
        for cut in 0..=4 {
            for style in [
                Style {
                    cut,
                    ..Style::default()
                },
                Style {
                    built: f32::from(cut),
                    ..Style::default()
                },
            ] {
                frame.clear(0);
                painter.draw(&mut frame, &model, overhead, style);
                assert_eq!(frame.get(32, 32), cut);
            }
        }
    }

    #[test]
    fn a_single_pixel_float_does_not_change_the_shading() {
        let mut grid = Grid::new([2, 2, 2]);
        let stone = Block::solid([1, 2, 3, 4, 5, 6]);
        grid.set([0, 0, 0], stone);
        grid.set([1, 0, 0], stone);
        grid.set([1, 1, 0], stone);
        let model = grid.bake();
        let mut first = Frame::new(64, 64);
        let mut second = Frame::new(64, 64);
        let mut painter = Renderer::default();
        let mut camera = Camera {
            target: [1., 1., 1.],
            yaw: 0.62,
            ..CAMERA
        };
        painter.draw(&mut first, &model, camera, Style::default());
        camera.centre = [31., 33.];
        painter.draw(&mut second, &model, camera, Style::default());
        for y in 0..63 {
            assert_eq!(first.row(y)[1..], second.row(y + 1)[..63]);
        }
    }

    #[test]
    fn cutting_the_source_removes_the_fall_but_preserves_the_wall() {
        let mut grid = Grid::new([1, 2, 2]);
        grid.set([0, 0, 0], Block::solid([1; 6]));
        grid.set([0, 0, 1], Block::water([2; 6]).hanging(2));
        grid.set([0, 1, 1], Block::water([2; 6]));
        let model = grid.bake();
        let camera = Camera {
            target: [0.5, 0.5, 1.],
            pitch: 0.1,
            ..CAMERA
        };
        let mut frame = Frame::new(64, 64);
        let mut painter = Renderer::default();
        for cut in [2, 1] {
            frame.clear(0);
            painter.draw(
                &mut frame,
                &model,
                camera,
                Style {
                    cut,
                    ..Style::default()
                },
            );
            assert_eq!(frame.get(32, 32), cut);
        }
    }

    #[test]
    fn foreground_can_hide_a_sprite_and_another_sprite_can_cover_it() {
        let model = cube();
        let mut frame = Frame::new(64, 64);
        let mut painter = Renderer::default();
        painter.draw(&mut frame, &model, CAMERA, Style::default());
        let positions = [[2., 2., 1.], [2., 2., 5.]];
        for (i, p) in positions.into_iter().enumerate() {
            let [x, y] = painter.project(p);
            assert_eq!(painter.visible(p), i == 1);
            painter.billboard(&mut frame, p, &[[0, 9, 0]]);
            assert_eq!(frame.get(x, y - 1) == 9, i == 1);
        }
    }
}
