#![cfg(test)]

use super::*;
use atoll_mapview::camera::{Camera, Mode};
use model::Bounds;

const WORLD: &str = "minecraft:overworld";

fn arena() -> Metadata {
    serde_json::from_value(json!({
        "version": 1,
        "players": {"min": 2, "max": 8},
        "dimensions": {WORLD: {"bounds": {"min": [-8, 63, -8], "max": [7, 72, 7]}}},
        "teams": {"red": {"label": "West", "capacity": 4}, "blue": {"label": "East", "capacity": 4}},
        "markers": {"flag": {"label": "Target <script>", "public": false,
            "position": {"dimension": WORLD, "xyz": [0.5, 65.5, 0.5]}}},
        "regions": {"safe": {"dimension": WORLD, "priority": 2,
            "shape": {"kind":"cuboid","bounds":{"min":[-1,64,-1],"max":[1,66,1]}},
            "rules": {"damage": {"type":"boolean","value":false}}}}
    })).unwrap()
}

#[test]
fn picked_spawns_are_above_ground_and_oriented_with_valid_teams() {
    let source = arena();
    let mut layers = source.layers.clone();
    for (team, x) in [("red", -4), ("blue", 3)] {
        let mut spawn = Draft::new(Kind::Spawn, WORLD.into(), Some([x, 64, 1]));
        spawn.id = team.into();
        spawn.team = "missing".into();
        assert_eq!(spawn.stage(&source, &mut layers).unwrap_err().0, "team");
        spawn.team = team.into();
        spawn.pitch = "91".into();
        assert_eq!(spawn.stage(&source, &mut layers).unwrap_err().0, "pitch");
        spawn.yaw = "-90".into();
        spawn.pitch = "12".into();
        spawn.stage(&source, &mut layers).unwrap();
        let saved = &layers.spawns[team];
        assert_eq!(saved.position.xyz, [f64::from(x) + 0.5, 65., 1.5]);
        assert_eq!(saved.team.as_deref(), Some(team));
        assert_eq!((saved.yaw, saved.pitch), (-90., 12.));
        assert_eq!(spawn.stage(&source, &mut layers).unwrap_err().0, "id");
    }
    let restored = Layers::deserialize(&json!(layers)).unwrap();
    assert_eq!(restored, layers);
    let payload = input(&layers, "arena", "main", "revision");
    assert_eq!(payload["map"], "arena");
    assert_eq!(payload["branch"], "main");
    assert_eq!(payload["revision"], "revision");
    assert_eq!(
        payload["spawns"]["blue"]["position"]["xyz"],
        json!([3.5, 65., 1.5])
    );
    assert!(payload.get("players").is_none());
    assert_eq!(
        changes(&source.layers, &layers),
        ["Add spawn blue", "Add spawn red"]
    );
}

#[test]
fn no_surface_guess_and_explicit_entry_rechecks_confirmation_and_bounds() {
    let source = arena();
    let mut layers = source.layers.clone();
    let mut draft = Draft::new(Kind::Marker, WORLD.into(), None);
    draft.id = "gate".into();
    draft.title = "Gate".into();
    assert_eq!(draft.stage(&source, &mut layers).unwrap_err().0, "x");
    draft.xyz = ["-1.1".into(), "65".into(), "0".into()];
    draft.snap().unwrap();
    assert_eq!(draft.xyz, ["-1.5", "65.5", "0.5"]);
    assert_eq!(draft.stage(&source, &mut layers).unwrap_err().0, "confirm");
    draft.confirmed = true;
    draft.public = true;
    draft.stage(&source, &mut layers).unwrap();
    let mut update = layers.edit(Kind::Marker, "gate").unwrap();
    update.xyz[0] = "-8.01".into();
    update.manual_edit();
    assert!(!update.confirmed);
    assert_eq!(update.stage(&source, &mut layers).unwrap_err().0, "x");
    update.xyz[0] = "NaN".into();
    assert_eq!(update.stage(&source, &mut layers).unwrap_err().0, "x");
    update.pick([4, 66, 0], false);
    update.confirmed = true;
    update.stage(&source, &mut layers).unwrap();
    assert_eq!(layers.markers["gate"].position.xyz, [4.5, 66.5, 0.5]);
    assert!(layers.markers["gate"].public);
    layers.remove(Kind::Marker, "gate");
    assert_eq!(layers, source.layers);
}

#[test]
fn reversed_corners_keep_the_region_rules_and_inclusive_block_volume() {
    let source = arena();
    let mut layers = source.layers.clone();
    let mut draft = layers.edit(Kind::Region, "safe").unwrap();
    draft.pick([6, 70, 5], false);
    draft.pick([-7, 63, -2], true);
    draft.stage(&source, &mut layers).unwrap();
    assert_eq!(
        layers.regions["safe"].rules,
        source.layers.regions["safe"].rules
    );
    assert_eq!(
        layers.regions["safe"].shape,
        Shape::Cuboid {
            bounds: Bounds {
                min: [-7, 63, -2],
                max: [6, 70, 5]
            }
        }
    );
    let mut fresh = Draft::new(Kind::Region, WORLD.into(), Some([3, 65, 2]));
    fresh.id = "other".into();
    assert_eq!(fresh.stage(&source, &mut layers).unwrap_err().0, "x2");
}

#[component]
fn ListFixture() -> Element {
    let source = Rc::new(arena());
    let layers = use_signal(|| source.layers.clone());
    let initial = Draft::new(Kind::Spawn, WORLD.into(), None);
    rsx! {
        EntryList { layers, writable: true, on_edit: |_| {}, on_delete: |_| {}, on_locate: |_| {} }
        Editor { initial, source, dimension: WORLD, layers, on_stage: |_| {}, on_cancel: |_| {} }
    }
}

#[test]
fn nonvisual_list_and_fields_are_available_without_a_canvas() {
    let html = dioxus::ssr::render_element(rsx! { ListFixture {} });
    for expected in [
        "Map markers, spawns and regions",
        "Edit marker flag",
        "Go to marker flag",
        "Delete region safe",
        "minecraft:overworld",
        "Yaw (degrees)",
        "Pitch (degrees)",
        "Team",
        "map-entry-x",
        "map-entry-y",
        "map-entry-z",
        "Stage spawn",
        "A surface preview cannot set a position",
    ] {
        assert!(html.contains(expected), "missing {expected}");
    }
    assert!(!html.contains("<script>"));
}

#[test]
fn overlay_respects_dimension_and_height_clip() {
    let render = |dimension: &str, clip| {
        let camera = Camera {
            mode: Mode::TopDown,
            clip,
            ..Camera::default()
        };
        dioxus::ssr::render_element(rsx! {
            Overlay { metadata: Rc::new(json!(arena().layers)), camera, aspect: 1.5, dimension: dimension.to_owned() }
        })
    };
    let html = render(WORLD, None);
    assert!(html.contains("<circle") && html.contains("<path"));
    assert!(!render("minecraft:the_end", None).contains("<circle"));
    assert!(!render(WORLD, Some(63.)).contains("<path"));
    assert!(!render(WORLD, Some(63.)).contains("<circle"));
}

#[test]
fn game_references_respect_typed_id_namespaces() {
    let source = arena();
    let metadata = json!({
        "fields": {"flag": {"type":"marker","value":"flag"}},
        "objectives": {"goal": {"fields":{"area":{"type":"region","value":"safe"}}}}
    });
    let mut layers = source.layers;
    assert_eq!(
        reference(&metadata, &layers, Kind::Marker, "flag").as_deref(),
        Some("game field flag")
    );
    assert_eq!(reference(&metadata, &layers, Kind::Spawn, "flag"), None);
    assert_eq!(
        reference(&metadata, &layers, Kind::Region, "safe").as_deref(),
        Some("objective goal, field area")
    );
    layers
        .regions
        .get_mut("safe")
        .unwrap()
        .rules
        .insert("target".into(), json!({"type":"spawn","value":"start"}));
    assert_eq!(
        reference(&metadata, &layers, Kind::Spawn, "start").as_deref(),
        Some("region safe, rule target")
    );
}

#[test]
fn server_diagnostic_reopens_the_referenced_entry_by_stable_id() {
    let mut layers = arena().layers;
    let marker = layers.markers.remove("flag").unwrap();
    layers.markers.insert("a/b~c".into(), marker);
    let mut error = ApiError::new(ErrorCode::InvalidInput, "Outside playable bounds");
    error.details = json!({"path":"/markers/a~1b~0c/position/xyz"});
    assert_eq!(problem_entry(&error, &layers).unwrap().id, "a/b~c");
    assert!(diagnostic(&error).contains("Outside playable bounds"));
}
