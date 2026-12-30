//! Exercise the same cookie, map policy, publication and binary routes used
//! in Studio. The client archive has one two-pixel pattern of our own.
use super::*;
use reqwest::StatusCode;
use std::{fs::File, path::Path};
use zip::{ZipWriter, write::SimpleFileOptions};

fn game(path: &Path, version: &Value) {
    let mut jar = ZipWriter::new(File::create(path).unwrap());
    for (name, value) in [
        ("version.json", json!({"id":version})),
        (
            "assets/minecraft/blockstates/stone.json",
            json!({"variants":{"":{"model":"block/stone"}}}),
        ),
        (
            "assets/minecraft/models/block/stone.json",
            json!({"parent":"block/cube_all","textures":{"all":"block/test"}}),
        ),
    ] {
        jar.start_file(name, SimpleFileOptions::DEFAULT).unwrap();
        serde_json::to_writer(&mut jar, &value).unwrap();
    }
    jar.start_file(
        "assets/minecraft/textures/block/test.png",
        SimpleFileOptions::DEFAULT,
    )
    .unwrap();
    let mut encoder = png::Encoder::new(&mut jar, 2, 1);
    encoder.set_color(png::ColorType::Rgb);
    let mut writer = encoder.write_header().unwrap();
    writer
        .write_image_data(&[245, 43, 21, 21, 45, 217])
        .unwrap();
    writer.finish().unwrap();
    jar.finish().unwrap();
}

fn region() -> Vec<u8> {
    let chunk = b"\x0a\0\0\x09\0\x08sections\x0a\0\0\0\x01\x01\0\x01Y\0\
        \x0a\0\x0cblock_states\x09\0\x07palette\x0a\0\0\0\x01\
        \x08\0\x04Name\0\x0fminecraft:stone\0\0\0\0";
    let mut bytes = vec![0; 8192];
    bytes[..4].copy_from_slice(&[0, 0, 2, 1]);
    bytes.extend((chunk.len() as u32 + 1).to_be_bytes());
    bytes.push(3);
    bytes.extend(chunk);
    bytes.resize(12288, 0);
    bytes
}

async fn finish(host: &Host, staff: &Client, job: Value) {
    let auth = Authenticator::new(host.store.clone());
    tokio::time::timeout(Duration::from_secs(90), async {
        loop {
            let state = staff.read::<Value>("job.get", &job).await.unwrap().output;
            if !matches!(state["state"].as_str(), Some("queued" | "running")) {
                assert_eq!(state["state"], "committed", "{state}");
                break;
            }
            if !host
                .registry
                .run_job_step(&host.store, |owner| auth.job_context(owner))
                .unwrap()
            {
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn real_picture_links_require_staff_map_access_and_a_live_opt_in() {
    let host = host(UploadLimits::default()).await;
    let owner = host.owner();
    let (network, staff) = host.network("pictures").await;
    let current = owner
        .read::<Value>("map.pictures.get", &json!({}))
        .await
        .unwrap()
        .output;
    assert_eq!(current["source"], "disabled");
    let path = host._dir.path().join("test.jar");
    game(&path, &current["version"]);
    let receipt: Value = staff
        .upload(
            "world",
            Some("platform.zip"),
            world_zip(&[("harbor/region/r.0.0.mca", &region())]),
        )
        .await
        .unwrap();
    let job = change(
        &staff,
        "map.import",
        json!({"name":"Platform","upload":receipt["map_upload"],"restricted":true}),
    )
    .await;
    finish(&host, &staff, job).await;
    let maps = staff
        .read::<Value>("map.list", &json!({}))
        .await
        .unwrap()
        .output;
    let map = maps[0]["id"].as_str().unwrap();
    let revision = maps[0]["branches"]["main"].as_str().unwrap();
    let job = change(
        &staff,
        "map.render",
        json!({"map":map,"revision":revision,"branch":"main"}),
    )
    .await;
    finish(&host, &staff, job).await;
    let mut selection = json!({"map":map,"revision":revision});
    let palette = staff
        .read::<Value>("tiles.status", &selection)
        .await
        .unwrap()
        .output;
    let previous = staff
        .read::<Value>("tiles.thumbnail", &selection)
        .await
        .unwrap()
        .output;
    assert!(palette["atlas"].is_null());
    change(
        &owner,
        "map.pictures.configure",
        json!({"source":"local","path":path}),
    )
    .await;
    let job = change(
        &staff,
        "map.render",
        json!({"map":map,"revision":revision,"branch":"main"}),
    )
    .await;
    let waiting = staff
        .read::<Value>("tiles.status", &selection)
        .await
        .unwrap()
        .output;
    assert_eq!(waiting["report"], palette["report"]);
    assert_eq!(waiting["refresh"], "working");
    assert_eq!(
        staff
            .read::<Value>("tiles.thumbnail", &selection)
            .await
            .unwrap()
            .output,
        previous
    );
    finish(&host, &staff, job).await;
    let status = staff
        .read::<Value>("tiles.status", &selection)
        .await
        .unwrap()
        .output;
    let report = status["report"].as_str().unwrap();
    assert_ne!(palette["report"], report);
    assert!(status["refresh"].is_null());
    let old = json!({"map":map,"revision":revision,"report":palette["report"]});
    assert!(staff.read::<Value>("tiles.thumbnail", &old).await.is_err());
    selection["report"] = report.into();
    let atlas = format!("atlas/{report}");
    let http = reqwest::Client::new();
    let scope = Scope::Network(network);
    let get = |path: &str| {
        http.get(format!("{}/v1/maps/{map}/{revision}/{path}", host.base))
            .header("x-atoll-scope", json!(scope).to_string())
    };
    let session = |path: &str| get(path).header("cookie", format!("atoll_session={}", host.token));
    assert_eq!(
        get(&atlas).send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    let response = session(&atlas).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()["cache-control"], "private, no-store");
    let bytes = response.bytes().await.unwrap();
    assert_eq!(status["atlas"], blake3::hash(&bytes).to_hex().as_str());
    assert_eq!(&bytes[..8], b"ATMA\x01\0\x01\0");
    assert_eq!(&bytes[76..], &[245, 43, 21, 255, 21, 45, 217, 255]);
    for preset in ["overhead", "isometric"] {
        let response = session(&format!("thumbnail?preset={preset}"))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()["cache-control"], "private, no-store");
        let bytes = response.bytes().await.unwrap();
        assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n");
    }
    // A check cannot approve a missing file. Restoring it and checking again
    // must keep already published pictures and the exact links working.
    let moved = path.with_extension("moved");
    std::fs::rename(&path, &moved).unwrap();
    let retry = json!({"source":"local","check_again":true,"expected_generation":1});
    assert!(owner.plan("map.pictures.configure", &retry).await.is_err());
    std::fs::rename(&moved, &path).unwrap();
    change(&owner, "map.pictures.configure", retry).await;
    assert_eq!(
        session(&atlas).send().await.unwrap().status(),
        StatusCode::OK
    );
    let builder = host.member(network, "artist", "builder").await;
    assert!(
        builder
            .read::<Value>("tiles.atlas", &selection)
            .await
            .is_err()
    );
    let token = change(&owner,"token.create",json!({"kind":"api","label":"test","scope":scope,
        "capabilities":["maps.read"],"expires_at":atoll_types::Timestamp::now().checked_add(Duration::from_secs(300)).unwrap()})).await;
    let response = get(&atlas)
        .bearer_auth(token["token"].as_str().unwrap())
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    // A report digest and a previously valid session cease to work immediately.
    change(
        &owner,
        "map.pictures.configure",
        json!({"source":"disabled"}),
    )
    .await;
    assert_eq!(
        session(&atlas).send().await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    assert!(
        staff
            .read::<Value>("tiles.thumbnail", &selection)
            .await
            .is_err()
    );
}
