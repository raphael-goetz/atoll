//! Ghost House, a playable estate built from a seed. North is decreasing Z.
//! [generate] returns a normal [Platform] for [crate::MapStore::stage_platform].
//!
//! Every marker is a place to stand. For fixtures, the objective with the
//! same ID names the actual block. Exit regions and the ordered `lobby_camera`
//! path are in the same gameplay document.

mod floors;
mod forecourt;
mod foundation;
mod furniture;
mod garden;
mod lights;
mod markers;
mod shell;
mod stairs;
mod wear;

#[cfg(test)]
mod tests;

use crate::{Cuboid, MapMetadata, Platform};
pub use forecourt::forecourt;

type Point = [i32; 3];
type State = &'static str;

const AIR: State = "minecraft:air";
const MIN: Point = [-40, 59, -40];
const MAX: Point = [39, 99, 39];
const SIDE: usize = 80;

/// Build the same blocks, markers and spawn list for the same seed. No
/// filesystem, registry, engine or resource pack is needed to draw the plan.
pub fn generate(seed: u64) -> Platform {
    let mut b = Build::new(seed);
    foundation::build(&mut b);
    garden::build(&mut b);
    shell::build(&mut b);
    floors::build(&mut b);
    stairs::build(&mut b);
    furniture::build(&mut b);
    wear::age(&mut b);
    lights::build(&mut b);
    markers::place(&mut b);
    b.finish([0, 64, 13])
}

// Draw into one bounded volume. Later stages can cut openings in
// earlier walls. Only the final non-air runs enter the snapshot.
struct Build {
    seed: u64,
    depth: usize,
    grid: Vec<State>,
    metadata: MapMetadata,
    fixtures: std::collections::BTreeMap<State, usize>,
}

impl Build {
    fn new(seed: u64) -> Self {
        Self::through(seed, MAX[2])
    }

    // The lobby continues beyond the south gate, in the same coordinates.
    fn through(seed: u64, front: i32) -> Self {
        let depth = (front - MIN[2] + 1) as usize;
        Self {
            seed,
            depth,
            grid: vec![AIR; SIDE * depth * (MAX[1] - MIN[1] + 1) as usize],
            metadata: MapMetadata::default(),
            fixtures: Default::default(),
        }
    }

    fn index(&self, [x, y, z]: Point) -> usize {
        assert!(
            (MIN[0]..=MAX[0]).contains(&x)
                && (MIN[1]..=MAX[1]).contains(&y)
                && ((z - MIN[2]) as usize) < self.depth,
            "outside the estate at {x},{y},{z}"
        );
        ((y - MIN[1]) as usize * self.depth + (z - MIN[2]) as usize) * SIDE + (x - MIN[0]) as usize
    }

    fn get(&self, p: Point) -> State {
        self.grid[self.index(p)]
    }

    fn set(&mut self, p: Point, block: State) {
        let i = self.index(p);
        self.grid[i] = block;
    }

    fn fill(&mut self, min: Point, max: Point, block: State) {
        let [left, bottom, back] = min;
        let [right, top, front] = max;
        for y in bottom..=top {
            for z in back..=front {
                let row = self.index([left, y, z])..=self.index([right, y, z]);
                self.grid[row].fill(block);
            }
        }
    }

    // Independent rolls at each anchor keep a changed room from rearranging
    // the rest of the house. Explicit byte order also fixes the result on WASM.
    fn pick(&self, p: Point, salt: u64, count: u32) -> u32 {
        let coordinates = p.map(i32::to_le_bytes);
        let hash = xxhash_rust::xxh64::xxh64(coordinates.as_flattened(), self.seed ^ salt);
        (hash % u64::from(count)) as u32
    }

    fn finish(self, spawn: Point) -> Platform {
        let mut blocks = Vec::new();
        for (i, row) in self.grid.as_chunks::<SIDE>().0.iter().enumerate() {
            let y = MIN[1] + (i / self.depth) as i32;
            let z = MIN[2] + (i % self.depth) as i32;
            let mut x = MIN[0];
            for run in row.chunk_by(|a, b| a == b) {
                let end = x + run.len() as i32;
                if run[0] != AIR {
                    blocks.push(Cuboid {
                        min: [x, y, z],
                        max: [end - 1, y, z],
                        block: run[0],
                    });
                }
                x = end;
            }
        }
        Platform {
            blocks,
            metadata: self.metadata,
            spawn,
        }
    }
}
