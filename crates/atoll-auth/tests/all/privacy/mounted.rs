//! Exercise the real preview, admission, staged projection and deferred sweep.

use std::{fs, path::Path, time::Instant};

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

fn mount(path: &Path, game: &PlayerSession, node: NodeId) {
    let subject = game.subject();
    let stats = path.join(format!(
        "dev/instances/{}/data/world/stats",
        game.session().destination.backend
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
async fn surveys_resume_between_regions_and_roots_without_repeating_the_projection() {
    let dir = tempfile::tempdir().unwrap();
    let host = Host::open(&dir);
    let f = Fixture::seed(&host).await;
    let network = f.game.subject().network;
    let node = NodeId::generate();
    enroll(&host, network, node);
    let root = dir.path().join("privacy-nodes").join(node.to_string());
    mount(&root, &f.game, node);
    let instances = root.join("dev/instances");
    let original = instances
        .join(f.game.session().destination.backend.to_string())
        .join("data/world");
    let second = instances
        .join(InstanceId::generate().to_string())
        .join("data/world");
    fs::create_dir_all(second.join("stats")).unwrap();
    let name = format!("stats/{}.json", f.game.subject().player);
    fs::copy(original.join(&name), second.join(&name)).unwrap();
    let regions = original.join("entities");
    fs::create_dir_all(&regions).unwrap();
    for x in 0..9 {
        fs::write(regions.join(format!("r.{x}.0.mca")), [0; 8192]).unwrap();
    }
    let input = json!({"reference": f.reference, "reason": "subject_request"});
    drop(host);
    for op in ["privacy.export", "privacy.erase"] {
        let job: JobRef = {
            let host = Host::open(&dir);
            let staff = host.staff(&f.owner, Some(network));
            serde_json::from_value(host.change(&staff, op, input.clone()).await).unwrap()
        };
        let mut previous = 0;
        let mut yields = 0;
        loop {
            let host = Host::open(&dir);
            let staff = host.staff(&f.owner, Some(network));
            if !host.step() {
                break;
            }
            let status = host.status(&staff, job).await;
            if status.progress == previous {
                yields += 1;
            }
            previous = status.progress;
        }
        assert!(yields >= 3);
        let host = Host::open(&dir);
        let staff = host.staff(&f.owner, Some(network));
        if op == "privacy.export" {
            let download = host
                .read(&staff, "privacy.download", json!(job))
                .await
                .unwrap();
            let bytes = STANDARD
                .decode(download["archive_base64"].as_str().unwrap())
                .unwrap();
            let (archive, _) = unpack(&bytes);
            assert_eq!(archive["sections"]["world"].as_array().unwrap().len(), 2);
        } else {
            host.registry
                .run_maintenance(&host.store, Timestamp::now())
                .unwrap();
            assert!(!original.join(&name).exists() && !second.join(&name).exists());
            assert_eq!(host.status(&staff, job).await.state, State::Committed);
        }
    }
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
    mount(&root, &f.game, node);
    mount(&copy, &f.game, node);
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
    for _ in sources {
        assert!(host.step());
    }
    // The volume disappears just before the commit. Nothing is revoked yet,
    // and the job continues by itself once the volume is back.
    fs::rename(&root, &original).unwrap();
    assert!(host.step());
    assert_eq!(host.status(&staff, erasure).await.state, State::Running);
    assert!(host.auth.player_context(&f.game).is_ok());
    fs::rename(&original, &root).unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    while host.status(&staff, erasure).await.progress < 99 {
        assert!(Instant::now() < deadline);
        if !host.step() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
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

enum Fault {
    Busy,
    Identity,
    Report,
}

async fn isolated_delivery(fault: Fault) {
    let dir = tempfile::tempdir().unwrap();
    let host = Host::open(&dir);
    let f = Fixture::seed(&host).await;
    let peer = host
        .auth
        .player_login(
            Subject {
                network: NetworkId::generate(),
                player: f.game.subject().player,
            },
            Profile {
                name: "OwnProfile".into(),
                skin: None,
            },
            f.game.session().destination.clone(),
        )
        .unwrap();
    let admin = host.staff(&f.owner, None);
    let mut checks = Vec::new();
    let mut paths = Vec::new();
    let mut roots = Vec::new();
    for game in [&f.game, &peer] {
        let network = game.subject().network;
        let node = NodeId::generate();
        enroll(&host, network, node);
        let root = dir.path().join("privacy-nodes").join(node.to_string());
        mount(&root, game, node);
        paths.push(root.join(format!(
            "dev/instances/{}/data",
            game.session().destination.backend
        )));
        roots.push(root);
    }

    // A prior sweep recorded an active restriction on the first volume.
    // While its host is unreadable, absence cannot end that review.
    let bans = paths[0].join("data/banned-players.json");
    fs::create_dir_all(bans.parent().unwrap()).unwrap();
    fs::write(
        &bans,
        serde_json::to_vec(&json!([{
            "uuid":f.game.subject().player, "name":"", "source":"",
            "reason":"Access restricted", "expires":"forever"
        }]))
        .unwrap(),
    )
    .unwrap();
    let now = Timestamp::now();
    host.registry.run_maintenance(&host.store, now).unwrap();
    let report = host
        .read(&admin, "privacy.retention.preview", json!({}))
        .await
        .unwrap();
    let hold = report["protected"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["source"] == "world")
        .unwrap();

    for game in [&f.game, &peer] {
        let staff = host.staff(&f.owner, Some(game.subject().network));
        let reference = host
            .read(&staff, "player.lookup", json!({"name":"OwnProfile"}))
            .await
            .unwrap();
        let input = json!({"reference":reference, "reason":"subject_request"});
        let job: JobRef =
            serde_json::from_value(host.change(&staff, "privacy.erase", input).await).unwrap();
        while host.step() {}
        assert_eq!(host.status(&staff, job).await.progress, 99);
        checks.push((staff, job));
    }
    fs::write(&bans, b"[]").unwrap();
    let identity = roots[0].join("identity.json");
    let saved = fs::read(&identity).unwrap();
    let report_path = paths[0].join("results/round.json");
    let lock = fs::File::open(roots[0].join("agent.lock")).unwrap();
    match fault {
        Fault::Busy => lock.lock().unwrap(),
        Fault::Identity => fs::write(&identity, b"{").unwrap(),
        Fault::Report => {
            fs::create_dir_all(report_path.parent().unwrap()).unwrap();
            fs::write(&report_path, b"{").unwrap();
        }
    }
    let sweep = |seconds| {
        host.registry
            .run_maintenance(
                &host.store,
                now.checked_add(Duration::from_secs(seconds)).unwrap(),
            )
            .unwrap();
    };
    sweep(60);
    assert_eq!(host.status(&checks[0].0, checks[0].1).await.progress, 99);
    assert_eq!(
        host.status(&checks[1].0, checks[1].1).await.state,
        State::Committed
    );
    let stats = format!("world/stats/{}.json", f.game.subject().player);
    assert!(paths[0].join(&stats).exists());
    assert!(!paths[1].join(&stats).exists());
    let report = host
        .read(&admin, "privacy.retention.preview", json!({}))
        .await
        .unwrap();
    assert!(report["protected"].as_array().unwrap().contains(hold));

    drop(lock);
    match fault {
        Fault::Busy => {}
        Fault::Identity => fs::write(&identity, saved).unwrap(),
        Fault::Report => fs::remove_file(report_path).unwrap(),
    }
    sweep(120);
    assert_eq!(
        host.status(&checks[0].0, checks[0].1).await.state,
        State::Committed
    );
    assert!(!paths[0].join(&stats).exists());
    let report = host
        .read(&admin, "privacy.retention.preview", json!({}))
        .await
        .unwrap();
    assert!(!report["protected"].as_array().unwrap().contains(hold));
}

#[tokio::test]
async fn a_busy_or_unidentified_enrolled_node_only_delays_its_own_network() {
    isolated_delivery(Fault::Busy).await;
    isolated_delivery(Fault::Identity).await;
}

#[tokio::test]
async fn a_damaged_report_only_delays_its_own_network() {
    isolated_delivery(Fault::Report).await;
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

#[tokio::test]
async fn ending_a_native_ban_waits_for_its_network_only() {
    let dir = tempfile::tempdir().unwrap();
    let host = Host::open(&dir);
    let f = Fixture::seed(&host).await;
    let network = f.game.subject().network;
    let node = NodeId::generate();
    enroll(&host, network, node);
    enroll(&host, NetworkId::generate(), NodeId::generate());
    let root = dir.path().join("privacy-nodes").join(node.to_string());
    mount(&root, &f.game, node);
    let config = root.join(format!(
        "dev/instances/{}/data/data",
        f.game.session().destination.backend
    ));
    fs::create_dir_all(&config).unwrap();
    let bans = config.join("banned-players.json");
    fs::write(
        &bans,
        serde_json::to_vec(&json!([{
            "uuid":f.game.subject().player, "name":"visitor", "reason":"rule",
            "source":"console", "expires":"forever"
        }]))
        .unwrap(),
    )
    .unwrap();
    let staff = host.staff(&f.owner, Some(network));
    host.change(
        &staff,
        "privacy.erase",
        json!({"reference": f.reference, "reason":"subject_request"}),
    )
    .await;
    while host.step() {}
    let admin = host.staff(&f.owner, None);
    let survey = |seconds| {
        let now = Timestamp::now()
            .checked_add(Duration::from_secs(seconds))
            .unwrap();
        host.registry.run_maintenance(&host.store, now).unwrap();
    };
    let held = || async {
        host.read(&admin, "privacy.retention.preview", json!({}))
            .await
            .unwrap()["protected"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["source"] == "world")
    };
    survey(0);
    assert!(held().await);
    fs::write(&bans, b"[]").unwrap();
    let offline = dir.path().join("offline");
    fs::rename(&root, &offline).unwrap();
    survey(120);
    assert!(held().await);
    fs::rename(offline, root).unwrap();
    survey(240);
    assert!(!held().await);
}
