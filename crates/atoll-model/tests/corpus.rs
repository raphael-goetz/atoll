//! Local acceptance check. Set ATOLL_BBMODEL_CORPUS to a directory and run
//! cargo test -p atoll-model --test corpus -- --ignored --nocapture.
//! Never print model content, asset keys, UUIDs or filesystem paths.

use std::{
    collections::BTreeMap,
    env, fs, io,
    path::{Path, PathBuf},
};

use atoll_model::{
    AnimationClip, ImportError, Interpolation, Model, TextureSource, import_bbmodel,
};
use serde_json::Value;

fn discover(root: &Path) -> io::Result<Vec<PathBuf>> {
    let mut pending = vec![root.to_owned()];
    let mut files = Vec::new();
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let kind = entry.file_type()?;
            if kind.is_dir() {
                pending.push(entry.path());
            } else if kind.is_file()
                && entry
                    .path()
                    .extension()
                    .is_some_and(|s| s.eq_ignore_ascii_case("bbmodel"))
            {
                files.push(entry.path());
            }
        }
    }
    files.sort();
    Ok(files)
}

fn list(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

// Independently compare every child → parent relationship, including loose
// elements and transform-only parents. Don't count dormant editor metadata.
fn matches_source(model: &Model, source: &Value) -> bool {
    let mut expected = BTreeMap::new();
    let groups: BTreeMap<_, _> = list(&source["groups"])
        .iter()
        .filter_map(|g| Some((g["uuid"].as_str()?, g)))
        .collect();
    let mut pending = vec![(None, list(&source["outliner"]))];
    if list(&source["outliner"]).is_empty() {
        for element in list(&source["elements"]) {
            if let Some(id) = element["uuid"].as_str() {
                expected.insert(id, None);
            }
        }
    }
    while let Some((parent, nodes)) = pending.pop() {
        for node in nodes {
            let Some(id) = node.as_str().or_else(|| node["uuid"].as_str()) else {
                return false;
            };
            if expected.insert(id, parent).is_some() {
                return false;
            }
            let mut children = list(&node["children"]);
            if children.is_empty()
                && let Some(group) = groups.get(id)
            {
                children = list(&group["children"]);
            }
            pending.push((Some(id), children));
        }
    }
    let mut actual = BTreeMap::new();
    for (index, bone) in model.bones.iter().enumerate() {
        if let Some(id) = bone.uuid.as_deref() {
            if bone.parent.is_some_and(|p| p >= index) {
                return false;
            }
            actual.insert(id, bone.parent.and_then(|p| model.bones[p].uuid.as_deref()));
        }
        for id in bone
            .cubes
            .iter()
            .map(|c| &c.uuid)
            .chain(bone.locators.iter().map(|l| &l.uuid))
        {
            actual.insert(id.as_str(), bone.uuid.as_deref());
        }
    }
    let clips = list(&source["animations"]);
    let frames: usize = clips
        .iter()
        .filter_map(|clip| clip["animators"].as_object())
        .flat_map(|animators| animators.values())
        .map(|animator| list(&animator["keyframes"]).len())
        .sum();
    expected == actual
        && model.animations.len() == clips.len()
        && model
            .animations
            .iter()
            .map(AnimationClip::keyframe_count)
            .sum::<usize>()
            == frames
        && model.textures.len() == list(&source["textures"]).len()
        && model
            .bones
            .iter()
            .map(|b| b.cubes.len() + b.locators.len())
            .sum::<usize>()
            == list(&source["elements"]).len()
}

#[test]
#[ignore = "requires a local ATOLL_BBMODEL_CORPUS directory"]
fn import_directory() -> Result<(), Box<dyn std::error::Error>> {
    let root = env::var_os("ATOLL_BBMODEL_CORPUS").ok_or("ATOLL_BBMODEL_CORPUS is required")?;
    let files = discover(Path::new(&root))?;
    assert!(!files.is_empty(), "no .bbmodel files found");
    let mut imported = 0;
    let (mut groups, mut cubes, mut locators, mut textures, mut clips, mut frames) =
        (0, 0, 0, 0, 0, 0);
    let mut curves = BTreeMap::new();
    let mut findings = BTreeMap::new();
    for (i, path) in files.iter().enumerate() {
        let Ok(bytes) = fs::read(path) else {
            eprintln!("input {i} could not be read");
            continue;
        };
        let result = import_bbmodel(&bytes, |source| match source {
            TextureSource::Embedded(png) => blake3::hash(png).to_hex().as_str().parse().ok(),
            TextureSource::Path(_) => None,
        });
        let import = match result {
            Ok(import) => import,
            Err(error) => {
                let reason = match error {
                    ImportError::Unsupported(_) => "unsupported geometry",
                    ImportError::Invalid { reason, .. } | ImportError::Json { reason, .. } => {
                        reason
                    }
                };
                eprintln!("input {i} failed: {reason}");
                continue;
            }
        };
        let model = import.model;
        if !matches_source(&model, &serde_json::from_slice(&bytes)?) {
            eprintln!("input {i} failed source comparison");
            continue;
        }
        imported += 1;
        for finding in import.report.diagnostics {
            *findings.entry(finding.code).or_insert(0) += 1;
        }
        for bone in model.bones {
            groups += usize::from(bone.uuid.is_some());
            cubes += bone.cubes.len();
            locators += bone.locators.len();
        }
        textures += model.textures.len();
        clips += model.animations.len();
        for clip in model.animations {
            frames += clip.keyframe_count();
            for track in clip.animators.values() {
                for key in track
                    .position
                    .iter()
                    .chain(&track.rotation)
                    .chain(&track.scale)
                {
                    let interpolation = match key.interpolation {
                        Interpolation::Linear => "linear",
                        Interpolation::Step => "step",
                        Interpolation::CatmullRom => "catmull_rom",
                        Interpolation::Bezier(_) => "bezier",
                    };
                    *curves.entry(interpolation).or_insert(0) += 1;
                }
            }
        }
    }
    println!(
        "imported {imported}/{} with matching hierarchy and totals, {groups} groups, {cubes} cubes, {locators} locators, {textures} textures, {clips} clips, {frames} keyframes {curves:?}, diagnostics {findings:?}",
        files.len()
    );
    assert_eq!(imported, files.len());
    Ok(())
}
