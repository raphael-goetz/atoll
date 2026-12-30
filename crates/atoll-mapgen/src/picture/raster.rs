//! Draw one detail tile at a time. Clip before projection and interpolate
//! reciprocal depth, UV and light in screen space. Keep the nearest sheet
//! of glass or water separately so later tiles can still appear behind it.
mod cards;

pub(crate) use cards::Cards;

use super::{Instant, Picture, PictureCamera, check_time};
use crate::{
    Error, Result, TileId,
    resources::Resources,
    wire::{Detail, Vertex},
};

type Vector = [f32; 3];
fn dot(a: Vector, b: Vector) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn sub(a: Vector, b: Vector) -> Vector {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

pub(super) struct Bounds {
    low: [f64; 3],
    high: [f64; 3],
}
impl Default for Bounds {
    fn default() -> Self {
        Self {
            low: [f64::INFINITY; 3],
            high: [f64::NEG_INFINITY; 3],
        }
    }
}
impl Bounds {
    pub(super) fn add(&mut self, p: [f64; 3]) {
        for (i, v) in p.into_iter().enumerate() {
            self.low[i] = self.low[i].min(v);
            self.high[i] = self.high[i].max(v + 1.);
        }
    }

    fn fit(&self, axes: [Vector; 3], slope: f32, aspect: f32) -> Result<[f64; 3]> {
        if !self.low[0].is_finite() {
            return Err(Error::Camera("no visible blocks in this dimension"));
        }
        let center: [f64; 3] = std::array::from_fn(|i| (self.low[i] + self.high[i]) * 0.5);
        let mut distance = 0_f32;
        // Fit all eight corners, including the ones nearest to the eye.
        for n in 0..8 {
            let corner = std::array::from_fn(|i| {
                let v = if n & (1 << i) == 0 {
                    self.low[i]
                } else {
                    self.high[i]
                };
                (v - center[i]) as f32
            });
            let [x, y, z] = axes.map(|a| dot(a, corner));
            distance = distance.max(x.abs().max(y.abs() * aspect) * 1.06 / (slope * aspect) - z);
        }
        Ok(std::array::from_fn(|i| {
            center[i] - f64::from(axes[2][i] * distance)
        }))
    }
}

#[derive(Default, Clone, Copy)]
struct Pixel {
    depth: f32,
    rgb: [u8; 3],
    sheet: f32,
    rgba: [u8; 4],
}

impl Pixel {
    fn resolve(self, sky: [u8; 3]) -> [u8; 3] {
        let back = if self.depth == 0. { sky } else { self.rgb };
        if self.sheet <= self.depth {
            return back;
        }
        let alpha = u16::from(self.rgba[3]);
        std::array::from_fn(|i| {
            ((alpha * u16::from(self.rgba[i]) + (255 - alpha) * u16::from(back[i]) + 127) / 255)
                as u8
        })
    }
}

pub(super) struct Frame {
    eye: [f64; 3],
    axes: [Vector; 3],
    focal: f32,
    projection: Projection,
    width: usize,
    height: usize,
    scale: usize,
    night: bool,
    pixels: Vec<Pixel>,
    start: Instant,
    work_left: u64,
}

#[derive(Clone, Copy)]
enum Projection {
    Perspective,
    Orthographic { depth_bias: f32 },
}

struct Sprite<'a> {
    pixels: &'a [u8],
    stride: usize,
    rect: [usize; 4],
}

impl Sprite<'_> {
    fn sample(&self, u: f32, v: f32) -> [u8; 4] {
        let [x, y, w, h] = self.rect;
        let wrap = |value: f32, size: usize| {
            let fraction = value - value.floor();
            ((fraction * size as f32) as usize).min(size - 1)
        };
        let offset = ((y + wrap(v, h)) * self.stride + x + wrap(u, w)) * 4;
        let data = &self.pixels[offset..offset + 4];
        [data[0], data[1], data[2], data[3]]
    }
}

#[derive(Default, Clone, Copy)]
struct Point {
    xyz: Vector,
    // u, v and three light multipliers
    attr: [f32; 5],
}

const NEAR: f32 = 0.04;

impl Point {
    fn clip(self, other: Self) -> Self {
        let t = (NEAR - self.xyz[2]) / (other.xyz[2] - self.xyz[2]);
        let mix = |x: f32, y: f32| x + (y - x) * t;
        Self {
            xyz: [
                mix(self.xyz[0], other.xyz[0]),
                mix(self.xyz[1], other.xyz[1]),
                NEAR,
            ],
            attr: std::array::from_fn(|i| mix(self.attr[i], other.attr[i])),
        }
    }
}

// Approximate the game's diffuse face shading for rotated model elements too.
fn diffuse([a, b, c, _]: [Vertex; 4]) -> f32 {
    let [x, y, z] = sub(b.position, a.position);
    let [u, v, w] = sub(c.position, a.position);
    let [i, j, k] = [y * w - z * v, z * u - x * w, x * v - y * u];
    let up = if j >= 0. { 1.0 } else { 0.58 };
    (0.68 * i * i + up * j * j + 0.83 * k * k) / (i * i + j * j + k * k).max(1e-14)
}

fn illumination(v: Vertex, shade: f32, night: bool) -> Vector {
    let sky = f32::from(v.light >> 4) / 15.;
    let lamp = f32::from(v.light & 15) / 15.;
    let moon = if night {
        [0.28, 0.35, 0.54]
    } else {
        [1., 1., 1.]
    };
    // Let the eye adapt to unlit interiors while keeping the saved state
    // of switched lamps. These floors apply in display color space.
    let ambient = if night {
        [0.23, 0.25, 0.32]
    } else {
        [0.64, 0.63, 0.63]
    };
    std::array::from_fn(|i| {
        let daylight = sky * sky * moon[i];
        let warm = lamp * [1.12, 0.94, 0.72][i];
        let light = ambient[i] + (1. - ambient[i]) * (daylight + warm * (1. - daylight));
        f32::from(v.tint[i]) / 255. * shade * light
    })
}

impl Frame {
    pub(super) fn new(view: &Picture, bounds: Bounds, start: Instant) -> Result<Self> {
        let (yaw, pitch) = match view.camera {
            PictureCamera::Position { yaw, pitch, .. } => (yaw, pitch),
            PictureCamera::Corner => (147., 27.),
        };
        let (s, c) = yaw.to_radians().sin_cos();
        let (p, q) = pitch.to_radians().sin_cos();
        let axes = [[-c, 0., -s], [-s * p, q, c * p], [-s * q, -p, c * q]];
        let slope = (view.fov.to_radians() / 2.).tan();
        let eye = match view.camera {
            PictureCamera::Position { eye, .. } => eye,
            PictureCamera::Corner => {
                bounds.fit(axes, slope, view.width as f32 / view.height as f32)?
            }
        };
        // At most six million samples, including four per pixel on common
        // 16:9 sizes. Prevent texture shimmer without blurring magnified pixels.
        let scale = if view.width * view.height <= 1_500_000 {
            2
        } else {
            1
        };
        let width = view.width as usize * scale;
        let height = view.height as usize * scale;
        Ok(Self {
            width,
            height,
            scale,
            axes,
            eye,
            night: view.night,
            start,
            focal: height as f32 * 0.5 / slope,
            projection: Projection::Perspective,
            pixels: vec![Pixel::default(); width * height],
            work_left: 2_000_000_000,
        })
    }

    pub(super) fn distance(&self, tile: &TileId) -> u64 {
        let dx = f64::from(tile.x) * 32. + 16. - self.eye[0];
        let dz = f64::from(tile.z) * 32. + 16. - self.eye[2];
        (dx * dx + dz * dz) as u64
    }

    pub(super) fn draw(&mut self, detail: &Detail, resources: &mut Resources) -> Result<()> {
        Self::draw_views(std::slice::from_mut(self), detail, resources)
    }

    fn draw_views(views: &mut [Self], detail: &Detail, resources: &mut Resources) -> Result<()> {
        let textures: Vec<_> = detail
            .materials
            .iter()
            .map(|m| {
                m.vanilla_path
                    .as_deref()
                    .map(|path| {
                        resources
                            .vanilla_sprite(path, m.id)
                            .ok_or(Error::Resource("the client texture changed"))
                    })
                    .transpose()
            })
            .collect::<Result<_>>()?;
        let sprites: Vec<_> = detail
            .materials
            .iter()
            .zip(&textures)
            .map(|(m, t)| match t {
                Some(texture) => Sprite {
                    pixels: &texture.rgba,
                    stride: texture.width.into(),
                    rect: [0, 0, texture.width.into(), texture.height.into()],
                },
                None => Sprite {
                    pixels: &detail.atlas,
                    stride: detail.size[0].into(),
                    rect: m.rect.map(usize::from),
                },
            })
            .collect();
        for view in views {
            view.draw_faces(detail, &sprites)?;
        }
        Ok(())
    }

    fn draw_faces(&mut self, detail: &Detail, sprites: &[Sprite<'_>]) -> Result<()> {
        let [x, z] = detail.grid.map(|v| f64::from(v) * 32.);
        let offset = [
            (x - self.eye[0]) as f32,
            -self.eye[1] as f32,
            (z - self.eye[2]) as f32,
        ];
        for (pass, faces) in detail.passes.iter().enumerate() {
            for (index, face) in faces.iter().enumerate() {
                if index.is_multiple_of(1024) {
                    check_time(self.start)?;
                }
                let sprite = &sprites[usize::from(face.material)];
                let shade = diffuse(face.vertices);
                let points = face.vertices.map(|v| {
                    let rel = std::array::from_fn(|i| v.position[i] + offset[i]);
                    let [r, g, b] = illumination(v, shade, self.night);
                    Point {
                        xyz: self.axes.map(|a| dot(a, rel)),
                        attr: [v.uv[0], v.uv[1], r, g, b],
                    }
                });
                match self.projection {
                    Projection::Perspective => self.polygon(points, sprite, pass)?,
                    Projection::Orthographic { depth_bias } => {
                        self.orthographic(points, sprite, pass, depth_bias)?;
                    }
                }
            }
        }
        Ok(())
    }

    fn polygon(&mut self, points: [Point; 4], sprite: &Sprite<'_>, pass: usize) -> Result<()> {
        // One clipping plane can add one corner to a convex quad.
        let mut polygon = [Point::default(); 6];
        let mut count = 0;
        let mut previous = points[3];
        for point in points {
            if (point.xyz[2] >= NEAR) != (previous.xyz[2] >= NEAR) {
                polygon[count] = previous.clip(point);
                count += 1;
            }
            if point.xyz[2] >= NEAR {
                polygon[count] = point;
                count += 1;
            }
            previous = point;
        }
        if count < 3 {
            return Ok(());
        }
        for point in &mut polygon[..count] {
            let [x, y, z] = point.xyz;
            let depth = z.recip();
            point.xyz = [
                self.width as f32 * 0.5 + x * self.focal * depth,
                self.height as f32 * 0.5 - y * self.focal * depth,
                depth,
            ];
            point.attr = point.attr.map(|v| v * depth);
        }
        for i in 2..count {
            self.triangle::<true>([polygon[0], polygon[i - 1], polygon[i]], sprite, pass)?;
        }
        Ok(())
    }

    fn triangle<const PERSPECTIVE: bool>(
        &mut self,
        [a, b, c]: [Point; 3],
        sprite: &Sprite<'_>,
        pass: usize,
    ) -> Result<()> {
        let [ax, ay, az] = a.xyz;
        let [bx, by, bz] = b.xyz;
        let [cx, cy, cz] = c.xyz;
        let area = (bx - ax) * (cy - ay) - (cx - ax) * (by - ay);
        if area >= -1e-6 {
            return Ok(());
        }
        let left = ax.min(bx).min(cx) as usize;
        let top = ay.min(by).min(cy) as usize;
        let right = (ax.max(bx).max(cx).ceil() as usize).min(self.width);
        let bottom = (ay.max(by).max(cy).ceil() as usize).min(self.height);
        if left >= right || top >= bottom {
            return Ok(());
        }
        let work = ((right - left) * (bottom - top)) as u64;
        self.work_left = self.work_left.checked_sub(work).ok_or(Error::Budget)?;
        if work > 262144 {
            check_time(self.start)?;
        }
        let inv = area.recip();
        let db = (cy - ay) * inv;
        let dc = (ay - by) * inv;
        for y in top..bottom {
            let dy = y as f32 + 0.5 - ay;
            let offset = y * self.width;
            let row = &mut self.pixels[offset + left..offset + right];
            let ib = dy * (ax - cx) * inv;
            let ic = dy * (bx - ax) * inv;
            for (x, pixel) in (left..right).zip(row) {
                let dx = x as f32 + 0.5 - ax;
                let wb = dx * db + ib;
                let wc = dx * dc + ic;
                let wa = 1. - wb - wc;
                if wa < -0.00001 || wb < -0.00001 || wc < -0.00001 {
                    continue;
                }
                let depth = wa * az + wb * bz + wc * cz;
                // Allow a grass overlay at the same depth as its dirt base.
                if depth < pixel.depth * 0.999999 || (pass == 2 && depth <= pixel.sheet) {
                    continue;
                }
                let z = if PERSPECTIVE { depth.recip() } else { 1. };
                let attr = |i: usize| (wa * a.attr[i] + wb * b.attr[i] + wc * c.attr[i]) * z;
                let [r, g, b, alpha] = sprite.sample(attr(0), attr(1));
                if alpha == 0 || (pass == 1 && alpha < 128) {
                    continue;
                }
                let light = |value: u8, i| (f32::from(value) * attr(i) + 0.5) as u8;
                let [r, g, b] = [light(r, 2), light(g, 3), light(b, 4)];
                if pass == 2 && alpha < 255 {
                    pixel.sheet = depth;
                    pixel.rgba = [r, g, b, alpha];
                } else {
                    pixel.depth = depth;
                    pixel.rgb = [r, g, b];
                }
            }
        }
        Ok(())
    }

    fn sky(&self, y: usize) -> [u8; 3] {
        let (horizon, high) = if self.night {
            ([32., 39., 68.], [6., 10., 26.])
        } else {
            ([195., 222., 251.], [102., 158., 248.])
        };
        let up = (self.height as f32 * 0.5 - y as f32) / self.focal;
        // Even a view from above sees a little blue haze below the horizon.
        let t = (self.axes[2][1] + self.axes[1][1] * up + 0.18)
            .clamp(0., 1.)
            .sqrt();
        std::array::from_fn(|i| (horizon[i] + (high[i] - horizon[i]) * t) as u8)
    }

    pub(super) fn png(self) -> Result<Vec<u8>> {
        let width = self.width / self.scale;
        let height = self.height / self.scale;
        let mut pixels = Vec::with_capacity(width * height * 3);
        for y in (0..self.height).step_by(self.scale) {
            let sky = self.sky(y);
            for x in (0..self.width).step_by(self.scale) {
                let mut sum = [0_u16; 3];
                for j in 0..self.scale {
                    let i = (y + j) * self.width + x;
                    for p in &self.pixels[i..i + self.scale] {
                        let [r, g, b] = p.resolve(sky);
                        sum[0] += u16::from(r);
                        sum[1] += u16::from(g);
                        sum[2] += u16::from(b);
                    }
                }
                pixels.extend(sum.map(|v| (v / (self.scale * self.scale) as u16) as u8));
            }
        }
        drop(self.pixels);
        encode_png(width, height, png::ColorType::Rgb, &pixels)
    }
}

fn encode_png(
    width: usize,
    height: usize,
    color: png::ColorType,
    pixels: &[u8],
) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, width as u32, height as u32);
    encoder.set_color(color);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().map_err(|_| Error::Format)?;
    writer.write_image_data(pixels).map_err(|_| Error::Format)?;
    writer.finish().map_err(|_| Error::Format)?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::{Face, Material, TERRAIN};
    use atoll_store::BlobId;

    #[test]
    fn automatic_camera_includes_near_corners_far_from_the_origin() -> Result<()> {
        let mut options = Picture {
            width: 180,
            height: 320,
            dimension: "minecraft:overworld".into(),
            night: false,
            fov: 50.,
            camera: PictureCamera::Corner,
        };
        let low = [-29_000_000., -18., 25_000_000.];
        let high = [-28_999_917., 101., 25_000_022.];
        for (width, height) in [(180, 320), (320, 180)] {
            options.width = width;
            options.height = height;
            let frame = Frame::new(&options, Bounds { low, high }, Instant::now())?;
            for n in 0..8 {
                let relative = std::array::from_fn(|i| {
                    let coord = if n & (1 << i) == 0 { low[i] } else { high[i] };
                    (coord - frame.eye[i]) as f32
                });
                let [x, y, z] = frame.axes.map(|a| dot(a, relative));
                assert!(z > NEAR);
                assert!(x.abs() * frame.focal / z < frame.width as f32 * 0.5);
                assert!(y.abs() * frame.focal / z < frame.height as f32 * 0.5);
            }
        }
        options.width = 4096;
        options.height = 4096;
        assert!(options.validate().is_err());
        options.width = 100;
        options.fov = f32::NAN;
        assert!(options.validate().is_err());
        Ok(())
    }

    #[test]
    fn clipped_faces_cutouts_and_glass_keep_the_background_visible() -> Result<()> {
        let options = Picture {
            width: 64,
            height: 64,
            dimension: "minecraft:overworld".into(),
            night: false,
            fov: 90.,
            camera: PictureCamera::Position {
                eye: [0., 0., 0.],
                yaw: 180.,
                pitch: 0.,
            },
        };
        let mut frame = Frame::new(&options, Bounds::default(), Instant::now())?;
        let mut resources = Resources::new(None, None, None)?;
        let mut detail = Detail {
            size: [4, 1],
            atlas: vec![255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 0, 0, 0, 0, 255, 128],
            ..Default::default()
        };
        for (x, w) in [(0, 1), (1, 2), (3, 1)] {
            detail.materials.push(Material {
                id: BlobId::digest(&[x as u8]),
                rect: [x, 0, w, 1],
                vanilla_path: None,
                average: [0; 4],
            });
        }
        let face = |material, z, near| Face {
            material,
            placement: TERRAIN,
            vertices: [
                [-1., 1., z, 0., 0.],
                [-1., -1., z, 0., 1.],
                [1., -1., near, 1., 1.],
                [1., 1., near, 1., 0.],
            ]
            .map(|[x, y, z, u, v]| Vertex {
                position: [x, y, z],
                uv: [u, v],
                light: 0xf0,
                tint: [255; 3],
            }),
        };
        detail.passes[0].push(face(0, -2., -2.));
        detail.passes[1].push(face(1, -1., -1.));
        detail.passes[2].push(face(2, -0.5, -0.5));
        frame.draw(&detail, &mut resources)?;
        let left = frame.pixels[64 * 128 + 48].resolve([0; 3]);
        let right = frame.pixels[64 * 128 + 80].resolve([0; 3]);
        assert!(left[0] == 0 && left[1] > 90 && left[2] > 90);
        assert!(right[0] > 90 && right[1] == 0 && right[2] > 90);
        detail.passes = [vec![face(0, -0.3, 0.1)], vec![], vec![]];
        frame.draw(&detail, &mut resources)?;
        let front = frame.pixels[64 * 128 + 48].resolve([0; 3]);
        assert!(front[0] > 100 && front[1] == 0 && front[2] == 0);
        Ok(())
    }

    #[test]
    fn moonlight_does_not_extinguish_lamps() {
        let vertex = |light| Vertex {
            position: [0.; 3],
            uv: [0.; 2],
            tint: [255; 3],
            light,
        };
        let day = illumination(vertex(0xf0), 1., false);
        let night = illumination(vertex(0xf0), 1., true);
        let lamp = illumination(vertex(0x0f), 1., true);
        let room = illumination(vertex(0x00), 1., false);
        assert!(room[0] > 0.5 && room[0] < day[0]);
        assert!(
            night[2] > night[0] && day[0] > night[0] && lamp[0] > night[0] && lamp[0] > lamp[2]
        );
    }
}
