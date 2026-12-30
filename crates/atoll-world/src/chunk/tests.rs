use super::*;

fn string(buf: &mut Vec<u8>, value: &str) {
    buf.extend((value.len() as u16).to_be_bytes());
    buf.extend(value.as_bytes());
}

fn tag(buf: &mut Vec<u8>, id: u8, name: &str) {
    buf.push(id);
    string(buf, name);
}

fn int(buf: &mut Vec<u8>, name: &str, value: i32) {
    tag(buf, 3, name);
    buf.extend(value.to_be_bytes());
}

fn terrain(version: i32, status: &str, biome_words: usize, first_block: u8) -> Vec<u8> {
    let mut buf = vec![10, 0, 0];
    int(&mut buf, "DataVersion", version);
    int(&mut buf, "xPos", -33);
    tag(&mut buf, 8, status);
    string(&mut buf, "minecraft:full");
    tag(&mut buf, 9, "sections");
    buf.extend([10, 0, 0, 0, 1]);
    tag(&mut buf, 1, "Y");
    buf.push(0xfc);
    tag(&mut buf, 10, "block_states");
    tag(&mut buf, 9, "palette");
    buf.extend([10, 0, 0, 0, 2]);
    for name in ["minecraft:air", "minecraft:oak_stairs"] {
        tag(&mut buf, 8, "Name");
        string(&mut buf, name);
        if name.ends_with("stairs") {
            tag(&mut buf, 10, "Properties");
            tag(&mut buf, 8, "facing");
            string(&mut buf, "west");
            buf.push(0);
        }
        buf.push(0);
    }
    tag(&mut buf, 12, "data");
    buf.extend(256_i32.to_be_bytes());
    buf.extend(u64::from(first_block).to_be_bytes());
    buf.resize(buf.len() + 255 * 8, 0);
    buf.push(0);
    tag(&mut buf, 10, "biomes");
    tag(&mut buf, 9, "palette");
    buf.extend([8, 0, 0, 0, 2]);
    string(&mut buf, "minecraft:desert");
    string(&mut buf, "minecraft:plains");
    tag(&mut buf, 12, "data");
    buf.extend((biome_words as i32).to_be_bytes());
    buf.extend(1_i64.to_be_bytes());
    buf.resize(buf.len() + (biome_words - 1) * 8, 0);
    buf.extend([0, 0]);
    tag(&mut buf, 8, "unknown");
    // Modified UTF-8 encoded NUL. Do not normalize unknown string payloads.
    buf.extend([0, 2, 0xc0, 0x80, 0]);
    buf
}

#[test]
fn an_unknown_generation_stage_cannot_replace_imported_blocks() -> Result<()> {
    let mut nbt = terrain(5141, "Status", 1, 1);
    let start = nbt
        .windows(14)
        .position(|part| part == b"minecraft:full")
        .unwrap();
    nbt[start..start + 14].copy_from_slice(b"example:custom");
    let chunk = Chunk::decode(nbt, -33, 2, 5141, ChunkKind::Terrain).into_data()?;
    assert!(
        matches!(chunk.import_nbt(UPLOAD_TAGS), Err(ChunkError::Invalid { path, .. }) if path == "status")
    );
    Ok(())
}

#[test]
fn an_unknown_retrogen_target_cannot_replace_imported_blocks() -> Result<()> {
    let mut nbt = terrain(5141, "status", 64, 1);
    let start = nbt
        .windows(14)
        .position(|s| s == b"minecraft:full")
        .unwrap();
    let mut stage = Vec::new();
    string(&mut stage, "minecraft:noise_biomes");
    nbt.splice(start - 2..start + 14, stage);
    nbt.pop();
    tag(&mut nbt, 10, "retrogen");
    tag(&mut nbt, 8, "target_status");
    string(&mut nbt, "example:custom");
    nbt.extend([0, 0]);
    let chunk = Chunk::decode(nbt, -33, 2, 5141, ChunkKind::Terrain).into_data()?;
    assert!(
        matches!(chunk.import_nbt(UPLOAD_TAGS), Err(ChunkError::Invalid { path, .. }) if path == "retrogen.target_status")
    );
    Ok(())
}

#[test]
fn mixed_version_chunks_select_biome_resolution_and_retain_unknown_tags() -> Result<()> {
    for (version, status, words, resolution) in [
        (4189, "Status", 1, 4),
        (5116, "status", 64, 16),
        (5141, "Status", 1, 4),
    ] {
        let nbt = terrain(version, status, words, 1);
        let chunk = Chunk::decode(nbt.clone(), -33, 2, 5141, ChunkKind::Terrain);
        assert!(matches!(chunk, Chunk::Present(_)));
        let data = chunk.into_data()?;
        assert_eq!(data.data_version, version);
        assert_eq!(data.status.as_deref(), Some("minecraft:full"));
        assert_eq!(data.nbt, nbt);
        let section = &data.sections[&-4];
        let block = section
            .blocks
            .as_ref()
            .and_then(|b| b.get(0, 0, 0))
            .ok_or(ChunkError::Absent)?;
        assert_eq!(block.name, "minecraft:oak_stairs");
        assert_eq!(block.properties["facing"], "west");
        let mut complete = block.clone();
        complete.complete_properties();
        assert_eq!(complete.properties["facing"], "west");
        assert_eq!(complete.properties["shape"], "straight");
        assert_eq!(complete.properties["half"], "bottom");
        assert!(!block.properties.contains_key("shape"));
        let biomes = section.biomes.as_ref().ok_or(ChunkError::Absent)?;
        assert_eq!(biomes.resolution(), resolution);
        assert_eq!(
            biomes.get(0, 0, 0).map(String::as_str),
            Some("minecraft:plains")
        );
        let adjacent = if resolution == 4 {
            "minecraft:plains"
        } else {
            "minecraft:desert"
        };
        assert_eq!(biomes.get(1, 0, 0).map(String::as_str), Some(adjacent));
        assert_eq!(biomes.get(16, 0, 0), None);
    }
    Ok(())
}

#[test]
fn absent_empty_unsupported_and_corrupt_are_distinct() {
    let decode = |bytes| Chunk::decode(bytes, -33, 2, 5141, ChunkKind::Terrain);
    assert_eq!(Chunk::Absent.into_data(), Err(ChunkError::Absent));
    let empty = b"\x0a\0\0\x08\0\x06Status\0\x05empty\0".to_vec();
    assert!(matches!(decode(empty), Chunk::Empty(_)));
    assert!(matches!(
        decode(terrain(4189, "Status", 1, 0)),
        Chunk::Empty(_)
    ));
    assert!(matches!(
        decode(terrain(5142, "status", 64, 1)),
        Chunk::Unsupported(ChunkError::Unsupported(5142))
    ));
    assert!(
        matches!(decode(terrain(5141, "status", 1, 1)), Chunk::Corrupt(ChunkError::Invalid {path, ..}) if path == "sections[0].biomes.data")
    );
    assert!(
        matches!(decode(terrain(4189, "Status", 1, 2)), Chunk::Corrupt(ChunkError::Invalid {path, ..}) if path == "sections[0].block_states.data[0]")
    );
    assert!(
        matches!(Chunk::decode(terrain(4189, "Status", 1, 1), -32, 2, 4189, ChunkKind::Terrain), Chunk::Corrupt(ChunkError::Invalid { path, .. }) if path == "xPos")
    );
}

#[test]
fn depth_bytes_and_collection_lengths_are_checked_before_allocation() {
    let mut nested = [10, 0, 0].repeat(65);
    nested.extend([0; 65]);
    assert!(matches!(
        validate_nbt(&nested),
        Err(ChunkError::Malformed {
            reason: "nesting limit exceeded",
            ..
        })
    ));
    assert!(validate_nbt(&vec![0; MAX_NBT_BYTES + 1]).is_err());
    for id in [7, 9, 11, 12] {
        let mut bytes = vec![10, 0, 0, id, 0, 0];
        if id == 9 {
            bytes.push(10);
        }
        bytes.extend(i32::MAX.to_be_bytes());
        assert!(validate_nbt(&bytes).is_err());
    }
    for nbt in [
        &[10, 0, 0, 0, 1][..],
        &[10, 0, 0, 13, 0, 0, 0],
        &[10, 0, 0, 1, 0, 0, 1, 1, 0, 0, 2, 0],
    ] {
        assert!(validate_nbt(nbt).is_err());
    }
}

#[test]
fn version_fallback_and_entity_records_are_preserved() -> Result<()> {
    let mut level = vec![10, 0, 0];
    tag(&mut level, 10, "Data");
    tag(&mut level, 10, "Version");
    int(&mut level, "Id", 5141);
    tag(&mut level, 8, "Name");
    string(&mut level, "26.4.1");
    level.extend([0; 3]);
    assert_eq!(level_version(&level)?, (5141, Some("26.4.1".into())));

    for mut bytes in [vec![10, 0, 0], vec![10]] {
        int(&mut bytes, "DataVersion", 5141);
        tag(&mut bytes, 11, "Position");
        for n in [2_i32, -1, 2] {
            bytes.extend(n.to_be_bytes());
        }
        tag(&mut bytes, 9, "Entities");
        bytes.extend([10, 0, 0, 0, 1]);
        let payload = b"\x08\0\x02id\0\x03mod\0";
        bytes.extend(payload);
        bytes.push(0);
        let data = Chunk::decode(bytes, -1, 2, 5141, ChunkKind::Entities).into_data()?;
        assert_eq!(data.records().next(), Some(&payload[..]));
    }
    Ok(())
}

fn schematic_fixture(width: u16, samples: &[u8], display: &str) -> std::io::Result<Vec<u8>> {
    schematic_fixture_with(width, samples, display, &[])
}

/// The same with more fields in the data of the entity.
fn schematic_fixture_with(
    width: u16,
    samples: &[u8],
    display: &str,
    fields: &[u8],
) -> std::io::Result<Vec<u8>> {
    use std::io::Write;
    let mut doc = vec![10, 0, 0];
    tag(&mut doc, 10, "Schematic");
    int(&mut doc, "Version", 3);
    int(&mut doc, "DataVersion", 5141);
    for (name, value) in [("Width", width), ("Height", 1), ("Length", 1)] {
        tag(&mut doc, 2, name);
        doc.extend(value.to_be_bytes());
    }
    tag(&mut doc, 11, "Offset");
    doc.extend([3_i32, -4, 0, 2].into_iter().flat_map(i32::to_be_bytes));
    tag(&mut doc, 10, "Blocks");
    tag(&mut doc, 10, "Palette");
    int(
        &mut doc,
        "minecraft:oak_stairs[facing=east,shape=inner_left]",
        0,
    );
    int(&mut doc, "minecraft:chest[facing=south,type=single]", 128);
    doc.push(0);
    tag(&mut doc, 7, "Data");
    doc.extend((samples.len() as i32).to_be_bytes());
    doc.extend(samples);
    tag(&mut doc, 9, "BlockEntities");
    doc.extend([10, 0, 0, 0, 1]);
    tag(&mut doc, 8, "Id");
    string(&mut doc, "minecraft:chest");
    tag(&mut doc, 11, "Pos");
    doc.extend([3_i32, 1, 0, 0].into_iter().flat_map(i32::to_be_bytes));
    tag(&mut doc, 10, "Data");
    int(&mut doc, "opaque", 123);
    doc.extend([0; 3]);
    tag(&mut doc, 9, "Entities");
    doc.extend([10, 0, 0, 0, 1]);
    tag(&mut doc, 8, "Id");
    string(&mut doc, display);
    tag(&mut doc, 9, "Pos");
    doc.extend([6, 0, 0, 0, 3]);
    doc.extend([0.25_f64, 0.5, 0.75].into_iter().flat_map(f64::to_be_bytes));
    tag(&mut doc, 10, "Data");
    tag(&mut doc, 9, "Rotation");
    doc.extend([5, 0, 0, 0, 2]);
    doc.extend([90.0_f32, 12.0].into_iter().flat_map(f32::to_be_bytes));
    tag(&mut doc, 10, "item");
    tag(&mut doc, 8, "id");
    string(&mut doc, "minecraft:diamond");
    doc.push(0);
    doc.extend(fields);
    doc.extend([0; 4]);
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    encoder.write_all(&doc)?;
    encoder.finish()
}

#[test]
fn sponge_rotates_and_mirrors_offsets_states_containers_and_displays()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    use schematic::{Schematic, Transform};
    let gz = schematic_fixture(2, &[0, 128, 1], "minecraft:item_display")?;
    let known = |state: &str| state.starts_with("minecraft:");
    let original = Schematic::import(&gz, known)?;
    let transform = |input: &Schematic| {
        input
            .transformed(Transform::MirrorX, known)?
            .transformed(Transform::Clockwise, known)
    };
    let edited = transform(&original)?;
    assert_eq!(edited.size(), [1, 1, 2]);
    assert_eq!(edited.offset(), [-2, 0, 3]);
    let restored = Schematic::import(&edited.export()?, known)?;
    assert_eq!(restored.nbt(), edited.nbt());
    let doc = nbt::root(restored.nbt())?;
    let body = doc.child("Schematic")?.ok_or(ChunkError::Absent)?;
    let blocks = body.child("Blocks")?.ok_or(ChunkError::Absent)?;
    let palette = blocks.child("Palette")?.ok_or(ChunkError::Absent)?;
    assert_eq!(
        palette.int("minecraft:oak_stairs[facing=north,shape=inner_right]")?,
        Some(0)
    );
    assert_eq!(
        palette.int("minecraft:chest[facing=west,type=single]")?,
        Some(128)
    );
    assert!(matches!(blocks.get("Data"), Some(Tag::Bytes(bytes)) if *bytes == [128, 1, 0]));
    let chest = blocks.list("BlockEntities", 10)?[0].compound("chest")?;
    assert!(matches!(chest.get("Pos"), Some(Tag::Ints(bytes)) if *bytes == [0;12]));
    let display = body.list("Entities", 10)?[0].compound("display")?;
    assert!(matches!(
        display.list("Pos", 6)?,
        [Tag::Double(0.25), Tag::Double(0.5), Tag::Double(1.75)]
    ));
    let data = display.child("Data")?.ok_or(ChunkError::Absent)?;
    assert!(matches!(
        data.list("Rotation", 5)?,
        [Tag::Float(0.0), Tag::Float(12.0)]
    ));
    // Applying this diagonal reflection twice recovers the exact original NBT.
    assert_eq!(transform(&restored)?.nbt(), original.nbt());
    Ok(())
}

#[test]
fn sponge_rejects_bad_varints_unknown_states_and_unsupported_edits()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    use schematic::{Schematic, Transform};
    let gz = schematic_fixture(2, &[0, 128, 1], "mod:unknown")?;
    assert!(
        matches!(Schematic::import(&gz, |_| false), Err(ChunkError::Invalid { path, .. }) if path.starts_with("Blocks.Palette["))
    );
    let doc = Schematic::import(&gz, |_| true)?;
    assert!(doc.transformed(Transform::MirrorX, |_| true).is_err());
    for bytes in [
        &[0, 128][..],
        &[0, 1],
        &[0, 128, 1, 0],
        &[0, 128, 128, 128, 128, 128, 1],
    ] {
        assert!(Schematic::import(&schematic_fixture(2, bytes, "test:entity")?, |_| true).is_err());
    }
    assert!(Schematic::import(&schematic_fixture(0, &[], "test:entity")?, |_| true).is_err());
    Ok(())
}

#[test]
fn sponge_contents_are_read_as_values() -> std::result::Result<(), Box<dyn std::error::Error>> {
    use schematic::Schematic;
    let gz = schematic_fixture(2, &[0, 128, 1], "minecraft:item_display")?;
    let contents = Schematic::import(&gz, |_| true)?.contents()?;
    // Palette entries in name order, renumbered without gaps.
    assert_eq!(
        contents.palette,
        [
            "minecraft:chest[facing=south,type=single]",
            "minecraft:oak_stairs[facing=east,shape=inner_left]"
        ]
    );
    assert_eq!(contents.blocks, [1, 0]);
    let [chest] = &contents.block_entities[..] else {
        panic!("expected one block entity");
    };
    assert_eq!(chest.position, [1, 0, 0]);
    let nbt = b"\x0a\x08\0\x02id\0\x0fminecraft:chest\x03\0\x06opaque\0\0\0\x7b\0";
    assert_eq!(chest.nbt, nbt);
    let [display] = &contents.displays[..] else {
        panic!("expected one display");
    };
    assert_eq!(display.position, [0.25, 0.5, 0.75]);
    assert_eq!(display.rotation, [90.0, 12.0]);
    assert!(!display.transformed);
    assert!(contents.other_entities.is_empty());
    // Position and rotation are values, the item stays in the data.
    let data = nbt::document(&display.nbt, false)?;
    assert!(data.get("Rotation").is_none());
    assert_eq!(data.text("id")?, Some("minecraft:item_display"));
    let item = data.child("item")?.ok_or(ChunkError::Absent)?;
    assert_eq!(item.text("id")?, Some("minecraft:diamond"));

    let gz = schematic_fixture(2, &[0, 128, 1], "minecraft:cow")?;
    let contents = Schematic::import(&gz, |_| true)?.contents()?;
    assert_eq!(contents.other_entities, ["minecraft:cow"]);
    assert!(contents.displays.is_empty());

    // A display's passengers are named and taken out of its data.
    let mut fields = Vec::new();
    tag(&mut fields, 9, "Passengers");
    fields.extend([10, 0, 0, 0, 1]);
    tag(&mut fields, 8, "id");
    string(&mut fields, "minecraft:text_display");
    fields.push(0);
    let gz = schematic_fixture_with(2, &[0, 128, 1], "minecraft:item_display", &fields)?;
    let contents = Schematic::import(&gz, |_| true)?.contents()?;
    assert_eq!(contents.other_entities, ["minecraft:text_display"]);
    let [display] = &contents.displays[..] else {
        panic!("expected one display");
    };
    assert!(
        nbt::document(&display.nbt, false)?
            .get("Passengers")
            .is_none()
    );
    Ok(())
}

#[test]
fn a_spawner_keeps_only_the_types_of_its_mobs()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    use schematic::Schematic;
    /// A command cart on a rail far away, as the data of an entity.
    fn cart(buf: &mut Vec<u8>) {
        tag(buf, 10, "entity");
        tag(buf, 8, "Command");
        string(buf, "op somebody");
        tag(buf, 9, "Pos");
        buf.extend([6, 0, 0, 0, 3]);
        buf.extend([5.5_f64, 60.0, 5.5].into_iter().flat_map(f64::to_be_bytes));
        tag(buf, 8, "id");
        string(buf, "minecraft:command_block_minecart");
        buf.push(0);
    }
    fn potentials(buf: &mut Vec<u8>, name: &str) {
        tag(buf, 9, name);
        buf.extend([10, 0, 0, 0, 2]);
        for weight in [1, 7] {
            tag(buf, 10, "data");
            cart(buf);
            buf.push(0);
            int(buf, "weight", weight);
            buf.push(0);
        }
    }
    fn read(
        id: &str,
        fields: &[u8],
    ) -> std::result::Result<contents::BlockEntity, Box<dyn std::error::Error>> {
        let mut doc = vec![10, 0, 0];
        tag(&mut doc, 10, "Schematic");
        int(&mut doc, "Version", 3);
        int(&mut doc, "DataVersion", 5141);
        for name in ["Width", "Height", "Length"] {
            tag(&mut doc, 2, name);
            doc.extend([0, 1]);
        }
        tag(&mut doc, 10, "Blocks");
        tag(&mut doc, 10, "Palette");
        int(&mut doc, "minecraft:spawner", 0);
        doc.push(0);
        tag(&mut doc, 7, "Data");
        doc.extend([0, 0, 0, 1, 0]);
        tag(&mut doc, 9, "BlockEntities");
        doc.extend([10, 0, 0, 0, 1]);
        tag(&mut doc, 8, "Id");
        string(&mut doc, id);
        tag(&mut doc, 11, "Pos");
        doc.extend([0, 0, 0, 3]);
        doc.extend([0; 12]);
        tag(&mut doc, 10, "Data");
        doc.extend(fields);
        doc.extend([0; 5]); // Data, entry, Blocks, Schematic, root
        let mut gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        std::io::Write::write_all(&mut gzip, &doc)?;
        let mut contents = Schematic::import(&gzip.finish()?, |_| true)?.contents()?;
        Ok(contents.block_entities.pop().ok_or(ChunkError::Absent)?)
    }
    fn only_type(spawn: &nbt::Compound<'_>) -> Result<()> {
        let entity = spawn.child("entity")?.ok_or(ChunkError::Absent)?;
        assert_eq!(entity.fields.len(), 1);
        assert_eq!(entity.text("id")?, Some("minecraft:command_block_minecart"));
        Ok(())
    }
    fn only_types(list: &[nbt::Tag<'_>]) -> Result<()> {
        assert_eq!(list.len(), 2);
        for (entry, weight) in list.iter().zip([1, 7]) {
            let entry = entry.compound("entry")?;
            assert_eq!(entry.int("weight")?, Some(weight));
            only_type(entry.child("data")?.ok_or(ChunkError::Absent)?)?;
        }
        Ok(())
    }

    let mut fields = Vec::new();
    tag(&mut fields, 2, "Delay");
    fields.extend([0, 20]);
    tag(&mut fields, 10, "SpawnData");
    cart(&mut fields);
    fields.push(0);
    potentials(&mut fields, "SpawnPotentials");
    let spawner = read("minecraft:mob_spawner", &fields)?;
    assert!(spawner.reduced);
    let data = nbt::document(&spawner.nbt, false)?;
    assert!(data.get("Delay").is_some());
    only_type(data.child("SpawnData")?.ok_or(ChunkError::Absent)?)?;
    only_types(data.list("SpawnPotentials", 10)?)?;

    let mut fields = Vec::new();
    for name in ["normal_config", "ominous_config"] {
        tag(&mut fields, 10, name);
        int(&mut fields, "spawn_range", 3);
        potentials(&mut fields, "spawn_potentials");
        fields.push(0);
    }
    tag(&mut fields, 10, "spawn_data");
    cart(&mut fields);
    fields.push(0);
    let trial = read("minecraft:trial_spawner", &fields)?;
    assert!(trial.reduced);
    let data = nbt::document(&trial.nbt, false)?;
    for name in ["normal_config", "ominous_config"] {
        let config = data.child(name)?.ok_or(ChunkError::Absent)?;
        assert_eq!(config.int("spawn_range")?, Some(3));
        only_types(config.list("spawn_potentials", 10)?)?;
    }
    only_type(data.child("spawn_data")?.ok_or(ChunkError::Absent)?)?;

    // A spawner that names nothing but a type loses nothing.
    let mut fields = Vec::new();
    tag(&mut fields, 10, "SpawnData");
    tag(&mut fields, 10, "entity");
    tag(&mut fields, 8, "id");
    string(&mut fields, "minecraft:zombie");
    fields.extend([0; 2]);
    assert!(!read("minecraft:mob_spawner", &fields)?.reduced);
    Ok(())
}
