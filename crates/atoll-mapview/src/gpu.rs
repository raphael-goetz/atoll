//! WebGPU and WebGL2 rendering of verified tiles.
//!
//! Reserve [bytes] in addition to the decoded tile before starting an upload.
//! Keep drawing the parent until all of a child's upload has completed.

use crate::tile::{OCCUPIED, Tile};

#[cfg(any(test, target_arch = "wasm32"))]
mod packing;
#[cfg(target_arch = "wasm32")]
mod render;
#[cfg(any(test, target_arch = "wasm32"))]
mod shader;
#[cfg(target_arch = "wasm32")]
pub use render::{GpuError, Mesh, Renderer, Upload};

/// Camera and palette for one frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct View {
    /// World coordinates of the eye, subtracted before reducing to f32.
    pub eye: [f64; 3],
    /// Column-major view-projection matrix acting on eye-relative positions.
    pub matrix: [[f32; 4]; 4],
    /// Maximum visible world Y. Use positive infinity for no clipping.
    pub clip: f32,
    /// Distance at which terrain blends fully into the sky.
    pub fog: f32,
    /// Follow Studio's light palette.
    pub light: bool,
    /// Dim the sky independently of lamp light for reports with a shared atlas.
    pub night: bool,
}

const UNIFORMS: usize = 128;
// Packing and translucent reordering use this space at different times.
pub(crate) const UPLOAD_BYTES: usize = 2 << 20;
const CELL: usize = 24;
const QUAD: usize = 4 * 32;
const INDICES: usize = 6 * 4;

struct Layout {
    vertices: usize,
    indices: usize,
    atlas: [u32; 2],
    translucent: usize,
}

impl Layout {
    fn new(tile: &Tile) -> Self {
        match tile {
            Tile::Detail(detail) => {
                let quads = detail.passes.iter().map(Vec::len).sum::<usize>();
                Self {
                    vertices: QUAD * quads,
                    indices: INDICES * quads,
                    atlas: if detail.atlas.is_empty() {
                        [1; 2]
                    } else {
                        detail.size.map(u32::from)
                    },
                    translucent: detail.passes[2].len(),
                }
            }
            Tile::Surface(surface) => {
                // One 24-byte instance per occupied core cell. The extra row
                // and column supply edge heights without adding terrain.
                let cells = surface
                    .samples
                    .as_chunks::<257>()
                    .0
                    .iter()
                    .take(256)
                    .flat_map(|row| &row[..256])
                    .filter(|s| s.flags & OCCUPIED != 0)
                    .count();
                Self {
                    vertices: CELL * cells,
                    indices: 0,
                    atlas: [1; 2],
                    translucent: 0,
                }
            }
        }
    }
}

/// Retained bytes for vertex, index, uniform and atlas storage, including the
/// CPU copy of translucent sort keys. Does not include the decoded tile.
pub fn bytes(tile: &Tile) -> usize {
    let layout = Layout::new(tile);
    layout.vertices.max(4)
        + layout.indices.max(4)
        + layout.atlas[0] as usize * layout.atlas[1] as usize * 4
        + layout.translucent * size_of::<Translucent>()
        + UNIFORMS
}

// Keep just the center and the base vertex for depth sorting. Rewriting
// indices on camera rotation leaves all textured vertices resident.
#[cfg_attr(not(any(test, target_arch = "wasm32")), allow(dead_code))]
struct Translucent {
    center: [f32; 3],
    first: u32,
    depth: f32,
}
