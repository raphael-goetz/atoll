//! Synthetic region files exercise the public snapshot and restore boundary.
#![cfg(test)]

use std::{
    fs,
    io::{self, Read, Write},
    path::Path,
};

use atoll_store::Store;
use atoll_world::{
    MapStore, WorldError,
    chunk::{Chunk, ChunkError, ChunkKind, MAX_NBT_BYTES},
};
use flate2::{
    Compression,
    write::{GzEncoder, ZlibEncoder},
};
use serde_json::{Value, json};
use xxhash_rust::xxh32::xxh32;

type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

const SECTOR: usize = 4096;
const HEADER: usize = SECTOR * 2;
const LEVEL: &[u8] = b"\x0a\0\0\x0a\0\x04Data\x03\0\x0bDataVersion\0\0\x14\x15\x0a\0\x07Version\x08\0\x04Name\0\x0626.4.1\0\0\0";

fn world(root: &Path) -> Result<MapStore> {
    let source = root.join("source");
    fs::create_dir_all(source.join("region"))?;
    fs::write(source.join("level.dat"), gzip(LEVEL)?)?;
    Ok(MapStore::new(Store::open(root.join("catalog"))?))
}

fn terrain(x: i32, z: i32) -> Vec<u8> {
    let mut bytes =
        b"\x0a\0\0\x03\0\x0bDataVersion\0\0\x14\x15\x08\0\x06status\0\x0fminecraft:empty".to_vec();
    bytes.extend(b"\x03\0\x04xPos");
    bytes.extend(x.to_be_bytes());
    bytes.extend(b"\x03\0\x04zPos");
    bytes.extend(z.to_be_bytes());
    // An uninterpreted float with a noncanonical NaN payload and an opaque array.
    bytes.extend(b"\x05\0\x05extra\x7f\xc0\x12\x34\x07\0\x06opaque\0\0\x01\0");
    bytes.extend([0x5a; 256]);
    bytes.push(0);
    bytes
}

fn gzip(bytes: &[u8]) -> io::Result<Vec<u8>> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
    encoder.write_all(bytes)?;
    encoder.finish()
}

fn gzip_default(bytes: &[u8]) -> io::Result<Vec<u8>> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(bytes)?;
    encoder.finish()
}

fn zlib(bytes: &[u8]) -> io::Result<Vec<u8>> {
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::fast());
    encoder.write_all(bytes)?;
    encoder.finish()
}

fn java_lz4(bytes: &[u8]) -> Vec<u8> {
    let compressed = lz4_flex::block::compress(bytes);
    let mut stream = b"LZ4Block\x26".to_vec();
    stream.extend((compressed.len() as u32).to_le_bytes());
    stream.extend((bytes.len() as u32).to_le_bytes());
    stream.extend((xxh32(bytes, 0x9747_b28c) & 0x0fff_ffff).to_le_bytes());
    stream.extend(compressed);
    stream.extend(b"LZ4Block\x16");
    stream.extend([0; 12]);
    stream
}

fn region(slot: usize, compression: u8, payload: &[u8]) -> Vec<u8> {
    let sectors = (payload.len() + 5).div_ceil(SECTOR);
    let mut bytes = vec![0; HEADER];
    bytes[slot * 4..slot * 4 + 4].copy_from_slice(&[0, 0, 2, sectors as u8]);
    bytes[SECTOR + slot * 4..SECTOR + slot * 4 + 4].copy_from_slice(&9876_u32.to_be_bytes());
    bytes.extend((payload.len() as u32 + 1).to_be_bytes());
    bytes.push(compression);
    bytes.extend(payload);
    bytes.resize(HEADER + sectors * SECTOR, 0);
    bytes
}

/// Read a whole generator document, including the list of flat layers.
fn document(nbt: &[u8]) -> Value {
    fn take<'a>(input: &mut &'a [u8], count: usize) -> &'a [u8] {
        let (taken, rest) = input.split_at(count);
        *input = rest;
        taken
    }
    fn text(input: &mut &[u8]) -> String {
        let count = u16::from_be_bytes(take(input, 2).try_into().unwrap());
        String::from_utf8(take(input, count.into()).to_vec()).unwrap()
    }
    fn value(input: &mut &[u8], tag: u8) -> Value {
        match tag {
            1 => take(input, 1)[0].into(),
            3 => i32::from_be_bytes(take(input, 4).try_into().unwrap()).into(),
            4 => i64::from_be_bytes(take(input, 8).try_into().unwrap()).into(),
            8 => text(input).into(),
            9 => {
                let kind = take(input, 1)[0];
                let count = u32::from_be_bytes(take(input, 4).try_into().unwrap());
                Value::Array((0..count).map(|_| value(input, kind)).collect())
            }
            10 => {
                let mut fields = serde_json::Map::new();
                loop {
                    let tag = take(input, 1)[0];
                    if tag == 0 {
                        break;
                    }
                    let name = text(input);
                    assert!(fields.insert(name, value(input, tag)).is_none());
                }
                fields.into()
            }
            tag => panic!("unexpected tag {tag}"),
        }
    }
    let mut input = nbt;
    let tag = take(&mut input, 1)[0];
    let name = text(&mut input);
    let value = value(&mut input, tag);
    assert!(input.is_empty(), "bytes after the document");
    json!({ name: value })
}

fn check_void(file: &Path, seed: i64) -> Result {
    let mut nbt = Vec::new();
    flate2::read::GzDecoder::new(fs::File::open(file)?).read_to_end(&mut nbt)?;
    atoll_world::chunk::validate_nbt(&nbt)?;
    let doc = document(&nbt);
    let settings = doc[""].get("data").unwrap_or(&doc[""]);
    assert_eq!(settings["seed"], seed);
    let generator = &settings["dimensions"]["minecraft:overworld"]["generator"];
    assert_eq!(generator["type"], "minecraft:flat");
    assert_eq!(generator["settings"]["biome"], "minecraft:the_void");
    assert_eq!(
        generator["settings"]["layers"],
        json!([{"height": 1, "block": "minecraft:air"}])
    );
    Ok(())
}

#[test]
fn an_older_world_keeps_the_generator_named_in_its_level() -> Result {
    const FILE: &str = "data/minecraft/world_gen_settings.dat";
    // The layout of Minecraft 1.21.11, with the settings of a flat world.
    let settings = [
        &b"\x04\0\x04seed\0\0\0\0\0\0\0\x07\x0a\0\x0adimensions"[..],
        b"\x0a\0\x13minecraft:overworld\x08\0\x04type\0\x13minecraft:overworld",
        b"\x0a\0\x09generator\x08\0\x04type\0\x0eminecraft:flat",
        b"\x0a\0\x08settings\x08\0\x05biome\0\x12minecraft:the_void\0\0\0\0\0",
    ]
    .concat();
    let level = |settings: &[u8]| {
        let mut nbt = b"\x0a\0\0\x0a\0\x04Data\x03\0\x0bDataVersion".to_vec();
        nbt.extend(4671_i32.to_be_bytes());
        nbt.extend(b"\x0a\0\x10WorldGenSettings");
        nbt.extend(settings);
        nbt.extend([0, 0]);
        gzip(&nbt)
    };
    let temp = tempfile::tempdir()?;
    let maps = world(temp.path())?;
    let source = temp.path().join("source");

    fs::write(source.join("level.dat"), level(&settings)?)?;
    let id = maps.stage_directory(&source)?.id();
    let copy = temp.path().join("copy");
    maps.export(id, &copy)?;
    let mut nbt = Vec::new();
    flate2::read::GzDecoder::new(fs::File::open(copy.join(FILE))?).read_to_end(&mut nbt)?;
    atoll_world::chunk::validate_nbt(&nbt)?;
    // The place in the document counts: the engine looks for the settings under
    // `data` and takes a normal world if it finds none there.
    let expected = json!({"": {
        "DataVersion": 4671,
        "data": {
            "seed": 7,
            "dimensions": {"minecraft:overworld": {
                "type": "minecraft:overworld",
                "generator": {
                    "type": "minecraft:flat",
                    "settings": {"biome": "minecraft:the_void"}
                }
            }}
        }
    }});
    assert_eq!(document(&nbt), expected);

    // A seed alone says nothing about the terrain. Nothing grows around it.
    fs::write(
        source.join("level.dat"),
        level(b"\x04\0\x04seed\0\0\0\0\0\0\0\x07\0")?,
    )?;
    let id = maps.stage_directory(&source)?.id();
    let copy = temp.path().join("seed");
    maps.export(id, &copy)?;
    check_void(&copy.join(FILE), 7)?;

    // A newer world has the file already, and the level is only a leftover.
    fs::write(source.join("level.dat"), level(&settings)?)?;
    fs::create_dir_all(source.join("data/minecraft"))?;
    let own = gzip(b"\x0a\0\0\x04\0\x04seed\0\0\0\0\0\0\0\x09\0")?;
    fs::write(source.join(FILE), &own)?;
    let id = maps.stage_directory(&source)?.id();
    let copy = temp.path().join("newer");
    maps.export(id, &copy)?;
    check_void(&copy.join(FILE), 9)?;
    Ok(())
}

#[test]
fn a_seed_only_settings_file_beside_the_overworld_gets_empty_terrain() -> Result {
    let temp = tempfile::tempdir()?;
    let maps = world(temp.path())?;
    let source = temp.path().join("source");
    let file = Path::new("dimensions/minecraft/overworld/data/minecraft/world_gen_settings.dat");
    fs::create_dir_all(source.join(file.parent().unwrap()))?;
    let own = gzip(b"\x0a\0\0\x0a\0\x04data\x04\0\x04seed\xff\xff\xff\xff\xff\xff\xff\xf9\0\0")?;
    fs::write(source.join(file), own)?;
    let copy = temp.path().join("copy");
    maps.export(maps.stage_directory(&source)?.id(), &copy)?;
    assert!(!copy.join("data/minecraft/world_gen_settings.dat").exists());
    check_void(&copy.join(file), -7)?;
    Ok(())
}

#[test]
fn negative_coordinates_and_all_codecs_survive_a_snapshot_round_trip() -> Result {
    let temp = tempfile::tempdir()?;
    let maps = world(temp.path())?;
    let source = temp.path().join("source");
    let destination = temp.path().join("restored");
    let doc = terrain(-33, -1);
    let fixtures = [
        ("minecraft:overworld", "region", 1, gzip(&doc)?),
        ("minecraft:the_nether", "DIM-1/region", 2, zlib(&doc)?),
        ("minecraft:the_end", "DIM1/region", 3, doc.clone()),
        (
            "test:moon",
            "dimensions/test/moon/region",
            4,
            java_lz4(&doc),
        ),
    ];
    for (_, directory, codec, payload) in &fixtures {
        let path = source.join(directory);
        fs::create_dir_all(&path)?;
        let bytes = if *codec == 2 {
            fs::write(path.join("c.-33.-1.mcc"), payload)?;
            region(1023, 0x80 | codec, &[])
        } else {
            region(1023, *codec, payload)
        };
        fs::write(path.join("r.-2.-1.mca"), bytes)?;
    }
    let id = maps.stage_directory(&source)?.id();
    let manifest = maps.manifest(id)?;
    maps.export(id, &destination)?;
    for (dimension, directory, _, _) in fixtures {
        assert!(manifest.dimensions.contains_key(dimension));
        let path = format!("{directory}/r.-2.-1.mca");
        assert!(manifest.regions.contains_key(&path));
        let saved = maps.chunk(id, dimension, ChunkKind::Terrain, -33, -1)?;
        assert!(matches!(saved, Chunk::Empty(_)));
        assert_eq!(saved.into_data()?.nbt, doc);
        assert_eq!(
            maps.chunk(id, dimension, ChunkKind::Terrain, -34, -1)?,
            Chunk::Absent
        );
        assert_eq!(
            fs::read(destination.join(&path))?,
            fs::read(source.join(path))?
        );
    }
    for path in ["level.dat", "DIM-1/region/c.-33.-1.mcc"] {
        assert_eq!(
            fs::read(destination.join(path))?,
            fs::read(source.join(path))?
        );
    }
    assert_eq!(maps.stage_directory(&destination)?.id(), id);
    Ok(())
}

#[test]
fn terrain_entities_and_points_of_interest_have_independent_indexes() -> Result {
    let temp = tempfile::tempdir()?;
    let maps = world(temp.path())?;
    let source = temp.path().join("source");
    let restored = temp.path().join("restored");
    let mut entities =
        b"\x0a\0\0\x03\0\x0bDataVersion\0\0\x14\x15\x0b\0\x08Position\0\0\0\x02".to_vec();
    entities.extend([0; 8]);
    entities.extend(b"\x09\0\x08Entities\x0a\0\0\0\x01\x08\0\x02id\0\x0btest:entity\0\0");
    let mut poi =
        b"\x0a\0\0\x03\0\x0bDataVersion\0\0\x14\x15\x0a\0\x08Sections\x0a\0\x010".to_vec();
    poi.extend(b"\x09\0\x07Records\x0a\0\0\0\x01\x08\0\x04type\0\x08test:poi\0\0\0\0");
    let files = [
        ("region", ChunkKind::Terrain, terrain(0, 0), 0),
        ("entities", ChunkKind::Entities, entities, 1),
        ("poi", ChunkKind::Poi, poi, 1),
    ];
    for (directory, _, doc, _) in &files {
        fs::create_dir_all(source.join(directory))?;
        fs::write(
            source.join(directory).join("r.0.0.mca"),
            region(0, 2, &zlib(doc)?),
        )?;
    }
    let id = maps.stage_directory(&source)?.id();
    assert_eq!(maps.manifest(id)?.regions.len(), 3);
    maps.export(id, &restored)?;
    for (directory, kind, doc, count) in files {
        let chunk = maps
            .chunk(id, "minecraft:overworld", kind, 0, 0)?
            .into_data()?;
        assert_eq!(chunk.nbt, doc);
        assert_eq!(chunk.records().count(), count);
        let path = format!("{directory}/r.0.0.mca");
        assert_eq!(
            fs::read(restored.join(&path))?,
            fs::read(source.join(path))?
        );
    }
    Ok(())
}

#[test]
fn rejects_bad_sector_ranges_lengths_codecs_and_sidecars_with_paths() -> Result {
    let temp = tempfile::tempdir()?;
    let maps = world(temp.path())?;
    let source = temp.path().join("source");
    let path = source.join("region/r.0.0.mca");
    let valid = region(0, 3, &terrain(0, 0));
    let reject = |bytes: &[u8], expected: &str| -> Result {
        fs::write(&path, bytes)?;
        assert!(matches!(
            maps.stage_directory(&source),
            Err(WorldError::Invalid {path, ..}) if path.starts_with(expected)
        ));
        Ok(())
    };
    const REGION: &str = "region/r.0.0.mca";
    reject(&valid[..HEADER - 1], REGION)?;
    for location in [[0, 0, 1, 1], [0, 0, 2, 0], [0, 0, 2, 2], [0xff; 4]] {
        let mut bytes = valid.clone();
        bytes[..4].copy_from_slice(&location);
        reject(&bytes, REGION)?;
    }
    let mut overlap = valid.clone();
    overlap.copy_within(..4, 4);
    reject(&overlap, REGION)?;
    for len in [0_u32, 4093, u32::MAX] {
        let mut bytes = valid.clone();
        bytes[HEADER..HEADER + 4].copy_from_slice(&len.to_be_bytes());
        reject(&bytes, REGION)?;
    }
    reject(&region(0, 0x82, &[]), "region/c.0.0.mcc")?;
    reject(&region(0, 0x82, &[0]), REGION)?;
    reject(&region(0, 5, &[]), REGION)?;
    let mut lz4 = java_lz4(&terrain(0, 0));
    lz4[17] ^= 1;
    reject(&region(0, 4, &lz4), REGION)?;
    reject(&region(0, 2, &zlib(&vec![0; MAX_NBT_BYTES + 1])?), REGION)?;
    let mut trailing = zlib(&terrain(0, 0))?;
    trailing.push(0);
    reject(&region(0, 2, &trailing), REGION)?;
    fs::write(path, region(0, 3, &terrain(1, 0)))?;
    assert!(matches!(
        maps.stage_directory(&source),
        Err(WorldError::Nbt {path, source: ChunkError::Invalid { path: field, .. }})
            if path.starts_with(REGION) && field == "xPos"
    ));
    Ok(())
}

/// A named list with one stack in a bundle, both with the identity of a custom
/// item. Without it, only the plain item and its other data stay.
fn stacks(name: &str, identity: bool) -> Vec<u8> {
    fn stack(inner: &[u8], identity: bool) -> Vec<u8> {
        let mut out = b"\x08\0\x02id\0\x10minecraft:bundle\x0a\0\x0acomponents".to_vec();
        out.extend(b"\x0a\0\x15minecraft:custom_data");
        if identity {
            out.extend(b"\x03\0\x14atoll:schema_version\0\0\0\x01");
        }
        out.extend(b"\x08\0\x05owner\0\x04kept");
        if identity {
            out.extend(b"\x08\0\x08atoll:id\0\x03any");
        }
        out.push(0);
        out.extend(inner);
        out.extend([0; 2]); // Components and stack
        out
    }
    let mut inner = b"\x09\0\x19minecraft:bundle_contents\x0a\0\0\0\x01".to_vec();
    inner.extend(stack(&[], identity));
    let mut out = vec![9];
    out.extend((name.len() as u16).to_be_bytes());
    out.extend(name.as_bytes());
    out.extend(b"\x0a\0\0\0\x01");
    out.extend(stack(&inner, identity));
    out
}

#[test]
fn custom_items_of_an_imported_world_become_plain_items() -> Result {
    use atoll_world::SkipReason;
    let temp = tempfile::tempdir()?;
    let maps = world(temp.path())?;
    let source = temp.path().join("source");
    let with = |mut doc: Vec<u8>, name: &str, identity| {
        doc.pop();
        doc.extend(stacks(name, identity));
        doc.push(0);
        doc
    };
    let entities =
        b"\x0a\0\0\x03\0\x0bDataVersion\0\0\x14\x15\x0b\0\x08Position\0\0\0\x02\0\0\0\0\0\0\0\0\0";
    let documents = |identity| {
        [
            with(LEVEL.to_vec(), "Items", identity),
            with(LEVEL.to_vec(), "contents", identity),
            with(terrain(0, 0), "Items", identity),
            with(entities.to_vec(), "Entities", identity),
        ]
    };
    let write = |[level, storage, chunk, entities]: &[Vec<u8>; 4]| -> Result {
        fs::create_dir_all(source.join("data"))?;
        fs::create_dir_all(source.join("entities"))?;
        fs::write(source.join("level.dat"), gzip(level)?)?;
        fs::write(source.join("data/storage.dat"), gzip(storage)?)?;
        fs::write(
            source.join("region/r.0.0.mca"),
            region(0, 4, &java_lz4(chunk)),
        )?;
        fs::write(source.join("entities/r.0.0.mca"), region(0, 3, entities))?;
        Ok(())
    };
    let plain = documents(false);
    write(&documents(true))?;
    let staged = maps.stage_directory(&source)?;
    assert_eq!(
        staged
            .skipped()
            .iter()
            .map(|skipped| (skipped.path.as_str(), skipped.reason))
            .collect::<Vec<_>>(),
        [
            ("level.dat", SkipReason::ItemIdentity),
            ("data/storage.dat", SkipReason::ItemIdentity),
            ("entities/r.0.0.mca", SkipReason::ItemIdentity),
            ("region/r.0.0.mca", SkipReason::ItemIdentity),
        ]
    );
    for (kind, doc) in [
        (ChunkKind::Terrain, &plain[2]),
        (ChunkKind::Entities, &plain[3]),
    ] {
        let chunk = maps.chunk(staged.id(), "minecraft:overworld", kind, 0, 0)?;
        assert_eq!(&chunk.into_data()?.nbt, doc);
    }
    let restored = temp.path().join("restored");
    maps.export(staged.id(), &restored)?;
    for (path, doc) in [("level.dat", &plain[0]), ("data/storage.dat", &plain[1])] {
        assert_eq!(fs::read(restored.join(path))?, gzip_default(doc)?);
    }
    // What is left has nothing more to remove, and plain items keep every byte.
    assert!(maps.stage_directory(&restored)?.skipped().is_empty());
    write(&plain)?;
    assert!(maps.stage_directory(&source)?.skipped().is_empty());
    Ok(())
}

#[test]
fn zip_and_export_preserve_empty_namespaced_dimensions() -> Result {
    use zip::{ZipWriter, write::SimpleFileOptions};
    let temp = tempfile::tempdir()?;
    let maps = MapStore::new(Store::open(temp.path().join("db"))?);
    let mut zip = ZipWriter::new(io::Cursor::new(Vec::new()));
    zip.start_file("world/level.dat", SimpleFileOptions::DEFAULT)?;
    zip.write_all(&gzip(LEVEL)?)?;
    for name in ["minecraft/overworld", "test/moon/caverns"] {
        zip.add_directory(
            format!("world/dimensions/{name}/region/"),
            SimpleFileOptions::DEFAULT,
        )?;
    }
    let id = maps.stage_zip(zip.finish()?)?.id();
    let destination = temp.path().join("export");
    maps.export(id, &destination)?;
    assert!(
        destination
            .join("dimensions/test/moon/caverns/region")
            .is_dir()
    );
    assert_eq!(maps.stage_directory(&destination)?.id(), id);
    Ok(())
}

#[test]
#[cfg(unix)]
fn directory_upload_rejects_links_and_never_admits_a_partial_map() -> Result {
    use std::os::unix::fs::symlink;
    let temp = tempfile::tempdir()?;
    let maps = world(temp.path())?;
    let source = temp.path().join("source");
    let other = temp.path().join("other");
    fs::write(&other, region(0, 3, &terrain(0, 0)))?;
    let file = source.join("region/r.0.0.mca");
    symlink(&other, &file)?;
    assert!(matches!(
        maps.stage_directory(&source),
        Err(WorldError::Invalid { .. })
    ));
    fs::remove_file(&file)?;
    fs::hard_link(&other, &file)?;
    assert!(matches!(
        maps.stage_directory(&source),
        Err(WorldError::Invalid { .. })
    ));
    assert!(maps.list("local", true)?.is_empty());
    Ok(())
}
