//! Exercise the real scoped Studio pages, job worker and binary transport on
//! the same synthetic snapshot. No game server or client assets are needed.
#![cfg(test)]

use std::{env, fs, path::PathBuf};

use atoll_api::Limits;
use atoll_auth::Authenticator;
use atoll_mapview::{
    camera::{Camera, Mode},
    pick::{Ray, pick},
    tile::Tile,
};
use atoll_ops::jobs::{Job, State};
use atoll_store::{Storage, Store};
use atoll_types::{NetworkId, Scope};
use atoll_world::{MapMetadata, MapStore};
use reqwest::{StatusCode, header};
use serde_json::json;

use super::{Report, Selection};
use crate::route_tests::{change, interact, open, serve_raw, settle};

const WORLD: &str = "minecraft:overworld";

#[test]
fn only_a_real_preview_requests_textures_and_pins_the_map_revision_and_report() {
    let selection = Selection {
        map: "bridge".into(),
        branch: "main".into(),
        revision: "a".repeat(64),
    };
    let mut report: Report = serde_json::from_value(json!({
        "revision": selection.revision, "report": "b".repeat(64),
        "tiles": [], "diagnostics": []
    }))
    .unwrap();
    assert!(report.matches(&selection));
    assert!(report.atlas_request(&selection).is_none());

    let digest = "c".repeat(64);
    report.atlas = Some(digest.clone());
    assert!(report.matches(&selection));
    let (url, expected) = report.atlas_request(&selection).unwrap();
    assert_eq!(
        url,
        format!(
            "/v1/maps/bridge/{}/atlas/{}",
            selection.revision, report.report
        )
    );
    assert_eq!(expected, digest);
    assert!(!url.contains(&digest));
    assert!(!report.matches(&Selection {
        revision: "d".repeat(64),
        ..selection.clone()
    }));
    assert!(!report.matches(&Selection {
        map: "../other".into(),
        ..selection.clone()
    }));
    for invalid in [
        String::new(),
        "a".repeat(63),
        "A".repeat(64),
        "/".repeat(64),
    ] {
        report.atlas = Some(invalid);
        assert!(!report.matches(&selection));
    }
}

// One uncompressed Anvil section starting at Y=64. The bridge and the floor
// share a footprint, making an incorrect surface-only pick easy to detect.
fn bridge_region() -> Vec<u8> {
    let mut chunk = b"\x0a\0\0\x09\0\x08sections\x0a\0\0\0\x01\x01\0\x01Y\x04\
        \x0a\0\x0cblock_states\x09\0\x07palette\x0a"
        .to_vec();
    let palette = [
        "air",
        "stone",
        "oak_planks",
        "water",
        "oak_leaves",
        "oak_log",
    ];
    chunk.extend((palette.len() as u32).to_be_bytes());
    for block in palette {
        let name = format!("minecraft:{block}");
        chunk.extend(b"\x08\0\x04Name");
        chunk.extend((name.len() as u16).to_be_bytes());
        chunk.extend(name.as_bytes());
        chunk.push(0);
    }
    chunk.extend(b"\x0c\0\x04data\0\0\x01\0");
    for y in 0..16 {
        for z in 0..16 {
            let mut word = 0u64;
            for x in 0..16 {
                let index = match (x, y, z) {
                    (_, 0, _) => 1,
                    (1..=14, 5, 7..=8) => 2,
                    (1 | 14, 1..=4, 7..=8) => 5,
                    (3..=6, 1, 2..=4) => 3,
                    (11..=13, 4..=5, 11..=13) => 4,
                    (12, 1..=3, 12) => 5,
                    _ => 0,
                };
                word |= (index as u64) << (x * 4);
            }
            chunk.extend(word.to_be_bytes());
        }
    }
    chunk.extend([0, 0, 0]);
    let mut bytes = vec![0; 8192];
    bytes[..4].copy_from_slice(&[0, 0, 2, 1]);
    bytes.extend((chunk.len() as u32 + 1).to_be_bytes());
    bytes.push(3);
    bytes.extend(chunk);
    assert!(bytes.len() <= 12288);
    bytes.resize(12288, 0);
    bytes
}

pub(super) fn fixture(store: &Store) -> Selection {
    let temp = tempfile::tempdir().unwrap();
    let mut level = b"\x0a\0\0\x03\0\x0bDataVersion".to_vec();
    level.extend(atoll_world::DATA_VERSION.to_be_bytes());
    level.push(0);
    fs::write(temp.path().join("level.dat"), level).unwrap();
    fs::create_dir(temp.path().join("region")).unwrap();
    fs::write(temp.path().join("region/r.0.0.mca"), bridge_region()).unwrap();
    let maps = MapStore::new(store.clone());
    let terrain = maps.stage_directory(temp.path()).unwrap();
    let metadata: MapMetadata = serde_json::from_value(json!({
        "version":1, "dimensions":{WORLD:{}}, "players":{"min":2,"max":8},
        "teams":{"west":{"label":"West","capacity":4},"east":{"label":"East","capacity":4}},
        "markers":{"bridge":{"label":"Bridge deck","public":true,
            "position":{"dimension":WORLD,"xyz":[8.5,70.,7.5]}}},
        "spawns":{"gate":{"team":"west","purpose":"start","yaw":-90.,"pitch":0.,
            "position":{"dimension":WORLD,"xyz":[4.5,65.,10.5]}}}
    }))
    .unwrap();
    let snapshot = maps.stage_metadata(terrain.id(), &metadata).unwrap();
    let map = store
        .write(|tx| Ok(maps.create(tx, "local", "Bridge crossing", Some("Practice"), &snapshot)?))
        .unwrap();
    Selection {
        map: map.id.to_string(),
        branch: "main".into(),
        revision: snapshot.id().to_string(),
    }
}

#[test]
#[ignore = "Set ATOLL_STUDIO_FIXTURE_DIR to a new directory for manual browser checks"]
fn create_viewer_fixture() {
    let path = PathBuf::from(env::var_os("ATOLL_STUDIO_FIXTURE_DIR").unwrap());
    // An exclusive create prevents any writes to a preexisting installation.
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(&path).unwrap();
    fixture(&Store::open(path).unwrap());
}

#[tokio::test]
async fn rendered_revision_opens_in_studio_and_serves_verified_tiles_only_in_scope() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let selection = fixture(&store);
    let (client, server, origin, token) = serve_raw(&store, Limits::default()).await;
    let route = selection.route(None, None).to_string();
    open(
        &client,
        "/maps",
        &[
            "Map library",
            "1 map",
            "New map",
            "Isometric preview",
            "Bridge crossing",
            "The picture is being made",
            &route,
        ],
    )
    .await;
    open(
        &client,
        &route,
        &[
            "The picture is being made",
            "aria-label=\"Terrain preview\"",
            "aria-label=\"Map inspector\"",
            "map-tool-markers",
        ],
    )
    .await;

    let receipt = super::render::make(client.clone(), selection.clone())
        .await
        .unwrap();
    let auth = Authenticator::new(store.clone());
    let registry = atoll_auth::registry().unwrap();
    let job = tokio::time::timeout(std::time::Duration::from_secs(60), async {
        loop {
            let job = client
                .read::<Job>("job.get", &receipt)
                .await
                .unwrap()
                .output;
            if !matches!(job.state, State::Queued | State::Running) {
                break job;
            }
            if !registry
                .run_job_step(&store, |owner| auth.job_context(owner))
                .unwrap()
            {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(job.state, State::Committed);
    let report = client
        .read::<Report>(
            "tiles.status",
            &json!({
                "map": selection.map, "revision": selection.revision,
            }),
        )
        .await
        .unwrap()
        .output;
    let camera = Camera {
        mode: Mode::TopDown,
        target: [8.5, 65., 7.5],
        clip: Some(67.),
        distance: 18.,
        ..Camera::default()
    };
    let link = selection
        .route(None, Some(camera.bookmark(&selection.revision, WORLD)))
        .to_string();
    open(
        &client,
        &link,
        &[
            "map-canvas",
            "Camera controls",
            "Map tools",
            "map-tool-cut",
            "map-fit",
            "Clipped above Y 67",
            "Pick center",
            "Compare revisions",
            "Comments",
            "Camera link",
        ],
    )
    .await;
    {
        use dioxus::prelude::VirtualDom;
        use dioxus_history::{History, MemoryHistory};
        use std::rc::Rc;
        let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(&link));
        let mut dom = VirtualDom::new(crate::App)
            .with_root_context(history)
            .with_root_context(client.clone());
        dom.rebuild_in_place();
        let view = settle(&mut dom, "the map camera", |html| {
            html.contains("map-canvas")
        })
        .await;
        assert!(view.contains("Clipped above Y 67"));
        assert!(!view.contains("map-lighting"));
        assert!(!view.contains("Practice"));
        interact(&mut dom, "map-open-versions", None);
        assert!(dioxus::ssr::render(&dom).contains("Practice"));
        interact(&mut dom, "map-open-versions", None);
        assert!(!view.contains("class=\"map-overlay\"") && !view.contains("Bridge deck"));
        interact(&mut dom, "map-tool-markers", None);
        let marked = dioxus::ssr::render(&dom);
        assert!(marked.contains("Bridge deck") && marked.contains("Add spawn"));
        assert!(!marked.contains("Edit marker bridge"));
        // One click opens the rest of a marker, the next one closes it.
        interact(&mut dom, "map-entry-row-marker-bridge", None);
        let one = dioxus::ssr::render(&dom);
        assert!(one.contains("Edit marker bridge") && one.contains("Visible to players"));
        interact(&mut dom, "map-entry-row-marker-bridge", None);
        assert!(!dioxus::ssr::render(&dom).contains("Edit marker bridge"));
        assert!(marked.contains("class=\"map-overlay\""));
        interact(&mut dom, "map-tool-markers", None);
        assert!(!dioxus::ssr::render(&dom).contains("class=\"map-overlay\""));
    }
    let network = NetworkId::generate();
    open(
        &client,
        &selection
            .route(
                Some(network),
                Some(camera.bookmark(&selection.revision, WORLD)),
            )
            .to_string(),
        &["Cannot open this revision"],
    )
    .await;

    let http = reqwest::Client::new();
    let root = format!("{origin}/v1/maps/{}/{}", selection.map, selection.revision);
    let authorized = |url: &str| {
        http.get(url)
            .header(header::COOKIE, format!("atoll_session={token}"))
    };
    let thumbnail = authorized(&format!("{root}/thumbnail"))
        .send()
        .await
        .unwrap();
    assert_eq!(thumbnail.headers()[header::CONTENT_TYPE], "image/png");
    assert!(
        thumbnail
            .bytes()
            .await
            .unwrap()
            .starts_with(b"\x89PNG\r\n\x1a\n")
    );
    let iso_url = format!("{root}/thumbnail?preset=isometric");
    let iso = authorized(&iso_url).send().await.unwrap();
    assert_eq!(iso.status(), StatusCode::OK);
    assert_eq!(iso.headers()[header::CONTENT_TYPE], "image/png");
    assert_eq!(
        authorized(&iso_url)
            .header(
                "x-atoll-scope",
                serde_json::to_string(&Scope::Network(network)).unwrap()
            )
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        http.get(&iso_url).send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    let ray = Ray {
        origin: [8.5, 80., 7.5],
        direction: [0., -1., 0.],
    };
    assert!(report.tiles.iter().any(|entry| entry.id.grid.level == 0));
    assert!(report.tiles.iter().any(|entry| entry.id.grid.level > 0));
    for entry in &report.tiles {
        let url = format!("{root}/tiles/{}/{}", report.report, entry.key);
        let response = authorized(&url).send().await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let cache = response.headers()[header::CACHE_CONTROL].to_str().unwrap();
        assert!(cache.contains("immutable") && cache.contains("private"));
        let etag = response.headers()[header::ETAG].clone();
        assert_eq!(etag, format!("\"{}\"", entry.blob));
        let body = response.bytes().await.unwrap();
        assert_eq!(body.len(), entry.bytes);
        let tile = Tile::decode(entry.id.grid, &entry.blob, &body).unwrap();
        if let Tile::Detail(detail) = &tile {
            assert!(detail.passes.iter().all(|pass| !pass.is_empty()));
            assert_eq!(pick(ray, [&tile], None).unwrap().block, [8, 69, 7]);
            assert_eq!(pick(ray, [&tile], Some(67.)).unwrap().block, [8, 64, 7]);
            let revalidate = || authorized(&url).header(header::IF_NONE_MATCH, &etag);
            assert_eq!(
                revalidate().send().await.unwrap().status(),
                StatusCode::NOT_MODIFIED
            );
            let other = serde_json::to_string(&Scope::Network(network)).unwrap();
            let denied = revalidate()
                .header("x-atoll-scope", other)
                .send()
                .await
                .unwrap();
            assert_eq!(denied.status(), StatusCode::NOT_FOUND);
            assert_eq!(denied.headers()[header::CACHE_CONTROL], "no-store");
            assert_eq!(
                http.get(&url).send().await.unwrap().status(),
                StatusCode::UNAUTHORIZED
            );
        } else {
            assert!(pick(ray, [&tile], None).is_none());
        }
    }
    // A view token has no bearer authority. The *same* bookmark becomes
    // unusable once this session loses world access, even with cached tiles.
    let target = selection.input();
    let diff = client
        .read::<serde_json::Value>("map.compare", &json!({"target":target}))
        .await
        .unwrap()
        .output;
    assert_eq!(diff["metadata"], true);
    let note=change(&client,"map.comment",json!({"target":target,"change":{"action":"start","dimension":WORLD,"position":[8,69,7],"text":"Check the bridge deck"}})).await;
    assert_eq!(note["thread"], 1);
    change(&client,"map.access.set",json!({"map":selection.map,"version":0,"policy":{"world":{"review-admin":["admin"]},"regions":{}}})).await;
    open(&client, &link, &["Cannot open this revision"]).await;
    assert_eq!(
        authorized(&iso_url).send().await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    assert!(
        client
            .read::<serde_json::Value>("map.comments", &target)
            .await
            .is_err()
    );
    server.abort();
}
