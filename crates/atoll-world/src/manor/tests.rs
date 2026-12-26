mod garden;

use super::{AIR, Build, Platform, generate};

// Reconstruct the consumer's volume, including omissions in run encoding.
fn volume(seed: u64, map: &Platform) -> Build {
    let mut b = Build::new(seed);
    b.metadata = map.metadata.clone();
    for c in &map.blocks {
        b.fill(c.min, c.max, c.block);
    }
    b
}

#[test]
fn the_drive_and_back_door_stay_clear_beneath_the_broken_windows() {
    let b = volume(26, &generate(26));
    garden::check(&b);
    for z in [16, -16] {
        for x in -1..=1 {
            for y in 64..=65 {
                assert_eq!(b.get([x, y, z]), AIR);
            }
        }
        for y in [66, 71] {
            let bays = [6, 12, 17, 20];
            assert!(bays.iter().any(|&x| b.get([-x, y, z]) == AIR));
            assert!(
                bays.iter()
                    .any(|&x| b.get([x, y, z + z.signum()]).contains("spruce_slab"))
            );
        }
    }
}
