//! The pinned Overworld, indexed once per section. Do not expand a solid
//! chunk into a separate string and map entry for every block.
use std::collections::HashMap;

use atoll_store::{BlobId, Store};
use atoll_types::{ApiError, ErrorCode};
use atoll_world::{
    MapStore, WorldError,
    chunk::{BlockState, Palette},
};

pub(in crate::games) struct PinnedBlocks {
    sections: HashMap<[i32; 3], Palette<BlockState>>,
    pub(in crate::games) snapshot: atoll_world::ArenaSnapshot,
}

impl PinnedBlocks {
    pub(in crate::games) fn can_stand(&self, [x, y, z]: [i32; 3]) -> bool {
        y < 319
            && self
                .get(&[x, y - 1, z])
                .is_some_and(atoll_world::standing_floor)
            && self.get(&[x, y, z]).is_none()
            && self.get(&[x, y + 1, z]).is_none()
    }

    /// Non-air state, including properties, inside the playable area.
    pub(in crate::games) fn get(&self, at: &[i32; 3]) -> Option<&str> {
        let [x, y, z] = *at;
        // Include floor support and headroom for the lowest and highest feet.
        if x.unsigned_abs() > 29_999_984
            || z.unsigned_abs() > 29_999_984
            || !(-64..320).contains(&y)
        {
            return None;
        }
        let section = self.sections.get(&at.map(|n| n.div_euclid(16)))?;
        let [x, y, z] = at.map(|n| n.rem_euclid(16) as u8);
        let name = section.get(x, y, z)?.name.as_str();
        (!matches!(
            name,
            "minecraft:air" | "minecraft:cave_air" | "minecraft:void_air" | "air"
        ))
        .then_some(name)
    }
}

/// Read the saved blocks for a scenario, never the current branch head.
pub(in crate::games) fn pinned_blocks(
    store: &Store,
    world: BlobId,
) -> Result<PinnedBlocks, ApiError> {
    let maps = MapStore::new(store.clone());
    let mut sections = HashMap::new();
    let diagnostic = |e| match e {
        WorldError::Invalid { path, reason } if path == "map" => {
            ApiError::new(ErrorCode::InvalidInput, reason)
        }
        other => crate::maps::diagnostic(other),
    };
    let snapshot = maps.arena_snapshot(world).map_err(diagnostic)?;
    snapshot
        .visit_terrain(|[x, z], chunk| {
            for (y, section) in chunk.sections {
                let Some(mut palette) = section.blocks.filter(|_| (-4..20).contains(&y)) else {
                    continue;
                };
                for state in &mut palette.entries {
                    if !state.properties.is_empty() {
                        state.name.push('[');
                        for (i, (key, value)) in std::mem::take(&mut state.properties)
                            .into_iter()
                            .enumerate()
                        {
                            if i > 0 {
                                state.name.push(',');
                            }
                            state.name.push_str(&key);
                            state.name.push('=');
                            state.name.push_str(&value);
                        }
                        state.name.push(']');
                    }
                }
                sections.insert([x, y, z], palette);
            }
        })
        .map_err(diagnostic)?;
    Ok(PinnedBlocks { sections, snapshot })
}

#[cfg(test)]
mod tests {
    use super::*;
    use atoll_world::{Cuboid, MapMetadata, Platform};

    #[test]
    fn reads_the_saved_states_on_both_sides_of_zero_and_clips_the_arena() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let state = "minecraft:oak_stairs[facing=north,half=bottom]";
        let platform = Platform {
            blocks: vec![Cuboid {
                min: [-101, 63, -1],
                max: [1, 63, 1],
                block: state,
            }],
            metadata: MapMetadata::default(),
            spawn: [0, 64, 0],
        };
        let world = MapStore::new(store.clone())
            .stage_platform(&platform)
            .unwrap();
        let blocks = pinned_blocks(&store, world.id()).unwrap();
        for x in [-101, -100, -17, -1, 0, 1] {
            assert_eq!(blocks.get(&[x, 63, -1]), Some(state));
        }
        for at in [[-30_000_000, 63, 0], [1, 64, 1], [2, 63, 0]] {
            assert_eq!(blocks.get(&at), None);
        }
    }
}
