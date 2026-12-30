#![cfg(test)]

use super::*;
use atoll_mapview::camera::{Camera, Mode};
use model::Bounds;

const WORLD: &str = "minecraft:overworld";

fn document() -> Value {
    json!({
        "version": 1,
        "players": {"min": 2, "max": 8},
        "dimensions": {WORLD: {"bounds": {"min": [-8, 63, -8], "max": [7, 72, 7]}}},
        "teams": {"red": {"label": "West", "capacity": 4}, "blue": {"label": "East", "capacity": 4}},
        "fields": {"target": {"type":"marker","value":"flag"}},
        "paths": {}, "objectives": {}, "placements": {},
        "markers": {"flag": {"label": "Target <script>", "public": false,
            "position": {"dimension": WORLD, "xyz": [0.5, 65.5, 0.5]}}},
        "regions": {"safe": {"dimension": WORLD, "priority": 2,
            "shape": {"kind":"cuboid","bounds":{"min":[-1,64,-1],"max":[1,66,1]}},
            "rules": {"damage": {"type":"boolean","value":false}}}}
    })
}

fn arena() -> Metadata {
    Metadata::deserialize(&document()).unwrap()
}

fn selection() -> Selection {
    Selection {
        map: "arena".into(),
        branch: "main".into(),
        revision: "a".repeat(64),
    }
}

#[test]
fn selected_blocks_find_overlapping_annotations_only_in_the_current_dimension() {
    let source = arena();
    let mut layers = source.layers.clone();
    let mut spawn = Draft::new(Kind::Spawn, WORLD.into(), Some([-2, 64, 1]));
    spawn.id = "start".into();
    spawn.stage(&source, &mut layers).unwrap();
    assert!(layers.at_block(Kind::Spawn, "start", WORLD, [-2, 64, 1]));
    assert!(!layers.at_block(Kind::Spawn, "start", WORLD, [-2, 65, 1]));
    assert!(layers.at_block(Kind::Marker, "flag", WORLD, [0, 65, 0]));
    assert!(layers.at_block(Kind::Region, "safe", WORLD, [0, 65, 0]));
    assert!(!layers.at_block(Kind::Region, "safe", "elsewhere", [0, 65, 0]));
    layers.regions.get_mut("safe").unwrap().shape = Shape::Polygon {
        vertices: vec![[-2, -2], [2, -2], [-2, 2]],
        min_y: 64,
        max_y: 66,
    };
    assert!(layers.at_block(Kind::Region, "safe", WORLD, [-1, 64, 0]));
    assert!(layers.at_block(Kind::Region, "safe", WORLD, [-2, 65, -2]));
    assert!(!layers.at_block(Kind::Region, "safe", WORLD, [1, 64, 1]));
    assert!(!layers.at_block(Kind::Region, "safe", WORLD, [-1, 67, 0]));
}

#[test]
fn marker_edit_preserves_read_only_shapes_rules_and_pinned_placements() {
    let mut original = document();
    original["regions"]["north"] = json!({
        "dimension": WORLD, "priority": -8,
        "shape": {"kind":"polygon", "vertices":[[1,2], [4,2], [1,6]], "min_y":64, "max_y":70},
        "rules": {"limit":{"type":"integer","value":i64::MAX}}
    });
    original["placements"]["model"] = json!({
        "position": original["markers"]["flag"]["position"],
        "asset": atoll_types::ContentId::generate(), "item": atoll_types::ContentId::generate(),
        "revision": "b".repeat(64), "transform": [[1,0,0,0],[0,1,0,0],[0,0,1,0]]
    });
    let mut layers = Metadata::deserialize(&original).unwrap().layers;
    layers.markers.get_mut("flag").unwrap().public = true;
    let payload = input(&selection(), &original, &layers);
    original["markers"]["flag"]["public"] = json!(true);
    original["spawns"] = json!({});
    assert_eq!(payload["metadata"], original);
    serde_json::from_value::<atoll_world::MapMetadata>(original)
        .unwrap()
        .validate()
        .unwrap();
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
    let original = document();
    let payload = input(&selection(), &original, &layers);
    assert_eq!(payload["map"], "arena");
    assert_eq!(payload["branch"], "main");
    assert_eq!(payload["revision"], selection().revision);
    assert_eq!(
        payload["metadata"]["spawns"]["blue"]["position"]["xyz"],
        json!([3.5, 65., 1.5])
    );
    assert!(payload.get("players").is_none());
    for (field, value) in original.as_object().unwrap() {
        assert_eq!(&payload["metadata"][field], value, "changed {field}");
    }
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
        EntryList { layers, selected:(WORLD.to_owned(),[0,65,0]), writable: true, on_edit: |_| {}, on_delete: |_| {}, on_locate: |_| {} }
        Editor { initial, source, dimension: WORLD, layers, on_stage: |_| {}, on_cancel: |_| {} }
        DraftExport { selection: selection(), metadata: Rc::new(document()), layers }
    }
}

#[test]
fn nonvisual_list_and_fields_are_available_without_a_canvas() {
    let html = dioxus::ssr::render_element(rsx! { ListFixture {} });
    assert_eq!(html.matches("At this block").count(), 2);
    for expected in [
        "Map markers, spawns and regions",
        "ui-tag-blue",
        "ui-tag-amber",
        "Edit marker flag",
        "id=\"map-entry-row-marker-flag\"",
        "aria-label=\"Delete region safe\"",
        "minecraft:overworld",
        "Yaw (degrees)",
        "Pitch (degrees)",
        "Team",
        "map-entry-x",
        "map-entry-y",
        "map-entry-z",
        "aria-describedby=\"map-exact-hint\"",
        "Stage spawn",
        "A surface preview cannot set a position",
        "Export JSON",
        "Unsaved map changes (JSON)",
        "capacity",
    ] {
        assert!(html.contains(expected), "missing {expected}");
    }
    assert!(!html.contains("<script>"));
}

#[test]
fn only_the_chosen_markers_stand_on_the_map() {
    let source = arena();
    let mut layers = source.layers.clone();
    let flag = layers.markers["flag"].clone();
    for name in ["candle 1", "candle 2", "web"] {
        let mut marker = flag.clone();
        marker.label = name.into();
        marker.position.xyz = [4.5, 64.5, 4.5];
        layers.markers.insert(name.replace(' ', "_"), marker);
    }
    let ids = |group, opened, selected| {
        visible(&layers, None, group, opened, selected)
            .into_iter()
            .collect::<Vec<_>>()
    };
    assert!(ids(None, None, None).is_empty());
    assert_eq!(ids(Some("candle"), None, None), ["candle_1", "candle_2"]);
    let web = (Kind::Marker, "web".to_owned());
    assert_eq!(ids(None, Some(&web), None), ["web"]);
    let block = (WORLD.to_owned(), [0, 65, 0]);
    assert_eq!(ids(None, None, Some(&block)), ["flag"]);
    // What is not saved yet shows where it will stand.
    assert_eq!(visible(&layers, Some(&source), None, None, None).len(), 3);
}

/// Effects run after the page is drawn.
fn settle(dom: &mut VirtualDom, text: &str) {
    for _ in 0..5 {
        dom.process_events();
        dom.render_immediate(&mut dioxus::dioxus_core::NoOpMutations);
    }
    let html = dioxus::ssr::render(dom);
    assert!(html.contains(&format!("<i>{text}</i>")), "{text}: {html}");
}

#[test]
fn a_hundred_markers_fold_into_their_names_and_a_search_finds_one() {
    let mut dom = VirtualDom::new(|| {
        let mut layers = arena().layers;
        let flag = layers.markers["flag"].clone();
        for number in 1..=21 {
            let mut candle = flag.clone();
            candle.label = format!("candle {number}");
            candle.position.xyz = [f64::from(number), 64., 7.5];
            layers.markers.insert(format!("candle_{number}"), candle);
        }
        let layers = use_signal(|| layers);
        let mut shown = use_signal(String::new);
        let mut circles = use_signal(BTreeSet::new);
        rsx! {
            i { "{circles.read().len()} circles" }
            EntryList { layers, writable: true, on_edit: |_| {}, on_delete: |_| {}, on_show: move |ids| circles.set(ids),
                on_locate: move |(_, at): (String, [f64; 3])| shown.set(format!("{at:?}")) }
            output { "{shown}" }
        }
    });
    dom.rebuild_in_place();
    let html = dioxus::ssr::render(&dom);
    assert!(html.contains(">candle, 21</summary>"));
    assert!(!html.contains("Edit marker candle_2"));
    // Counting order, not the order of the letters.
    let at = |html: &str, id: &str| html.find(&format!("row-marker-{id}\"")).unwrap();
    assert!(at(&html, "candle_2") < at(&html, "candle_10"));

    settle(&mut dom, "0 circles");
    crate::route_tests::interact(&mut dom, "map-entry-group-marker-candle", None);
    settle(&mut dom, "21 circles");

    crate::route_tests::interact(&mut dom, "map-entry-search", Some("Candle 12"));
    settle(&mut dom, "0 circles");
    let html = dioxus::ssr::render(&dom);
    assert!(!html.contains("<summary") && !html.contains("row-marker-candle_2\""));
    crate::route_tests::interact(&mut dom, "map-entry-row-marker-candle_12", None);
    let html = dioxus::ssr::render(&dom);
    assert!(html.contains("<output>[12.0, 64.0, 7.5]</output>"));
    assert!(html.contains("Edit marker candle_12") && html.contains("Delete marker candle_12"));

    crate::route_tests::interact(&mut dom, "map-entry-search", Some("lantern"));
    assert!(dioxus::ssr::render(&dom).contains("Nothing has this name."));
}

#[test]
fn typed_positions_expose_a_labeled_confirmation_and_corner_fields() {
    let mut dom = VirtualDom::new(|| {
        let source = Rc::new(arena());
        let layers = use_signal(|| source.layers.clone());
        let mut initial = Draft::new(Kind::Region, WORLD.into(), None);
        initial.manual_edit();
        rsx! {
            Editor { initial, source, dimension: WORLD, layers, on_stage: |_| {}, on_cancel: |_| {} }
        }
    });
    dom.rebuild_in_place();
    let html = dioxus::ssr::render(&dom);
    for expected in [
        "aria-label=\"Position\"",
        "aria-label=\"Opposite corner\"",
        "map-entry-x2",
        "map-entry-y2",
        "map-entry-z2",
        "for=\"map-confirm-position\"",
        "I checked the typed coordinates",
        "aria-checked=\"false\"",
    ] {
        assert!(html.contains(expected), "missing {expected}");
    }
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
            Overlay { metadata: Rc::new(json!(arena().layers)), camera, aspect: 1.5, dimension: dimension.to_owned(),
                shown: Rc::new(BTreeSet::from(["flag".to_owned()])) }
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
    let mut metadata = document();
    metadata["fields"] = json!({"flag": {"type":"marker","value":"flag"}});
    metadata["objectives"]["goal"] = json!({
        "kind":"goal", "position":metadata["markers"]["flag"]["position"],
        "fields":{"area":{"type":"region","value":"safe"}}});
    let mut layers = Metadata::deserialize(&metadata).unwrap().layers;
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
    error.details = json!({"path":"/metadata/markers/a~1b~0c/position/xyz"});
    assert_eq!(problem_entry(&error, &layers).unwrap().id, "a/b~c");
}

// Construct the event handler inside the SSR runtime, just as Inspector does.
#[component]
fn ConflictFixture(selection: Selection, current: String) -> Element {
    rsx! {
        RevisionConflict { selection, current, connected: true, pending: false, on_reload: |_| {} }
    }
}

#[tokio::test]
async fn reviewed_save_opens_the_new_revision_and_concurrent_drafts_survive_conflicts() {
    use crate::machines::tests::press;
    use crate::route_tests::{DetailedApp, interact, serve_raw, settle};
    use atoll_store::Store;

    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let selection = crate::maps::tests::fixture(&store);
    let (client, server, _, _) = serve_raw(&store, atoll_api::Limits::default()).await;
    let pinned = crate::maps::read_page(&client, &selection).await.unwrap();
    let original = selection.head(&client).await.unwrap();
    let source = Metadata::deserialize(&original.metadata).unwrap();
    let mut layers = source.layers.clone();
    let mut marker = layers.edit(Kind::Marker, "bridge").unwrap();
    marker.title = "West crossing".into();
    marker.pick([5, 69, 7], false);
    marker.stage(&source, &mut layers).unwrap();
    let first = Review::plan(&client, input(&selection, &original.metadata, &layers))
        .await
        .unwrap();
    let mut region = Draft::new(Kind::Region, WORLD.into(), Some([3, 64, 5]));
    region.id = "court".into();
    region.pick([12, 72, 10], true);
    region.stage(&source, &mut layers).unwrap();
    let draft = input(&selection, &original.metadata, &layers);
    let other = Review::plan(&client, draft.clone()).await.unwrap();

    let revision = first.save(client.clone()).await.unwrap();
    assert_ne!(revision, original.revision);
    assert_eq!(first.save(client.clone()).await.unwrap(), revision);
    let updated = selection.head(&client).await.unwrap();
    assert_eq!(updated.revision, revision);
    assert_eq!(updated.metadata, first.input["metadata"]);
    assert_eq!(updated.metadata["spawns"], original.metadata["spawns"]);
    let next = Selection {
        revision: revision.clone(),
        ..selection.clone()
    };
    let history: Rc<dyn dioxus_history::History> = Rc::new(
        dioxus_history::MemoryHistory::with_initial_path(next.route(None, None).to_string()),
    );
    let mut dom = VirtualDom::new(DetailedApp)
        .with_root_context(history)
        .with_root_context(client.clone());
    dom.rebuild_in_place();
    settle(&mut dom, "the markers tool", |html| {
        html.contains("id=\"map-tool-markers\"")
    })
    .await;
    // The names of places stay out of the way until somebody wants them.
    interact(&mut dom, "map-tool-markers", None);
    settle(&mut dom, "the saved marker", |html| {
        [
            "West crossing",
            "map-entry-row-marker-bridge",
            "map-entry-row-spawn-gate",
        ]
        .iter()
        .all(|text| html.contains(text))
    })
    .await;
    interact(&mut dom, "map-entry-row-spawn-gate", None);
    settle(&mut dom, "the opened spawn", |html| {
        html.contains("Edit spawn gate") && !html.contains("Edit marker bridge")
    })
    .await;
    let back = crate::Route::maps(None).to_string();
    press(&mut dom, "Edit spawn gate");
    interact(&mut dom, "map-entry-title", Some("departure"));
    interact(&mut dom, &back, None);
    settle(&mut dom, "unstaged changes", |h| h.contains("kr-unsaved")).await;
    press(&mut dom, "Cancel");
    press(&mut dom, "Stage spawn");
    settle(&mut dom, "staged spawn", |h| h.contains("Edit staged.")).await;
    interact(&mut dom, "map-tool-markers", None);
    interact(&mut dom, &back, None);
    settle(&mut dom, "hidden marker changes", |h| {
        h.contains("kr-unsaved")
    })
    .await;
    press(&mut dom, "Cancel");
    let html = dioxus::ssr::render(&dom);
    assert!(!html.contains("kr-unsaved") && html.contains("departure"));

    let apply_error = other.save(client.clone()).await.unwrap_err();
    assert_eq!(other.input, draft);
    let plan_error = Review::plan(&client, draft).await.err().unwrap();
    for error in [apply_error, plan_error] {
        assert_eq!(
            newer_revision(&error, &selection.revision),
            Some(revision.as_str())
        );
    }
    let unrelated = ApiError::new(ErrorCode::Conflict, "Review expired");
    assert_eq!(newer_revision(&unrelated, &selection.revision), None);
    let html = dioxus::ssr::render_element(rsx! {
        ConflictFixture { selection: selection.clone(), current: revision.clone() }
    });
    for expected in [
        "Keep draft",
        "Discard draft and reload latest",
        &selection.revision,
        &revision,
    ] {
        assert!(html.contains(expected), "missing {expected}");
    }
    let refreshed = pinned.with_preview(&client, &selection).await.unwrap();
    assert!(Rc::ptr_eq(
        pinned.metadata.as_ref().unwrap(),
        refreshed.metadata.as_ref().unwrap()
    ));
    assert_eq!(
        other.input,
        input(&selection, refreshed.metadata.as_ref().unwrap(), &layers)
    );
    let latest = selection.head(&client).await.unwrap();
    assert_eq!(latest.revision, revision);
    assert_eq!(latest.metadata, updated.metadata);
    let audit = client
        .read::<Value>(
            "audit.query",
            &json!({"operation": OPERATION, "target": selection.map, "outcome": "success"}),
        )
        .await
        .unwrap()
        .output;
    let rows = audit["items"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["metadata"]["plan_id"], json!(first.plan.plan_id));
    assert!(!audit.to_string().contains("West crossing"));
    server.abort();
}
