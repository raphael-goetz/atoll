//! Geometry and transform contracts shared with Studio and the rig runtime.
#![allow(clippy::unwrap_used)]

use atoll_model::{
    BakeCode, BakeError, BakeProfile, BakedRig, Direction, ElementRotation, Model, RuntimeRig,
    bake, import_bbmodel,
};
use serde_json::{Value, json};

const CURRENT: BakeProfile = BakeProfile::Java26_4_1;
const LEGACY: BakeProfile = BakeProfile::Java1_21_4;

fn model() -> Model {
    let source = json!({
        "meta":{"format_version":"5.0"},
        "resolution":{"width":32,"height":16},
        "textures":[{"path":"oak.png"}],
        "outliner":[{"uuid":"hub","name":"hub","origin":[3,4,0],"rotation":[0,15,0],
            "children":[{"uuid":"leaf","name":"leaf","origin":[3,5,0],"children":["a","z"]}]}],
        "elements":[
            {"uuid":"a","from":[2,4,0],"to":[4,6,2],"rotation":[0,0,-22.5],
             "origin":[3,4,0],"rescale":true,"faces":{"west":{"texture":0,"uv":[32,4,8,7]}}},
            {"uuid":"z","from":[-44,5,0],"to":[50,6,1],"inflate":1,"origin":[3,5,1],
             "rotation":[30,0,0],"faces":{"south":{"texture":0,"uv":[0,0,4,2]}}}
        ]
    });
    import_bbmodel(&serde_json::to_vec(&source).unwrap(), |_| {
        Some("ab".repeat(32).parse().unwrap())
    })
    .unwrap()
    .model
}

#[test]
fn legacy_split_preserves_local_pivots_and_exact_rotation_of_other_elements() {
    let source = model();
    let result = bake(&source, LEGACY).unwrap();
    let [hub, leaf, child] = result.nodes.as_slice() else {
        panic!()
    };
    assert!(hub.display.is_none());
    assert_eq!(leaf.parent, Some(0));
    assert_eq!(leaf.pivot, [0., 1., 0.]);
    let direct = leaf.display.as_ref().unwrap();
    assert_eq!(direct.elements.len(), 1);
    assert_eq!(
        direct.elements[0].rotation,
        Some(ElementRotation::Axis {
            axis: 'z',
            angle: -22.5,
            origin: [8., 7., 8.],
            rescale: true,
        })
    );
    assert_eq!(
        direct.elements[0].faces[&Direction::West].uv,
        [16., 4., 4., 7.]
    );
    assert_eq!(child.id, "cube:z");
    assert_eq!(child.parent, Some(1));
    assert_eq!(child.pivot, [0., 0., 1.]);
    assert_eq!(child.rotation, [30., 0., 0.]);
    let split = child.display.as_ref().unwrap();
    assert_eq!(split.scale, 0.5);
    assert_eq!(split.compensation, 2.);
    assert_eq!(split.elements[0].from, [-16., 7.5, 7.]);
    assert_eq!(split.elements[0].to, [32., 9., 8.5]);
    assert!(split.elements[0].rotation.is_none());
    assert_eq!(result.diagnostics[0].code, BakeCode::SplitRotation);
    assert_eq!(result.diagnostics[0].path, "/bones/1/cubes/1/rotation");
    let bytes = serde_json::to_vec(&result).unwrap();
    assert_eq!(serde_json::from_slice::<BakedRig>(&bytes).unwrap(), result);

    let current = bake(&source, CURRENT).unwrap();
    assert_eq!(current.nodes.len(), 2);
    let combined = current.nodes[1].display.as_ref().unwrap();
    assert_eq!(combined.scale, 0.5);
    assert_eq!(
        combined.elements[0].rotation,
        Some(ElementRotation::Xyz {
            x: 0.,
            y: 0.,
            z: -22.5,
            origin: [8., 7.5, 8.],
            rescale: true,
        })
    );
    assert_eq!(combined.textures.len(), 1);
    assert_eq!(current.diagnostics[0].path, "/bones/1/cubes/1");
    assert_eq!(current.diagnostics[0].code, BakeCode::ScaledGeometry);
}

#[test]
fn split_only_bone_keeps_its_transform_and_rescales_about_the_cube_pivot() {
    let mut source = model();
    source.bones[1].cubes.truncate(1);
    source.bones[1].cubes[0].rotation = [0., 0., 30.];
    let result = bake(&source, LEGACY).unwrap();
    assert!(result.nodes[1].display.is_none());
    let child = &result.nodes[2];
    assert_eq!(child.parent, Some(1));
    assert_eq!(child.pivot, [0., -1., 0.]);
    let element = &child.display.as_ref().unwrap().elements[0];
    assert!(element.rotation.is_none());
    let factor = 2. / 3_f64.sqrt();
    assert!((element.from[0] - (8. - factor)).abs() < 1e-12);
    assert!((element.to[1] - (8. + 2. * factor)).abs() < 1e-12);
    assert_eq!(element.to[2], 10.);
    source.bones[0].visibility = false;
    assert!(
        bake(&source, LEGACY)
            .unwrap()
            .nodes
            .iter()
            .all(|n| n.display.is_none())
    );
}

#[test]
fn broken_references_and_nonfinite_geometry_cannot_be_published() {
    let mut source = model();
    source.bones[1].cubes[0]
        .faces
        .get_mut(&Direction::West)
        .unwrap()
        .texture = None;
    assert_eq!(
        bake(&source, CURRENT),
        Err(BakeError::MissingTexture {
            path: "/bones/1/cubes/0/faces/west/texture".into(),
        })
    );
    let mut source = model();
    source.bones[1].cubes[0].to[0] = f64::INFINITY;
    assert!(bake(&source, CURRENT).is_err());
    source.bones[0].parent = Some(0);
    assert!(
        matches!(bake(&source,CURRENT), Err(BakeError::Invalid { path, .. }) if path == "/bones/0/parent")
    );
}

#[test]
fn unpainted_is_distinct_from_an_invalid_texture_index() {
    let mut source = json!({
        "meta":{"format_version":"5.0"},"resolution":{"width":16,"height":16},
        "elements":[{"uuid":"guide","from":[0,0,0],"to":[1,1,1],"faces":{"east":{"uv":[0,0,1,1]}}}]
    });
    let compile = |value: &Value| {
        let model = import_bbmodel(&serde_json::to_vec(value).unwrap(), |_| None)
            .unwrap()
            .model;
        bake(&model, CURRENT)
    };
    let rig = compile(&source).unwrap();
    assert!(rig.nodes[0].display.is_none());
    assert_eq!(rig.diagnostics[0].code, BakeCode::UnpaintedCube);
    source["elements"][0]["faces"]["east"]["texture"] = json!(9);
    assert!(matches!(
        compile(&source),
        Err(BakeError::MissingTexture { .. })
    ));
}

#[test]
fn runtime_schema_includes_selector_and_scale_contract() {
    let schema = schemars::schema_for!(RuntimeRig);
    let root = schema.as_value();
    assert_eq!(root["properties"]["nodes"]["type"], "array");
    let props = &root["$defs"]["RuntimeDisplay"]["properties"];
    for field in ["scale", "compensation", "item_model"] {
        assert!(props[field].is_object());
    }
}

#[test]
fn studio_previews_baked_groups_with_their_runtime_selectors() {
    use atoll_model::rig::{Affine, DisplayOptions, Motion, Rig};

    let baked = bake(&model(), LEGACY).unwrap();
    assert!(Rig::from_baked(&baked, |_| None).is_err());
    let rig = Rig::from_baked(&baked, |id| {
        let selector = match id {
            "bone:leaf" => "preview:leaf",
            "cube:z" => "preview:z",
            _ => panic!("transform-only parent requested an item"),
        };
        selector.parse().ok()
    })
    .unwrap();
    let pose = rig.pose(Affine::IDENTITY, Motion::Rest).unwrap();
    assert_eq!(pose.worlds().len(), 3);
    let displays = pose.displays(DisplayOptions::default()).unwrap();
    let [leaf, child] = displays.items() else {
        panic!()
    };
    assert_eq!(leaf.item_model.as_str(), "preview:leaf");
    assert_eq!(child.item_model.as_str(), "preview:z");
    assert_eq!(leaf.transform.scale, [1.; 3]);
    assert_eq!(child.transform.scale, [2.; 3]);
}
