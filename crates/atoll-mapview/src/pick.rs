//! Mesh picking in tile-local space. Surface samples never produce a block.

use glam::DVec3;

use crate::atlas::Atlas;
pub use crate::camera::Ray;
use crate::tile::{Detail, Face, TERRAIN, Tile, TileId};

/// A visible terrain intersection. Decoration triangles can obscure a block,
/// but their display positions are never treated as terrain coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Hit {
    /// Block containing the point immediately inside the terrain face.
    pub block: [i32; 3],
    /// World intersection, retaining sub-block precision.
    pub point: [f64; 3],
    /// Outward normal from the face winding.
    pub normal: [f64; 3],
    /// Distance from the ray origin in blocks.
    pub distance: f64,
}

/// Pick against a complete set of detail meshes. For streaming views use
/// [pick_complete] to prevent picking through pending or evicted tiles.
pub fn pick<'a>(
    ray: Ray,
    tiles: impl IntoIterator<Item = &'a Tile>,
    clip: Option<f64>,
) -> Option<Hit> {
    pick_complete(ray, tiles, clip, [])
}

/// Intersect the actual ATMD triangles, with the same height and alpha tests
/// as the renderer. Refuse a hit behind the footprint of any missing detail
/// tile in the selected report. An absent report entry denotes empty space.
pub fn pick_complete<'a>(
    ray: Ray,
    tiles: impl IntoIterator<Item = &'a Tile>,
    clip: Option<f64>,
    missing: impl IntoIterator<Item = TileId>,
) -> Option<Hit> {
    pick_with_atlas(ray, tiles, clip, missing, None)
}

/// Pick with the authorized report's sprite alpha. Use the same atlas as
/// the rendered meshes, including for cursor-centered zoom.
pub fn pick_with_atlas<'a>(
    ray: Ray,
    tiles: impl IntoIterator<Item = &'a Tile>,
    clip: Option<f64>,
    missing: impl IntoIterator<Item = TileId>,
    atlas: Option<&Atlas>,
) -> Option<Hit> {
    let origin = DVec3::from(ray.origin);
    let direction = DVec3::from(ray.direction).try_normalize()?;
    let mut best = f64::INFINITY;
    let mut hit = None;
    for tile in tiles {
        let Tile::Detail(d) = tile else { continue };
        let offset = DVec3::from(tile.origin());
        let local = origin - offset;
        if let Some([min, max]) = d.bounds
            && !intersects(local, direction, vector(min), vector(max), best)
        {
            continue;
        }
        for (pass, faces) in d.passes.iter().enumerate() {
            for face in faces {
                for corners in [[0, 1, 2], [0, 2, 3]] {
                    let [a, b, c] = corners.map(|i| vector(face.vertices[i].position));
                    let Some([distance, u, v]) = triangle(local, direction, a, b, c) else {
                        continue;
                    };
                    // A visible decoration can cover terrain at equal depth.
                    if distance > best || (distance == best && face.placement == TERRAIN) {
                        continue;
                    }
                    let point = local + distance * direction;
                    if clip.is_some_and(|y| point.y > y)
                        || !visible(d, pass, face, corners, u, v, atlas)
                    {
                        continue;
                    }
                    best = distance;
                    hit = None;
                    if face.placement != TERRAIN {
                        continue;
                    }
                    let normal = (b - a).cross(c - a).normalize();
                    // Bias toward the triangle interior at shared edges, then
                    // into the solid side of the face before flooring. Do this
                    // locally so far-away negative coordinates retain precision.
                    let inside = point.lerp((a + b + c) / 3., 1e-7) - normal * 1e-5;
                    let block = (inside.floor() + offset).to_array();
                    if block
                        .iter()
                        .all(|v| (f64::from(i32::MIN)..=f64::from(i32::MAX)).contains(v))
                    {
                        hit = Some(Hit {
                            block: block.map(|v| v as i32),
                            point: (point + offset).to_array(),
                            normal: normal.to_array(),
                            distance,
                        });
                    }
                }
            }
        }
    }
    let hit = hit?;
    for id in missing {
        if id.level != 0 {
            continue;
        }
        let local = origin - DVec3::from(id.origin());
        let min = DVec3::new(0., f64::NEG_INFINITY, 0.);
        let max = DVec3::new(32., clip.unwrap_or(f64::INFINITY), 32.);
        if intersects(local, direction, min, max, hit.distance) {
            return None;
        }
    }
    Some(hit)
}

fn vector(p: [f32; 3]) -> DVec3 {
    DVec3::from(p.map(f64::from))
}

// Ray/box slab test. Parallel rays on a flat face avoid 0 * infinity.
fn intersects(origin: DVec3, dir: DVec3, min: DVec3, max: DVec3, end: f64) -> bool {
    let mut near: f64 = 0.;
    let mut far = end;
    for axis in 0..3 {
        if dir[axis] == 0. {
            if origin[axis] < min[axis] || origin[axis] > max[axis] {
                return false;
            }
        } else {
            let a = (min[axis] - origin[axis]) / dir[axis];
            let b = (max[axis] - origin[axis]) / dir[axis];
            near = near.max(a.min(b));
            far = far.min(a.max(b));
            if near > far {
                return false;
            }
        }
    }
    true
}

// Möller–Trumbore with both windings. The barycentrics also locate the texel.
fn triangle(origin: DVec3, dir: DVec3, a: DVec3, b: DVec3, c: DVec3) -> Option<[f64; 3]> {
    let ab = b - a;
    let ac = c - a;
    let p = dir.cross(ac);
    let det = ab.dot(p);
    if det.abs() < 1e-12 {
        return None;
    }
    let t = origin - a;
    let u = t.dot(p) / det;
    if !(0. ..=1.).contains(&u) {
        return None;
    }
    let q = t.cross(ab);
    let v = dir.dot(q) / det;
    let distance = ac.dot(q) / det;
    (v >= 0. && u + v <= 1. && distance > 1e-7).then_some([distance, u, v])
}

fn visible(
    d: &Detail,
    pass: usize,
    face: &Face,
    corners: [usize; 3],
    u: f64,
    v: f64,
    atlas: Option<&Atlas>,
) -> bool {
    if pass == 0 {
        return true;
    }
    let Some(sprite) = d.materials.get(usize::from(face.material)) else {
        return false;
    };
    let uv = [0, 1].map(|i| {
        let [a, b, c] = corners.map(|j| f64::from(face.vertices[j].uv[i]));
        (a * (1. - u - v) + b * u + c * v).rem_euclid(1.)
    });
    let alpha = if sprite.vanilla_path.is_some() {
        // A swatch has only mean coverage. Sparse nonempty cutouts remain
        // visible in the offline view or when an ID was not in this report.
        let Some(alpha) = atlas.and_then(|atlas| atlas.alpha(&sprite.id, uv)) else {
            return sprite.average[3] != 0;
        };
        alpha
    } else {
        let [x, y] = [0, 1].map(|i| {
            usize::from(sprite.rect[i]) + (uv[i] * f64::from(sprite.rect[i + 2])) as usize
        });
        d.atlas
            .get(4 * (y * usize::from(d.size[0]) + x) + 3)
            .copied()
            .unwrap_or(0)
    };
    if pass == 1 { alpha >= 128 } else { alpha != 0 }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::camera::{Camera, Mode};
    use crate::tile::{Material, OCCUPIED, Sample, Surface, Vertex};

    fn floor(y: f32) -> Face {
        Face {
            material: 0,
            placement: TERRAIN,
            vertices: [[0., y, 0.], [0., y, 1.], [1., y, 1.], [1., y, 0.]].map(|position| Vertex {
                position,
                ..Vertex::default()
            }),
        }
    }

    fn down() -> Ray {
        Ray {
            origin: [-31.5, 20., 0.5],
            direction: [0., -1., 0.],
        }
    }

    #[test]
    fn near_clipped_face_cannot_hide_a_visible_pick_in_flight() {
        let camera = Camera {
            mode: Mode::Fly,
            target: [-31.5, 4.01, 0.5],
            distance: 1.,
            pitch: 90.,
            ..Camera::default()
        };
        let tile = Tile::Detail(Detail {
            grid: [-1, 0],
            passes: [vec![floor(5.), floor(0.)], vec![], vec![]],
            ..Detail::default()
        });
        assert!(camera.project([-31.5, 5., 0.5], 1.).is_none());
        let hit = pick(camera.ray([0.5; 2], 1.), [&tile], None).unwrap();
        assert_eq!(hit.block, [-32, -1, 0]);
    }

    #[test]
    fn sparse_cutout_swatches_keep_nonzero_coverage_only() {
        for (alpha, block_y) in [(0, -1), (1, 4), (127, 4), (255, 4)] {
            let tile = Tile::Detail(Detail {
                grid: [-1, 0],
                passes: [vec![floor(0.)], vec![floor(5.)], vec![]],
                materials: vec![Material {
                    id: String::new(),
                    rect: [0; 4],
                    average: [75, 120, 45, alpha],
                    vanilla_path: Some("assets/minecraft/textures/block/grass.png".into()),
                }],
                ..Detail::default()
            });
            assert_eq!(pick(down(), [&tile], None).unwrap().block[1], block_y);
        }
    }

    #[test]
    fn atlas_cutouts_expose_only_the_background_under_the_hole()
    -> Result<(), crate::atlas::AtlasError> {
        let (atlas, id) = crate::atlas::tests::fixture([2, 1], &[0, 0, 0, 127, 0, 0, 0, 128])?;
        let mut leaves = floor(5.);
        for v in &mut leaves.vertices {
            v.uv = [v.position[0], v.position[2]];
        }
        let tile = Tile::Detail(Detail {
            grid: [-1, 0],
            passes: [vec![floor(0.)], vec![leaves], vec![]],
            materials: vec![Material {
                id,
                rect: [0; 4],
                average: [75, 120, 45, 128],
                vanilla_path: Some("assets/test/textures/block/leaves.png".into()),
            }],
            ..Detail::default()
        });
        for (x, expected) in [(-31.75, -1), (-31.25, 4)] {
            let mut ray = down();
            ray.origin[0] = x;
            assert_eq!(pick(ray, [&tile], None).unwrap().block[1], 4);
            assert_eq!(
                pick_with_atlas(ray, [&tile], None, [], Some(&atlas))
                    .unwrap()
                    .block[1],
                expected
            );
        }
        Ok(())
    }

    #[test]
    fn clipped_bridge_reveals_exact_cave_below() {
        let tile = Tile::Detail(Detail {
            grid: [-1, 0],
            passes: [vec![floor(-2.), floor(12.)], vec![], vec![]],
            bounds: Some([[0., -2., 0.], [1., 12., 1.]]),
            ..Detail::default()
        });
        assert_eq!(pick(down(), [&tile], None).unwrap().block, [-32, 11, 0]);
        let cave = pick(down(), [&tile], Some(11.)).unwrap();
        assert_eq!(cave.block, [-32, -3, 0]);
        assert_eq!(cave.normal, [0., 1., 0.]);
        assert_eq!(cave.point, [-31.5, -2., 0.5]);
        assert!(pick(down(), [&tile], Some(-3.)).is_none());
    }

    #[test]
    fn coarse_foreground_never_authorizes_a_position() {
        let surface = Tile::Surface(Surface {
            grid: [0, 0],
            level: 1,
            samples: vec![Sample {
                flags: OCCUPIED,
                rgba: [255; 4],
                height: 10.,
                light: 240,
            }],
        });
        let ray = Ray {
            origin: [32.5, 32., 0.5],
            direction: [-1., -1., 0.],
        };
        assert!(pick(ray, [&surface], None).is_none());
        let tile = Tile::Detail(Detail {
            passes: [vec![floor(0.)], vec![], vec![]],
            ..Detail::default()
        });
        assert_eq!(pick(ray, [&tile], None).unwrap().block, [0, -1, 0]);
        let missing = TileId {
            level: 0,
            x: 1,
            z: 0,
        };
        assert!(pick_complete(ray, [&surface, &tile], None, [missing]).is_none());
        assert!(pick_complete(ray, [&tile], Some(20.), [missing]).is_some());
    }

    #[test]
    fn a_flush_decoration_blocks_picks_only_on_visible_pixels() {
        for (alpha, selectable) in [(127, true), (128, false)] {
            let mut mat = floor(0.);
            mat.placement = 0;
            let tile = Tile::Detail(Detail {
                grid: [-1, 0],
                passes: [vec![floor(0.)], vec![mat], vec![]],
                placements: vec!["mat".into()],
                materials: vec![Material {
                    id: String::new(),
                    rect: [0, 0, 1, 1],
                    vanilla_path: None,
                    average: [255; 4],
                }],
                atlas: vec![255, 255, 255, alpha],
                size: [1, 1],
                ..Detail::default()
            });
            assert_eq!(pick(down(), [&tile], None).is_some(), selectable);
        }
    }

    #[test]
    fn transparent_pixels_and_decorations_are_not_blocks() {
        let mut detail = Detail {
            grid: [-1, 0],
            passes: [vec![floor(0.)], vec![floor(5.)], vec![]],
            materials: vec![Material {
                id: String::new(),
                rect: [0, 0, 1, 1],
                vanilla_path: None,
                average: [255; 4],
            }],
            atlas: vec![255, 255, 255, 0],
            size: [1, 1],
            ..Detail::default()
        };
        let query = |d: Detail| {
            let tile = Tile::Detail(d);
            let result = pick(down(), [&tile], None);
            let Tile::Detail(d) = tile else {
                unreachable!()
            };
            (result, d)
        };
        let (hit, d) = query(detail);
        assert_eq!(hit.unwrap().block[1], -1);
        detail = d;
        detail.atlas[3] = 127;
        let (hit, mut detail) = query(detail);
        assert_eq!(hit.unwrap().block[1], -1);
        detail.atlas[3] = 128;
        let (hit, mut d) = query(detail);
        assert_eq!(hit.unwrap().block[1], 4);
        d.passes[1][0].placement = 0;
        assert!(query(d).0.is_none());
    }
}
