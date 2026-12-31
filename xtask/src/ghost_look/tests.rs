use std::{collections::BTreeSet, io::Cursor};

use super::*;
use atoll_model::{Resolution, TextureSource, import_bbmodel, import_java_model};
use atoll_pack::assets::{
    AssetMetadata, AssetPipeline, DeclaredKind, GlyphGrid, Limits, TexturePurpose,
};

const GRID: Resolution = Resolution {
    width: 16,
    height: 16,
};

fn java_model(files: &Files, name: &str) -> Result<atoll_model::Model> {
    let imported = import_java_model(
        &files[&format!("models/{name}.json")],
        &BTreeMap::new(),
        |sprite| {
            let path = sprite.strip_prefix("ghost_house:")?;
            let hash = blake3::hash(files.get(&format!("textures/{path}.png"))?);
            Some((hash.to_hex().as_str().parse().ok()?, GRID))
        },
    )?;
    assert!(
        imported.report.diagnostics.is_empty(),
        "{}",
        imported.report
    );
    Ok(imported.model)
}

#[test]
fn every_texture_is_a_sixteen_pixel_cutout() -> Result<()> {
    for (name, data) in pictures()? {
        if !name.ends_with(".png") {
            continue;
        }
        let mut reader = png::Decoder::new(Cursor::new(data)).read_info()?;
        let mut buffer = [0; 16 * 16 * 4];
        let frame = reader.next_frame(&mut buffer)?;
        assert_eq!((frame.width, frame.height), (16, 16), "{name}");
        assert_eq!(frame.color_type, png::ColorType::Rgba);
        assert_eq!(frame.bit_depth, png::BitDepth::Eight);
        let colours: BTreeSet<_> = buffer.as_chunks::<4>().0.iter().collect();
        assert!(colours.len() <= 16, "{name}");
        assert!(colours.iter().all(|c| matches!(c[3], 0 | 255)), "{name}");
    }
    Ok(())
}

#[test]
fn models_use_one_texel_per_unit_on_every_face() -> Result<()> {
    use atoll_model::Direction::*;
    let files = pictures()?;
    for (name, limit) in [
        ("ghost", 12),
        ("eyes", 2),
        ("key", 10),
        ("sickle", 12),
        ("candlestick", 12),
    ] {
        let model = java_model(&files, name)?;
        let cubes = &model.bones[0].cubes;
        assert!((1..=limit).contains(&cubes.len()), "{name}");
        for cube in cubes {
            let [w, h, d] = std::array::from_fn(|i| cube.to[i] - cube.from[i]);
            let turns: Vec<_> = cube.rotation.iter().copied().filter(|n| *n != 0.).collect();
            assert!(turns.is_empty() || turns.len() == 1 && turns[0].abs() == 22.5);
            assert!(!cube.rescale);
            assert!(!cube.faces.is_empty());
            for (side, face) in &cube.faces {
                let dimensions = match side {
                    North | South => [w, h],
                    East | West => [d, h],
                    Up | Down => [w, d],
                };
                assert!(
                    face.uv
                        .iter()
                        .all(|n| (0.0..=16.).contains(n) && n.fract() == 0.),
                    "{name} {side:?}"
                );
                let [u, v, s, t] = face.uv;
                let mut span = [(s - u).abs(), (t - v).abs()];
                if face.rotation % 180 != 0 {
                    span.reverse();
                }
                assert_eq!(dimensions, span, "{name} {side:?}");
            }
        }
    }
    Ok(())
}

#[test]
fn the_eight_powers_have_distinct_flat_silhouettes() -> Result<()> {
    let files = pictures()?;
    assert_eq!(
        POWERS.each_ref().map(|(_, _, tile)| tile.name),
        [
            "sprint", "leap", "vanish", "smoke", "dash", "rush", "mist", "shriek"
        ]
    );
    let mut silhouettes = BTreeSet::new();
    for (_, _, tile) in &POWERS {
        let shape = tile.rows.map(|row| row.map(|c| c != b'.'));
        assert!(
            silhouettes.insert(shape),
            "duplicate silhouette: {}",
            tile.name
        );
        let model: serde_json::Value =
            serde_json::from_slice(&files[&format!("models/{}.json", tile.name)])?;
        assert_eq!(model["parent"], "minecraft:item/generated");
        assert!(model.get("elements").is_none());
    }
    Ok(())
}

#[test]
fn embedded_shroud_imports_and_matches_the_equipped_geometry() -> Result<()> {
    let files = pictures()?;
    let project = import_bbmodel(&files["ghost.bbmodel"], |source| {
        let TextureSource::Embedded(png) = source else {
            return None;
        };
        assert!(files.values().any(|data| data == png));
        blake3::hash(png).to_hex().as_str().parse().ok()
    })?;
    assert!(project.report.diagnostics.is_empty(), "{}", project.report);
    assert_eq!(project.model.resolution, GRID);
    let cubes = project
        .model
        .bones
        .iter()
        .flat_map(|b| &b.cubes)
        .collect::<Vec<_>>();
    let imported = java_model(&files, "ghost")?;
    assert_eq!(project.model.textures.len(), imported.textures.len());
    let root = &imported.bones[0];
    assert_eq!(cubes.len(), root.cubes.len());
    for (cube, element) in cubes.iter().zip(&root.cubes) {
        let centre = |p: [f64; 3]| -> [f64; 3] { std::array::from_fn(|i| p[i] - root.pivot[i]) };
        assert_eq!(element.from, centre(cube.from));
        assert_eq!(element.to, centre(cube.to));
        assert_eq!(element.origin, centre(cube.origin));
        assert_eq!(element.rotation, cube.rotation);
        for (dir, face) in &cube.faces {
            assert_eq!(element.faces[dir].uv, face.uv);
            let bitmap = &project.model.textures[face.texture.unwrap()];
            assert_eq!(bitmap.uv_resolution, GRID);
            assert_eq!(
                bitmap.hash,
                imported.textures[element.faces[dir].texture.unwrap()].hash
            );
        }
    }
    let java: serde_json::Value = serde_json::from_slice(&files["models/ghost.json"])?;
    let scale: [f64; 3] = serde_json::from_value(java["display"]["head"]["scale"].clone())?;
    assert_eq!(scale.map(|s| s * 0.625), [1.; 3]);
    Ok(())
}

fn directory() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join(LOOK)
}

#[test]
fn artwork_and_bindings_are_reproducible_from_source_and_committed_audio() -> Result<()> {
    let dir = directory();
    let files = assemble(&dir, false)?;
    for (name, data) in &files {
        if !name.ends_with(".ogg") {
            let committed = fs::read(dir.join(name)).with_context(|| format!("reading {name}"))?;
            assert!(
                data == &committed,
                "{name} drifted, run cargo xtask ghost-look"
            );
        }
    }
    let bytes = files.values().map(Vec::len).sum::<usize>() as u64
        + dir.join("README.md").metadata()?.len();
    assert!(bytes <= 2 * 1024 * 1024);
    for folder in ["models", "textures/item", "textures/font", "sounds"] {
        for entry in fs::read_dir(dir.join(folder))? {
            let name = format!("{folder}/{}", entry?.file_name().to_string_lossy());
            assert!(files.contains_key(&name), "obsolete file {name}");
        }
    }
    Ok(())
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    key: atoll_kraken::ContentKey,
    version: u32,
    schema: String,
    payload: serde_json::Value,
}

// Exercise the same upload boundary a game author uses, including the
// editable project that is deliberately absent from the published catalogue.
fn ingest(dir: &Path, pipeline: AssetPipeline<'_>) -> Result<BTreeMap<String, String>> {
    let limits = Limits {
        max_channels: 1,
        min_sample_rate: sound::RATE,
        max_sample_rate: sound::RATE,
        ..Limits::default()
    };
    pipeline.ingest(
        &fs::read(dir.join("ghost.bbmodel"))?,
        DeclaredKind::Blockbench,
        &limits,
    )?;
    let assets: BTreeMap<String, String> =
        serde_json::from_slice(&fs::read(dir.join("assets.json"))?)?;
    for (key, hash) in &assets {
        let path = key
            .strip_prefix("ghost_house:")
            .context("wrong namespace")?;
        let kind = if path.starts_with("models/") {
            DeclaredKind::Model
        } else if path.starts_with("sounds/") {
            DeclaredKind::Sound
        } else if path.starts_with("textures/font/") {
            DeclaredKind::FontBitmap(GlyphGrid {
                columns: 1,
                rows: 1,
            })
        } else {
            DeclaredKind::Texture {
                purpose: TexturePurpose::Item,
                mcmeta: None,
            }
        };
        let record = pipeline
            .ingest(&fs::read(dir.join(path))?, kind, &limits)
            .with_context(|| format!("ingesting {key}"))?;
        assert_eq!(&record.hash.to_string(), hash, "{key}");
        match record.metadata {
            AssetMetadata::FontBitmap { image, .. } => {
                assert_eq!((image.width, image.height), (16, 16))
            }
            AssetMetadata::Texture { image, animation } => {
                assert!(animation.is_none());
                assert_eq!((image.width, image.height), (16, 16));
            }
            AssetMetadata::Sound(info) => {
                let clip = sound::CUES
                    .iter()
                    .find(|c| path == format!("sounds/{}.ogg", c.key))
                    .context("unknown clip")?;
                assert_eq!(info.samples, clip.len() as u64);
            }
            _ => {}
        }
    }
    Ok(assets)
}

#[test]
fn kraken_freezes_the_manor_and_java_gets_the_head_transform_face_and_subtitles() -> Result<()> {
    use atoll_kraken::{
        BuildOutput, DraftEdit, Kraken,
        builtin::{FONT, HUD},
    };
    use atoll_pack::compiler::{CompileOptions, Target, compile};
    use atoll_store::{Storage, Store};
    use atoll_types::{AccountId, NetworkId};
    use serde_json::{Value, json};
    use zip::ZipArchive;

    let dir = directory();
    let tmp = tempfile::tempdir()?;
    let store = Store::open(tmp.path())?;
    let cms = Kraken::new(store.clone(), NetworkId::generate());
    cms.register_items()?;
    cms.register_huds()?;
    cms.register_sounds()?;
    let assets = ingest(&dir, AssetPipeline::new(store.blobs()))?;
    let entries: Vec<Entry> = serde_json::from_slice(&fs::read(dir.join("entries.json"))?)?;
    let mut pins = Vec::new();
    let mut face = None;
    for entry in entries {
        let row = cms
            .create(entry.key, &entry.schema, entry.version, entry.payload)
            .map_err(|error| anyhow::anyhow!("{error} — {}", error.details))?;
        if row.schema == FONT {
            face = Some(row.id);
        }
        if row.key.as_str() == "ghost_house:ghost" {
            assert_eq!(row.payload["components"]["equippable"]["slot"], "head");
            assert_eq!(
                row.payload["fallback"]["material"],
                "minecraft:skeleton_skull"
            );
        }
        if row.key.as_str() == "ghost_house:eyes" {
            assert!(row.payload["fallback"].is_null());
        }
        if row.key.as_str() == "ghost_house:key" {
            assert_eq!(row.payload["components"]["max_stack_size"], 64);
        }
        if POWERS
            .iter()
            .any(|(_, _, tile)| row.key.as_str() == format!("ghost_house:{}", tile.name))
        {
            assert_eq!(row.payload["components"]["use_cooldown"]["seconds"], 0.05);
        }
        pins.push(DraftEdit::Pin(row.reference()));
    }
    assert_eq!(pins.len(), 25);
    // A real HUD needs the font ID issued by this installation of Kraken.
    let font = face.context("missing font")?;
    let panel = json!({
        "surface":"title", "width":101,
        "layers":[{"x":0,"y":0,"glyph":{"font":font,"glyph":"caught"}}]
    });
    let title = cms.create("ghost_house:caught".parse()?, HUD, 1, panel)?;
    pins.push(DraftEdit::Pin(title.reference()));
    let draft = cms.create_draft("dev", "The manor", AccountId::generate())?;
    let draft = cms.save_draft(draft.id, draft.edit_version, &pins)?;
    let frozen = cms.submit_with(draft.id, draft.edit_version, |_| Ok(BuildOutput::default()))?;
    let set = cms.hud_content(
        &frozen.manifest.content,
        serde_json::from_value(json!(assets))?,
    )?;
    let pack = compile(&set, store.blobs(), CompileOptions::new(Target::Java26_4_1))
        .map_err(|e| anyhow::anyhow!("{:?}", e.diagnostics))?;
    pack.verify()?;
    assert_eq!(pack.manifest.allocations.item_models.len(), 13);
    for (name, hash) in &assets {
        if name.ends_with(".png") || name.ends_with(".ogg") {
            let path = name.replace("ghost_house:", "assets/ghost_house/");
            assert_eq!(
                pack.manifest.files[&path].blake3.to_string(),
                *hash,
                "{name}"
            );
        }
    }
    let hud = pack.manifest.hud_registry(&pack.registry)?;
    let line = hud.preview(title.id, "en-US", &Default::default())?;
    assert_eq!(line.runs.len(), 1);
    assert_eq!(line.runs[0].advance, 101.);
    let mut zip = ZipArchive::new(std::io::Cursor::new(&pack.zip))?;
    let mut read =
        |name: &str| -> Result<Value> { Ok(serde_json::from_reader(zip.by_name(name)?)?) };
    let ghost = read("assets/ghost_house/models/item/ghost.json")?;
    assert_eq!(ghost["display"]["head"], ghost::display()["head"]);
    for (name, _) in gear() {
        let model = read(&format!("assets/ghost_house/models/item/{name}.json"))?;
        assert_eq!(model["display"], props::display(name));
    }
    let eyes = read("assets/ghost_house/models/item/eyes.json")?;
    assert_eq!(eyes["display"]["head"], ghost["display"]["head"]);
    let glimmers = eyes["elements"].as_array().context("missing eyes")?;
    assert_eq!(glimmers.len(), 2);
    let figure = ghost["elements"].as_array().context("missing ghost")?;
    let luminous: Vec<_> = figure
        .iter()
        .filter(|e| e["light_emission"] == 13)
        .collect();
    assert_eq!(luminous.len(), 2);
    for (eye, worn) in glimmers.iter().zip(luminous) {
        for edge in ["from", "to"] {
            for i in [0, 1] {
                assert_eq!(eye[edge][i], worn[edge][i]);
            }
            assert!(eye[edge][2].as_f64().unwrap() < worn[edge][2].as_f64().unwrap());
        }
        assert_eq!(eye["rotation"], worn["rotation"]);
        assert_eq!(eye["faces"], worn["faces"]);
    }
    let sounds = read("assets/ghost_house/sounds.json")?;
    for cue in sound::CUES {
        let event = &sounds[format!("sound/{}", cue.key)];
        assert_eq!(event["subtitle"], cue.subtitle);
        assert_eq!(
            event["sounds"][0]["name"],
            format!("ghost_house:{}", cue.key)
        );
    }
    Ok(())
}

#[test]
fn both_hands_hold_the_handles_in_first_and_third_person() -> Result<()> {
    let files = pictures()?;
    // Invert the exported translation and rotation to find the point that
    // actually sits in the fist. The client mirrors X, yaw and roll on the left.
    for (name, grip) in [
        ("key", [8., 6., 8.]),
        ("sickle", [4., 3.5, 8.]),
        ("candlestick", [8., 5., 8.]),
    ] {
        let model: serde_json::Value =
            serde_json::from_slice(&files[&format!("models/{name}.json")])?;
        for view in ["firstperson", "thirdperson"] {
            for (hand, sign) in [("left", -1.), ("right", 1.)] {
                let pose = &model["display"][format!("{view}_{hand}hand")];
                let vector = |field: &str| serde_json::from_value::<[f64; 3]>(pose[field].clone());
                let [x, y, z] = vector("translation")?;
                let [pitch, yaw, roll] = vector("rotation")?;
                assert_eq!(pitch, 0.);
                let (s, c) = (yaw * sign).to_radians().sin_cos();
                let (u, w) = (x * sign * c - z * s, x * sign * s + z * c);
                let (s, c) = (roll * sign).to_radians().sin_cos();
                for ((offset, scale), target) in [u * c + y * s, y * c - u * s, w]
                    .into_iter()
                    .zip(vector("scale")?)
                    .zip(grip)
                {
                    assert!(
                        (8. - offset / scale - target).abs() < 0.02,
                        "{name} {view} {hand}"
                    );
                }
            }
        }
    }
    Ok(())
}

#[test]
fn worn_sheet_reaches_the_feet_without_a_neck_gap() {
    let model = ghost::figure();
    for yaw in [0., 45., 90., 135., 180., 225., 270., 315.] {
        let proof = view::worn(&model, 40, yaw, 1., false);
        let rows: Vec<_> = (0..40)
            .filter(|&y| (0..40).any(|x| proof.at(x, y)[3] != 0))
            .collect();
        assert_eq!(rows.first(), Some(&2), "crown at {yaw}");
        assert_eq!(rows.last(), Some(&34), "hem at {yaw}");
        for y in 2..30 {
            for x in 17..23 {
                assert_eq!(proof.at(x, y)[3], 255, "gap at {yaw} ({x},{y})");
            }
        }
    }
}

#[test]
fn the_bright_overlay_sits_in_the_two_black_sockets() {
    let mut sheet = ghost::figure();
    sheet.cubes.retain(|part| part.light < 13);
    let bare = view::worn(&sheet, 40, 0., 1., false);
    let eyes = view::worn(&ghost::eyes(), 40, 0., 1., false);
    let worn = view::worn(&ghost::figure(), 40, 0., 1., false);
    let mut count = 0;
    for y in 0..40 {
        for x in 0..40 {
            let pixel = eyes.at(x, y);
            if pixel[3] != 0 {
                assert!(pixel[1] > 200);
                assert_eq!(worn.at(x, y), pixel);
                assert_eq!(bare.at(x, y)[3], 0);
                for (u, v) in [(x - 1, y), (x + 1, y), (x, y - 1), (x, y + 1)] {
                    let socket = bare.at(u, v);
                    assert!(socket[..3].iter().all(|c| *c < 25));
                    assert_eq!(socket[3], 255);
                }
                count += 1;
            }
        }
    }
    assert_eq!(count, 2);
    for yaw in [90., 270.] {
        let profile = view::worn(&ghost::figure(), 240, yaw, 6., true);
        assert!((0..240).all(|y| (0..240).all(|x| profile.at(x, y)[1] < 120)));
    }
}

#[test]
fn the_eyes_stay_separate_at_twenty_blocks() {
    let proof = view::distances(&ghost::figure());
    // At 20 blocks each glimmer covers only about two source-screen pixels.
    let centre = proof.w - 150;
    let left = centre - 10;
    let mut groups = 0;
    let mut lit = false;
    for x in left..centre + 10 {
        let eye = (proof.h / 2 - 26..proof.h / 2 - 15).any(|y| proof.at(x, y)[1] > 120);
        if eye && !lit {
            groups += 1;
        }
        lit = eye;
    }
    assert_eq!(groups, 2);
}
