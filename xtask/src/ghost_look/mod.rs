//! Rebuild Ghost House artwork without the client, a renderer or a network.
mod art;
mod face;
mod ghost;
mod icons;
mod model;
mod props;
mod sheet;
mod sound;
mod spectrum;
mod view;

use std::{collections::BTreeMap, fs, io::Write, path::Path};

use anyhow::{Context, Result, bail, ensure};

const LOOK: &str = "crates/atoll-game-sdk/examples/ghost-house/look";
type Files = BTreeMap<String, Vec<u8>>;

// Keep the order of the game's colour, weapon, kind and ghost ability tables.
const KEYS: &[(&str, &str)] = &[
    ("key_red", "Red key · Square"),
    ("key_blue", "Blue key · Diamond"),
    ("key_yellow", "Yellow key · Sun"),
    ("key_green", "Green key · Cross"),
];
const TOOLS: &[(&str, &str, &str)] = &[
    ("poker", "Fire poker", "iron_sword"),
    ("axe", "Wood axe", "iron_axe"),
    ("sickle", "Sickle", "iron_hoe"),
];
const ICONS: &[(&str, &str)] = &[
    ("runner", "Runner"),
    ("shade", "Shade"),
    ("medium", "Medium"),
    ("locksmith", "Locksmith"),
    ("medic", "Medic"),
    ("trapper", "Trapper"),
    ("shriek", "Shriek"),
    ("soul_sight", "Soul sight"),
    ("frenzy", "Frenzy"),
    ("phantom_step", "Phantom step"),
];

fn pictures() -> Result<Files> {
    let mut files = Files::new();
    let shroud = ghost::atlas().png()?;
    let ghost = ghost::mourner();
    files.insert(
        "ghost.bbmodel".into(),
        serde_json::to_vec(&ghost.project(&shroud, ghost::display()))?,
    );
    files.insert(
        "models/ghost.json".into(),
        serde_json::to_vec(&ghost.java("shroud", ghost::display()))?,
    );
    files.insert("textures/item/shroud.png".into(), shroud);
    files.insert("textures/font/face.png".into(), face::face().png()?);
    files.insert("textures/item/ironwork.png".into(), props::atlas().png()?);
    for (i, &(key, _)) in KEYS.iter().enumerate() {
        let model = props::key(i).java("ironwork", props::display(true));
        files.insert(format!("models/{key}.json"), serde_json::to_vec(&model)?);
    }
    for (i, &(key, _, _)) in TOOLS.iter().enumerate() {
        let model = props::implement(i).java("ironwork", props::display(false));
        files.insert(format!("models/{key}.json"), serde_json::to_vec(&model)?);
    }
    for &(key, _) in ICONS {
        let model = serde_json::json!({"parent":"minecraft:item/generated",
            "textures":{"layer0":format!("ghost_house:item/{key}")}});
        files.insert(format!("models/{key}.json"), serde_json::to_vec(&model)?);
        files.insert(format!("textures/item/{key}.png"), icons::icon(key)?.png()?);
    }
    Ok(files)
}

// Generate in memory before replacing anything. A failed write must never
// truncate a checked-in asset. Leave unrecognised files alone.
fn save(path: &Path, bytes: &[u8]) -> Result<()> {
    if fs::read(path).is_ok_and(|old| old == bytes) {
        return Ok(());
    }
    let dir = path.parent().context("missing output folder")?;
    fs::create_dir_all(dir)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.write_all(bytes)?;
    tmp.persist(path)?;
    Ok(())
}

pub(super) fn run(root: &Path, args: &[&str]) -> Result<()> {
    let dir = root.join(LOOK);
    let files = match args {
        [] => pictures()?,
        #[cfg(feature = "ghost-sounds")]
        ["--sounds"] => {
            let mut files = pictures()?;
            for cue in sound::CUES {
                let clip = cue.ogg().with_context(|| format!("encoding {}", cue.key))?;
                files.insert(format!("sounds/{}.ogg", cue.key), clip);
            }
            files
        }
        #[cfg(not(feature = "ghost-sounds"))]
        ["--sounds"] => {
            bail!("use cargo run -p xtask --features ghost-sounds -- ghost-look --sounds")
        }
        ["--sheet", folder] => return sheet::write(Path::new(folder)),
        _ => bail!("usage: cargo xtask ghost-look [--sounds | --sheet DIR]"),
    };
    let bytes = files.values().map(Vec::len).sum::<usize>();
    ensure!(bytes <= 2 * 1024 * 1024, "Ghost House assets exceed 2 MiB");
    for (name, data) in &files {
        save(&dir.join(name), data).with_context(|| format!("writing {name}"))?;
    }
    println!("Ghost House — {} files, {bytes} bytes", files.len());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use atoll_model::{TextureSource, import_bbmodel};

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
        let java: serde_json::Value = serde_json::from_slice(&files["models/ghost.json"])?;
        let elements = java["elements"]
            .as_array()
            .context("missing ghost geometry")?;
        assert_eq!(cubes.len(), elements.len());
        for (cube, element) in cubes.iter().zip(elements) {
            assert_eq!(element["from"], serde_json::json!(cube.from));
            assert_eq!(element["to"], serde_json::json!(cube.to));
            assert!(
                cube.from
                    .iter()
                    .chain(&cube.to)
                    .all(|p| (-16.0..=32.).contains(p))
            );
        }
        let scale: [f64; 3] = serde_json::from_value(java["display"]["head"]["scale"].clone())?;
        assert!(scale.iter().all(|s| (0.0..=4.).contains(s)));
        Ok(())
    }
}
