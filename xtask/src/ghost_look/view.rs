//! Orthographic proof of the actual boxes and UVs, without a client or GPU.
use super::{
    art::*,
    ghost,
    model::{
        Cuboid, Model,
        Side::{self, *},
    },
    props,
};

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
struct View {
    img: Image,
    depth: Vec<f64>,
    camera: Camera,
    night: bool,
}

impl View {
    fn face(&mut self, corners: [V; 3], part: &Cuboid, side: Side, light: f64) {
        let Some((texture, [u0, v0, u1, v1])) = part.face(side) else {
            return;
        };
        let [cx, cy, _] = part.centre();
        let (sin, cos) = part.angle.to_radians().sin_cos();
        let [[x, y, z], a, b] = corners.map(|[x, y, z]| {
            self.camera.project([
                cx + cos * (x - cx) - sin * (y - cy),
                cy + sin * (x - cx) + cos * (y - cy),
                z,
            ])
        });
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
                // A mirrored face starts just inside the right edge.
                let column = (u * f64::from((u1 - u0).abs())) as i32;
                let tx = if u0 < u1 {
                    u0 + column
                } else {
                    u0 - 1 - column
                };
                let texel = texture.pixel(tx, v0 + (v * f64::from(v1 - v0)) as i32);
                if texel[3] != 0 {
                    *old = distance;
                    self.img.set(i, j, mix(rgb(0x040810), texel, light));
                }
            }
        }
    }

    fn draw(&mut self, model: &Model) {
        for part in &model.cubes {
            // Rotate the sight line into the local frame of the rotated box.
            let (sin, cos) = part.angle.to_radians().sin_cos();
            let [dx, dy, nz] = self.camera.near;
            let (nx, ny) = (cos * dx + sin * dy, cos * dy - sin * dx);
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
            self.face(
                side,
                part,
                if nx > 0. { East } else { West },
                (0.64_f64 * ambient).max(glow),
            );
            self.face(
                front,
                part,
                if nz > 0. { South } else { North },
                (0.91_f64 * ambient).max(glow),
            );
            let brightness = if ny > 0. { ambient } else { ambient * 0.52 };
            self.face(
                cap,
                part,
                if ny > 0. { Up } else { Down },
                brightness.max(glow),
            );
        }
    }
}

pub(super) fn item(model: &Model, key: &str, size: i32) -> Image {
    let ([pitch, yaw, roll], [x, y, _], scale) = props::inventory(key);
    let zoom = f64::from(size) / 16. * scale;
    let mut camera = Camera::new(size, f64::from(yaw - 180), f64::from(pitch), [8.; 3], zoom);
    camera.roll(roll);
    // The GUI translation is in screen units, after scaling and rotation.
    for i in 0..3 {
        camera.centre[i] -= (x * camera.right[i] - y * camera.down[i]) / scale;
    }
    camera.render(model, false)
}

// Follow the head display transform. The origin of the item is its centre,
// the viewer is level with the midpoint of a 32-unit player.
pub(super) fn worn(model: &Model, size: i32, yaw: f64, zoom: f64, night: bool) -> Image {
    let scale = 0.625 * ghost::HEAD_SCALE;
    let centre = 8. + (16. - 28. - 0.625 * ghost::HEAD_Y) / scale;
    Camera::new(size, yaw, 0., [8., centre, 8.], zoom * scale).render(model, night)
}

// Compare the projected sizes on a 900-pixel-high view with 70° vertical FOV.
// The dark proof approximates the emission floor independently of the client.
pub(super) fn distances(model: &Model) -> Image {
    let apparent = |blocks: f64| {
        let zoom = 450. / (35_f64.to_radians().tan() * blocks * 16.);
        worn(model, (zoom * 40.).round() as i32, 0., zoom, true)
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

// Leave space above the fist for the top of the sickle.
pub(super) const HAND_ZOOM: i32 = 6;

// Orthographic grip checks. First-person views include a 45-degree arm
// turn. Third-person views look across the fist from either side.
pub(super) fn held(model: &Model, key: &str, first: bool, left: bool) -> Image {
    let grip = props::grip(key, first, left);
    let sign = if left { -1. } else { 1. };
    let yaw = if first { 180. + 45. * sign } else { 55. * sign };
    let mut camera = Camera::new(
        240,
        yaw + f64::from(grip.yaw),
        12.,
        grip.pivot,
        f64::from(HAND_ZOOM) * grip.scale,
    );
    camera.roll(grip.roll);
    camera.render(model, false)
}

impl Camera {
    fn roll(&mut self, angle: i32) {
        let (s, c) = f64::from(angle).to_radians().sin_cos();
        for axis in [&mut self.right, &mut self.down, &mut self.near] {
            let [x, y, z] = *axis;
            *axis = [c * x + s * y, c * y - s * x, z];
        }
    }

    fn new(size: i32, yaw: f64, pitch: f64, centre: V, zoom: f64) -> Self {
        let (sy, cy) = yaw.to_radians().sin_cos();
        let (sp, cp) = pitch.to_radians().sin_cos();
        Self {
            right: [-cy, 0., -sy],
            down: [sy * sp, -cp, -cy * sp],
            near: [sy * cp, sp, -cy * cp],
            centre,
            size: f64::from(size),
            zoom,
        }
    }

    fn render(self, model: &Model, night: bool) -> Image {
        let size = self.size as i32;
        let mut view = View {
            img: Image::draw(size, size, |_, _| [0; 4]),
            depth: vec![f64::NEG_INFINITY; (size * size) as usize],
            camera: self,
            night,
        };
        view.draw(model);
        view.img
    }
}
