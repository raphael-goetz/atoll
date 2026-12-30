//! Uploads and the asset library on a real HTTP host: the streaming route,
//! the chunked operations, limits, access and expiry, and world import.
//! Every fixture is generated here; none is a game asset.
#![cfg(test)]

use std::{
    io::Write,
    net::{Ipv4Addr, SocketAddr},
    time::Duration,
};

use atoll_api::{Api, Limits};
use atoll_auth::Authenticator;
use atoll_client::Client;
use atoll_ops::uploads::UploadLimits;
use atoll_store::{ReadTransaction, Storage, Store};
use atoll_types::{ErrorCode, NetworkId, OperationId, Scope};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use tokio::net::TcpListener;

const OGG: &[u8] = include_bytes!("../../../atoll-pack/tests/fixtures/short.ogg");

struct Host {
    base: String,
    registry: std::sync::Arc<atoll_ops::Registry>,
    token: String,
    store: Store,
    server: tokio::task::JoinHandle<()>,
    _dir: tempfile::TempDir,
}

impl Drop for Host {
    fn drop(&mut self) {
        self.server.abort();
    }
}

async fn host(limits: UploadLimits) -> Host {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let auth = Authenticator::new(store.clone());
    let password = OperationId::generate().to_string();
    auth.bootstrap("owner", "Owner", &password).unwrap();
    let token = auth.login("owner", &password, "fixture").unwrap().token;
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let registry = std::sync::Arc::new(atoll_auth::registry().unwrap());
    let api = Api::new(registry.clone(), store.clone())
        .with_origin(base.clone())
        .with_limits(Limits {
            requests_per_minute: 5000,
            concurrent: 32,
            ..Limits::default()
        })
        .with_upload_limits(limits)
        .with_authenticator(auth);
    let svc = api
        .router()
        .into_make_service_with_connect_info::<SocketAddr>();
    let server = tokio::spawn(async move { axum::serve(listener, svc).await.unwrap() });
    Host {
        base,
        registry,
        token,
        store,
        server,
        _dir: dir,
    }
}

impl Host {
    fn owner(&self) -> Client {
        Client::new(&self.base).unwrap().cookie(self.token.clone())
    }

    async fn network(&self, name: &str) -> (NetworkId, Client) {
        let owner = self.owner();
        let network = change(
            &owner,
            "network.create",
            json!({"name":name,"budget":{"cpu_millis":1000,"memory_mib":1024}}),
        )
        .await;
        let id: NetworkId = serde_json::from_value(network["id"].clone()).unwrap();
        (id, owner.with_scope(Scope::Network(id)))
    }

    /// A second account with one built-in role in a network.
    async fn member(&self, network: NetworkId, handle: &str, role: &str) -> Client {
        let owner = self.owner();
        let password = OperationId::generate().to_string();
        let account = change(
            &owner,
            "account.create",
            json!({"handle":handle,"display_name":handle,"password":password}),
        )
        .await;
        change(
            &owner,
            "role.assign",
            json!({"account_id":account,"scope":{"network":network},"role":role}),
        )
        .await;
        let auth = Authenticator::new(self.store.clone());
        auth.reset_password(handle, &password).unwrap();
        let token = auth.login(handle, &password, "fixture").unwrap().token;
        Client::new(&self.base)
            .unwrap()
            .cookie(token)
            .with_scope(Scope::Network(network))
    }

    /// Objects in the upload namespace, excluding its directory structure.
    fn pending_objects(&self) -> usize {
        let root = self.store.data_dir().join("blobs").join("uploads");
        let Ok(dirs) = std::fs::read_dir(root) else {
            return 0;
        };
        dirs.flatten()
            .filter(|d| d.path().is_dir())
            .map(|d| std::fs::read_dir(d.path()).map_or(0, |f| f.count()))
            .sum::<usize>()
    }
}

async fn try_change(
    client: &Client,
    name: &str,
    input: Value,
) -> Result<Value, atoll_types::ApiError> {
    let plan = client.plan(name, &input).await?;
    Ok(client
        .clone()
        .confirm(&plan.digest)
        .apply::<Value>(name, &input, plan.plan_id, None)
        .await?
        .output)
}

async fn change(client: &Client, name: &str, input: Value) -> Value {
    try_change(client, name, input)
        .await
        .unwrap_or_else(|e| panic!("{name}: {e:?}"))
}

fn png(width: u32, height: u32) -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, width, height);
    encoder.set_color(png::ColorType::Rgba);
    let mut writer = encoder.write_header().unwrap();
    let pixels: Vec<u8> = (0..width * height * 4)
        .map(|i| (i * 37 % 251) as u8)
        .collect();
    writer.write_image_data(&pixels).unwrap();
    writer.finish().unwrap();
    bytes
}

fn bbmodel() -> Vec<u8> {
    serde_json::to_vec(&json!({
        "meta":{"format_version":"5.0"}, "resolution":{"width":16,"height":16},
        "textures":[{"id":"skin","name":"wood.png","relative_path":"textures/wood.png",
                     "uv_width":16,"uv_height":16}],
        "outliner":[{"uuid":"base","name":"base","origin":[8,0,8],"children":["cube"]}],
        "elements":[{"uuid":"cube","from":[4,0,4],"to":[12,8,12],"origin":[8,0,8],
            "faces":{"north":{"texture":0,"uv":[0,0,16,16]},"south":{"texture":0,"uv":[0,0,16,16]}}}]
    }))
    .unwrap()
}

/// The same lantern as one file: its texture is embedded in the project.
fn bbmodel_with(texture: &[u8]) -> Vec<u8> {
    let mut project: Value = serde_json::from_slice(&bbmodel()).unwrap();
    project["textures"][0] = json!({
        "id": "skin", "name": "Wood Side.png", "uv_width": 16, "uv_height": 16,
        "source": format!("data:image/png;base64,{}", STANDARD.encode(texture)),
    });
    serde_json::to_vec(&project).unwrap()
}

fn world_zip(extra: &[(&str, &[u8])]) -> Vec<u8> {
    use zip::{ZipWriter, write::SimpleFileOptions};
    let mut zip = ZipWriter::new(std::io::Cursor::new(Vec::new()));
    zip.start_file("harbor/level.dat", SimpleFileOptions::DEFAULT)
        .unwrap();
    zip.write_all(b"\x0a\0\0\x03\0\x0bDataVersion\0\0\x14\x15\0")
        .unwrap();
    for (name, data) in extra {
        zip.start_file(*name, SimpleFileOptions::DEFAULT).unwrap();
        zip.write_all(data).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

async fn register(client: &Client, upload: &Value, path: &str, used_as: &str) -> Value {
    change(
        client,
        "asset.register",
        json!({"upload":upload,"path":path,"used_as":used_as}),
    )
    .await
}

/// Upload, register, reference from an item, validate, publish and compile.
async fn publish_item(staff: &Client, model: &Value) -> Value {
    change(staff, "kraken.schema.install_packs", json!({})).await;
    let created = change(
        staff,
        "kraken.draft.create",
        json!({"environment":"dev","name":"Lantern"}),
    )
    .await;
    let draft = created["draft_id"].clone();
    change(
        staff,
        "kraken.draft.add",
        json!({"draft_id":draft,"expected":0,"key":"demo:lantern","schema":"atoll.item","version":1,
            "payload":{"display_name":[{"text":"Lantern"}],"material":"minecraft:paper","model":model}}),
    )
    .await;
    let checked = staff
        .read::<Value>("pack.check", &json!({"source":{"draft":draft}}))
        .await
        .unwrap()
        .output;
    assert!(
        checked["summary"]["bytes"].as_u64().unwrap_or_default() > 0,
        "{checked}"
    );
    let request = change(
        staff,
        "kraken.review.request",
        json!({"draft_id":draft,"expected":1}),
    )
    .await;
    let candidate = json!({"draft_id":draft,"candidate":request["candidate"]});
    change(staff, "kraken.review.approve", candidate.clone()).await;
    let published = change(staff, "kraken.release.publish", candidate).await;
    change(
        staff,
        "pack.build",
        json!({"release":published["release_id"]}),
    )
    .await
}

fn manifest_text(host: &Host, build: &Value) -> String {
    let id = build["manifest"].as_str().unwrap().parse().unwrap();
    String::from_utf8(host.store.blobs().get(id).unwrap()).unwrap()
}

#[tokio::test]
async fn route_uploads_become_library_assets_that_reach_the_pack() {
    let host = host(UploadLimits::default()).await;
    let (_, staff) = host.network("uploads").await;
    let texture = png(16, 16);
    let receipt: Value = staff
        .upload("asset", Some("wood.png"), texture.clone())
        .await
        .unwrap();
    assert_eq!(receipt["size"], texture.len());
    assert_eq!(receipt["digest"], blake3::hash(&texture).to_hex().as_str());
    let wood = register(
        &staff,
        &receipt["upload"],
        "demo:textures/wood.png",
        "texture",
    )
    .await;
    assert_eq!(wood["kind"], "texture");

    let project = bbmodel();
    let receipt: Value = staff
        .upload("asset", Some("lantern.bbmodel"), project.clone())
        .await
        .unwrap();
    let model = register(
        &staff,
        &receipt["upload"],
        "demo:lantern.bbmodel",
        "blockbench",
    )
    .await;
    assert_eq!(model["kind"], "blockbench");
    assert!(model["findings"].is_array());

    let receipt: Value = staff
        .upload("asset", Some("chime.ogg"), OGG.to_vec())
        .await
        .unwrap();
    let sound = register(&staff, &receipt["upload"], "demo:sounds/chime.ogg", "sound").await;
    assert_eq!(sound["kind"], "sound");

    // The library lists all three and serves the bytes under the scope check.
    let list = staff
        .read::<Value>("asset.list", &json!({}))
        .await
        .unwrap()
        .output;
    assert_eq!(list["total"], 3, "{list}");
    let hash = model["hash"].as_str().unwrap();
    assert_eq!(staff.asset_bytes(hash).await.unwrap(), project);

    let reference = json!({"path":"demo:lantern.bbmodel","hash":hash});
    let build = publish_item(&staff, &reference).await;
    let manifest = manifest_text(&host, &build);
    // The item definition and the uploaded texture, byte for byte, are in the pack.
    assert!(
        manifest.contains("assets/demo/items/lantern.json"),
        "{manifest}"
    );
    assert!(
        manifest.contains(blake3::hash(&texture).to_hex().as_str()),
        "{manifest}"
    );
    let detail = staff
        .read::<Value>("asset.get", &json!({"path":"demo:lantern.bbmodel"}))
        .await
        .unwrap()
        .output;
    assert_eq!(detail["used_by"][0]["key"], "demo:lantern", "{detail}");
}

#[tokio::test]
async fn textures_embedded_in_a_project_are_stored_bound_and_packed() {
    let host = host(UploadLimits {
        grace: Duration::ZERO,
        ..UploadLimits::default()
    })
    .await;
    let (_, staff) = host.network("embedded").await;
    let texture = png(16, 16);
    let digest = blake3::hash(&texture).to_hex();
    let send = async |project: Vec<u8>| -> Value {
        let receipt: Value = staff
            .upload("asset", Some("lantern.bbmodel"), project)
            .await
            .unwrap();
        receipt["upload"].clone()
    };
    // Only the project file is uploaded.
    let upload = send(bbmodel_with(&texture)).await;
    let model = register(&staff, &upload, "demo:models/lantern.bbmodel", "blockbench").await;
    let stored = "demo:textures/lantern/wood_side.png";
    assert_eq!(
        model["textures"],
        json!([{"variable":"skin","path":stored,"hash":digest.as_str()}]),
        "{model}"
    );
    assert!(
        !model["findings"].to_string().contains("missing_texture"),
        "{model}"
    );
    let list = staff
        .read::<Value>("asset.list", &json!({"kind":"texture"}))
        .await
        .unwrap()
        .output;
    assert_eq!(list["total"], 1, "{list}");
    assert_eq!(list["items"][0]["path"], stored);
    assert_eq!(staff.asset_bytes(&digest).await.unwrap(), texture);

    let reference = json!({"path":"demo:models/lantern.bbmodel","hash":model["hash"]});
    let build = publish_item(&staff, &reference).await;
    let manifest = manifest_text(&host, &build);
    assert!(manifest.contains(digest.as_str()), "{manifest}");

    // A changed project is refused at the taken path with the way out, and
    // `replace` updates the project together with its texture.
    let changed = png(32, 32);
    let project = bbmodel_with(&changed);
    let upload = send(project.clone()).await;
    let input =
        json!({"upload":upload,"path":"demo:models/lantern.bbmodel","used_as":"blockbench"});
    let taken = try_change(&staff, "asset.register", input.clone())
        .await
        .unwrap_err();
    assert_eq!(taken.code, ErrorCode::Conflict);
    assert!(
        taken.message.contains("demo:models/lantern.bbmodel") && taken.message.contains("replace"),
        "{taken:?}"
    );
    let mut input = input;
    input["replace"] = json!(true);
    let model = change(&staff, "asset.register", input).await;
    let digest = blake3::hash(&changed).to_hex();
    assert_eq!(model["textures"][0]["hash"], digest.as_str());
    let list = staff
        .read::<Value>("asset.list", &json!({}))
        .await
        .unwrap()
        .output;
    assert_eq!(list["total"], 2, "{list}");
    assert_eq!(list["bytes"], project.len() + changed.len(), "{list}");

    // A damaged embedded image rejects the project and stores nothing.
    let upload = send(bbmodel_with(&texture[..texture.len() - 12])).await;
    let refused = try_change(
        &staff,
        "asset.register",
        json!({"upload":upload,"path":"demo:models/broken.bbmodel","used_as":"blockbench"}),
    )
    .await
    .unwrap_err();
    assert_eq!(refused.code, ErrorCode::InvalidInput, "{refused:?}");
    let list = staff
        .read::<Value>("asset.list", &json!({}))
        .await
        .unwrap()
        .output;
    assert_eq!(list["total"], 2, "{list}");
}

#[tokio::test]
async fn append_plan_checks_the_remaining_part_count() {
    let host = host(UploadLimits {
        max_parts: 1,
        ..Default::default()
    })
    .await;
    let (_, staff) = host.network("parts").await;
    let begun = change(&staff, "upload.begin", json!({"kind":"asset","size":2})).await;
    let mut part = json!({"upload":begun["upload"],"offset":0,"data_base64":STANDARD.encode(b"x")});
    change(&staff, "upload.append", part.clone()).await;
    part["offset"] = json!(1);
    let error = staff.plan("upload.append", &part).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert!(error.message.contains("parts"));
}

#[tokio::test]
async fn chunked_operations_alone_register_an_asset_as_an_agent_would() {
    let host = host(UploadLimits {
        chunk_bytes: 1024,
        ..UploadLimits::default()
    })
    .await;
    let (_, staff) = host.network("agents").await;
    let project = bbmodel();
    let begun = change(
        &staff,
        "upload.begin",
        json!({"kind":"asset","size":project.len(),"name":"lantern.bbmodel"}),
    )
    .await;
    let upload = begun["upload"].clone();
    let chunk = begun["chunk_bytes"].as_u64().unwrap() as usize;
    assert_eq!(chunk, 1024);
    let mut offset = 0;
    for part in project.chunks(chunk) {
        let state = change(
            &staff,
            "upload.append",
            json!({"upload":upload,"offset":offset,"data_base64":STANDARD.encode(part)}),
        )
        .await;
        offset += part.len();
        assert_eq!(state["received"], offset);
    }
    // Out-of-order and oversized chunks are refused.
    let wrong = try_change(
        &staff,
        "upload.append",
        json!({"upload":upload,"offset":0,"data_base64":STANDARD.encode(b"x")}),
    )
    .await
    .unwrap_err();
    assert_eq!(wrong.code, ErrorCode::InvalidInput);
    let receipt = change(&staff, "upload.finish", json!({"upload":upload})).await;
    assert_eq!(receipt["digest"], blake3::hash(&project).to_hex().as_str());
    let model = register(
        &staff,
        &receipt["upload"],
        "demo:lantern.bbmodel",
        "blockbench",
    )
    .await;
    // The texture the project names arrives the same way.
    let texture = png(16, 16);
    let begun = change(
        &staff,
        "upload.begin",
        json!({"kind":"asset","size":texture.len()}),
    )
    .await;
    for (i, part) in texture.chunks(1024).enumerate() {
        change(
            &staff,
            "upload.append",
            json!({"upload":begun["upload"],"offset":i * 1024,"data_base64":STANDARD.encode(part)}),
        )
        .await;
    }
    let receipt = change(&staff, "upload.finish", json!({"upload":begun["upload"]})).await;
    register(
        &staff,
        &receipt["upload"],
        "demo:textures/wood.png",
        "texture",
    )
    .await;
    let reference = json!({"path":"demo:lantern.bbmodel","hash":model["hash"]});
    let build = publish_item(&staff, &reference).await;
    let manifest = manifest_text(&host, &build);
    assert!(
        manifest.contains(blake3::hash(&texture).to_hex().as_str()),
        "{manifest}"
    );
    // A used handle is gone.
    let gone = staff
        .read::<Value>("upload.get", &json!({"upload":upload}))
        .await
        .err()
        .unwrap();
    assert_eq!(gone.code, ErrorCode::NotFound);
}

#[tokio::test]
async fn limits_refuse_and_leave_nothing_pinned() {
    let host = host(UploadLimits {
        asset_bytes: 4096,
        asset_quota: 6000,
        per_session: 1,
        grace: Duration::ZERO,
        ..UploadLimits::default()
    })
    .await;
    let (network, staff) = host.network("limits").await;

    // Too large: 413 before anything is recorded.
    let error = staff
        .upload::<Value>("asset", None, vec![7; 5000])
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput, "{error:?}");
    assert!(error.message.contains("larger than"), "{}", error.message);

    // Wrong kind: an OGG declared as a texture is rejected and not stored.
    let receipt: Value = staff.upload("asset", None, png(4, 4)).await.unwrap();
    let rejected = try_change(
        &staff,
        "asset.register",
        json!({"upload":receipt["upload"],"path":"demo:sounds/x.ogg","used_as":"sound"}),
    )
    .await
    .unwrap_err();
    assert!(
        rejected.message.contains("rejected"),
        "{}",
        rejected.message
    );
    let list = staff
        .read::<Value>("asset.list", &json!({}))
        .await
        .unwrap()
        .output;
    assert_eq!(list["total"], 0);
    change(&staff, "upload.abort", json!({"upload":receipt["upload"]})).await;

    // Quota: a pending upload counts; the next one no longer fits.
    let first: Value = staff.upload("asset", None, vec![1; 4000]).await.unwrap();
    let error = staff
        .upload::<Value>("asset", None, vec![2; 3000])
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict, "{error:?}");
    assert!(error.message.contains("quota"), "{}", error.message);
    change(&staff, "upload.abort", json!({"upload":first["upload"]})).await;

    // Concurrency: an open chunked upload holds the session's only slot.
    let open = change(&staff, "upload.begin", json!({"kind":"asset","size":10})).await;
    let busy = try_change(&staff, "upload.begin", json!({"kind":"asset","size":10}))
        .await
        .unwrap_err();
    assert_eq!(busy.code, ErrorCode::RateLimited);
    change(&staff, "upload.abort", json!({"upload":open["upload"]})).await;

    // A body that stops halfway: declare more than is sent.
    let address = host.base.trim_start_matches("http://").to_owned();
    let csrf: Value = reqwest::Client::new()
        .get(format!("{}/v1/session/csrf", host.base))
        .header("cookie", format!("atoll_session={}", host.token))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let mut socket = tokio::net::TcpStream::connect(&address).await.unwrap();
    let scope = serde_json::to_string(&Scope::Network(network)).unwrap();
    let head = format!(
        "POST /v1/uploads?kind=asset HTTP/1.1\r\nhost: {address}\r\norigin: {}\r\ncookie: atoll_session={}\r\nx-atoll-csrf: {}\r\nx-atoll-scope: {scope}\r\ncontent-length: 3000\r\n\r\n",
        host.base,
        host.token,
        csrf["csrf"].as_str().unwrap()
    );
    tokio::io::AsyncWriteExt::write_all(&mut socket, head.as_bytes())
        .await
        .unwrap();
    tokio::io::AsyncWriteExt::write_all(&mut socket, &[3; 1000])
        .await
        .unwrap();
    drop(socket);
    tokio::time::sleep(Duration::from_millis(300)).await;

    // Nothing pinned, and a sweep leaves no bytes behind.
    let pending = host.store.read(|tx| {
        let mut n = 0;
        tx.visit(
            atoll_store::Table::<String, Value>::new("uploads.files", 1),
            |_, _| {
                n += 1;
                Ok(())
            },
        )?;
        Ok(n)
    });
    assert_eq!(pending.unwrap(), 0);
    atoll_ops::uploads::Uploads::new(UploadLimits {
        grace: Duration::ZERO,
        ..UploadLimits::default()
    })
    .sweep(&host.store)
    .unwrap();
    assert_eq!(host.pending_objects(), 0);
}

#[tokio::test]
async fn sessions_scopes_and_roles_are_enforced_and_store_nothing() {
    let host = host(UploadLimits::default()).await;
    let (network, staff) = host.network("access").await;
    let (_, other) = host.network("elsewhere").await;

    // No session at all.
    let anonymous = Client::new(&host.base).unwrap();
    let error = anonymous
        .upload::<Value>("asset", None, png(4, 4))
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Unauthorized);

    // A viewer lacks content.write.
    let viewer = host.member(network, "viewer", "viewer").await;
    let error = viewer
        .upload::<Value>("asset", None, png(4, 4))
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Forbidden);
    let error = try_change(&viewer, "upload.begin", json!({"kind":"asset","size":4}))
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Forbidden);

    // A handle from one network is invisible in another.
    let receipt: Value = staff.upload("asset", None, png(4, 4)).await.unwrap();
    let error = try_change(
        &other,
        "asset.register",
        json!({"upload":receipt["upload"],"path":"demo:textures/a.png","used_as":"texture"}),
    )
    .await
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::NotFound);
    let asset = register(&staff, &receipt["upload"], "demo:textures/a.png", "texture").await;
    let hash = asset["hash"].as_str().unwrap();
    assert!(other.asset_bytes(hash).await.is_err());
    assert!(viewer.asset_bytes(hash).await.is_err());
    let list = other
        .read::<Value>("asset.list", &json!({}))
        .await
        .unwrap()
        .output;
    assert_eq!(list["total"], 0);

    // A browser request from a foreign origin is refused before any byte is read.
    let response = reqwest::Client::new()
        .post(format!("{}/v1/uploads?kind=asset", host.base))
        .header("cookie", format!("atoll_session={}", host.token))
        .header("origin", "https://elsewhere.example")
        .body(png(4, 4))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), reqwest::StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn an_abandoned_upload_expires_and_its_bytes_are_collected() {
    let host = host(UploadLimits {
        ttl: Duration::from_millis(500),
        grace: Duration::ZERO,
        ..UploadLimits::default()
    })
    .await;
    let (_, staff) = host.network("expiry").await;
    let receipt: Value = staff.upload("asset", None, png(8, 8)).await.unwrap();
    assert_eq!(host.pending_objects(), 1);
    tokio::time::sleep(Duration::from_millis(700)).await;
    let gone = staff
        .read::<Value>("upload.get", &json!({"upload":receipt["upload"]}))
        .await
        .err()
        .unwrap();
    assert_eq!(gone.code, ErrorCode::NotFound);
    // The next upload sweeps; the abandoned bytes are collected.
    let next: Value = staff.upload("asset", None, png(2, 2)).await.unwrap();
    assert_eq!(host.pending_objects(), 1);
    assert_ne!(next["digest"], receipt["digest"]);
}

#[tokio::test]
async fn the_job_loop_sweep_uses_the_limits_the_host_configured() {
    let host = host(UploadLimits {
        ttl: Duration::from_millis(300),
        grace: Duration::ZERO,
        ..UploadLimits::default()
    })
    .await;
    let (_, staff) = host.network("sweep").await;
    let receipt: Value = staff.upload("asset", None, png(8, 8)).await.unwrap();
    assert!(receipt["upload"].is_string());
    assert_eq!(host.pending_objects(), 1);
    tokio::time::sleep(Duration::from_millis(500)).await;
    // Nothing else touches the uploads: only the registered maintenance task
    // runs, as the job loop would. With default limits (one hour, ten minutes
    // grace) it would keep both the record and the bytes.
    let registry = host.registry.clone();
    let store = host.store.clone();
    tokio::task::spawn_blocking(move || {
        registry.run_maintenance(&store, atoll_types::Timestamp::now())
    })
    .await
    .unwrap()
    .unwrap();
    assert_eq!(host.pending_objects(), 0);
    let left = host
        .store
        .read(|tx| {
            let mut n = 0;
            tx.visit(
                atoll_store::Table::<String, Value>::new("uploads.files", 1),
                |_, _| {
                    n += 1;
                    Ok(())
                },
            )?;
            Ok(n)
        })
        .unwrap();
    assert_eq!(left, 0);
}

#[tokio::test]
async fn a_world_zip_is_imported_and_unsafe_archives_are_refused() {
    let host = host(UploadLimits {
        grace: Duration::ZERO,
        ..UploadLimits::default()
    })
    .await;
    let (_, staff) = host.network("worlds").await;
    let receipt: Value = staff
        .upload(
            "world",
            Some("harbor.zip"),
            // What a workspace folder zipped on a desktop contains.
            world_zip(&[
                ("harbor/.atoll/CURRENT", b"{}"),
                ("harbor/.atoll/checkpoints/ab/level.dat", b"older"),
                ("harbor/region/._r.0.0.mca", b"resource fork"),
                ("harbor/data/.DS_Store", b"x"),
                ("__MACOSX/harbor/._level.dat", b"x"),
            ]),
        )
        .await
        .unwrap();
    assert_eq!(
        receipt["findings"],
        json!([
            {"code":"skipped_system_file","path":"__MACOSX"},
            {"code":"skipped_workspace_data","path":"harbor/.atoll"},
            {"code":"skipped_system_file","path":"harbor/data/.DS_Store"},
            {"code":"skipped_system_file","path":"harbor/region/._r.0.0.mca"},
        ]),
        "{receipt}"
    );
    let staged = receipt["map_upload"].clone();
    assert!(staged.is_string(), "{receipt}");
    let job = change(
        &staff,
        "map.import",
        json!({"name":"Harbor","category":null,"upload":staged}),
    )
    .await;
    let registry = atoll_auth::registry().unwrap();
    let auth = Authenticator::new(host.store.clone());
    for _ in 0..64 {
        if !registry
            .run_job_step(&host.store, |owner| auth.job_context(owner))
            .unwrap()
        {
            break;
        }
    }
    let state = staff.read::<Value>("job.get", &job).await.unwrap().output;
    assert_eq!(state["state"], "committed", "{state}");
    let maps = staff
        .read::<Value>("map.list", &json!({}))
        .await
        .unwrap()
        .output;
    assert_eq!(maps[0]["name"], "Harbor", "{maps}");

    // Traversal, a missing world and a forged expansion are refused.
    let traversal = world_zip(&[("harbor/../escape.dat", b"x")]);
    let error = staff
        .upload::<Value>("world", None, traversal)
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput, "{error:?}");
    // Every refusal names the entry it is about.
    for (name, data) in [
        ("harbor/../escape.dat", &b"x"[..]),
        ("harbor/CON.dat", b"x"),
        ("notes/readme.txt", b"x"),
        ("harbor/old/level.dat", b"x"),
        ("harbor/region/broken.mca", b"x"),
        ("harbor/data/map_0.dat", b"not nbt"),
    ] {
        let error = staff
            .upload::<Value>("world", None, world_zip(&[(name, data)]))
            .await
            .unwrap_err();
        let relative = name.strip_prefix("harbor/").unwrap_or(name);
        assert_eq!(error.code, ErrorCode::InvalidInput, "{error:?}");
        assert!(error.message.contains(relative), "{name}: {error:?}");
        assert!(
            error.details["path"].as_str().unwrap().ends_with(relative),
            "{name}: {error:?}"
        );
    }
    let mut plain = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    plain
        .start_file("notes.txt", zip::write::SimpleFileOptions::DEFAULT)
        .unwrap();
    plain.write_all(b"not a world").unwrap();
    let error = staff
        .upload::<Value>("world", None, plain.finish().unwrap().into_inner())
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    let mut bomb = world_zip(&[]);
    let central = bomb.windows(4).position(|w| w == b"PK\x01\x02").unwrap();
    let size = ((1u64 << 30) as u32 + 1).to_le_bytes();
    bomb[22..26].copy_from_slice(&size);
    bomb[central + 24..central + 28].copy_from_slice(&size);
    let error = staff
        .upload::<Value>("world", None, bomb)
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(host.pending_objects(), 0);
}

#[tokio::test]
async fn raw_parts_report_progress_and_refuse_gaps() {
    let host = host(UploadLimits::default()).await;
    let (_, staff) = host.network("parts").await;
    let texture = png(64, 64);
    let begun = change(
        &staff,
        "upload.begin",
        json!({"kind":"asset","size":texture.len(),"name":"big.png"}),
    )
    .await;
    let upload = begun["upload"].as_str().unwrap();
    let half = texture.len() / 2;
    let state: Value = staff
        .upload_part(upload, 0, texture[..half].to_vec())
        .await
        .unwrap();
    assert_eq!(state["received"], half);
    // Every part renews the expiry, so a slow link can finish a large file.
    let expiry = |state: &Value| -> atoll_types::Timestamp {
        serde_json::from_value(state["expires_at"].clone()).unwrap()
    };
    assert!(expiry(&state) > expiry(&begun), "{state} {begun}");
    assert_eq!(state["finished"], false);
    // A gap or an overrun is refused and changes nothing.
    let gap = staff
        .upload_part::<Value>(upload, half as u64 + 1, vec![0; 4])
        .await
        .unwrap_err();
    assert_eq!(gap.code, ErrorCode::InvalidInput);
    let overrun = staff
        .upload_part::<Value>(upload, half as u64, vec![0; texture.len()])
        .await
        .unwrap_err();
    assert_eq!(overrun.code, ErrorCode::InvalidInput);
    let state: Value = staff
        .upload_part(upload, half as u64, texture[half..].to_vec())
        .await
        .unwrap();
    assert_eq!(state["received"], texture.len());
    let receipt = change(&staff, "upload.finish", json!({"upload":upload})).await;
    assert_eq!(receipt["digest"], blake3::hash(&texture).to_hex().as_str());
    let asset = register(
        &staff,
        &receipt["upload"],
        "demo:textures/item/big.png",
        "item_texture",
    )
    .await;
    assert_eq!(asset["file_name"], "big.png");
    assert_eq!(asset["size"], texture.len());
}

mod pictures;
