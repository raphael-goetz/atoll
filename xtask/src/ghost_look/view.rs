//! Orthographic proof of the actual boxes and UVs, without a client or GPU.
use super::{art::*, model::Model};

type V = [f64; 3];

struct Camera {
    right: V,
    down: V,
    near: V,
    centre: V,
    zoom: f64,
    size: f64,
}

fn dot(a: V, b: V) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

impl Camera {
    fn project(&self, p: V) -> V {
        let q = std::array::from_fn(|i| (p[i] - self.centre[i]) * self.zoom);
        [
            dot(q, self.right) + self.size / 2.,
            dot(q, self.down) + self.size / 2.,
            dot(q, self.near),
        ]
    }
}

// One potentially visible face per axis. The first point is its UV origin.
// Invert the projected UV basis once per face, then depth-test the samples.
struct View<'a> {
    img: Image,
    depth: Vec<f64>,
    texture: &'a Image,
    camera: Camera,
    night: bool,
}

impl View<'_> {
    fn face(&mut self, corners: [V; 3], tile: usize, light: f64) {
        let [[x, y, z], a, b] = corners.map(|p| self.camera.project(p));
        let (ax, ay, bx, by) = (a[0] - x, a[1] - y, b[0] - x, b[1] - y);
        let det = ax * by - ay * bx;
        if det.abs() < 0.001 {
            return;
        }
        let size = self.img.w;
        let left = (x + ax.min(0.) + bx.min(0.)).floor().max(0.) as i32;
        let top = (y + ay.min(0.) + by.min(0.)).floor().max(0.) as i32;
        let right = (x + ax.max(0.) + bx.max(0.)).ceil() as i32;
        let bottom = (y + ay.max(0.) + by.max(0.)).ceil() as i32;
        let width = self.texture.w / 4;
        for j in top..bottom.min(size) {
            for i in left..right.min(size) {
                let (dx, dy) = (i as f64 + 0.5 - x, j as f64 + 0.5 - y);
                let u = (dx * by - dy * bx) / det;
                let v = (dy * ax - dx * ay) / det;
                if !(0.0..1.).contains(&u) || !(0.0..1.).contains(&v) {
                    continue;
                }
                let distance = z + u * (a[2] - z) + v * (b[2] - z);
                let old = &mut self.depth[(j * size + i) as usize];
                if *old >= distance {
                    continue;
                }
                *old = distance;
                let texel = self.texture.at(
                    tile as i32 % 4 * width + (u * width as f64) as i32,
                    tile as i32 / 4 * width + (v * width as f64) as i32,
                );
                self.img.set(i, j, mix(rgb(0x040810), texel, light));
            }
        }
    }

    fn draw(&mut self, model: &Model) {
        for part in &model.cubes {
            let near = self.camera.near;
            let [nx, ny, nz] = part.turn.map_or(near, |turn| turn.vector(near, true));
            let world = |face: [V; 3]| part.turn.map_or(face, |turn| face.map(|p| turn.point(p)));
            let [x, y, z] = part.from;
            let [a, b, c] = part.to;
            let side = if nx > 0. {
                [[a, b, c], [a, b, z], [a, y, c]]
            } else {
                [[x, b, z], [x, b, c], [x, y, z]]
            };
            let front = if nz > 0. {
                [[x, b, c], [a, b, c], [x, y, c]]
            } else {
                [[a, b, z], [x, b, z], [a, y, z]]
            };
            let cap = if ny > 0. {
                [[x, b, z], [a, b, z], [x, b, c]]
            } else {
                [[x, y, c], [a, y, c], [x, y, z]]
            };
            let glow = f64::from(part.light) / 15.;
            let ambient = if self.night { 0.12 } else { 1. };
            self.face(world(side), part.tile, (0.64_f64 * ambient).max(glow));
            self.face(world(front), part.tile, (0.91_f64 * ambient).max(glow));
            let brightness = if ny > 0. { ambient } else { ambient * 0.52 };
            self.face(world(cap), part.tile, brightness.max(glow));
        }
    }
}

pub(super) fn render(model: &Model, texture: &Image, size: i32, yaw: f64, ghost: bool) -> Image {
    proof(model, texture, size, yaw, ghost, false)
}

// Compare the projected sizes on a 900-pixel-high view with 70° vertical FOV.
// The dark proof approximates the emission floor independently of the client.
pub(super) fn distances(model: &Model, texture: &Image) -> Image {
    let apparent = |blocks: f64| {
        let px = 450. / (35_f64.to_radians().tan() * blocks);
        proof(
            model,
            texture,
            (px * 37. / 16.).round() as i32,
            0.,
            true,
            true,
        )
    };
    let near = apparent(3.);
    let far = apparent(20.);
    Image::draw(near.w + 300, near.h, |x, y| {
        let (tile, mid) = if x < near.w {
            (&near, near.w / 2)
        } else {
            (&far, near.w + 150)
        };
        let p = tile.at(x - mid + tile.w / 2, y - (near.h - tile.h) / 2);
        if p[3] == 0 { rgb(0x040810) } else { p }
    })
}

fn proof(model: &Model, texture: &Image, size: i32, yaw: f64, ghost: bool, night: bool) -> Image {
    let (sy, cy) = yaw.to_radians().sin_cos();
    let (sp, cp) = (if ghost { 0.064_f64 } else { 0.19_f64 }).sin_cos();
    let camera = Camera {
        right: [-cy, 0., -sy],
        down: [sy * sp, -cp, -cy * sp],
        near: [sy * cp, sp, -cy * cp],
        centre: if ghost { [8., 0., 7.] } else { [8., 8., 8.] },
        size: size as f64,
        zoom: size as f64 / if ghost { 37. } else { 20. },
    };
    let mut view = View {
        img: Image::draw(size, size, |x, y| {
            if night {
                return rgb(0x040810);
            }
            let u = x as f64 / size as f64 - 0.5;
            let v = y as f64 / size as f64;
            let haze = (1. - (u * 1.65).hypot((v - 0.4) * 1.3)).max(0.);
            let ground = mix(rgb(0x070810), rgb(0x22363b), haze + grain(x, y) * 0.024);
            let shadow = 1. - (u * 3.0).hypot((v - 0.949) * 29.);
            mix(ground, rgb(0x010209), shadow)
        }),
        depth: vec![f64::NEG_INFINITY; (size * size) as usize],
        texture,
        camera,
        night,
    };
    view.draw(model);
    view.img
}
