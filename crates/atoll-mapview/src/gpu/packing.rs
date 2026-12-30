//! Explicit little-endian packing avoids native struct padding and unsafe casts.

use super::{Translucent, View};
use crate::{
    atlas::Atlas,
    tile::{Detail, Face, Material, OCCUPIED, Surface},
};
use glam::Vec3;

pub(super) fn sky(view: View, real: bool) -> [f32; 3] {
    if real {
        return if view.night {
            [0.09, 0.11, 0.20]
        } else {
            [0.66, 0.81, 0.98]
        };
    }
    if view.light {
        [0.83, 0.88, 0.97]
    } else {
        [0.17, 0.16, 0.25]
    }
}

pub(super) fn uniforms(
    view: View,
    origin: [f64; 3],
    level: u8,
    mask: u64,
    srgb: bool,
    real: bool,
) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(super::UNIFORMS);
    for n in view.matrix.into_iter().flatten() {
        bytes.extend(n.to_le_bytes());
    }
    for (world, eye) in origin.into_iter().zip(view.eye) {
        bytes.extend(((world - eye) as f32).to_le_bytes());
    }
    bytes.extend(view.clip.to_le_bytes());
    for c in sky(view, real) {
        bytes.extend(c.to_le_bytes());
    }
    bytes.extend(view.fog.max(1.).to_le_bytes());
    let stride = (1_u32 << level.saturating_sub(1)) as f32;
    let side = match level {
        0 => 0.,
        1 => 8.,
        _ => 2.,
    };
    let lighting = if real { f32::from(view.night) } else { -1. };
    for n in [stride, side, f32::from(srgb), lighting] {
        bytes.extend(n.to_le_bytes());
    }
    bytes.extend(mask.to_le_bytes());
    bytes.extend([0; 8]);
    bytes
}

fn illumination(light: u8) -> f32 {
    0.36 + 0.64 * f32::from((light >> 4).max(light & 15)) / 15.
}

pub(super) fn cells(surface: &Surface, data: &mut Vec<u8>, real: bool) {
    for z in 0..256 {
        for x in 0..256 {
            let i = z * 257 + x;
            let sample = surface.samples[i];
            if sample.flags & OCCUPIED == 0 {
                continue;
            }
            data.extend((x as u16).to_le_bytes());
            data.extend((z as u16).to_le_bytes());
            // Use the shared apron where present. At a hole, end the
            // occupied cell at its own height instead of diving to Y=0.
            for offset in [0, 257, 258, 1] {
                let neighbor = surface.samples[i + offset];
                let height = if neighbor.flags & OCCUPIED == 0 {
                    sample.height
                } else {
                    neighbor.height
                };
                data.extend(height.to_le_bytes());
            }
            if real {
                data.extend(&sample.rgba[..3]);
                data.push(sample.light);
            } else {
                for c in &sample.rgba[..3] {
                    data.push((f32::from(*c) * illumination(sample.light)).round() as u8);
                }
                data.push(255);
            }
        }
    }
}

// Resolve each ID once per tile. The high bit selects the report texture.
// The original sprite dimensions also tell the shader if it was transposed.
pub(super) fn rectangles(tile: &Detail, atlas: &Atlas) -> Vec<[u16; 4]> {
    tile.materials
        .iter()
        .map(|m| {
            if m.vanilla_path.is_none() {
                return m.rect;
            }
            match atlas.rect(&m.id) {
                Some([x, y, w, h]) => [x | 0x8000, y, w, h],
                None => [u16::from(m.average[3]), 0, 0, 0],
            }
        })
        .collect()
}

fn face(
    data: &mut Vec<u8>,
    face: &Face,
    material: &Material,
    shared: Option<[u16; 4]>,
) -> [f32; 3] {
    let [a, b, c, d] = face.vertices.each_ref().map(|v| Vec3::from(v.position));
    let normal = (b - a).cross(c - a).normalize_or_zero();
    let shade = if shared.is_some() {
        let up = if normal.y >= 0. { 1. } else { 0.58 };
        (normal * normal).dot(Vec3::new(0.68, up, 0.83))
    } else {
        0.79 + normal.dot(Vec3::new(-0.09, 0.17, -0.07))
    };
    let rect = shared.unwrap_or(material.rect);
    let swatch = if rect[2] == 0 {
        material.average
    } else {
        [255; 4]
    };
    for vertex in &face.vertices {
        for n in vertex.position.into_iter().chain(vertex.uv) {
            data.extend(n.to_le_bytes());
        }
        let multiplier = if shared.is_some() {
            shade
        } else {
            shade * illumination(vertex.light)
        } / 255.;
        for (tint, color) in vertex.tint.into_iter().zip(swatch) {
            data.push((f32::from(tint) * f32::from(color) * multiplier).round() as u8);
        }
        // Keep both light channels in the existing vertex stride. The shader
        // applies illumination before interpolation, without a mesh re-upload.
        data.push(if shared.is_some() {
            vertex.light
        } else {
            swatch[3]
        });
        for n in rect {
            data.extend(n.to_le_bytes());
        }
    }
    ((a + b + c + d) * 0.25).to_array()
}

pub(super) fn indices(data: &mut Vec<u8>, first: u32) {
    for i in [0, 1, 2, 0, 2, 3] {
        data.extend((first + i).to_le_bytes());
    }
}

// A batch can cross either pass boundary, or start late in the third pass.
// Keep absolute vertex indices so no base-vertex feature is needed on WebGL2.
pub(super) fn batch(
    tile: &Detail,
    offset: usize,
    count: usize,
    translucent: &mut Vec<Translucent>,
    rectangles: Option<&[[u16; 4]]>,
) -> (Vec<u8>, Vec<u8>) {
    let mut vertices = Vec::with_capacity(count * super::QUAD);
    let mut elements = Vec::with_capacity(count * super::INDICES);
    let mut base = 0;
    for (pass, faces) in tile.passes.iter().enumerate() {
        let start = offset.saturating_sub(base).min(faces.len());
        let end = (offset + count).saturating_sub(base).min(faces.len());
        for (i, quad) in faces[start..end].iter().enumerate() {
            let first = ((base + start + i) * 4) as u32;
            let slot = usize::from(quad.material);
            let center = face(
                &mut vertices,
                quad,
                &tile.materials[slot],
                rectangles.map(|r| r[slot]),
            );
            indices(&mut elements, first);
            if pass == 2 {
                translucent.push(Translucent {
                    first,
                    center,
                    depth: 0.,
                });
            }
        }
        base += faces.len();
    }
    (vertices, elements)
}

pub(super) fn sort(faces: &mut [Translucent], axis: Vec3) {
    for f in faces.iter_mut() {
        f.depth = Vec3::from(f.center).dot(axis);
    }
    faces.sort_unstable_by(|a, b| b.depth.total_cmp(&a.depth).then(a.first.cmp(&b.first)));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gpu::{CELL, INDICES, QUAD, UNIFORMS, bytes};
    use crate::tile::{Sample, TERRAIN, Tile, Vertex};

    #[test]
    fn relative_origin_and_high_child_mask_keep_precision() {
        let view = View {
            eye: [29_999_999.875, 100., 1.],
            matrix: [[0.; 4]; 4],
            clip: 48.,
            fog: 1024.,
            light: false,
            night: false,
        };
        let data = uniforms(view, [30_000_000., 0., 0.], 1, 1 << 63, false, false);
        assert_eq!(data.len(), UNIFORMS);
        assert_eq!(&data[64..68], &0.125_f32.to_le_bytes());
        assert_eq!(&data[76..80], &48_f32.to_le_bytes());
        assert_eq!(data[119], 128);
        assert_eq!(&data[108..112], &(-1_f32).to_le_bytes());
        for night in [false, true] {
            let data = uniforms(View { night, ..view }, [0.; 3], 0, 0, false, true);
            assert_eq!(&data[108..112], &f32::from(night).to_le_bytes());
        }
    }

    #[test]
    fn isolated_cell_and_apron_do_not_fill_holes() {
        let mut surface = Surface {
            level: 2,
            grid: [0; 2],
            samples: vec![
                Sample {
                    rgba: [255; 4],
                    height: 0.,
                    light: 240,
                    flags: 1
                };
                257 * 257
            ],
        };
        surface.samples[255].flags = OCCUPIED;
        surface.samples[255].height = 40.;
        surface.samples[256].flags = OCCUPIED;
        surface.samples[256].height = 45.;
        let mut data = Vec::new();
        cells(&surface, &mut data, false);
        assert_eq!(data.len(), CELL);
        assert_eq!(&data[8..12], &40_f32.to_le_bytes());
        assert_eq!(&data[16..20], &45_f32.to_le_bytes());
        // A surface uses a placeholder index buffer and a 1×1 texture.
        assert_eq!(bytes(&Tile::Surface(surface)), CELL + 4 + 4 + UNIFORMS);
    }

    #[test]
    fn real_mesh_keeps_light_channels_and_selects_only_matching_references()
    -> Result<(), crate::atlas::AtlasError> {
        let (atlas, id) = crate::atlas::tests::fixture([2, 1], &[50; 8])?;
        let quad = Face {
            material: 0,
            placement: TERRAIN,
            vertices: [[0., 0., 0.], [0., 0., 1.], [1., 0., 1.], [1., 0., 0.]].map(|position| {
                Vertex {
                    position,
                    tint: [80, 140, 212],
                    light: 0x3e,
                    ..Vertex::default()
                }
            }),
        };
        let original = |id| Material {
            id,
            rect: [0; 4],
            average: [45; 4],
            vanilla_path: Some("assets/test/textures/block/brick.png".into()),
        };
        let tile = Detail {
            passes: [vec![quad], vec![], vec![]],
            materials: vec![
                original(id.clone()),
                original("missing".into()),
                Material {
                    id,
                    rect: [8, 2, 16, 16],
                    average: [0; 4],
                    vanilla_path: None,
                },
            ],
            ..Detail::default()
        };
        let rects = rectangles(&tile, &atlas);
        assert_eq!(rects, [[0x8000, 0, 2, 1], [45, 0, 0, 0], [8, 2, 16, 16]]);
        let (vertices, _) = batch(&tile, 0, 1, &mut Vec::new(), Some(&rects));
        assert_eq!(vertices.len(), QUAD);
        for v in vertices.as_chunks::<32>().0 {
            assert_eq!(&v[20..24], &[80, 140, 212, 0x3e]);
            assert_eq!(&v[24..32], &[0, 128, 0, 0, 2, 0, 1, 0]);
        }
        Ok(())
    }

    #[test]
    fn material_and_index_layouts_match_vertex_attributes() {
        let vertex = Vertex {
            position: [1., 0., 0.],
            uv: [0., 1.],
            tint: [255; 3],
            light: 240,
        };
        let quad = Face {
            material: 0,
            placement: TERRAIN,
            vertices: [vertex; 4],
        };
        let material = Material {
            id: String::new(),
            rect: [0; 4],
            average: [150, 100, 25, 127],
            vanilla_path: None,
        };
        let mut data = Vec::new();
        face(&mut data, &quad, &material, None);
        assert_eq!(data.len(), QUAD);
        assert_eq!(data[23], 127);
        assert!(data[20] > data[21]);
        let mut faces = [3., 9.].map(|z| Translucent {
            center: [0., 0., z],
            first: z as u32,
            depth: 0.,
        });
        sort(&mut faces, Vec3::Z);
        data.clear();
        indices(&mut data, faces[0].first);
        assert_eq!(data.len(), INDICES);
        assert_eq!(data[0], 9);
        sort(&mut faces, Vec3::NEG_Z);
        assert_eq!(faces[0].first, 3);

        let tile = Detail {
            passes: [vec![quad.clone(); 2], vec![quad.clone()], vec![quad; 2]],
            materials: vec![material],
            ..Default::default()
        };
        let mut transparent = Vec::new();
        let (vertices, elements) = batch(&tile, 1, 3, &mut transparent, None);
        assert_eq!(vertices.len(), 3 * QUAD);
        assert_eq!(elements.len(), 3 * INDICES);
        assert_eq!(elements[0], 4);
        assert_eq!(elements[INDICES], 8);
        assert_eq!(transparent[0].first, 12);
        let (_, tail) = batch(&tile, 4, 1, &mut transparent, None);
        assert_eq!(tail[0], 16);
        assert_eq!(transparent.len(), 2);
        assert_eq!(
            bytes(&Tile::Detail(tile)),
            5 * (QUAD + INDICES) + 2 * size_of::<Translucent>() + 4 + UNIFORMS
        );
    }
}
