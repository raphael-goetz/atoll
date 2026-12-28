use super::*;
use atoll_kraken::BuildOutput;
use atoll_store::BlobId;
use atoll_world::{
    ChannelChange, Cuboid, Decision, MapId, MapMetadata, MapReleaseId, MapSelector, MapSource,
    MapStore, Platform, Position, Prepared, Spawn, ValidationProfile,
};

fn custom_map(store: &Store, x: i32) -> MapSource {
    let world = platform(store, x);
    let maps = MapStore::new(store.clone());
    let map = store
        .write(|tx| {
            let map = maps
                .create(tx, "local", &format!("Lobby {x}"), None, &world)?
                .id;
            let profile = ValidationProfile::vanilla(store.blobs().put(b"runtime")?);
            maps.configure(tx, "local", "operator", map, None, &profile)?
                .commit(tx)?;
            Ok(map)
        })
        .unwrap();
    MapSource {
        map,
        selector: MapSelector::Release(released(store, map, world.id())),
    }
}

/// Another reviewed release of a map: its players now look elsewhere.
fn turned(store: &Store, map: MapId) -> MapReleaseId {
    let maps = MapStore::new(store.clone());
    let head = store
        .read(|tx| Ok(MapStore::main_head(tx, "local", map)?))
        .unwrap();
    let mut metadata = maps.metadata(head).unwrap();
    for spawn in metadata.spawns.values_mut() {
        spawn.yaw = 0.0;
    }
    let next = maps
        .update_metadata("local", map, "main", head, &metadata)
        .unwrap();
    released(store, map, next)
}

fn platform(store: &Store, x: i32) -> Prepared {
    let mut metadata = MapMetadata::default();
    metadata.players.max = 2;
    for z in [3, 5] {
        metadata.spawns.insert(
            format!("arrival_{z}"),
            Spawn {
                position: Position {
                    dimension: "minecraft:overworld".into(),
                    xyz: [f64::from(x) + 0.5, 64.0, f64::from(z) + 0.5],
                },
                yaw: 80.0,
                pitch: -10.0,
                purpose: "start".into(),
                team: None,
            },
        );
    }
    MapStore::new(store.clone())
        .stage_lobby(&Platform {
            spawn: [x, 64, 3],
            metadata,
            blocks: vec![Cuboid {
                min: [0, 63, 0],
                max: [15, 63, 15],
                block: "minecraft:stone",
            }],
        })
        .unwrap()
}

fn released(store: &Store, map: MapId, revision: BlobId) -> MapReleaseId {
    let maps = MapStore::new(store.clone());
    store
        .write(|tx| {
            let key = maps
                .submit(tx, "local", "operator", map, "main", revision)?
                .commit(tx)?
                .key();
            let evidence = maps
                .validate_candidate(tx, "local", "operator", key)?
                .commit(tx)?;
            maps.review(tx, "local", "reviewer", key, Decision::Approve)?
                .commit(tx)?;
            let release = maps
                .publish(tx, "local", "operator", key, evidence.digest)?
                .commit(tx)?;
            Ok(release.id)
        })
        .unwrap()
}

async fn rollout(host: &Host, f: &Fixture, revision: u64) -> Value {
    let mut input = f.group.clone();
    input["expected_revision"] = group(host, f).await["revision"].clone();
    input["revision"] = json!(revision);
    input["settings"] = json!({
        "canary":1, "batch":1,
        "limits":{"max_startup_seconds":120,"max_tick_ns":50000000,"max_rss_bytes":1048576,"min_tps_milli":18000}
    });
    input
}

async fn select(host: &Host, f: &Fixture, revision: u64) {
    host.operator()
        .change("group.rollout.begin", rollout(host, f, revision).await)
        .await;
}

#[tokio::test]
async fn followed_lobby_keeps_custom_starts_and_restores_the_former_map_on_rollback() {
    let dir = TempDir::new().unwrap();
    let host = Host::open(&dir);
    let f = Fixture::with_replicas(&host, json!({"players":20}), "lobby", 0).await;
    let owner = host.client(Principal::new(
        "operator",
        ["network.read", "network.write", "maps.read", "maps.release"],
    ));
    let first = custom_map(&host.store, 4);
    let second = custom_map(&host.store, 9);
    let publish = |template: &Value, source: &MapSource| {
        json!({
            "template": template, "sources":[source], "roster":{"players":2}
        })
    };
    let original = owner
        .change("map.template.publish", publish(&f.template, &first))
        .await;
    let initial = original["template"]["revision"].as_u64().unwrap();
    select(&host, &f, initial).await;
    let release = next_release(&host.store, f.network);
    let mut template = f.template.clone();
    template["manifest"]["content_release"] = json!(release);
    // Neither an unbound revision nor an otherwise identical revision with
    // another map is a substitute for this group's selected map.
    host.operator()
        .change("template.publish", template.clone())
        .await;
    let other = owner
        .change("map.template.publish", publish(&template, &second))
        .await;
    host.operator()
        .change(FOLLOW, follow(&f, Some("dev")))
        .await;
    // A caller can supply a pre-existing target directly to rollout. Even
    // the right release cannot authorize a different map for this follower.
    let mut stale = rollout(&host, &f, other["template"]["revision"].as_u64().unwrap()).await;
    stale["following"] = json!("dev");
    let refused = host
        .operator()
        .preview("group.rollout.begin", stale)
        .await
        .unwrap_err();
    assert!(
        refused.message.contains("approved lobby map"),
        "{refused:?}"
    );
    pass(&host).await;
    let followed = group(&host, &f).await;
    let reference = |revision: &Value| {
        json!({
            "network_id": f.network, "template_id":f.template["template_id"], "revision":revision
        })
    };
    let current = owner
        .read("map.template.get", reference(&followed["revision"]))
        .await;
    assert_eq!(
        current["template"]["manifest"]["content_release"],
        json!(release)
    );
    assert_eq!(current["sources"], json!([first]));
    assert_eq!(current["roster"]["players"], 2);
    let resolved = owner
        .read("map.template.resolve", reference(&followed["revision"]))
        .await;
    let maps = MapStore::new(host.store.clone());
    let starts = maps
        .metadata(serde_json::from_value(resolved["revision"].clone()).unwrap())
        .unwrap()
        .spawns;
    assert_eq!(starts["arrival_5"].position.xyz, [4.5, 64.0, 5.5]);

    // A changed pack cannot silently fall back to the stock platform.
    let cms = Kraken::new(host.store.clone(), f.network);
    let author = AccountId::generate();
    let row = cms
        .create("hub:news".parse().unwrap(), "message", 1, json!("New"))
        .unwrap();
    let draft = cms.create_draft("dev", "New pack", author).unwrap();
    let draft = cms
        .save_draft(
            draft.id,
            draft.edit_version,
            &[DraftEdit::Pin(row.reference())],
        )
        .unwrap();
    let pack = host.store.blobs().put(b"another pack").unwrap();
    let submission = cms
        .submit_with(draft.id, draft.edit_version, |_| {
            Ok(BuildOutput {
                artifacts: BTreeMap::from([("pack".into(), pack)]),
                ..BuildOutput::default()
            })
        })
        .unwrap();
    cms.publish(draft.id, submission.digest, author).unwrap();
    assert_eq!(problems(&host).await.len(), 1);
    let blocked = group(&host, &f).await;
    assert_eq!(blocked["revision"], followed["revision"]);
    assert!(
        blocked["content"]["blocked"]["message"]
            .as_str()
            .unwrap()
            .contains("lobby map")
    );

    select(&host, &f, other["template"]["revision"].as_u64().unwrap()).await;
    let changed = group(&host, &f).await;
    assert_eq!(
        owner
            .read("map.template.resolve", reference(&changed["revision"]))
            .await["map"],
        json!(second.map)
    );
    select(&host, &f, initial).await;
    let restored = group(&host, &f).await;
    assert!(restored["content"].is_null());
    let original = owner
        .read("map.template.resolve", reference(&restored["revision"]))
        .await;
    assert_eq!(original["map"], json!(first.map));
    assert_ne!(f.template["manifest"]["content_release"], json!(release));
    // Both replicas must actually receive the old release and map. Checking
    // the template alone would miss a stale assignment or a missing pin.
    host.operator().change("group.scale", f.scale(2)).await;
    let snapshot = f.node.poll(&host).await;
    let assignments = snapshot["assignments"].as_array().unwrap();
    assert_eq!(assignments.len(), 2);
    for work in assignments {
        assert_eq!(work["map_id"], json!(first.map));
        assert_eq!(work["manifest"]["map"], original["revision"]);
        assert_eq!(
            work["manifest"]["content_release"],
            f.template["manifest"]["content_release"]
        );
        let revision = serde_json::from_value(work["manifest"]["map"].clone()).unwrap();
        assert_eq!(maps.metadata(revision).unwrap().spawns, starts);
        for phase in ["preparing", "starting"] {
            f.node.report(&host, work, phase).await;
        }
        let mut ready = f.node.observation(work, "ready");
        ready["map"] = work["manifest"]["map"].clone();
        f.node
            .client(&host)
            .change(control::NODE_REPORT, ready)
            .await;
    }
    let serving = f.node.poll(&host).await;
    let replicas = serving["assignments"].as_array().unwrap();
    assert_eq!(replicas.len(), 2);
    assert!(replicas.iter().all(|work| work["phase"] == "ready"));
}

/// A running lobby on `source` that follows `dev`, with the instruction its
/// node polled.
async fn serving(host: &Host, source: &MapSource) -> (Fixture, Value) {
    let f = Fixture::with_replicas(host, json!({"players":20}), "lobby", 0).await;
    let owner = host.client(Principal::new(
        "operator",
        ["network.read", "network.write", "maps.read", "maps.release"],
    ));
    let input = json!({"template": f.template, "sources": [source], "roster": {"players": 2}});
    let bound = owner.change("map.template.publish", input).await;
    let revision = bound["template"]["revision"].as_u64().unwrap();
    select(host, &f, revision).await;
    host.operator().change("group.scale", f.scale(1)).await;
    let work = f.node.poll(host).await["assignments"][0].clone();
    for phase in ["preparing", "starting"] {
        f.node.report(host, &work, phase).await;
    }
    let mut loaded = f.node.observation(&work, "ready");
    loaded["map"] = work["manifest"]["map"].clone();
    let node = f.node.client(host);
    node.change(control::NODE_REPORT, loaded).await;
    let snapshot = f.node.poll(host).await;
    let initial =
        serde_json::from_value(f.template["manifest"]["content_release"].clone()).unwrap();
    let sample = reload::heartbeat(&f, &snapshot, initial);
    node.change(control::NODE_HEARTBEAT, sample).await;
    let policy = follow(&f, Some("dev"));
    host.operator().change(FOLLOW, policy).await;
    (f, snapshot["assignments"][0].clone())
}

/// The node confirms the release its lobby was told to load.
async fn confirm(host: &Host, f: &Fixture, release: ReleaseId) {
    let snapshot = f.node.poll(host).await;
    let sample = reload::heartbeat(f, &snapshot, release);
    let node = f.node.client(host);
    node.change(control::NODE_HEARTBEAT, sample).await;
    let done = host
        .operator()
        .change("group.rollout.advance", f.group.clone())
        .await;
    assert_eq!(done["rollout"]["status"], "completed", "{done}");
}

#[tokio::test]
async fn a_lobby_with_its_own_map_loads_new_content_without_a_new_server() {
    let dir = TempDir::new().unwrap();
    let host = Host::open(&dir);
    let source = custom_map(&host.store, 4);
    let (f, before) = serving(&host, &source).await;
    assert!(before["manifest"]["map"].is_string());
    for name in ["first", "second"] {
        let release = reload::publish(&host, &f, name);
        pass(&host).await;
        let rollout = group(&host, &f).await["rollout"].clone();
        assert_eq!(rollout["strategy"], "live", "{rollout}");
        assert!(rollout["reason"].is_null());
        let told = f.node.poll(&host).await;
        assert_eq!(told["assignments"].as_array().unwrap().len(), 1);
        let work = &told["assignments"][0];
        assert_eq!(work["manifest"]["content_release"], json!(release));
        for field in ["id", "generation", "map_id"] {
            assert_eq!(work[field], before[field], "{field}");
        }
        assert_eq!(work["manifest"]["map"], before["manifest"]["map"]);
        confirm(&host, &f, release).await;
        reload::assert_pin(&host, &f, release).await;
    }
}

#[tokio::test]
async fn a_moved_channel_brings_the_new_map_on_a_new_server_with_the_next_release() {
    let dir = TempDir::new().unwrap();
    let host = Host::open(&dir);
    let first = custom_map(&host.store, 4);
    let maps = MapStore::new(host.store.clone());
    let MapSelector::Release(released) = first.selector else {
        unreachable!()
    };
    let point = |release, expected| {
        let change = ChannelChange {
            map: first.map,
            channel: "live".into(),
            release,
            expected_generation: expected,
        };
        host.store
            .write(|tx| {
                let plan = maps.move_channel(tx, "local", "operator", &change, false)?;
                Ok(plan.commit(tx)?)
            })
            .unwrap();
    };
    point(released, 0);
    let source = MapSource {
        map: first.map,
        selector: MapSelector::Channel("live".into()),
    };
    let (f, _) = serving(&host, &source).await;
    // The channel stays: so does the server.
    let calm = reload::publish(&host, &f, "calm");
    pass(&host).await;
    assert_eq!(group(&host, &f).await["rollout"]["strategy"], "live");
    confirm(&host, &f, calm).await;

    point(turned(&host.store, first.map), 1);
    reload::publish(&host, &f, "moved");
    pass(&host).await;
    let rollout = group(&host, &f).await["rollout"].clone();
    assert_eq!(rollout["strategy"], "surge");
    let reason = rollout["reason"].as_str().unwrap();
    assert!(reason.contains("map of these servers changed"), "{reason}");
}
