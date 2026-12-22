//! Local import and bake check. Set ATOLL_BBMODEL_CORPUS to a directory and run
//! cargo test -p atoll-model --test all corpus:: -- --ignored --nocapture.
//! Never print model content, asset keys, UUIDs or filesystem paths.

use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs, io,
    path::{Path, PathBuf},
};

use atoll_model::{
    AnimationClip, BakeCode, BakeProfile, BakedRig, ImportError, Interpolation, Model,
    TextureSource, bake, import_bbmodel,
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

#[derive(Default, Debug)]
struct BakeTotals {
    models: usize,
    nodes: usize,
    displays: usize,
    splits: usize,
    elements: usize,
    unpainted: usize,
    scaled: usize,
    diagnostics: usize,
}

impl BakeTotals {
    // Compare against the IR by stable ID. A target may insert display children
    // and reorder siblings, so source and output array indices need not match.
    fn check(&mut self, model: &Model, profile: BakeProfile, rig: &BakedRig) {
        let nodes: BTreeMap<_, _> = rig
            .nodes
            .iter()
            .enumerate()
            .map(|(index, node)| (node.id.as_str(), index))
            .collect();
        assert_eq!(nodes.len(), rig.nodes.len());
        let mut visible = Vec::new();
        let mut indices = Vec::new();
        let mut splits = 0;
        let mut unpainted = 0;
        for bone in &model.bones {
            let id = bone
                .uuid
                .as_ref()
                .map_or_else(|| "root".to_owned(), |id| format!("bone:{id}"));
            let index = nodes[id.as_str()];
            let node = &rig.nodes[index];
            assert!(node.pivot == bone.pivot && node.rotation == bone.rotation);
            assert_eq!(node.parent, bone.parent.map(|p| indices[p]));
            indices.push(index);
            let render = bone.visibility && bone.export && bone.parent.is_none_or(|p| visible[p]);
            visible.push(render);
            let mut elements = 0;
            let mut textures = BTreeSet::new();
            for cube in &bone.cubes {
                if !render || !cube.visibility || !cube.export || cube.faces.is_empty() {
                    continue;
                }
                if cube.faces.values().all(|face| face.unassigned) {
                    unpainted += 1;
                    continue;
                }
                let hashes = cube
                    .faces
                    .values()
                    .filter_map(|face| model.textures[face.texture?].hash.as_ref());
                let child = nodes.get(format!("cube:{}", cube.uuid).as_str());
                assert_eq!(child.is_none(), profile.supports_rotation(cube.rotation));
                if let Some(&child) = child {
                    let split = &rig.nodes[child];
                    assert_eq!(split.parent, Some(index));
                    assert!(split.pivot == cube.origin && split.rotation == cube.rotation);
                    assert!(split.display.as_ref().is_some_and(|d| {
                        d.elements.len() == 1
                            && d.elements[0].rotation.is_none()
                            && d.textures.values().collect::<BTreeSet<_>>() == hashes.collect()
                    }));
                    splits += 1;
                } else {
                    elements += 1;
                    textures.extend(hashes);
                }
            }
            assert_eq!(node.display.is_some(), elements != 0);
            if let Some(display) = &node.display {
                assert_eq!(display.elements.len(), elements);
                assert!(display.textures.values().collect::<BTreeSet<_>>() == textures);
            }
        }
        assert_eq!(rig.nodes.len(), model.bones.len() + splits);
        assert_eq!(
            rig.diagnostics
                .iter()
                .filter(|d| d.code == BakeCode::UnpaintedCube)
                .count(),
            unpainted
        );
        for (index, node) in rig.nodes.iter().enumerate() {
            assert!(node.parent.is_none_or(|p| p < index));
            let Some(display) = &node.display else {
                continue;
            };
            assert!(display.scale > 0.0 && display.scale <= 1.0);
            assert!((display.scale * display.compensation - 1.0).abs() <= f64::EPSILON);
            assert!(!display.textures.is_empty());
            for element in &display.elements {
                assert!(!element.faces.is_empty());
                for face in element.faces.values() {
                    assert!(
                        face.texture
                            .strip_prefix('#')
                            .is_some_and(|slot| display.textures.contains_key(slot))
                    );
                }
                assert!(
                    element
                        .from
                        .iter()
                        .chain(&element.to)
                        .all(|n| (-16.0..=32.0).contains(n))
                );
            }
            self.displays += 1;
            self.scaled += usize::from(display.scale < 1.0);
            self.elements += display.elements.len();
        }
        self.models += 1;
        self.nodes += rig.nodes.len();
        self.splits += splits;
        self.unpainted += unpainted;
        self.diagnostics += rig.diagnostics.len();
    }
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
    let mut bakes = [
        (BakeProfile::Java26_4_1, BakeTotals::default()),
        (BakeProfile::Java1_21_4, BakeTotals::default()),
    ];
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
        let ir = serde_json::to_value(&model)?;
        for (profile, totals) in &mut bakes {
            match bake(&model, *profile) {
                Ok(rig) => {
                    assert!(
                        rig.diagnostics
                            .iter()
                            .all(|d| ir.pointer(&d.path).is_some())
                    );
                    totals.check(&model, *profile, &rig);
                }
                Err(_) => eprintln!("input {i} failed to bake for {profile:?}"),
            }
        }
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
    for (profile, totals) in &bakes {
        println!("{profile:?} {totals:?}");
    }
    assert_eq!(imported, files.len());
    assert!(bakes.iter().all(|(_, totals)| totals.models == files.len()));
    Ok(())
}
