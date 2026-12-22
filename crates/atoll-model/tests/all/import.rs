//! Synthetic whole-project import and wire-format checks.

#![allow(clippy::unwrap_used)]

use atoll_model::{
    DiagnosticCode, Direction, ImportError, ImportOptions, ImportedModel, Model, TextureSource,
    import_bbmodel,
};
use schemars::schema_for;
use serde_json::{Value, json};

fn project() -> Value {
    json!({
        "name":"hinge",
        "meta":{"format_version":"5.0.1","model_format":"free","box_uv":false},
        "resolution":{"width":16,"height":32},
        "groups":[
            {"uuid":"pin","name":"pin","origin":[3,6,9],"rotation":[0,15,0]},
            {"uuid":"base","name":"base","pivot":[2,4,8],"visibility":false}
        ],
        "elements":[
            {"type":"cube","uuid":"plate","name":"plate","from":[2,6,8],"to":[4,7,10],
             "origin":[3,7,9],"inflate":0.25,"rescale":true,"rotation":[0,0,22.5],
             "faces":{"north":{"texture":0,"uv":[2,1,0,2],"rotation":90}}},
            {"type":"locator","uuid":"end","name":"end","position":[3,9,9]}
        ],
        "outliner":[{"uuid":"base","children":[{"uuid":"pin","children":["plate","end"]}]}],
        "textures":[{"path":"wood/oak.png","name":"oak.png"}],
        "animations":[{"name":"open","length":1,"loop":"once","animators":{
            "pin":{"type":"bone","keyframes":[
                {"channel":"rotation","time":1,"data_points":[{"x":0,"y":"90","z":0}]}
            ]}
        }}]
    })
}

fn import(project: &Value) -> Result<ImportedModel, ImportError> {
    import_bbmodel(&serde_json::to_vec(project).unwrap(), |source| {
        assert_eq!(source, TextureSource::Path("wood/oak.png"));
        Some("ab".repeat(32).parse().unwrap())
    })
}

#[test]
fn separate_groups_have_a_stable_parent_first_ir_and_schema() {
    let source = project();
    let result = import(&source).unwrap();
    assert!(result.report.diagnostics.is_empty());
    let bytes = serde_json::to_vec(&result.model).unwrap();
    // Pin field order and numeric representation as well as local coordinates.
    let snapshot = concat!(
        r#"{"name":"hinge","meta":{"format_version":"5.0.1","model_format":"free","box_uv":false},"#,
        r#""resolution":{"width":16,"height":32},"bones":["#,
        r#"{"uuid":"base","name":"base","parent":null,"pivot":[2.0,4.0,8.0],"rotation":[0.0,0.0,0.0],"#,
        r#""visibility":false,"export":true,"cubes":[],"locators":[]},"#,
        r#"{"uuid":"pin","name":"pin","parent":0,"pivot":[1.0,2.0,1.0],"rotation":[0.0,15.0,0.0],"#,
        r#""visibility":true,"export":true,"cubes":[{"uuid":"plate","name":"plate","#,
        r#""from":[-1.0,0.0,-1.0],"to":[1.0,1.0,1.0],"origin":[0.0,1.0,0.0],"rotation":[0.0,0.0,22.5],"#,
        r#""inflate":0.25,"rescale":true,"visibility":true,"export":true,"box_uv":false,"mirror_uv":false,"uv_offset":[0.0,0.0],"#,
        r#""faces":{"north":{"uv":[2.0,1.0,0.0,2.0],"rotation":90,"texture":0}}}],"#,
        r#""locators":[{"uuid":"end","name":"end","position":[0.0,3.0,0.0],"rotation":[0.0,0.0,0.0],"#,
        r#""visibility":true,"ignore_inherited_scale":false}]}],"#,
        r#""textures":[{"uuid":null,"id":"0","name":"oak.png","uv_resolution":{"width":16,"height":32},"#,
        r#""size":null,"path":"wood/oak.png","hash":"abababababababababababababababababababababababababababababababab"}],"#,
        r#""animations":[{"name":"open","length":1.0,"loop_mode":"once","override_previous":false,"#,
        r#""blend_weight":1.0,"start_delay":0.0,"loop_delay":0.0,"animators":{"pin":{"rotation_global":false,"#,
        r#""quaternion_interpolation":false,"rotation":[{"time":1.0,"interpolation":"linear","#,
        r#""data_points":[[0.0,90.0,0.0]]}],"position":[],"scale":[]}}}]}"#,
    );
    assert_eq!(std::str::from_utf8(&bytes).unwrap(), snapshot);
    assert_eq!(
        serde_json::from_str::<Model>(snapshot).unwrap(),
        result.model
    );

    let mut reordered = source;
    reordered["groups"].as_array_mut().unwrap().reverse();
    reordered["elements"].as_array_mut().unwrap().reverse();
    reordered["outliner"][0]["isOpen"] = json!(false);
    assert_eq!(
        serde_json::to_vec(&import(&reordered).unwrap().model).unwrap(),
        bytes
    );

    let schema = schema_for!(Model);
    let defs = &schema.as_value()["$defs"];
    for name in [
        "Bone",
        "Cube",
        "Face",
        "Locator",
        "Texture",
        "AnimationClip",
        "Keyframe",
        "Interpolation",
    ] {
        assert!(defs[name].is_object(), "missing schema for {name}");
    }
    assert_eq!(defs["Keyframe"]["properties"]["data_points"]["maxItems"], 2);
    assert_eq!(defs["Resolution"]["properties"]["height"]["minimum"], 1);
}

#[test]
fn legacy_inline_groups_migrate_mirroring_and_animation_axes() {
    let mut source = project();
    source["meta"] = json!({"format_version":"4.4","box_uv":true});
    source.as_object_mut().unwrap().remove("groups");
    source["outliner"] = json!([{
        "name":"pin","uuid":"pin","origin":[3,6,9],"children":["plate","end"]
    }]);
    let cube = source["elements"][0].as_object_mut().unwrap();
    cube.remove("type");
    cube.remove("faces");
    cube.insert("shade".into(), json!(false));
    let model = import(&source).unwrap().model;
    assert_eq!(model.bones.len(), 1);
    let cube = &model.bones[0].cubes[0];
    assert!(cube.box_uv && cube.mirror_uv);
    assert_eq!(cube.faces[&Direction::North].uv, [4.0, 2.0, 2.0, 3.0]);
    assert_eq!(
        model.animations[0].animators["pin"].rotation[0].data_points,
        [[0.0, -90.0, 0.0]]
    );
    source["meta"]["format_version"] = json!("4.10");
    assert!(!import(&source).unwrap().model.bones[0].cubes[0].mirror_uv);
}

#[test]
fn string_group_links_and_loose_elements_have_distinct_roots() {
    let mut source = project();
    source["outliner"] = json!(["end", "base"]);
    source["groups"][1]["children"] = json!(["pin"]);
    source["groups"][0]["children"] = json!(["plate"]);
    source["groups"]
        .as_array_mut()
        .unwrap()
        .push(json!({"name":"unused","uuid":"unused"}));
    let result = ImportOptions { max_bones: 2 }
        .import(&serde_json::to_vec(&source).unwrap(), |_| None)
        .unwrap();
    let bones = result.model.bones;
    assert_eq!(bones.len(), 3);
    assert_eq!(bones[0].uuid, None);
    assert_eq!(bones[0].locators[0].position, [3.0, 9.0, 9.0]);
    assert_eq!(bones[1].parent, None);
    assert_eq!(bones[2].parent, Some(1));
    assert_eq!(bones[2].cubes.len(), 1);
    assert_eq!(
        serde_json::to_value(result.report).unwrap(),
        json!({"diagnostics":[
            {"code":"too_many_bones","path":"/groups/1/children/0"},
            {"code":"unused_group","path":"/groups/2"},
            {"code":"missing_texture","path":"/textures/0"}
        ]})
    );
}

#[test]
fn unsupported_geometry_is_reported_together_without_emitting_a_partial_rig() {
    let mut source = project();
    source["elements"] = json!([
        {"type":"mesh","uuid":"one"},
        {"type":"texture_mesh","uuid":"two"},
        {"type":"unknown","uuid":"three"}
    ]);
    let Err(ImportError::Unsupported(report)) = import(&source) else {
        panic!("expected an unsupported geometry report");
    };
    assert_eq!(
        report
            .diagnostics
            .iter()
            .map(|d| (d.code, d.path.as_str()))
            .collect::<Vec<_>>(),
        [
            (DiagnosticCode::UnsupportedMesh, "/elements/0"),
            (DiagnosticCode::UnsupportedTextureMesh, "/elements/1"),
            (DiagnosticCode::UnsupportedElement, "/elements/2"),
        ]
    );
    let mut source = project();
    source["outliner"][0] = json!({"type":"mesh","uuid":"m","name":"mesh"});
    let Err(ImportError::Unsupported(report)) = import(&source) else {
        panic!("inline geometry must not be mistaken for an empty group");
    };
    assert_eq!(report.diagnostics[0].code, DiagnosticCode::UnsupportedMesh);
    assert_eq!(report.diagnostics[0].path, "/outliner/0");
}

fn invalid_at(source: &Value, pointer: &str) {
    match import(source) {
        Err(ImportError::Invalid { path, .. }) => assert_eq!(path, pointer),
        _ => panic!("expected a rejection at {pointer}"),
    }
}

#[test]
fn editor_diagnostics_name_the_rejected_objects_without_echoing_expressions() {
    let describe = |source: &Value| {
        let error = import(source).unwrap_err();
        error.describe(&serde_json::to_vec(source).unwrap())
    };
    let mut source = project();
    let channel = "/animations/0/animators/pin/keyframes/0/data_points/0/y";
    *source.pointer_mut(channel).unwrap() = json!("query.time");
    let message = describe(&source);
    assert!(
        message.contains(channel) && message.contains("open"),
        "{message}"
    );
    assert!(!message.contains("query.time"));

    let mut source = project();
    source["groups"][1]["uuid"] = json!("plate");
    assert!(describe(&source).contains(r#"/groups/1/uuid ("plate")"#));
    let mut source = project();
    source["groups"][0]["children"] = json!(["base"]);
    source["groups"][1]["children"] = json!(["pin"]);
    source["outliner"] = json!(["base"]);
    assert!(describe(&source).contains(r#"/groups/0/children/0 ("base")"#));

    let mut source = project();
    source["elements"][0]["type"] = json!("mesh");
    source["elements"][1]["type"] = json!("texture_mesh");
    let message = describe(&source);
    assert!(message.contains(r#"/elements/0 ("plate")"#));
    assert!(message.contains(r#"/elements/1 ("end")"#));
}

#[test]
fn rejects_broken_links_ambiguous_ids_cycles_and_conflicting_children() {
    for (field, replacement, expected) in [
        ("/groups/1/uuid", json!("plate"), "/groups/1/uuid"),
        ("/elements/1/uuid", json!("plate"), "/elements/1/uuid"),
        ("/outliner/0/uuid", json!("missing"), "/outliner/0"),
        (
            "/outliner/0/children/0/children/0",
            json!("missing"),
            "/outliner/0/children/0/children/0",
        ),
        (
            "/outliner/0/children/0/children/1",
            json!("plate"),
            "/outliner/0/children/0/children/1",
        ),
        (
            "/outliner/0/children/0/children",
            json!(["plate"]),
            "/elements/1",
        ),
        (
            "/animations/0/animators",
            json!({"unknown/~":{}}),
            "/animations/0/animators/unknown~1~0",
        ),
    ] {
        let mut source = project();
        *source.pointer_mut(field).unwrap() = replacement;
        invalid_at(&source, expected);
    }
    let mut source = project();
    source["groups"][0]["children"] = json!(["base"]);
    invalid_at(&source, "/outliner/0/children/0/children");
    source["outliner"] = json!(["base"]);
    source["groups"][1]["children"] = json!(["pin"]);
    invalid_at(&source, "/groups/0/children/0");
    let mut source = project();
    source["outliner"][0]["origin"] = json!([2, 4, 8]);
    assert!(import(&source).is_ok());
    source["outliner"][0]["origin"] = json!([2, 5, 8]);
    invalid_at(&source, "/outliner/0/origin");
}

#[test]
fn bounds_input_before_resolution_including_indirect_group_depth() {
    let mut source = project();
    source["outliner"] = json!(["0"]);
    source["groups"] = Value::Array(
        (0..41)
            .map(|i| {
                json!({
                    "name":"joint","uuid":i.to_string(),"children":[(i+1).to_string()]
                })
            })
            .collect(),
    );
    invalid_at(&source, "/groups/39/children/0");
    let nested = format!("{}0{}", "[".repeat(100), "]".repeat(100));
    let numerous = format!("[{}0]", "0,".repeat(250_000));
    for malformed in [r#"{"meta":{},"meta":{}}"#, "{}{}", &nested, &numerous] {
        assert!(matches!(
            import_bbmodel(malformed.as_bytes(), |_| panic!("unexpected lookup")),
            Err(ImportError::Json { .. })
        ));
    }
    assert!(matches!(
        import_bbmodel(&vec![b' '; 16 * 1024 * 1024 + 1], |_| None),
        Err(ImportError::Invalid { .. })
    ));
}

#[test]
fn rejects_invalid_versions_resolution_and_non_finite_local_coordinates() {
    for version in ["3.9", "4.", "5.x", "6.0", "4.5.0.1"] {
        let mut source = project();
        source["meta"]["format_version"] = json!(version);
        invalid_at(&source, "/meta/format_version");
    }
    let mut source = project();
    source["resolution"]["height"] = json!(0);
    invalid_at(&source, "/resolution");
    let mut source = project();
    source["groups"][0]["origin"] = json!([1e308, 0, 0]);
    source["groups"][1]["pivot"] = json!([-1e308, 0, 0]);
    invalid_at(&source, "/groups/0");
}
