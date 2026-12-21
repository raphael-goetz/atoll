// Shared terrain and entry points for the Anvil and PUMP fixtures.

use atoll_world::{MapMetadata, Position, Spawn};

pub(crate) fn terrain(blocked: bool) -> Vec<u8> {
    let mut terrain =
        b"\x0a\0\0\x08\0\x06Status\0\x0eminecraft:full\x09\0\x08sections\x0a\0\0\0\x02".to_vec();
    for (y, block) in [(3u8, "minecraft:stone"), (4, "minecraft:air")] {
        terrain.extend(b"\x01\0\x01Y");
        terrain.push(y);
        let ceiling = blocked && y == 4;
        terrain.extend(b"\x0a\0\x0cblock_states\x09\0\x07palette\x0a\0\0\0");
        terrain.push(if ceiling { 2 } else { 1 });
        for entry in std::iter::once(block).chain(ceiling.then_some("minecraft:stone")) {
            terrain.extend(b"\x08\0\x04Name");
            terrain.extend((entry.len() as u16).to_be_bytes());
            terrain.extend(entry.as_bytes());
            terrain.push(0);
        }
        if ceiling {
            // One solid block directly above s1, in the four-bit packed palette.
            terrain.extend(b"\x0c\0\x04data\0\0\x01\0");
            let mut words = [0u64; 256];
            words[16 + 2] = 1 << (4 * 2);
            for word in words {
                terrain.extend(word.to_be_bytes());
            }
        }
        terrain.extend([0, 0]);
    }
    terrain.push(0);
    terrain
}

pub(crate) fn starts(metadata: &mut MapMetadata) {
    metadata.players.max = 4;
    for i in 1..=4 {
        metadata.spawns.insert(
            format!("s{i}"),
            Spawn {
                position: Position {
                    dimension: "minecraft:overworld".into(),
                    xyz: [1.5 + f64::from(i), 64.0, 2.5],
                },
                yaw: 90.0,
                pitch: -12.0,
                purpose: "start".into(),
                team: None,
            },
        );
    }
}
