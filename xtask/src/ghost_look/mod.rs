//! Rebuild Ghost House artwork without the client, a renderer or a network.
mod art;
mod content;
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
    ("runner", "Runner · Dash"),
    ("shade", "Shade · Vanish"),
    ("medium", "Medium · Sense"),
    ("locksmith", "Locksmith · Trail"),
    ("medic", "Medic · Mend"),
    ("trapper", "Trapper · Snare"),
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
    files.insert(
        "models/eyes.json".into(),
        serde_json::to_vec(&ghost::eyes().java("shroud", ghost::display()))?,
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

fn assemble(dir: &Path, encode: bool) -> Result<Files> {
    let mut files = pictures()?;
    for cue in sound::CUES {
        let name = format!("sounds/{}.ogg", cue.key);
        let data = if encode {
            #[cfg(feature = "ghost-sounds")]
            {
                cue.ogg().with_context(|| format!("encoding {}", cue.key))?
            }
            #[cfg(not(feature = "ghost-sounds"))]
            bail!("use cargo run -p xtask --features ghost-sounds -- ghost-look --sounds")
        } else {
            fs::read(dir.join(&name)).with_context(|| format!("reading {name}"))?
        };
        files.insert(name, data);
    }
    content::bind(&mut files)?;
    Ok(files)
}

pub(super) fn run(root: &Path, args: &[&str]) -> Result<()> {
    let dir = root.join(LOOK);
    let encode = match args {
        [] => false,
        ["--sounds"] => true,
        ["--sheet", folder] => return sheet::write(Path::new(folder)),
        _ => bail!("usage: cargo xtask ghost-look [--sounds | --sheet DIR]"),
    };
    let mut files = assemble(&dir, encode)?;
    let bytes = files.values().map(Vec::len).sum::<usize>();
    ensure!(bytes <= 2 * 1024 * 1024, "Ghost House assets exceed 2 MiB");
    // Publish the digests last so a failure cannot expose new references
    // before their files have been written.
    let assets = files.remove("assets.json").context("missing asset map")?;
    let entries = files.remove("entries.json").context("missing entries")?;
    for (name, data) in &files {
        if !encode && name.ends_with(".ogg") {
            continue;
        }
        save(&dir.join(name), data).with_context(|| format!("writing {name}"))?;
    }
    save(&dir.join("assets.json"), &assets)?;
    save(&dir.join("entries.json"), &entries)?;
    println!("Ghost House — {} files, {bytes} bytes", files.len() + 2);
    Ok(())
}

#[cfg(test)]
mod tests;
