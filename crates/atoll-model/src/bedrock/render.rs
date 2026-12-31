//! Orthographic inventory thumbnails. Read the actual exported geometry and
//! texture back so the icon follows the same transforms and UVs as the item.

use std::collections::BTreeMap;

use serde::Deserialize;

use super::{BakeError, Baked, Direction, Point, atlas::Image, invalid};
use crate::rig::Affine;

#[derive(Deserialize)]
struct Bone {
    name: String,
    parent: Option<String>,
    pivot: Point,
    #[serde(default)]
    rotation: Point,
    #[serde(default)]
    cubes: Vec<Cube>,
}

#[derive(Deserialize)]
struct Cube {
    origin: Point,
    size: Point,
    #[serde(default)]
    pivot: Point,
    #[serde(default)]
    rotation: Point,
    uv: BTreeMap<Direction, Uv>,
}

#[derive(Deserialize)]
struct Uv {
    uv: [f64; 2],
    uv_size: [f64; 2],
    #[serde(default)]
    uv_rotation: u16,
}

fn sub(a: Point, b: Point) -> Point {
    std::array::from_fn(|i| a[i] - b[i])
}

fn about([x, y, z]: Point, [pitch, yaw, roll]: Point) -> Affine {
    let center = [-x, y, z];
    Affine::trs(center, [-pitch, -yaw, roll], [1.; 3]).compose(Affine {
        translation: center.map(|v| -v),
        ..Affine::IDENTITY
    })
}

struct Face<'a> {
    // The top left, top right and bottom left corners span a parallelogram
    // even after projection, so there is no seam along the diagonal.
    corners: [Point; 3],
    uv: Uv,
    image: &'a Image,
    // None selects the light stored in the texel's alpha channel.
    light: Option<u8>,
}

fn corners([x, y, z]: Point, [a, b, c]: Point, side: Direction) -> [Point; 3] {
    match side {
        Direction::North => [[a, b, z], [x, b, z], [a, y, z]],
        Direction::South => [[x, b, c], [a, b, c], [x, y, c]],
        Direction::East => [[a, b, c], [a, b, z], [a, y, c]],
        Direction::West => [[x, b, z], [x, b, c], [x, y, z]],
        Direction::Up => [[x, b, z], [a, b, z], [x, b, c]],
        Direction::Down => [[x, y, c], [a, y, c], [x, y, z]],
    }
}

impl Baked {
    fn faces<'a>(&self, image: &'a Image) -> Result<Vec<Face<'a>>, BakeError> {
        let bad = || invalid("/bones", "Could not draw the Bedrock item");
        let bones = Vec::<Bone>::deserialize(&self.geometry["minecraft:geometry"][0]["bones"])
            .map_err(|_| bad())?;
        let mut frames = BTreeMap::<String, Affine>::new();
        let mut faces = Vec::new();
        for bone in bones {
            let parent = match bone.parent {
                Some(name) => *frames.get(&name).ok_or_else(bad)?,
                None => Affine::IDENTITY,
            };
            let world = parent.compose(about(bone.pivot, bone.rotation));
            frames.insert(bone.name, world);
            for cube in bone.cubes {
                let [x, y, z] = cube.origin;
                let [w, h, d] = cube.size;
                let transform = world.compose(about(cube.pivot, cube.rotation));
                for (side, mut uv) in cube.uv {
                    if matches!(side, Direction::Up | Direction::Down) {
                        for i in 0..2 {
                            uv.uv[i] += uv.uv_size[i];
                            uv.uv_size[i] *= -1.;
                        }
                    }
                    faces.push(Face {
                        corners: corners([-x - w, y, z], [-x, y + h, z + d], side)
                            .map(|p| transform.transform_point(p)),
                        uv,
                        image,
                        light: (!self.emissive).then_some(0),
                    });
                }
            }
        }
        Ok(faces)
    }

    /// Draw a transparent 32 by 32 inventory PNG from this model's rest pose.
    pub fn icon(&self) -> Result<Vec<u8>, BakeError> {
        let image = Image::decode(&self.texture)?;
        let faces = self.faces(&image)?;
        let camera = view([25., 225., 0.], [0.; 3], [1.; 3]);
        render(&faces, 32, camera, None).encode()
    }

    /// Honor an explicit Java `display.gui` in the same 32-pixel thumbnail.
    /// Translation is in model units and rotation in degrees. The 16-unit
    /// frame is fixed, so related items can share a scale and pivot.
    pub fn icon_transformed(
        &self,
        rotation: [f64; 3],
        translation: [f64; 3],
        scale: [f64; 3],
    ) -> Result<Vec<u8>, BakeError> {
        if !super::finite(rotation) || !super::finite(translation) || !super::finite(scale) {
            return Err(invalid("/display/gui", "Invalid inventory transform"));
        }
        let image = Image::decode(&self.texture)?;
        let faces = self.faces(&image)?;
        let camera = view(rotation, translation, scale).compose(Affine {
            translation: [0., -8., 0.],
            ..Affine::IDENTITY
        });
        render(&faces, 32, camera, Some(2.)).encode()
    }
}

// Java's display transform acts on a centered item. In column-vector
// notation the order is T × Rx × Ry × Rz × S.
fn view([x, y, z]: Point, translation: Point, scale: Point) -> Affine {
    Affine::trs(translation, [x, 0., 0.], [1.; 3])
        .compose(Affine::trs([0.; 3], [0., y, 0.], [1.; 3]))
        .compose(Affine::trs([0.; 3], [0., 0., z], scale))
}

impl Face<'_> {
    fn shade(&self) -> f64 {
        let [a, b, c] = self.corners;
        let [x, y, z] = sub(b, a);
        let [u, v, w] = sub(c, a);
        let n = [z * v - y * w, x * w - z * u, y * u - x * v];
        let length = n.into_iter().map(|x| x * x).sum::<f64>().sqrt();
        let illumination = (0.25 * n[0] + 0.9 * n[1] - 0.35 * n[2]) / length;
        0.53 + 0.47 * illumination.clamp(0., 1.)
    }

    fn sample(&self, s: f64, t: f64, shade: f64) -> Option<[u8; 4]> {
        let coords = match self.uv.uv_rotation {
            90 => [t, 1. - s],
            180 => [1. - s, 1. - t],
            270 => [1. - t, s],
            _ => [s, t],
        };
        let [x, y] = std::array::from_fn(|i| {
            let max = [self.image.width, self.image.height][i] - 1;
            let uv = self.uv.uv[i] + coords[i] * self.uv.uv_size[i];
            (uv.floor() as u32).min(max) as usize
        });
        let index = 4 * (y * self.image.width as usize + x);
        let color = &self.image.pixels[index..index + 4];
        if color[3] == 0 || (self.light.is_some() && color[3] < 128) {
            return None;
        }
        let light = self
            .light
            .unwrap_or_else(|| ((u16::from(255 - color[3]) * 15 + 127) / 254) as u8);
        let brightness = shade.max(f64::from(light) / 15.);
        let rgb = |i: usize| (f64::from(color[i]) * brightness).round() as u8;
        Some([rgb(0), rgb(1), rgb(2), 255])
    }
}

fn render(faces: &[Face<'_>], side: u32, camera: Affine, pixels_per_unit: Option<f64>) -> Image {
    let view = |p| {
        let [x, y, z] = camera.transform_point(p);
        [x, -y, z]
    };
    let half = f64::from(side) * 0.5;
    let (center, scale) = if let Some(scale) = pixels_per_unit {
        ([0.; 2], scale)
    } else {
        let mut lo = [f64::INFINITY; 2];
        let mut hi = [f64::NEG_INFINITY; 2];
        for face in faces {
            let [a, b, c] = face.corners.map(view);
            for i in 0..2 {
                let d = b[i] + c[i] - a[i];
                lo[i] = lo[i].min(a[i]).min(b[i]).min(c[i]).min(d);
                hi[i] = hi[i].max(a[i]).max(b[i]).max(c[i]).max(d);
            }
        }
        let span = (hi[0] - lo[0]).max(hi[1] - lo[1]).max(1e-6);
        (
            std::array::from_fn(|i| (lo[i] + hi[i]) * 0.5),
            (f64::from(side) - 2.) / span,
        )
    };
    let edge = side as usize;
    let mut pixels = vec![0; edge * edge * 4];
    let mut depth = vec![f64::NEG_INFINITY; edge * edge];
    for face in faces {
        let [a, b, c] = face.corners.map(|p| {
            let [x, y, z] = view(p);
            [
                (x - center[0]) * scale + half,
                (y - center[1]) * scale + half,
                z,
            ]
        });
        let (u, v) = (sub(b, a), sub(c, a));
        let area = u[0] * v[1] - u[1] * v[0];
        if area <= 1e-10 {
            continue;
        }
        let range = |i: usize| {
            let d = b[i] + c[i] - a[i];
            let start = a[i].min(b[i]).min(c[i]).min(d).floor() as usize;
            let end = a[i].max(b[i]).max(c[i]).max(d).ceil() as usize;
            start..edge.min(end)
        };
        let shade = face.shade();
        for y in range(1) {
            for x in range(0) {
                let (dx, dy) = (x as f64 + 0.5 - a[0], y as f64 + 0.5 - a[1]);
                let s = (dx * v[1] - dy * v[0]) / area;
                let t = (dy * u[0] - dx * u[1]) / area;
                let z = a[2] + s * u[2] + t * v[2];
                let i = y * edge + x;
                if z >= depth[i]
                    && (0.0..=1.).contains(&s)
                    && (0.0..=1.).contains(&t)
                    && let Some(pixel) = face.sample(s, t, shade)
                {
                    pixels[4 * i..4 * i + 4].copy_from_slice(&pixel);
                    depth[i] = z;
                }
            }
        }
    }
    Image {
        width: side,
        height: side,
        pixels,
    }
}

#[cfg(test)]
mod tests;
