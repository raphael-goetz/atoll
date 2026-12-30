//! Sample the four cells touching each vertex on the exposed side of a face.
//! Neighbouring full faces see the same light at their shared corners.
use super::{Cell, Pass, Quad, STRIDE};

#[derive(Clone, Copy)]
pub(super) struct Shade {
    pub light: u8,
    ambient: u8,
}

impl Shade {
    pub(super) fn flat(light: u8) -> Self {
        Self {
            light,
            ambient: 255,
        }
    }

    pub(super) fn tint(self, tint: [u8; 3]) -> [u8; 3] {
        tint.map(|v| ((u16::from(v) * u16::from(self.ambient) + 127) / 255) as u8)
    }
}

fn corner(light: u8, emitted: u8, cells: [&Cell<'_>; 3]) -> Shade {
    let [a, b, diagonal] = cells.map(|cell| cell.model.as_ref().is_some_and(|m| m.occludes));
    // Two solid sides meet in a closed corner. Never let a lamp behind
    // their diagonal shine through the crack.
    let blocked = [a, b, diagonal || (a && b)];
    let mut sky = u16::from(light >> 4);
    let mut block = u16::from(light & 15);
    let mut count = 1_u16;
    for (sample, hidden) in cells.into_iter().zip(blocked) {
        if sample.present && !hidden {
            sky += u16::from(sample.stored_light >> 4);
            block += u16::from(sample.stored_light & 15);
            count += 1;
        }
    }
    let mean = |sum: u16| ((sum + count / 2) / count) as u8;
    let shade = blocked.into_iter().filter(|v| *v).count();
    Shade {
        light: mean(sky) << 4 | mean(block).max(emitted),
        ambient: [255, 222, 189, 156][shade],
    }
}

pub(super) fn corners(
    layers: [&[Cell<'_>]; 3],
    index: usize,
    quad: &Quad,
    light: u8,
) -> [Shade; 4] {
    let Some(normal) = quad.cull else {
        return [Shade::flat(light); 4];
    };
    let emitted = layers[1][index].light & 15;
    if emitted == 15 || quad.pass == Pass::Translucent {
        return [Shade::flat(light); 4];
    }
    let [a, b] = match normal {
        [_, 0, 0] => [1, 2],
        [0, _, 0] => [0, 2],
        _ => [0, 1],
    };
    quad.positions.map(|point| {
        let at = |i: i8, j: i8| {
            let mut delta = normal;
            delta[a] = i;
            delta[b] = j;
            let [x, y, z] = delta;
            // The one-block apron and the two adjacent layers contain all
            // eight neighbours, including corners shared by four tiles.
            let offset = isize::from(x) + STRIDE as isize * isize::from(z);
            &layers[(1 + y) as usize][index.wrapping_add_signed(offset)]
        };
        let i = if point[a] < 0.5 { -1 } else { 1 };
        let j = if point[b] < 0.5 { -1 } else { 1 };
        corner(light, emitted, [at(i, 0), at(0, j), at(i, j)])
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::resources;

    #[test]
    fn two_walls_shade_the_corner_and_hide_a_diagonal_lamp() {
        let wall = Cell {
            model: Some(std::sync::Arc::new(resources::Model {
                quads: Vec::new(),
                occludes: true,
                diagnostic: None,
                digest: atoll_store::BlobId::digest(b"wall"),
            })),
            present: true,
            ..Cell::default()
        };
        let lamp = Cell {
            present: true,
            stored_light: 0x0f,
            ..Cell::default()
        };
        let sky = Cell {
            present: true,
            stored_light: 0xf0,
            ..Cell::default()
        };
        let open = corner(0xf0, 0, [&sky, &sky, &sky]);
        let edge = corner(0xf0, 0, [&wall, &sky, &sky]);
        let enclosed = corner(0xf0, 0, [&wall, &wall, &lamp]);
        assert_eq!(enclosed.light, 0xf0);
        assert_eq!(open.tint([128, 32, 255]), [128, 32, 255]);
        assert!(enclosed.ambient < edge.ambient && edge.ambient < open.ambient);
        assert_eq!(corner(0xf0, 0, [&sky, &sky, &lamp]).light, 0xb4);
    }

    #[test]
    fn equal_light_at_a_shared_vertex_including_the_tile_corner() {
        let mut layer: Vec<_> = (0..STRIDE * STRIDE)
            .map(|_| Cell {
                present: true,
                ..Cell::default()
            })
            .collect();
        let index = STRIDE + 1;
        layer[index].stored_light = 0xf0;
        layer[index - 1].stored_light = 0xd2;
        layer[index - STRIDE].stored_light = 0xb4;
        layer[0].stored_light = 0x96;
        let model = resources::fallback();
        let top = model
            .quads
            .iter()
            .find(|q| q.cull == Some([0, 1, 0]))
            .unwrap();
        let shades = corners([layer.as_slice(); 3], index, top, 0xf0);
        assert_eq!(shades[0].light, 0xc3);
        assert_eq!(
            corner(0x96, 0, [&layer[1], &layer[STRIDE], &layer[index]]).light,
            shades[0].light
        );
    }
}
