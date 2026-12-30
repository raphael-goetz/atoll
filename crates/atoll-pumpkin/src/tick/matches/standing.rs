//! A floor under the player's centre and enough space for the standing body.
//! A shape may be a slab, a stair tread, or just a layer of carpet.

use pumpkin_data::{Block, BlockStateId};
use pumpkin_util::math::{boundingbox::BoundingBox, position::BlockPos, vector3::Vector3};

pub(super) fn safe([x, y, z]: [f64; 3], block: impl Fn(&BlockPos) -> Option<BlockStateId>) -> bool {
    const EPSILON: f64 = 0.00001;
    let body = BoundingBox::new_array([x - 0.3, y + EPSILON, z - 0.3], [x + 0.3, y + 1.8, z + 0.3]);
    let mut support = false;
    for i in body.min.x.floor() as i32..body.max.x.ceil() as i32 {
        for j in y.floor() as i32 - 1..body.max.y.ceil() as i32 {
            for k in body.min.z.floor() as i32..body.max.z.ceil() as i32 {
                let pos = BlockPos::new(i, j, k);
                let Some(id) = block(&pos) else { return false };
                let state = id.to_state();
                if state.is_liquid()
                    || state.is_waterlogged()
                    || matches!(
                        Block::from_state_id(id).name,
                        "fire"
                            | "soul_fire"
                            | "campfire"
                            | "soul_campfire"
                            | "magma_block"
                            | "cactus"
                            | "sweet_berry_bush"
                            | "wither_rose"
                            | "powder_snow"
                            | "pointed_dripstone"
                            | "lava_cauldron"
                    )
                {
                    return false;
                }
                let offset = Vector3::new(f64::from(i), f64::from(j), f64::from(k));
                for shape in state.get_block_collision_shapes_at(&pos) {
                    let shape = shape.shift(offset);
                    if body.intersects(&shape) {
                        return false;
                    }
                    // A stair tread is wide enough. A door leaf or the
                    // narrow top of a fence is not a recovery point.
                    support |= (shape.max.y - y).abs() <= EPSILON
                        && shape.max.x - shape.min.x >= 0.5
                        && shape.max.z - shape.min.z >= 0.5
                        && (shape.min.x..=shape.max.x).contains(&x)
                        && (shape.min.z..=shape.max.z).contains(&z);
                }
            }
        }
    }
    support
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(name: &str) -> BlockStateId {
        BlockStateId::new(super::super::game_block_state(name).unwrap()).unwrap()
    }

    #[test]
    fn a_landing_needs_support_below_and_space_for_the_whole_player() {
        let air = id("minecraft:air");
        let solid = id("minecraft:stone");
        let column = |p: &BlockPos| match (p.0.x, p.0.y) {
            (0, 63) | (1, 65) => Some(solid),
            (-1, _) => None,
            _ => Some(air),
        };
        assert!(safe([0.5, 64., 0.5], column));
        assert!(!safe([0.5, 64.2, 0.5], column));
        assert!(!safe([0.8, 64., 0.5], column));
        assert!(!safe([0.2, 64., 0.5], column));
        assert!(!safe([0.5, 64., 0.5], |_| Some(air)));
    }

    #[test]
    fn slabs_and_carpet_support_landings_but_flames_and_lava_never_do() {
        for (name, height, expected) in [
            ("minecraft:oak_slab[type=bottom]", 64.5, true),
            ("minecraft:blue_carpet", 64.0625, true),
            ("minecraft:fire", 64., false),
            ("minecraft:lava[level=4]", 64., false),
            ("minecraft:magma_block", 65., false),
            ("minecraft:iron_bars", 65., false),
        ] {
            let tile = id(name);
            assert_eq!(
                safe([0.5, height, 0.5], |p| Some(match p.0.y {
                    63 => id("minecraft:stone"),
                    64 => tile,
                    _ => id("minecraft:air"),
                })),
                expected,
                "{name}"
            );
        }
    }
}
