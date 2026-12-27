//! Groups that follow a Kraken environment, and the ports their rollouts need.

use super::*;
use std::collections::BTreeMap;

use atoll_kraken::{
    Candidate,
    distribution::{
        Acknowledgement, ClientMessage, ConsumerKind, Grant, Hub, Phase, Rollout, ServerMessage,
    },
};
use atoll_ops::follow::follow_content;
use atoll_types::GroupId;

#[path = "content/lobby.rs"]
mod lobby;
#[path = "content/reload.rs"]
mod reload;

const FOLLOW: &str = "group.content.set";

/// Run the controller once and return each group's problem.
async fn problems(host: &Host) -> BTreeMap<GroupId, ApiError> {
    let controller = host.client(Principal::new("rollout-controller", ["network.write"]));
    follow_content(&host.registry, &controller.ctx)
        .await
        .unwrap()
}

async fn pass(host: &Host) {
    let errors = problems(host).await;
    assert!(errors.is_empty(), "{errors:?}");
}

async fn group(host: &Host, f: &Fixture) -> Value {
    host.operator().read("group.get", f.group.clone()).await
}

fn follow(f: &Fixture, environment: Option<&str>) -> Value {
    let mut input = f.group.clone();
    input["follow"] = json!(environment);
    input
}

/// Publish another entry on top of the fixture's first release.
pub(super) fn next_release(store: &Store, network: NetworkId) -> ReleaseId {
    let (cms, author, candidate) = submit(store, network, "rules");
    cms.publish(candidate.draft, candidate.digest, author)
        .unwrap()
        .release
}

fn submit(store: &Store, network: NetworkId, name: &str) -> (Kraken, AccountId, Candidate) {
    let cms = Kraken::new(store.clone(), network);
    let author = AccountId::generate();
    let key = format!("hub:{name}").parse().unwrap();
    let row = cms.create(key, "message", 1, json!(name)).unwrap();
    let draft = cms.create_draft("dev", name, author).unwrap();
    let edits = [DraftEdit::Pin(row.reference())];
    let draft = cms
        .save_draft(draft.id, draft.edit_version, &edits)
        .unwrap();
    let candidate = cms.submit_draft(draft.id, draft.edit_version).unwrap();
    (cms, author, candidate)
}

/// End the one replacement of the running rollout in this phase.
async fn end_replacement(host: &Host, f: &Fixture, release: ReleaseId, phases: &[&str]) {
    let snapshot = f.node.poll(host).await;
    let row = snapshot["assignments"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["manifest"]["content_release"] == json!(release))
        .unwrap();
    if phases == ["stopped"] {
        let mut drain = f.group.clone();
        drain["instance_id"] = row["id"].clone();
        drain["generation"] = row["generation"].clone();
        host.operator().change("instance.drain", drain).await;
    }
    for phase in phases {
        f.node.report(host, row, phase).await;
    }
}

#[tokio::test]
async fn a_followed_release_rolls_out_again_only_after_an_interruption() {
    let dir = TempDir::new().unwrap();
    let host = Host::open(&dir);
    let f = Fixture::with_replicas(&host, json!({"players":20}), "lobby", 0).await;
    f.node.inventory(&host, json!({})).await;
    let op = host.operator();
    op.change("group.scale", f.scale(1)).await;
    f.ready_replica(&host).await;
    let release = next_release(&host.store, f.network);
    op.change(FOLLOW, follow(&f, Some("dev"))).await;

    pass(&host).await;
    let group = op.read("group.get", f.group.clone()).await;
    assert_eq!(group["rollout"]["status"], "running");
    let to = group["rollout"]["to"].clone();
    // A host shutdown stops the replacement on request.
    end_replacement(&host, &f, release, &["stopped"]).await;
    let group = op.read("group.get", f.group.clone()).await;
    assert_eq!(group["rollout"]["status"], "rolled_back");
    assert_eq!(group["rollout"]["failure"]["gate"], "interrupted");
    pass(&host).await;
    let group = op.read("group.get", f.group.clone()).await;
    assert_eq!(group["rollout"]["status"], "running");
    assert_eq!(
        group["rollout"]["to"], to,
        "the published revision is reused"
    );

    // A replacement that fails is the last word on this release.
    end_replacement(&host, &f, release, &["preparing", "failed"]).await;
    assert_eq!(problems(&host).await.len(), 1);
    // The reason stays on the group and is not reported again.
    pass(&host).await;
    let group = op.read("group.get", f.group.clone()).await;
    assert_eq!(group["rollout"]["status"], "rolled_back");
    assert_eq!(group["rollout"]["failure"]["gate"], "exited");
    assert_eq!(group["revision"], 1);
    let blocked = &group["content"]["blocked"];
    assert_eq!(blocked["release"], json!(release));
    assert_eq!(blocked["retrying"], false);
    let message = blocked["message"].as_str().unwrap();
    assert!(message.contains("exited"), "{message}");

    // The same policy again releases it for one more rollout.
    op.change(FOLLOW, follow(&f, Some("dev"))).await;
    pass(&host).await;
    let group = op.read("group.get", f.group.clone()).await;
    assert_eq!(group["rollout"]["status"], "running");
    assert!(group["content"]["blocked"].is_null());
    end_replacement(&host, &f, release, &["preparing", "failed"]).await;
    assert_eq!(problems(&host).await.len(), 1);

    let rows = op.read("instance.list", f.group.clone()).await;
    let pins: Vec<_> = rows
        .as_array()
        .unwrap()
        .iter()
        .map(|row| &row["content_release"])
        .collect();
    let first = &f.template["manifest"]["content_release"];
    assert!(pins.contains(&first) && pins.contains(&&json!(release)));
}

#[tokio::test]
async fn one_broken_group_or_network_does_not_stop_the_others() {
    const DESIRED: Table<NetworkId, Value> = Table::new("control.desired", 1);
    let dir = TempDir::new().unwrap();
    let host = Host::open(&dir);
    let op = host.operator();
    let mut fixtures = Vec::new();
    for name in ["one", "two", "three"] {
        let f = Fixture::named(&host, name, json!({"players":20}), "lobby", 0).await;
        op.change(FOLLOW, follow(&f, Some("dev"))).await;
        next_release(&host.store, f.network);
        fixtures.push(f);
    }
    fixtures.sort_by_key(|f| f.network);
    let [damaged, unknown, healthy] = &fixtures[..] else {
        unreachable!()
    };
    // Its rollout has to be advanced after it began.
    healthy.node.inventory(&host, json!({})).await;
    op.change("group.scale", healthy.scale(1)).await;
    healthy.ready_replica(&host).await;
    let edit = |f: &Fixture, change: &dyn Fn(&mut Value)| {
        host.store
            .write(|tx| {
                let mut row = tx.get(DESIRED, &f.network)?.unwrap().value;
                change(&mut row);
                tx.put(DESIRED, &f.network, &row, None)
            })
            .unwrap();
    };
    edit(damaged, &|row| *row = json!({}));
    let id = unknown.group["group_id"].as_str().unwrap();
    edit(unknown, &|row| {
        row["groups"][id]["content"]["follow"] = json!("gone");
    });

    let errors = problems(&host).await;
    assert_eq!(errors.len(), 1, "{errors:?}");
    let state = group(&host, unknown).await;
    let blocked = &state["content"]["blocked"];
    assert_eq!(blocked["code"], "not_found");
    assert!(blocked["release"].is_null());
    assert_eq!(state["revision"], 1);
    let state = group(&host, healthy).await;
    assert_eq!(state["rollout"]["status"], "running");
    let controller = host.client(Principal::new("rollout-controller", ["network.write"]));
    for _ in 0..6 {
        rollout::serve(&host, &healthy.node, &healthy.group, 100_000, None).await;
        let errors = control::advance_rollouts(&host.registry, &controller.ctx)
            .await
            .unwrap();
        assert!(errors.is_empty(), "{errors:?}");
        rollout::exit_drained(&host, &healthy.node).await;
    }
    let state = group(&host, healthy).await;
    assert_eq!(state["rollout"]["status"], "completed");
    assert_eq!(state["revision"], 2);
    let scaled = atoll_control::scaling::run_once(&host.store, Timestamp::now()).unwrap();
    assert!(scaled.is_empty(), "{scaled:?}");
}

#[tokio::test]
async fn a_passing_problem_is_retried_after_a_pause() {
    let dir = TempDir::new().unwrap();
    let host = Host::open(&dir);
    let f = Fixture::with_replicas(&host, json!({"players":20}), "lobby", 0).await;
    f.node.inventory(&host, json!({})).await;
    let op = host.operator();
    // The one replica is not ready, so no rollout can begin.
    op.change("group.scale", f.scale(1)).await;
    let release = next_release(&host.store, f.network);
    op.change(FOLLOW, follow(&f, Some("dev"))).await;
    assert_eq!(problems(&host).await.len(), 1);
    let first = group(&host, &f).await["content"]["blocked"].clone();
    assert_eq!(first["release"], json!(release));
    assert_eq!(first["retrying"], true);
    // The next pass comes too early and does not try.
    pass(&host).await;
    // An operator plans something. Another failed attempt before they
    // confirm changes no reason, so the plan stays valid.
    let input = f.scale(2);
    let plan = op.plan("group.scale", &input).await;
    tokio::time::sleep(std::time::Duration::from_millis(5_100)).await;
    assert_eq!(problems(&host).await.len(), 1);
    assert_eq!(group(&host, &f).await["content"]["blocked"], first);
    op.apply("group.scale", input, &plan).await.unwrap();
}

#[tokio::test]
async fn only_a_new_placement_cause_or_release_invalidates_a_reviewed_plan() {
    let dir = TempDir::new().unwrap();
    let host = Host::open(&dir);
    let f = Fixture::with_replicas(&host, json!({"players":20}), "lobby", 0).await;
    let op = host.operator();
    op.change(FOLLOW, follow(&f, Some("dev"))).await;
    let id: GroupId = serde_json::from_value(f.group["group_id"].clone()).unwrap();
    let mut principal = Principal::new("group-manager", ["network.read"]);
    principal.scope = format!("group:{id}");
    let manager = host.client(principal);
    let network = json!({"network_id": f.network});
    manager.denied("group.list", network.clone()).await;

    // Deliver individual follower observations without waiting for backoff
    // or making other changes to the network during the review.
    let record = |release, message: &str| {
        let mut error = ApiError::new(ErrorCode::Conflict, message);
        error.details = json!({"placement_shortage": true});
        let blocked = atoll_control::Blocked::new(Some(release), error);
        host.store
            .write(|tx| {
                atoll_control::record_follow(
                    tx,
                    (f.network, id),
                    Some(&blocked),
                    Timestamp::now(),
                )?;
                Ok(())
            })
            .unwrap();
    };
    let cpu = |node: u32, free: &str| {
        format!(
            "Placement blocked: node \"{node}\" has {free} thousandths of a CPU left and the server needs 2,000 thousandths to start. Stop a server or raise capacity with node.resources.set."
        )
    };
    let memory = |free: &str, needed: &str| {
        format!(
            "Placement blocked: node \"2\" has {free} MiB of memory left and the server needs {needed} MiB to start. Stop a server or raise capacity with node.resources.set."
        )
    };
    let release = next_release(&host.store, f.network);
    record(release, &cpu(1, "0"));
    let name = "network.resources.set";
    // A numeric node name is part of the cause, just like the limiting resource.
    for (index, (pin, message, invalidates_plan)) in [
        (release, cpu(1, "1,500"), false),
        // Returning to the original amount must clear the newer observation.
        (release, cpu(1, "0"), false),
        (release, cpu(2, "1,500"), true),
        (release, memory("1,500", "2,048"), true),
        (release, memory("256", "1,024"), false),
        (ReleaseId::generate(), memory("256", "1,024"), true),
    ]
    .into_iter()
    .enumerate()
    {
        let input = json!({
            "network_id": f.network,
            "budget": {"cpu_millis": 9000 + index, "memory_mib": 8192},
            "headroom": {"cpu_millis": 100, "memory_mib": 64}
        });
        let plan = op.plan(name, &input).await;
        record(pin, &message);
        let blocked = &group(&host, &f).await["content"]["blocked"];
        assert_eq!(blocked["release"], json!(pin));
        assert_eq!(blocked["message"], message);
        let listed = op.read("group.list", network.clone()).await;
        assert_eq!(listed[0]["content"]["blocked"], *blocked);
        let limited = manager.read("group.get", f.group.clone()).await;
        assert_eq!(
            limited["content"]["blocked"]["message"],
            "Placement blocked. Ask a network operator to check capacity and ports."
        );
        let result = op.apply(name, input.clone(), &plan).await;
        if invalidates_plan {
            assert_eq!(result.unwrap_err().code, ErrorCode::Conflict, "{message}");
        } else {
            assert_eq!(result.unwrap()["budget"], input["budget"]);
        }
    }
}

#[tokio::test]
async fn a_manual_rollout_to_another_pin_stops_following() {
    let dir = TempDir::new().unwrap();
    let host = Host::open(&dir);
    let f = Fixture::with_replicas(&host, json!({"players":20}), "lobby", 0).await;
    let op = host.operator();
    op.change(FOLLOW, follow(&f, Some("dev"))).await;
    next_release(&host.store, f.network);
    pass(&host).await;
    let state = group(&host, &f).await;
    assert_eq!(state["revision"], 2);
    assert_eq!(state["content"]["follow"], "dev");

    let mut back = f.group.clone();
    back["expected_revision"] = json!(2);
    back["revision"] = json!(1);
    back["settings"] = json!({
        "canary": 1, "batch": 1,
        "limits": {"max_startup_seconds": 120, "max_tick_ns": 50_000_000,
            "max_rss_bytes": 1_048_576, "min_tps_milli": 18_000}
    });
    let plan = op.plan("group.rollout.begin", &back).await;
    assert_eq!(plan.impact.changes["content"]["before"], "dev");
    assert!(
        plan.impact
            .warnings
            .iter()
            .any(|warning| warning.contains("stops following dev"))
    );
    op.apply("group.rollout.begin", back, &plan).await.unwrap();
    pass(&host).await;
    let state = group(&host, &f).await;
    assert!(state["content"].is_null());
    assert_eq!(state["revision"], 1, "the controller undid the rollback");
}

#[tokio::test]
async fn a_guarded_rollout_holds_back_following_groups_until_it_is_widened() {
    let dir = TempDir::new().unwrap();
    let host = Host::open(&dir);
    let f = Fixture::with_replicas(&host, json!({"players":20}), "lobby", 0).await;
    let op = host.operator();
    op.change(FOLLOW, follow(&f, Some("dev"))).await;
    pass(&host).await;
    let serving = async || {
        let group = group(&host, &f).await;
        assert!(group["content"]["blocked"].is_null(), "{group}");
        group["revision"].clone()
    };
    assert_eq!(serving().await, 1);

    let hub = Hub::new(Kraken::new(host.store.clone(), f.network), "dev", 8).unwrap();
    let publish = |generation, name| {
        let (cms, author, candidate) = submit(&host.store, f.network, name);
        let plan = Rollout {
            generation,
            groups: ["canary".to_owned()].into(),
            start_at: None,
            reject_at: std::num::NonZeroU32::MIN,
        };
        hub.schedule_guarded(plan, candidate.digest, author)
            .unwrap();
        cms.publish(candidate.draft, candidate.digest, author)
            .unwrap()
            .release
    };
    // Open: the servers are no canaries and stay on the baseline.
    let widened = publish(2, "widened");
    pass(&host).await;
    assert_eq!(serving().await, 1);
    // Widened: the group moves.
    hub.finish_rollout(2).unwrap();
    pass(&host).await;
    assert_eq!(serving().await, 2);

    // Restored: neither the recovery nor its end moves the group.
    let refused = publish(3, "refused");
    pass(&host).await;
    assert_eq!(serving().await, 2);
    let grant = Grant::new("probe", ConsumerKind::Server, "dev")
        .allow_schema("message")
        .group("canary");
    let hello = grant.hello();
    let mut probe = hub.subscribe(grant, hello).await.unwrap();
    let ServerMessage::Snapshot(view) = probe.next().await.unwrap() else {
        panic!("expected a snapshot")
    };
    assert_eq!(view.release, Some(refused));
    let refusal = ApiError::new(ErrorCode::InvalidInput, "activation refused");
    probe
        .receive(ClientMessage::Ack(Acknowledgement::new(
            "probe",
            3,
            Phase::Rejected(refusal),
        )))
        .await
        .unwrap();
    let cms = Kraken::new(host.store.clone(), f.network);
    let active = cms.active_release("dev").unwrap().unwrap();
    assert_eq!(active.generation, 4);
    assert_eq!(active.digest, cms.release(widened).unwrap().digest);
    pass(&host).await;
    assert_eq!(serving().await, 2);
    hub.finish_rollout(3).unwrap();
    pass(&host).await;
    assert_eq!(serving().await, 2);

    // A gate that nobody tried ends by itself and moves nobody either.
    publish(5, "undecided");
    let mut controller = atoll_kraken::distribution::Controller::new();
    for (minutes, ends) in [(0, 0), (30, 1)] {
        let uptime = std::time::Duration::from_secs(minutes * 60);
        let ended = controller
            .pass(&host.store, uptime, atoll_types::Timestamp::now())
            .unwrap();
        assert_eq!(ended.len(), ends);
        pass(&host).await;
        assert_eq!(serving().await, 2);
    }
    // The groups still follow the next release.
    next_release(&host.store, f.network);
    pass(&host).await;
    assert_eq!(serving().await, 3);
}

#[tokio::test]
async fn retention_keeps_the_releases_that_server_groups_use() {
    use atoll_pack::{
        compiler::{CompileOptions, Target, compile},
        host::PackHost,
    };

    let dir = TempDir::new().unwrap();
    let host = Host::open(&dir);
    let f = Fixture::with_replicas(&host, json!({"players":20}), "lobby", 0).await;
    let op = host.operator();
    let scope = format!("network:{}", f.network);
    let old = f.template["manifest"]["content_release"].clone();
    let old: ReleaseId = serde_json::from_value(old).unwrap();
    let packs = PackHost::new(host.store.clone());
    let target = Target::Java26_4_1;
    let pack = compile(
        &atoll_content::ContentSet::default(),
        host.store.blobs(),
        CompileOptions::new(target),
    )
    .unwrap();
    packs.stage(&scope, old, &pack).unwrap();
    // Publishing touches players once a group already uses the release.
    let mut publisher = Principal::new("publisher", ["content.read", "content.publish"])
        .authenticated(PrincipalKind::Staff, TokenId::generate(), TestAuthority);
    publisher.scope.clone_from(&scope);
    let publisher = host.client(publisher);
    let selection = json!({"release": old});
    let plan = publisher.plan("pack.publish", &selection).await;
    let warnings = &plan.impact.warnings;
    assert!(
        warnings
            .iter()
            .any(|w| w.contains("already use this release: hub"))
    );
    publisher
        .apply("pack.publish", selection, &plan)
        .await
        .unwrap();
    let unused = next_release(&host.store, f.network);
    let (cms, author, next) = submit(&host.store, f.network, "menu");
    cms.publish(next.draft, next.digest, author).unwrap();

    let mut principal = Principal::new(
        AccountId::generate().to_string(),
        ["content.read", "content.publish", "ops.production"],
    )
    .authenticated(PrincipalKind::Staff, TokenId::generate(), TestAuthority);
    principal.scope.clone_from(&scope);
    let staff = host.client(principal);
    let policy = json!({"keep_releases": 1, "keep_revisions": 1});
    let plan = async || {
        staff
            .read("kraken.retention.plan", json!({"policy": policy}))
            .await
    };
    let planned = plan().await;
    assert_eq!(planned["releases"], json!([unused]));
    let input = json!({"policy": policy, "digest": planned["digest"]});
    staff.change("kraken.retention.apply", input).await;
    assert!(cms.release(unused).is_err());

    // The group starts a new instance on its old release, with its pack.
    f.node.inventory(&host, json!({})).await;
    op.change("group.scale", f.scale(1)).await;
    let assignment = f.node.poll(&host).await["assignments"][0].clone();
    let mut request = f.node.reference();
    request["instance_id"] = assignment["id"].clone();
    request["generation"] = assignment["generation"].clone();
    let bundle = f
        .node
        .client(&host)
        .read(atoll_ops::follow::NODE_CONTENT, request)
        .await;
    assert_eq!(bundle["release"], json!(old));
    assert_eq!(packs.get(&scope, old, target).unwrap().release, old);

    // During a rollout both sides stay, although a newer release is current.
    f.ready_replica(&host).await;
    op.change(FOLLOW, follow(&f, Some("dev"))).await;
    pass(&host).await;
    assert_eq!(group(&host, &f).await["rollout"]["status"], "running");
    let (_, author, last) = submit(&host.store, f.network, "shop");
    cms.publish(last.draft, last.digest, author).unwrap();
    assert_eq!(plan().await["releases"], json!([]));
}

#[tokio::test]
async fn a_group_that_stopped_following_is_not_rolled() {
    let dir = TempDir::new().unwrap();
    let host = Host::open(&dir);
    let f = Fixture::with_replicas(&host, json!({"players":20}), "lobby", 0).await;
    let op = host.operator();
    op.change(FOLLOW, follow(&f, Some("dev"))).await;
    next_release(&host.store, f.network);
    // The controller reads the policy, then compiles the pack for a while.
    let now = Timestamp::now();
    let steps = host
        .store
        .read(|tx| Ok(atoll_control::pending_follows(tx, &host.store, now)?))
        .unwrap()
        .steps;
    let [step] = &steps[..] else {
        panic!("{steps:?}")
    };
    let published = op
        .change(
            "template.publish",
            json!({"network_id":f.network, "template_id":step.template_id,
                "manifest":step.manifest}),
        )
        .await;
    let mut begin = f.group.clone();
    begin["expected_revision"] = json!(step.expected_revision);
    begin["revision"] = published["revision"].clone();
    begin["settings"] = json!({
        "canary": 1, "batch": 1,
        "limits": {"max_startup_seconds": 120, "max_tick_ns": 50_000_000,
            "max_rss_bytes": 1_048_576, "min_tps_milli": 18_000}
    });
    begin["following"] = json!(step.follow);
    op.plan("group.rollout.begin", &begin).await;
    for other in [None, Some("production")] {
        op.change(FOLLOW, follow(&f, other)).await;
        let error = op
            .preview("group.rollout.begin", begin.clone())
            .await
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::Conflict);
        assert!(error.message.contains("no longer follows"));
    }
    assert_eq!(group(&host, &f).await["revision"], 1);
}

#[tokio::test]
async fn following_a_writable_or_production_group_is_reviewed() {
    let dir = TempDir::new().unwrap();
    let host = Host::open(&dir);
    let f = Fixture::with_replicas(&host, json!({"players":20}), "lobby", 0).await;
    let op = host.operator();
    // Read-only worlds need no extra field, and the plan has no warning.
    let plan = op.plan(FOLLOW, &follow(&f, Some("dev"))).await;
    assert!(plan.impact.warnings.is_empty());

    let mut writable = f.template.clone();
    writable["manifest"]["distro"] = json!("survival");
    writable["manifest"]["world"] = json!("writable");
    writable["manifest"]["content_release"] = Value::Null;
    let revision = op.change("template.publish", writable).await["revision"].clone();
    let world = op
        .change(
            "group.create",
            json!({"network_id":f.network,"name":"world","environment":"dev","kind":"survival",
                "template_id":f.template["template_id"],"revision":revision,
                "policy":{"fixed":{"replicas":0}}}),
        )
        .await;
    let mut input = json!({"network_id":f.network,"group_id":world["id"],"follow":"dev"});
    let error = op.preview(FOLLOW, input.clone()).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(error.details["path"], "accept_replacement");
    input["accept_replacement"] = json!(true);
    let plan = op.plan(FOLLOW, &input).await;
    assert_eq!(plan.impact.warnings.len(), 2);
    assert!(plan.impact.warnings[1].contains("checkpoint"));
    let state = op.apply(FOLLOW, input, &plan).await.unwrap();
    assert_eq!(state["content"]["accept_replacement"], true);

    op.change(
        "environment.create",
        json!({"network_id":f.network,"name":"prod"}),
    )
    .await;
    let live = op
        .change(
            "group.create",
            json!({"network_id":f.network,"name":"live","environment":"prod","kind":"lobby",
                "template_id":f.template["template_id"],"revision":1,
                "policy":{"fixed":{"replicas":0}}}),
        )
        .await;
    let input = json!({"network_id":f.network,"group_id":live["id"],"follow":"dev"});
    let error = op.preview(FOLLOW, input).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert!(error.message.contains("approval"), "{}", error.message);
}

#[tokio::test]
async fn node_ports_change_without_dropping_a_running_instance() {
    let dir = TempDir::new().unwrap();
    let host = Host::open(&dir);
    let f = Fixture::create(&host).await;
    f.node.inventory(&host, json!({})).await;
    let op = host.operator();
    op.change("group.scale", f.scale(1)).await;
    let mut input = f.node.reference();
    for ports in [
        json!([]),
        json!([{"first": 9, "last": 8}]),
        json!([{"first": 27000, "last": 27009}, {"first": 27009, "last": 27020}]),
    ] {
        input["ports"] = ports;
        let error = op.preview("node.ports.set", input.clone()).await;
        assert_eq!(error.unwrap_err().code, ErrorCode::InvalidInput);
    }
    input["ports"] = json!([{"first": 28000, "last": 28009}]);
    let error = op.preview("node.ports.set", input.clone()).await;
    assert_eq!(error.unwrap_err().code, ErrorCode::Conflict);
    input["ports"] = json!([{"first": 28000, "last": 28009}, {"first": 27000, "last": 27009}]);
    let node = op.change("node.ports.set", input).await;
    assert_eq!(node["ports"][0]["first"], 27000);
    assert_eq!(node["ports"][1]["last"], 28009);
}
