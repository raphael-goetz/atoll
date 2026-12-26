//! Exercise the real preview, admission, staged projection and deferred sweep.

use std::{fs, path::Path};

use atoll_control::{Desired, Network, Node, Resources};
use atoll_types::{NodeId, TokenId};

use super::*;

const DESIRED: Table<NetworkId, Desired> = Table::new("control.desired", 1);

fn enroll(host: &Host, network: NetworkId, id: NodeId) {
    let mut desired = Desired::new(Network {
        id: network,
        name: "fixture".into(),
        budget: Resources::default(),
        headroom: Resources::default(),
    });
    desired.nodes.insert(
        id,
        Node {
            id,
            name: "fixture".into(),
            credential_id: TokenId::generate(),
            enrollment_id: None,
            environment: Some("dev".into()),
            capacity: Resources::default(),
            headroom: Resources::default(),
            ports: Vec::new(),
            monthly_cost_cents: None,
            cordoned: true,
        },
    );
    host.store
        .write(|tx| tx.put(DESIRED, &network, &desired, None).map(drop))
        .unwrap();
}

fn mount(path: &Path, f: &Fixture, node: NodeId) {
    let subject = f.game.subject();
    let stats = path.join(format!(
        "dev/instances/{}/data/world/stats",
        f.game.session().destination.backend
    ));
    fs::create_dir_all(&stats).unwrap();
    fs::write(
        path.join("identity.json"),
        serde_json::to_vec(&("control", subject.network, node, "dev")).unwrap(),
    )
    .unwrap();
    fs::write(path.join("agent.lock"), []).unwrap();
    fs::write(
        stats.join(format!("{}.json", subject.player)),
        br#"{"stats":{"minecraft:custom":{"minecraft:jump":7}}}"#,
    )
    .unwrap();
}

#[tokio::test]
async fn approvals_projections_and_erasures_follow_the_original_stopped_host() {
    let dir = tempfile::tempdir().unwrap();
    let host = Host::open(&dir);
    let f = Fixture::seed(&host).await;
    let network = f.game.subject().network;
    let node = NodeId::generate();
    enroll(&host, network, node);
    let staff = host.staff(&f.owner, Some(network));
    let input = json!({"reference": f.reference, "reason": "subject_request"});
    let root = dir.path().join("privacy-nodes").join(node.to_string());
    let original = dir.path().join("original");
    let copy = dir.path().join("copy");
    let stats = root.join(format!(
        "dev/instances/{}/data/world/stats/{}.json",
        f.game.session().destination.backend,
        f.game.subject().player
    ));
    let operation = "privacy.export";
    for op in [operation, "privacy.erase"] {
        let error = host.plan(&staff, op, &input).await.unwrap_err();
        assert_eq!(error.code, ErrorCode::Unavailable);
        assert!(!json!(error).to_string().contains(&node.to_string()));
    }
    mount(&root, &f, node);
    mount(&copy, &f, node);
    let plan = host.plan(&staff, operation, &input).await.unwrap();
    assert_eq!(plan.impact.changes["detached_nodes"], 1);
    assert!(!json!(plan).to_string().contains(&node.to_string()));
    let swap = || {
        fs::rename(&root, &original).unwrap();
        fs::rename(&copy, &root).unwrap();
    };
    let restore = || {
        fs::rename(&root, &copy).unwrap();
        fs::rename(&original, &root).unwrap();
    };
    swap();
    let approved = staff.fresh().with_approval(&plan, &staff.principal);
    let error = host
        .registry
        .dispatch(&approved, operation, apply(&plan, input.clone()))
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);
    restore();

    // A replacement mounted just for the world step must not be sufficient
    // even if the original mount is back when the worker publishes.
    let job: JobRef =
        serde_json::from_value(host.change(&staff, operation, input.clone()).await).unwrap();
    let sources = plan.impact.changes["sources"].as_array().unwrap();
    assert!(sources.iter().any(|source| source == "world"));
    for source in sources {
        if source == "world" {
            swap();
        }
        assert!(host.step());
        if source == "world" {
            restore();
        }
    }
    assert!(host.step());
    assert_eq!(host.status(&staff, job).await.state, State::Failed);
    assert!(
        host.read(&staff, "privacy.download", json!(job))
            .await
            .is_err()
    );

    let job: JobRef =
        serde_json::from_value(host.change(&staff, operation, input.clone()).await).unwrap();
    host.finish(&staff, job).await;
    let download = host
        .read(&staff, "privacy.download", json!(job))
        .await
        .unwrap();
    let bytes = STANDARD
        .decode(download["archive_base64"].as_str().unwrap())
        .unwrap();
    let (data, _) = unpack(&bytes);
    assert_eq!(
        data["sections"]["world"][0]["statistics"]["minecraft:custom"]["minecraft:jump"],
        7
    );
    assert!(!data.to_string().contains(&node.to_string()));

    let erasure: JobRef =
        serde_json::from_value(host.change(&staff, "privacy.erase", input).await).unwrap();
    while host.step() {}
    assert_eq!(host.status(&staff, erasure).await.progress, 99);
    assert!(stats.exists());
    fs::rename(&root, &original).unwrap();
    let now = Timestamp::now();
    host.registry.run_maintenance(&host.store, now).unwrap();
    assert_eq!(host.status(&staff, erasure).await.state, State::Running);
    let destination = f.game.session().destination.clone();
    assert!(host.auth.player_context(&f.game).is_err());
    assert!(
        host.auth
            .player_transfer(&f.game, destination.clone())
            .is_err()
    );
    let login = |subject, name: &str| {
        host.auth.player_login(
            subject,
            Profile {
                name: name.into(),
                skin: None,
            },
            destination.clone(),
        )
    };
    let error = login(f.game.subject(), "OwnProfile").err().unwrap();
    assert_eq!(error.code, ErrorCode::Unavailable);
    assert!(error.retryable);
    assert_eq!(
        error.message,
        "Your saved game is being updated. Try again later."
    );
    login(
        Subject {
            network,
            player: "00000000-0000-4000-8000-000000000003".parse().unwrap(),
        },
        "NewProfile",
    )
    .unwrap();
    login(
        Subject {
            network: NetworkId::generate(),
            player: f.game.subject().player,
        },
        "OwnProfile",
    )
    .unwrap();
    fs::rename(&original, &root).unwrap();
    assert!(stats.exists());
    host.registry
        .run_maintenance(
            &host.store,
            now.checked_add(Duration::from_secs(60)).unwrap(),
        )
        .unwrap();
    assert_eq!(host.status(&staff, erasure).await.state, State::Committed);
    assert!(!stats.exists());
    login(f.game.subject(), "OwnProfile").unwrap();
}

#[tokio::test]
async fn a_staged_archive_must_still_belong_to_the_submitting_actor_and_requested_link() {
    const FILES: Table<JobId, Value> = Table::new("privacy.files", 1);
    let dir = tempfile::tempdir().unwrap();
    let host = Host::open(&dir);
    let f = Fixture::seed(&host).await;
    let staff = host.staff(&f.owner, Some(f.game.subject().network));
    let input = json!({"reference": f.reference, "reason": "subject_request"});
    for field in ["requester", "binding"] {
        let plan = host.plan(&staff, "privacy.export", &input).await.unwrap();
        let approved = staff.fresh().with_approval(&plan, &staff.principal);
        let receipt = host
            .registry
            .dispatch(&approved, "privacy.export", apply(&plan, input.clone()))
            .await
            .unwrap();
        let job: JobRef = serde_json::from_value(receipt).unwrap();
        for _source in plan.impact.changes["sources"].as_array().unwrap() {
            assert!(host.step());
        }
        // Model a section set created in a previous link or owner context.
        host.store
            .write(|tx| {
                let mut row = tx.get(FILES, &job.job_id)?.unwrap();
                row.value[field] = match field {
                    "requester" => json!(f.account.account_id),
                    _ => json!(BlobId::digest(b"former link")),
                };
                tx.put(FILES, &job.job_id, &row.value, Some(row.version))
                    .map(drop)
            })
            .unwrap();
        assert!(host.step());
        assert_eq!(host.status(&staff, job).await.state, State::Failed);
        assert!(
            host.read(&staff, "privacy.download", json!(job))
                .await
                .is_err()
        );
    }
}
