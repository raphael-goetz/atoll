use super::Block;

type Cell = [i32; 3];

/// A small, editable volume. All coordinates refer to the lower corner of a block.
pub struct Grid {
    size: [u8; 3],
    blocks: Vec<Block>,
    lamps: Vec<Lamp>,
}

struct Lamp {
    at: [f32; 3],
    reach_squared: f32,
}

/// A reusable mesh. Store faces by height and orientation so a section
/// needs neither a new mesh nor a scan through the whole volume.
pub struct Model {
    pub(super) grid: Grid,
    pub(super) layers: Vec<Layer>,
}

#[derive(Default)]
pub(super) struct Layer {
    pub faces: [Vec<Face>; 5],
    // Extremal X coordinates, Z and support height. These row boxes
    // project to the same bounds as all their individual blocks.
    pub rows: Vec<[u8; 4]>,
    // Buried tops become visible only on the cut plane.
    pub caps: Vec<[u8; 2]>,
}

pub(super) struct Face {
    pub cell: [u8; 3],
    pub block: Block,
    pub light: f32,
    pub lift: f32,
    pub ao: [u8; 4],
}

pub(super) const TOP: usize = 0;
pub(super) const NORMAL: [Cell; 5] = [[0, 1, 0], [1, 0, 0], [-1, 0, 0], [0, 0, 1], [0, 0, -1]];
// Each face uses the two positive in-plane axes, also for the AO corners.
pub(super) const AXES: [[usize; 2]; 5] = [[0, 2], [2, 1], [2, 1], [0, 1], [0, 1]];

pub(super) fn adjacent(p: Cell, dir: usize) -> Cell {
    std::array::from_fn(|i| p[i] + NORMAL[dir][i])
}

// A ripple with a little stagger builds the nearest blocks in a layer
// together. Use the same threshold for the sides and the caps underneath.
pub(super) fn order([x, y, z]: Cell, size: [u8; 3]) -> f32 {
    let x_distance = (2 * x + 1 - i32::from(size[0])).abs();
    let z_distance = (2 * z + 1 - i32::from(size[2])).abs();
    let salt = (x * 37 + z * 101 + x * z * 7 + y * 13) & 31;
    0.56 * (x_distance + z_distance) as f32 / (f32::from(size[0]) + f32::from(size[2]))
        + salt as f32 * 0.007
}

/// Arrival is staggered, but the last block always lands before the
/// next course begins. The cut cap underneath remains until contact.
pub(super) fn lift(p: Cell, size: [u8; 3], progress: f32) -> Option<f32> {
    let age = progress - order(p, size);
    if age < 0. {
        return None;
    }
    let t = (age / 0.22).min(1.);
    // Ease the drop distance near the ceiling so even the last roof
    // tile can land inside a camera framed on the finished model.
    let headroom = f32::from(size[1]) - p[1] as f32;
    Some((0.55 * headroom).min(4.) * (1. - t * t))
}

impl Grid {
    /// Allocate an empty volume with dimensions [width, height, depth].
    pub fn new(size: [u8; 3]) -> Self {
        let count = size.into_iter().map(usize::from).product();
        Self {
            size,
            blocks: vec![Block::AIR; count],
            lamps: vec![],
        }
    }

    /// The original dimensions.
    pub fn size(&self) -> [u8; 3] {
        self.size
    }

    fn index(&self, [x, y, z]: Cell) -> Option<usize> {
        let [w, h, d] = self.size.map(i32::from);
        if (0..w).contains(&x) && (0..h).contains(&y) && (0..d).contains(&z) {
            Some(((y * d + z) * w + x) as usize)
        } else {
            None
        }
    }

    /// Paint one block. Outside writes are clipped.
    pub fn set(&mut self, p: Cell, block: Block) {
        if let Some(i) = self.index(p) {
            self.blocks[i] = block;
        }
    }

    /// Read one block, or air outside the grid.
    pub fn get(&self, p: Cell) -> Block {
        self.index(p).map_or(Block::AIR, |i| self.blocks[i])
    }

    /// Add a light in block units. Its falloff is baked into exposed faces.
    pub fn lamp(&mut self, at: [f32; 3], radius: f32) {
        if radius > 0. {
            self.lamps.push(Lamp {
                at,
                reach_squared: radius * radius,
            });
        }
    }

    /// Precompute the surface, contact shadows and lamp illumination.
    pub fn bake(self) -> Model {
        let [w, h, d] = self.size.map(i32::from);
        let mut layers = Vec::with_capacity(h as usize);
        for y in 0..h {
            let mut layer = Layer::default();
            for z in 0..d {
                let mut first = w;
                let mut end = 0;
                let mut anchor = 0;
                for x in 0..w {
                    let p = [x, y, z];
                    let block = self.get(p);
                    if block == Block::AIR {
                        continue;
                    }
                    if anchor != block.anchor && first < end {
                        layer.rows.push([first as u8, end as u8, z as u8, anchor]);
                        first = x;
                    }
                    anchor = block.anchor;
                    first = first.min(x);
                    end = x + 1;
                    for (dir, faces) in layer.faces.iter_mut().enumerate() {
                        let neighbour = self.get(adjacent(p, dir));
                        // Keep the wall behind a suspended detail. Its
                        // support might be absent in a section view.
                        if neighbour == Block::AIR || neighbour.anchor > block.anchor {
                            faces.push(self.face(p, dir, block));
                        } else if dir == TOP {
                            layer.caps.push([x as u8, z as u8]);
                        }
                    }
                }
                if first < end {
                    layer.rows.push([first as u8, end as u8, z as u8, anchor]);
                }
            }
            layers.push(layer);
        }
        Model { grid: self, layers }
    }

    fn face(&self, p: Cell, dir: usize, block: Block) -> Face {
        let [u, v] = AXES[dir];
        let outside = adjacent(p, dir);
        let ao = std::array::from_fn(|i| {
            let mut a = outside;
            let mut b = outside;
            a[u] += if i & 1 == 0 { -1 } else { 1 };
            b[v] += if i & 2 == 0 { -1 } else { 1 };
            let mut corner = a;
            corner[v] = b[v];
            let sides = u8::from(self.get(a) != Block::AIR) + u8::from(self.get(b) != Block::AIR);
            if sides == 2 {
                3
            } else {
                sides + u8::from(self.get(corner) != Block::AIR)
            }
        });
        let centre: [f32; 3] =
            std::array::from_fn(|i| p[i] as f32 + 0.5 + NORMAL[dir][i] as f32 * 0.5);
        let mut light: f32 = 0.;
        for lamp in &self.lamps {
            let [x, y, z] = std::array::from_fn(|i| lamp.at[i] - centre[i]);
            let distance = x * x + y * y + z * z;
            if distance < lamp.reach_squared {
                let [nx, ny, nz] = NORMAL[dir].map(|n| n as f32);
                if x * nx + y * ny + z * nz >= 0. {
                    let power = 1. - distance / lamp.reach_squared;
                    light = light.max(1.9 * power * power);
                }
            }
        }
        Face {
            cell: p.map(|a| a as u8),
            block,
            light,
            lift: 0.,
            ao,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const ROCK: Block = Block::solid([1, 2, 3, 4, 5, 6]);

    #[test]
    fn each_drop_accelerates_and_lands_before_the_next_course() {
        let size = [64, 48, 64];
        for p in [[0, 0, 0], [31, 12, 32], [63, 47, 63]] {
            let start = order(p, size);
            assert_eq!(lift(p, size, start - 0.01), None);
            let rise = lift(p, size, start).unwrap();
            assert!(rise > 0. && rise <= 4.);
            let halfway = lift(p, size, start + 0.11).unwrap();
            assert!((halfway / rise - 0.75).abs() < 0.001);
            assert_eq!(lift(p, size, 1.), Some(0.));
        }
    }

    #[test]
    fn buried_faces_only_exist_as_cut_caps() {
        let mut grid = Grid::new([2, 2, 2]);
        grid.blocks.fill(ROCK);
        grid.set([-1, 0, 0], Block::AIR);
        let model = grid.bake();
        let lower = &model.layers[0];
        assert_eq!(lower.caps.len(), 4);
        assert!(lower.faces[TOP].is_empty());
        assert_eq!(lower.faces[1].len(), 2);
        assert_eq!(model.layers[1].faces[TOP].len(), 4);
        assert!(model.grid.get([1, 2, 0]) == Block::AIR);
    }

    #[test]
    fn inside_corner_is_darker_and_lamp_reaches_only_nearby_faces() {
        let mut grid = Grid::new([3, 3, 3]);
        grid.set([0, 1, 1], ROCK);
        grid.set([1, 1, 0], ROCK);
        grid.lamp([1.5, 2., 1.5], 2.);
        let face = grid.face([1, 0, 1], TOP, ROCK);
        assert_eq!(face.ao, [3, 1, 1, 0]);
        assert!(face.light > 1.);
        assert_eq!(grid.face([1, 0, 1], 2, ROCK).light, 0.);
    }
}
