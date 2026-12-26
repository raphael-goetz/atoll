//! Java model JSON: geometry, default texture rectangles and parents.

#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;

use atoll_model::{
    AssetHash, BakeProfile, Direction, ImportError, ImportedModel, JavaModelError, Resolution,
    bake, import_java_model,
};
use serde_json::{Value, json};

const SIDES: [Direction; 6] = [
    Direction::North,
    Direction::South,
    Direction::East,
    Direction::West,
    Direction::Up,
    Direction::Down,
];

fn hash(resource: &str) -> AssetHash {
    blake3::hash(resource.as_bytes())
        .to_hex()
        .as_str()
        .parse()
        .unwrap()
}

fn import(model: &Value) -> Result<ImportedModel, JavaModelError> {
    import_java_model(
        &serde_json::to_vec(model).unwrap(),
        &BTreeMap::new(),
        |resource| {
            let size = Resolution {
                width: 32,
                height: 32,
            };
            Some((hash(resource), size))
        },
    )
}

/// Resource drawn on each side of the only element, in the order of `SIDES`.
fn sides(import: &ImportedModel) -> [&str; 6] {
    let model = &import.model;
    SIDES.map(|side| {
        let face = &model.bones[0].cubes[0].faces[&side];
        model.textures[face.texture.unwrap()].name.as_str()
    })
}

#[test]
fn a_side_without_uv_shows_the_part_of_the_texture_in_front_of_it() {
    let face = json!({"texture": "#all"});
    let model = import(&json!({
        "textures": {"all": "demo:block/crate"},
        "elements": [{"from": [1, 2, 3], "to": [5, 7, 11], "faces": {
            "north": face, "south": face, "east": face, "west": face, "up": face, "down": face
        }}]
    }))
    .unwrap()
    .model;
    assert_eq!(model.textures.len(), 1);
    let cube = &model.bones[0].cubes[0];
    let uvs = SIDES.map(|side| cube.faces[&side].uv);
    assert_eq!(
        uvs,
        [
            [11., 9., 15., 14.],
            [1., 9., 5., 14.],
            [5., 9., 13., 14.],
            [3., 9., 11., 14.],
            [1., 3., 5., 11.],
            [1., 5., 5., 13.],
        ]
    );
}

#[test]
fn an_element_keeps_its_place_rotation_and_texture_rectangle_when_baked() {
    let source = |rotation: Value| {
        json!({
            "parent": "minecraft:block/block",
            "textures": {"0": "#side", "side": "demo:block/rod"},
            "elements": [{"from": [-16, 0, 7], "to": [32, 16, 9], "rotation": rotation,
                "faces": {"up": {"uv": [16, 0, 0, 8], "rotation": 90, "texture": "#0"}}}]
        })
    };
    let legacy = json!({"origin": [8, 0, 8], "axis": "y", "angle": -22.5, "rescale": true});
    let modern = json!({"origin": [8, 0, 8], "y": -22.5, "rescale": true});
    let model = import(&source(legacy)).unwrap().model;
    assert_eq!(model, import(&source(modern)).unwrap().model);
    let baked = bake(&model, BakeProfile::Java26_4_1).unwrap();
    assert!(baked.diagnostics.is_empty(), "{:?}", baked.diagnostics);
    assert_eq!(baked.nodes.len(), 1);
    let display = baked.nodes[0].display.as_ref().unwrap();
    assert_eq!(display.scale, 1.);
    let element = serde_json::to_value(&display.elements[0]).unwrap();
    assert_eq!(
        element,
        json!({
            "from": [-16., 0., 7.], "to": [32., 16., 9.],
            "rotation": {"origin": [8., 0., 8.], "x": 0., "y": -22.5, "z": 0., "rescale": true},
            "faces": {"up": {"uv": [16., 0., 0., 8.], "rotation": 90, "texture": "#t0"}}
        })
    );
}

#[test]
fn full_cube_parents_put_each_variable_on_its_sides() {
    for (parent, slots, expected) in [
        (
            "cube",
            "north south east west up down",
            "north south east west up down",
        ),
        ("cube_all", "all", "all all all all all all"),
        ("cube_column", "side end", "side side side side end end"),
        (
            "cube_bottom_top",
            "side top bottom",
            "side side side side top bottom",
        ),
        ("cube_top", "side top", "side side side side top side"),
        (
            "orientable",
            "front side top",
            "front side side side top top",
        ),
        (
            "orientable_with_bottom",
            "front side top bottom",
            "front side side side top bottom",
        ),
        (
            "orientable_vertical",
            "front side",
            "side side side side front side",
        ),
    ] {
        let textures: BTreeMap<_, _> = slots
            .split(' ')
            .map(|slot| (slot, format!("demo:block/{slot}")))
            .collect();
        for prefix in ["block/", "minecraft:block/"] {
            let model =
                import(&json!({"parent": format!("{prefix}{parent}"), "textures": textures}))
                    .unwrap();
            let shown = sides(&model).map(|name| name.trim_start_matches("demo:block/"));
            assert_eq!(shown.join(" "), expected, "{parent}");
            let cube = &model.model.bones[0].cubes[0];
            assert_eq!((cube.from, cube.to), ([-8.; 3], [8.; 3]));
            assert!(cube.faces.values().all(|f| f.uv == [0., 0., 16., 16.]));
        }
    }
}

#[test]
fn a_bound_texture_replaces_the_variable_of_the_model() {
    let source = json!({"parent": "block/cube_all", "textures": {"all": "demo:block/old"}});
    let bound = BTreeMap::from([("all".to_owned(), "demo:block/new".to_owned())]);
    let mut asked = Vec::new();
    let import = import_java_model(&serde_json::to_vec(&source).unwrap(), &bound, |name| {
        asked.push(name.to_owned());
        None
    })
    .unwrap();
    assert_eq!(asked, ["demo:block/new"]);
    assert_eq!(import.model.textures[0].hash, None);
    assert_eq!(import.report.diagnostics.len(), 1);
    assert_eq!(import.report.diagnostics[0].path, "/textures/all");
}

#[test]
fn an_unknown_parent_is_named_unless_the_model_needs_nothing_from_it() {
    let face = |texture: &str| json!([{"from": [0, 0, 0], "to": [16, 16, 16], "faces": {"up": {"texture": texture}}}]);
    for source in [
        json!({"parent": "minecraft:block/stairs", "textures": {"side": "demo:block/a"}}),
        json!({"parent": "minecraft:block/stairs", "elements": []}),
        json!({"parent": "minecraft:block/stairs", "elements": face("#side")}),
    ] {
        let error = import(&source).unwrap_err();
        assert_eq!(
            error,
            JavaModelError::Parent("minecraft:block/stairs".into())
        );
        let text = error.to_string();
        assert!(text.contains("minecraft:block/stairs") && text.contains("cube_bottom_top"));
    }
    let complete = json!({"parent": "minecraft:block/stairs",
        "textures": {"side": "stone"}, "elements": face("#side")});
    let model = import(&complete).unwrap().model;
    assert_eq!(model.textures[0].name, "minecraft:stone");
}

#[test]
fn a_broken_model_points_at_the_field() {
    let element = |change: Value| {
        let mut element = json!({"from": [0, 0, 0], "to": [16, 16, 16],
            "faces": {"up": {"texture": "#all"}}});
        for (field, value) in change.as_object().unwrap() {
            element[field] = value.clone();
        }
        json!({"textures": {"all": "demo:block/a"}, "elements": [element]})
    };
    for (source, pointer) in [
        (json!({}), "/elements"),
        (json!({"parent": "block/cube_all"}), "/textures/all"),
        (
            json!({"parent": "block/cube_all", "textures": {"all": "#up"}}),
            "/textures/all",
        ),
        (element(json!({"to": [16, 33, 16]})), "/elements/0/to"),
        (element(json!({"from": [0, 0]})), "/elements/0/from"),
        (
            element(json!({"faces": {"up": {"texture": "#all", "rotation": 45}}})),
            "/elements/0/faces/up/rotation",
        ),
        (
            element(json!({"faces": {"up": {"texture": "#none"}}})),
            "/textures/none",
        ),
    ] {
        match import(&source).unwrap_err() {
            JavaModelError::Invalid(ImportError::Invalid { path, .. }) => {
                assert_eq!(path, pointer);
            }
            other => panic!("{source}: {other}"),
        }
    }
}

#[test]
fn elements_keep_the_order_of_the_file() {
    let elements: Vec<_> = (0..12)
        .map(|y| {
            json!({"from": [0, y, 0], "to": [16, 16, 16],
            "faces": {"up": {"texture": "#all"}}})
        })
        .collect();
    let source = json!({"textures": {"all": "demo:block/a"}, "elements": elements});
    let baked = bake(&import(&source).unwrap().model, BakeProfile::Java26_4_1).unwrap();
    let display = baked.nodes[0].display.as_ref().unwrap();
    let order: Vec<f64> = display.elements.iter().map(|e| e.from[1]).collect();
    assert_eq!(order, (0..12).map(f64::from).collect::<Vec<_>>());
}

#[test]
fn a_model_beyond_the_limits_is_refused_with_the_limit() {
    let model = |elements: usize, textures: usize| {
        let slots: BTreeMap<_, _> = (0..textures)
            .map(|i| (i.to_string(), format!("demo:block/{i}")))
            .collect();
        let elements: Vec<_> = (0..elements)
            .map(|i| {
                json!({"from": [0, 0, 0], "to": [1, 1, 1],
                "faces": {"up": {"texture": format!("#{}", i % textures)}}})
            })
            .collect();
        import(&json!({"textures": slots, "elements": elements}))
    };
    let largest = model(2048, 64).unwrap().model;
    assert_eq!(largest.bones[0].cubes.len(), 2048);
    assert_eq!(largest.textures.len(), 64);
    let refusal = |result: Result<ImportedModel, JavaModelError>| result.unwrap_err().to_string();
    assert_eq!(
        refusal(model(2049, 64)),
        "more than 2048 elements at /elements"
    );
    assert_eq!(
        refusal(model(65, 65)),
        "more than 64 different textures at /textures"
    );
}

#[test]
fn a_long_chain_of_variables_is_followed_once() {
    // 2,000 elements with four faces each start a chain of 60,000. Without a
    // memory that is close to half a billion lookups.
    let last = 60_000;
    let mut slots: BTreeMap<_, _> = (0..last)
        .map(|i| (i.to_string(), format!("#{}", i + 1)))
        .collect();
    slots.insert(last.to_string(), "demo:block/end".into());
    let faces = json!({"up": {"texture": "#0"}, "down": {"texture": "#1"},
        "north": {"texture": "#2"}, "south": {"texture": "#3"}});
    let elements = vec![json!({"from": [0, 0, 0], "to": [1, 1, 1], "faces": faces}); 2000];
    let model = import(&json!({"textures": slots, "elements": elements})).unwrap();
    assert_eq!(model.model.textures.len(), 1);
}
