use std::fs;

use atoll_types::{NetworkId, Timestamp};
use serde_json::json;

use super::*;
use crate::{DATA_VERSION, player_files, region::Frame};

type Test = std::result::Result<(), Box<dyn std::error::Error>>;

fn who(id: u128, network: NetworkId) -> Selector {
    Selector::new(network, format!("{id:032x}").parse().unwrap())
}

fn key(out: &mut Vec<u8>, kind: u8, name: &str) {
    out.push(kind);
    out.extend((name.len() as u16).to_be_bytes());
    out.extend(name.as_bytes());
}

fn uuid(out: &mut Vec<u8>, name: &str, id: u128) {
    key(out, 11, name);
    out.extend(4_i32.to_be_bytes());
    out.extend(id.to_be_bytes());
}

fn list(out: &mut Vec<u8>, name: &str, kind: u8, length: i32) {
    key(out, 9, name);
    out.push(kind);
    out.extend(length.to_be_bytes());
}

// Keep an unrelated entity ID, unknown fields, peer links and the full
// passenger. A cleaned document has only the modeled links removed.
fn entities(named: bool, x: i32, original: bool) -> Vec<u8> {
    let mut out = vec![10];
    if named {
        out.extend([0, 0]);
    }
    key(&mut out, 3, "DataVersion");
    out.extend(DATA_VERSION.to_be_bytes());
    key(&mut out, 11, "Position");
    out.extend(2_i32.to_be_bytes());
    out.extend(x.to_be_bytes());
    out.extend(0_i32.to_be_bytes());
    list(&mut out, "Entities", 10, 1);
    uuid(&mut out, "UUID", 3);
    uuid(&mut out, "Unrelated", 1);
    if original {
        uuid(&mut out, "Owner", 1);
        key(&mut out, 10, "interaction");
        uuid(&mut out, "player", 1);
        key(&mut out, 4, "timestamp");
        out.extend(1_i64.to_be_bytes());
        out.push(0);
    }
    let len = if original { 2 } else { 1 };
    list(&mut out, "Trusted", 11, len);
    for id in if original { &[1_u128, 2][..] } else { &[2][..] } {
        out.extend(4_i32.to_be_bytes());
        out.extend(id.to_be_bytes());
    }
    key(&mut out, 10, "anger");
    list(&mut out, "suspects", 10, len);
    for id in if original { &[1_u128, 2][..] } else { &[2][..] } {
        uuid(&mut out, "uuid", *id);
        key(&mut out, 3, "anger");
        out.extend(10_i32.to_be_bytes());
        out.push(0);
    }
    out.push(0);
    list(&mut out, "Gossips", 10, len);
    for id in if original { &[1_u128, 2][..] } else { &[2][..] } {
        uuid(&mut out, "Target", *id);
        key(&mut out, 8, "Type");
        out.extend(7_u16.to_be_bytes());
        out.extend(b"trading");
        key(&mut out, 3, "Value");
        out.extend(12_i32.to_be_bytes());
        out.push(0);
    }
    key(&mut out, 10, "Brain");
    key(&mut out, 10, "memories");
    if original {
        for memory in ["minecraft:liked_player", "minecraft:angry_at"] {
            key(&mut out, 10, memory);
            uuid(&mut out, "value", 1);
            key(&mut out, 4, "ttl");
            out.extend(600_i64.to_be_bytes());
            out.push(0);
        }
    }
    key(&mut out, 10, "custom:kept");
    uuid(&mut out, "value", 1);
    out.extend([0, 0, 0]);
    key(&mut out, 10, "listener");
    key(&mut out, 10, "event");
    if original {
        uuid(&mut out, "source", 1);
    }
    uuid(&mut out, "projectile_owner", 2);
    out.push(0);
    key(&mut out, 10, "selector");
    key(&mut out, 10, "event");
    if original {
        uuid(&mut out, "projectile_owner", 1);
    }
    uuid(&mut out, "source", 2);
    out.extend([0, 0, 0]);
    list(&mut out, "Passengers", 10, 1);
    if original {
        uuid(&mut out, "Thrower", 1);
    }
    uuid(&mut out, "Owner", 2);
    out.extend([0, 0, 0]);
    out
}

fn write_region(path: &Path, codec: u8, external: bool, corrupt: bool) -> Result<()> {
    fs::create_dir_all(path.parent().unwrap())?;
    let native = codec == 0;
    let index = tree::parse_region(
        if native {
            "entities/r.0.0.pump"
        } else {
            "entities/r.0.0.mca"
        },
        true,
    )?;
    let mut file = File::create(path)?;
    let mut writer = RegionWriter::new(&index, &mut file)?;
    // Reserved superblock byte or the timestamp for an unused slot.
    writer.header[if native { 128 } else { 4096 + 16 }] = 42;
    for slot in 0..=1 {
        let bytes = entities(!native, i32::from(slot), slot == 0);
        let mut payload = encode(codec, &bytes)?;
        if corrupt && slot == 1 {
            payload.clear();
            payload.push(1);
        }
        let external = external && slot == 0;
        if external {
            fs::write(path.with_file_name("c.0.0.mcc"), &payload)?;
        }
        writer.append(&Frame {
            slot,
            compression: codec,
            external,
            timestamp: 37,
            payload,
        })?;
    }
    writer.finish()
}

#[test]
fn managed_entity_links_are_selected_and_erased_without_replacing_entities() -> Test {
    for (codec, external) in [
        (0, false),
        (1, false),
        (2, false),
        (3, false),
        (4, false),
        (4, true),
    ] {
        let dir = tempfile::tempdir()?;
        let root = dir.path().join("world");
        let network = NetworkId::generate();
        let now = Timestamp::now();
        let name = if codec == 0 {
            "dimensions/minecraft/overworld/entities/r.0.0.pump"
        } else {
            "DIM-1/entities/r.0.0.mca"
        };
        let path = root.join(name);
        write_region(&path, codec, external, false)?;
        let before = fs::read(&path)?;
        let subject = who(1, network);
        let (found, rows) = player_files::inspect(dir.path(), subject, now, true)?;
        assert!(found);
        assert_eq!(
            rows,
            [json!({"entity_links":{"owned":1,"trusted":1,"interactions":1,"other":7}})]
        );
        assert_eq!(fs::read(&path)?, before);
        assert!(player_files::clean(dir.path(), &[subject], now)?);
        assert!(!player_files::inspect(dir.path(), subject, now, false)?.0);
        assert!(player_files::inspect(dir.path(), who(2, network), now, false)?.0);
        let index = tree::parse_region(name, true)?;
        let mut sidecars = BTreeSet::from(["DIM-1/entities/c.0.0.mcc".to_owned()]);
        let mut seen = Vec::new();
        index.frames(&root, name, &mut sidecars, |frame| {
            let bytes = expand("entities", frame.compression, &frame.payload)?;
            assert_eq!(bytes, entities(codec != 0, i32::from(frame.slot), false));
            assert_eq!(frame.timestamp, if codec == 0 { 0 } else { 37 });
            seen.push(frame.slot);
            Ok(())
        })?;
        assert_eq!(seen, [0, 1]);
        let after = fs::read(&path)?;
        assert_eq!(after[if codec == 0 { 128 } else { 4096 + 16 }], 42);
        assert!(player_files::clean(dir.path(), &[subject], now)?);
        assert_eq!(fs::read(&path)?, after);
    }
    Ok(())
}

#[test]
fn interrupted_entity_rewrite_preserves_the_original_and_retries_under_lease() -> Test {
    let dir = tempfile::tempdir()?;
    let root = dir.path().join("world");
    let path = root.join("entities/r.0.0.pump");
    write_region(&path, 0, false, true)?;
    let original = fs::read(&path)?;
    let subject = who(1, NetworkId::generate());
    let now = Timestamp::now();
    assert!(player_files::clean(dir.path(), &[subject], now).is_err());
    assert_eq!(fs::read(&path)?, original);
    write_region(&path, 0, false, false)?;
    let scratch = path.with_file_name(".tmpAbc345");
    fs::write(&scratch, &original)?;
    let writer = File::open(dir.path().join(".atoll.lock"))?;
    writer.lock()?;
    assert!(!player_files::clean(dir.path(), &[subject], now)?);
    assert!(scratch.exists());
    drop(writer);
    assert!(player_files::clean(dir.path(), &[subject], now)?);
    assert!(!scratch.exists());
    assert!(!player_files::inspect(dir.path(), subject, now, false)?.0);
    Ok(())
}

#[test]
fn checkpoint_only_entity_links_are_removed_from_a_readdressed_copy() -> Test {
    let dir = tempfile::tempdir()?;
    let control = dir.path().join("world/.atoll");
    let checkpoints = control.join("checkpoints");
    fs::create_dir_all(&checkpoints)?;
    let source = tempfile::tempdir_in(&checkpoints)?;
    write_region(&source.path().join("entities/r.0.0.pump"), 0, false, false)?;
    let old = tree::digest(source.path())?;
    fs::rename(source.path(), checkpoints.join(&old))?;
    fs::write(
        control.join("CURRENT"),
        format!("generation = 2\ndigest = \"{old}\"\n"),
    )?;
    let subject = who(1, NetworkId::generate());
    let now = Timestamp::now();
    assert!(player_files::inspect(dir.path(), subject, now, false)?.0);
    assert!(
        player_files::inspect(dir.path(), subject, now, true)?
            .1
            .is_empty()
    );
    assert!(player_files::clean(dir.path(), &[subject], now)?);
    let manifest: toml::Value = toml::from_str(&fs::read_to_string(control.join("CURRENT"))?)?;
    let new = manifest["digest"].as_str().unwrap();
    assert_ne!(old, new);
    assert!(!checkpoints.join(old).exists());
    assert_eq!(tree::digest(&checkpoints.join(new))?, new);
    assert!(!player_files::inspect(dir.path(), subject, now, false)?.0);
    Ok(())
}
