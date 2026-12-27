use super::*;
use atoll_kraken::BuildOutput;
use atoll_world::{
    Cuboid, Decision, MapMetadata, MapSelector, MapSource, MapStore, Platform, Position, Spawn,
    ValidationProfile,
};

fn custom_map(store: &Store, x: i32) -> MapSource {
    let maps = MapStore::new(store.clone());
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
    let world = maps
        .stage_lobby(&Platform {
            spawn: [x, 64, 3],
            metadata,
            blocks: vec![Cuboid {
                min: [0, 63, 0],
                max: [15, 63, 15],
                block: "minecraft:stone",
            }],
        })
        .unwrap();
    let profile = ValidationProfile::vanilla(store.blobs().put(b"runtime").unwrap());
    store
        .write(|tx| {
            let map = maps
                .create(tx, "local", &format!("Lobby {x}"), None, &world)?
                .id;
            maps.configure(tx, "local", "operator", map, None, &profile)?
                .commit(tx)?;
            let key = maps
                .submit(tx, "local", "operator", map, "main", world.id())?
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
            Ok(MapSource {
                map,
                selector: MapSelector::Release(release.id),
            })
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
