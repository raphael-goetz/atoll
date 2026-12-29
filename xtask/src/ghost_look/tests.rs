use super::*;
use atoll_model::{Resolution, TextureSource, import_bbmodel, import_java_model};
use atoll_pack::assets::{
    AssetMetadata, AssetPipeline, DeclaredKind, GlyphGrid, Limits, TexturePurpose,
};

#[test]
fn embedded_shroud_imports_and_matches_the_equipped_geometry() -> Result<()> {
    let files = pictures()?;
    let project = import_bbmodel(&files["ghost.bbmodel"], |source| {
        let TextureSource::Embedded(png) = source else {
            return None;
        };
        assert_eq!(png, files["textures/item/shroud.png"]);
        blake3::hash(png).to_hex().as_str().parse().ok()
    })?;
    assert!(project.report.diagnostics.is_empty(), "{}", project.report);
    assert_eq!(project.model.textures.len(), 1);
    let cubes = project
        .model
        .bones
        .iter()
        .flat_map(|b| &b.cubes)
        .collect::<Vec<_>>();
    let bytes = &files["models/ghost.json"];
    let imported = import_java_model(bytes, &BTreeMap::new(), |sprite| {
        assert_eq!(sprite, "ghost_house:item/shroud");
        let hash = blake3::hash(&files["textures/item/shroud.png"]);
        Some((
            hash.to_hex().as_str().parse().ok()?,
            Resolution {
                width: 128,
                height: 128,
            },
        ))
    })?;
    assert!(
        imported.report.diagnostics.is_empty(),
        "{}",
        imported.report
    );
    let root = &imported.model.bones[0];
    assert_eq!(cubes.len(), root.cubes.len());
    for (cube, element) in cubes.iter().zip(&root.cubes) {
        let centre = |p: [f64; 3]| -> [f64; 3] { std::array::from_fn(|i| p[i] - root.pivot[i]) };
        assert_eq!(element.from, centre(cube.from));
        assert_eq!(element.to, centre(cube.to));
        assert_eq!(element.origin, centre(cube.origin));
        assert_eq!(element.rotation, cube.rotation);
        for (dir, face) in &cube.faces {
            assert_eq!(element.faces[dir].uv, face.uv.map(|n| n / 8.));
        }
    }
    let java: serde_json::Value = serde_json::from_slice(bytes)?;
    let scale: [f64; 3] = serde_json::from_value(java["display"]["head"]["scale"].clone())?;
    assert!(scale.iter().all(|s| (0.0..=4.).contains(s)));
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
    let mut silhouettes = std::collections::BTreeSet::new();
    for i in 0..KEYS.len() {
        let mask: Vec<_> = props::key(i)
            .cubes
            .iter()
            .map(|part| (part.from.map(f64::to_bits), part.to.map(f64::to_bits)))
            .collect();
        assert!(silhouettes.insert(mask), "key {i} only differs by colour");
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
                assert_eq!((image.width, image.height), (256, 256))
            }
            AssetMetadata::Texture { image, animation } => {
                assert!(animation.is_none());
                if ICONS
                    .iter()
                    .any(|(name, _)| path == format!("textures/item/{name}.png"))
                {
                    assert_eq!((image.width, image.height), (32, 32));
                }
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
        }
        if ICONS
            .iter()
            .any(|&(key, _)| row.key.as_str() == format!("ghost_house:{key}"))
        {
            assert_eq!(row.payload["components"]["use_cooldown"]["seconds"], 0.05);
        }
        pins.push(DraftEdit::Pin(row.reference()));
    }
    assert_eq!(pins.len(), 33);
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
    assert_eq!(pack.manifest.allocations.item_models.len(), 21);
    let hud = pack.manifest.hud_registry(&pack.registry)?;
    let line = hud.preview(title.id, "en-US", &Default::default())?;
    assert_eq!(line.runs.len(), 1);
    assert_eq!(line.runs[0].advance, 101.);
    let mut zip = ZipArchive::new(std::io::Cursor::new(&pack.zip))?;
    let mut read =
        |name: &str| -> Result<Value> { Ok(serde_json::from_reader(zip.by_name(name)?)?) };
    let ghost = read("assets/ghost_house/models/item/ghost.json")?;
    assert_eq!(ghost["display"]["head"], ghost::display()["head"]);
    assert_eq!(read("assets/ghost_house/models/item/haunt.json")?, ghost);
    assert_eq!(
        read("assets/ghost_house/models/item/be_haunted.json")?,
        read("assets/ghost_house/models/item/key_yellow.json")?
    );
    let eyes = read("assets/ghost_house/models/item/eyes.json")?;
    assert_eq!(eyes["display"]["head"], ghost["display"]["head"]);
    let glimmers = eyes["elements"].as_array().context("missing eyes")?;
    assert_eq!(glimmers.len(), 2);
    let figure = ghost["elements"].as_array().context("missing ghost")?;
    let luminous: Vec<_> = figure
        .iter()
        .filter(|e| e.get("light_emission").is_some())
        .collect();
    assert_eq!(luminous.len(), 2);
    for (eye, worn) in glimmers.iter().zip(luminous) {
        assert_eq!(eye["to"], worn["to"]);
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
fn the_eyes_stay_separate_at_twenty_blocks() {
    let proof = view::distances(&ghost::mourner(), &ghost::atlas());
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
