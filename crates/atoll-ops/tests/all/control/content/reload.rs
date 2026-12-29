//! A live rollout uses the normal review, assignment, heartbeat and retention
//! paths, including when a second publication wins while one is in flight.

use super::*;
use atoll_kraken::builtin::{BindingCatalog, MESSAGE};
use atoll_store::BlobId;

pub(super) fn publish(host: &Host, f: &Fixture, name: &str) -> ReleaseId {
    let cms = Kraken::new(host.store.clone(), f.network);
    cms.register_builtins(&BindingCatalog::default()).unwrap();
    let row = cms
        .create(
            format!("hub:{name}").parse().unwrap(),
            MESSAGE,
            1,
            json!({
                "locales": {"network_default":"en","required":[]},
                "placeholders":{}, "text":{"translations":{},"packaged":name}
            }),
        )
        .unwrap();
    let author = AccountId::generate();
    let draft = cms.create_draft("dev", name, author).unwrap();
    let draft = cms
        .save_draft(
            draft.id,
            draft.edit_version,
            &[DraftEdit::Pin(row.reference())],
        )
        .unwrap();
    let candidate = cms.submit_draft(draft.id, draft.edit_version).unwrap();
    cms.publish(draft.id, candidate.digest, author)
        .unwrap()
        .release
}

pub(super) fn heartbeat(f: &Fixture, snapshot: &Value, active: ReleaseId) -> Value {
    let mut heartbeat = f.node.ready_heartbeat(snapshot);
    let runtime = &mut heartbeat["instances"][0]["runtime"];
    runtime["capabilities"]
        .as_array_mut()
        .unwrap()
        .push(json!(atoll_control::RELOAD_CAPABILITY));
    runtime["metrics"]["tick_ns"] = json!(100_000);
    runtime["release"] = json!(active);
    heartbeat
}

async fn ready(host: &Host) -> (Fixture, ReleaseId) {
    let f = Fixture::create(host).await;
    f.ready_replica(host).await;
    let initial =
        serde_json::from_value(f.template["manifest"]["content_release"].clone()).unwrap();
    let snapshot = f.node.poll(host).await;
    f.node
        .client(host)
        .change(control::NODE_HEARTBEAT, heartbeat(&f, &snapshot, initial))
        .await;
    host.operator()
        .change(FOLLOW, follow(&f, Some("dev")))
        .await;
    (f, initial)
}

pub(super) async fn assert_pin(host: &Host, f: &Fixture, release: ReleaseId) {
    let rows = host.operator().read("instance.list", f.group.clone()).await;
    assert_eq!(rows.as_array().unwrap().len(), 1);
    let row = &rows[0];
    assert_eq!(row["intent"], "run");
    assert_eq!(row["content_release"], json!(release));
    assert_eq!(row["runtime"]["release"], json!(release));
    assert_eq!(row["generation"], 1);
}

async fn consumers(host: &Host, f: &Fixture, environment: &str) -> Vec<Value> {
    let mut reviewer = Principal::new("editor", ["content.read", "cms.review"]).authenticated(
        PrincipalKind::Staff,
        TokenId::generate(),
        TestAuthority,
    );
    reviewer.scope = format!("network:{}", f.network);
    let page = host
        .client(reviewer)
        .read("kraken.consumer.list", json!({"environment": environment}))
        .await;
    page["items"].as_array().unwrap().clone()
}

#[tokio::test]
async fn a_full_lobby_shows_the_port_fix_only_to_network_readers() {
    let dir = TempDir::new().unwrap();
    let host = Host::open(&dir);
    let f = Fixture::with_replicas(&host, json!({"players":20}), "lobby", 0).await;
    let op = host.operator();
    let mut ports = f.node.reference();
    ports["ports"] = json!([{"first":24588, "last":24588}]);
    op.change("node.ports.set", ports).await;
    op.change("group.scale", f.scale(1)).await;
    f.ready_replica(&host).await;
    op.change(FOLLOW, follow(&f, Some("dev"))).await;
    let release = next_release(&host.store, f.network);
    let errors = problems(&host).await;
    let error = errors.values().next().unwrap();
    assert!(
        error
            .message
            .starts_with("Placement blocked: node \"local\" has no free port."),
        "{error}"
    );
    assert!(error.message.contains("node.ports.set"));
    assert!(error.message.contains("atoll up --game-ports"));
    let blocked = &group(&host, &f).await["content"]["blocked"];
    assert_eq!(blocked["release"], json!(release));
    assert_eq!(blocked["retrying"], true);
    assert_eq!(blocked["message"], error.message);
    let groups = op
        .read("group.list", json!({"network_id": f.network}))
        .await;
    assert_eq!(groups[0]["content"]["blocked"], *blocked);

    let mut principal = Principal::new("group-manager", ["network.read", "network.scale"]);
    principal.scope = format!("group:{}", f.group["group_id"].as_str().unwrap());
    let manager = host.client(principal);
    let limited = manager.read("group.get", f.group.clone()).await;
    let public = &limited["content"]["blocked"]["message"];
    assert!(public.as_str().unwrap().starts_with("Placement blocked"));
    assert!(!public.as_str().unwrap().contains("local"));
    let delivery = consumers(&host, &f, "dev").await;
    assert_eq!(delivery[0]["blocked_reason"], *public);
    // The CMS projection is safe even if a separate network grant is
    // revoked between the read and its audit transaction.
    let mut reviewer = Principal::new("editor", ["content.read", "cms.review", "network.read"])
        .authenticated(PrincipalKind::Staff, TokenId::generate(), TestAuthority);
    reviewer.scope = format!("network:{}", f.network);
    let page = host
        .client(reviewer)
        .read("kraken.consumer.list", json!({"environment": "dev"}))
        .await;
    assert_eq!(page["items"][0]["blocked_reason"], *public);
    for client in [
        manager,
        host.client(Principal::new("scaler", ["network.scale"])),
    ] {
        let input = f.scale(2);
        let plan = client.plan("group.scale", &input).await;
        assert_eq!(
            plan.impact.changes["group"]["content"]["blocked"]["message"],
            *public
        );
        let refused = client.apply("group.scale", input, &plan).await.unwrap_err();
        assert_eq!(json!(refused.message), *public);
    }
}

#[tokio::test]
async fn a_click_before_the_serving_heartbeat_can_be_retried_with_its_original_age() {
    let dir = TempDir::new().unwrap();
    let mut host = Host::open(&dir);
    atoll_auth::register(&mut host.registry).unwrap();
    let (f, initial) = ready(&host).await;
    let candidate = publish(&host, &f, "click");
    pass(&host).await;
    let assigned = f.node.poll(&host).await;
    let server = &assigned["assignments"][0];
    let node = f.node.client(&host);
    let auth = Authenticator::new(host.store.clone());
    let live = Client {
        registry: &host.registry,
        ctx: auth.context(node.ctx.principal.clone()),
    };
    // A click counts only for a player who is on the server and on the
    // visit that made it.
    let proxy = InstanceId::generate();
    let destination = |backend| Destination {
        proxy,
        backend,
        world: "minecraft:overworld".into(),
    };
    let player = atoll_types::PlayerId(Default::default());
    let subject = Subject {
        network: f.network,
        player,
    };
    let profile = Profile {
        name: "Visitor".into(),
        skin: None,
    };
    let login = auth
        .player_login(subject, profile, destination(InstanceId::generate()))
        .unwrap();
    let id = serde_json::from_value(server["id"].clone()).unwrap();
    let visit = auth.player_transfer(&login, destination(id)).unwrap();
    let at = Timestamp::now();
    let click = |release, sequence, at| {
        json!({
            "instance_id": server["id"], "generation": server["generation"],
            "player": player, "arrival": visit.transferred_from(), "menu": atoll_types::ContentId::generate(),
            "page": 0, "slot": 0, "release": release, "sequence": sequence, "at": at,
        })
    };
    let early = click(candidate, 1, at);
    let late = click(
        candidate,
        2,
        at.checked_sub(std::time::Duration::from_secs(30)).unwrap(),
    );
    let exchange = async |clicks: Vec<Value>| {
        let mut input = f.node.reference();
        input["sent_at"] = json!(Timestamp::now());
        input["clicks"] = json!(clicks);
        live.read(control::NODE_LIVE, input).await
    };
    let waiting = exchange(vec![early.clone(), late]).await;
    assert_eq!(waiting[0]["deferred"], json!([1]));
    assert_eq!(
        waiting[0]["answers"],
        json!([{"sequence":2,"outcome":"expired"}])
    );
    node.change(control::NODE_HEARTBEAT, heartbeat(&f, &assigned, candidate))
        .await;
    let accepted = exchange(vec![early, click(initial, 3, at)]).await;
    assert!(accepted[0]["deferred"].is_null());
    // The test release has no such menu, so looking up the slot fails.
    // A genuinely stale click never reaches that lookup.
    let answers = accepted[0]["answers"].as_array().unwrap();
    assert!(answers.contains(&json!({"sequence":1,"outcome":"failed"})));
    assert!(answers.contains(&json!({"sequence":3,"outcome":"expired"})));
}

#[tokio::test]
async fn a_prepared_comparison_cannot_roll_out_a_superseded_environment_pin() {
    use atoll_control::{BeginRollout, Boundary};
    let dir = TempDir::new().unwrap();
    let host = Host::open(&dir);
    let (f, initial) = ready(&host).await;
    let first = publish(&host, &f, "planned");
    let mut template = f.template.clone();
    template["manifest"]["content_release"] = json!(first);
    let revision = host.operator().change("template.publish", template).await;
    let mut request = f.group.clone();
    request["expected_revision"] = json!(1);
    request["revision"] = revision["revision"].clone();
    request["following"] = json!("dev");
    request["settings"] = json!({
        "canary": 1, "batch": 1,
        "limits": {"max_startup_seconds": 120, "max_tick_ns": 50_000_000,
            "max_rss_bytes": 1_048_576, "min_tps_milli": 18_000}
    });
    let request: BeginRollout = serde_json::from_value(request).unwrap();
    let scope = Boundary::Installation;
    let inputs = host
        .store
        .read(|tx| Ok(request.verify_inputs(tx, &host.store, scope, |_, _| unreachable!())?))
        .unwrap();
    let check = || {
        host.store
            .write(|tx| {
                Ok(request
                    .preview_verified(tx, &host.store, scope, Timestamp::now(), &inputs)
                    .map(|p| p.impact.changes["rollout"]["strategy"].clone()))
            })
            .unwrap()
    };
    assert_eq!(check().unwrap(), "live");
    publish(&host, &f, "superseded");
    assert_eq!(check().unwrap_err().code, ErrorCode::Conflict);
    assert_pin(&host, &f, initial).await;
}

#[tokio::test]
async fn the_node_gets_the_candidate_but_routing_keeps_the_acknowledged_pin() {
    let dir = TempDir::new().unwrap();
    let host = Host::open(&dir);
    let (f, initial) = ready(&host).await;
    let original = f.node.poll(&host).await;
    let first = publish(&host, &f, "first");
    pass(&host).await;
    let rollout = group(&host, &f).await;
    assert_eq!(rollout["rollout"]["strategy"], "live");
    let assigned = f.node.poll(&host).await;
    let a = &assigned["assignments"][0];
    assert_eq!(a["id"], original["assignments"][0]["id"]);
    assert_eq!(a["generation"], original["assignments"][0]["generation"]);
    assert_eq!(a["manifest"]["content_release"], json!(first));
    let mut input = f.node.reference();
    input["instance_id"] = a["id"].clone();
    input["generation"] = a["generation"].clone();
    let node = f.node.client(&host);
    let bundle = node.read(atoll_ops::follow::NODE_CONTENT, input).await;
    assert_eq!(bundle["release"], json!(first));
    assert_pin(&host, &f, initial).await;
    let waiting = consumers(&host, &f, "dev").await;
    assert_eq!(waiting.len(), 1);
    assert_eq!(waiting[0]["consumer"], a["id"]);
    assert_eq!(waiting[0]["desired"], 2);
    assert_eq!(waiting[0]["active"], 1);
    assert_eq!(waiting[0]["server"]["live"], true);
    assert!(consumers(&host, &f, "staging").await.is_empty());
    for (snapshot, release) in [(&original, first), (&assigned, ReleaseId::generate())] {
        let wrong = heartbeat(&f, snapshot, release);
        let error = node
            .preview(control::NODE_HEARTBEAT, wrong)
            .await
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput);
    }
    let old = heartbeat(&f, &assigned, initial);
    let impact = node.plan(control::NODE_HEARTBEAT, &old).await.impact;
    assert!(impact.changes["content_activated"].is_null());
    assert_eq!(impact.resources, [f.node.id.to_string()]);
    node.change(control::NODE_HEARTBEAT, old.clone()).await;
    let second = publish(&host, &f, "second");
    pass(&host).await;
    assert_pin(&host, &f, initial).await;
    let advance = async || {
        host.operator()
            .change("group.rollout.advance", f.group.clone())
            .await
    };
    assert_eq!(advance().await["rollout"]["status"], "running");
    let active = heartbeat(&f, &assigned, first);
    let impact = node.plan(control::NODE_HEARTBEAT, &active).await.impact;
    assert_eq!(
        impact.changes["content_activated"],
        json!([{"instance_id": a["id"], "release": first}])
    );
    assert_eq!(impact.resources.len(), 3);
    node.change(control::NODE_HEARTBEAT, active).await;
    assert_pin(&host, &f, first).await;
    assert!(node.preview(control::NODE_HEARTBEAT, old).await.is_err());
    assert_eq!(advance().await["rollout"]["status"], "completed");
    pass(&host).await;
    let next = f.node.poll(&host).await;
    assert_eq!(
        next["assignments"][0]["manifest"]["content_release"],
        json!(second)
    );
    node.change(control::NODE_HEARTBEAT, heartbeat(&f, &next, second))
        .await;
    assert_pin(&host, &f, second).await;
    assert_eq!(advance().await["content"]["follow"], "dev");
    let active = consumers(&host, &f, "dev").await;
    assert_eq!(active[0]["active_release"], json!(second));
    for phase in ["desired", "downloaded", "staged", "active"] {
        assert_eq!(active[0][phase], 3);
    }
    let retained = host
        .store
        .read(|tx| Ok(atoll_control::used_releases(tx, f.network)?))
        .unwrap();
    assert!(retained.contains_key(&first) && retained.contains_key(&second));
}

#[tokio::test]
async fn rejection_reverses_the_instruction_without_draining_and_keeps_the_reason() {
    let dir = TempDir::new().unwrap();
    let host = Host::open(&dir);
    let (f, initial) = ready(&host).await;
    let candidate = publish(&host, &f, "broken");
    pass(&host).await;
    let snapshot = f.node.poll(&host).await;
    let mut refused = heartbeat(&f, &snapshot, initial);
    refused["instances"][0]["runtime"]["reload_failure"] = json!({
        "release": candidate, "message": "Menu validation failed."
    });
    let node = f.node.client(&host);
    node.change(control::NODE_HEARTBEAT, refused.clone()).await;
    assert_pin(&host, &f, initial).await;
    let pending = group(&host, &f).await;
    assert_eq!(pending["rollout"]["status"], "rolling_back");
    assert_eq!(pending["rollout"]["failure"]["gate"], "reload");
    let reverting = f.node.poll(&host).await;
    assert_eq!(
        reverting["assignments"][0]["manifest"]["content_release"],
        json!(initial)
    );
    // The node has polled again, but the cached failure shows its server
    // has not seen the withdrawal. A retry now would replay that rejection.
    refused["generation"] = reverting["generation"].clone();
    node.change(control::NODE_HEARTBEAT, refused).await;
    let result = host
        .operator()
        .change("group.rollout.advance", f.group.clone())
        .await;
    assert_eq!(result["rollout"]["status"], "rolling_back");
    let mut withdrawn = heartbeat(&f, &reverting, initial);
    withdrawn["instances"][0]["runtime"]["withdrawn"] =
        reverting["assignments"][0]["withdrawal"].clone();
    node.change(control::NODE_HEARTBEAT, withdrawn).await;
    let result = host
        .operator()
        .change("group.rollout.advance", f.group.clone())
        .await;
    assert_eq!(result["rollout"]["status"], "rolled_back");
    assert_eq!(result["rollout"]["reason"], "Menu validation failed.");
    let delivery = consumers(&host, &f, "dev").await;
    assert_eq!(delivery[0]["active_release"], json!(initial));
    assert_eq!(delivery[0]["rejected"], 2);
    assert_eq!(delivery[0]["reason"], "Menu validation failed.");
    assert_eq!(problems(&host).await.len(), 1);
    let blocked = group(&host, &f).await;
    assert!(
        blocked["content"]["blocked"]["message"]
            .as_str()
            .unwrap()
            .contains("Menu validation failed.")
    );
    assert_pin(&host, &f, initial).await;
    publish(&host, &f, "corrected");
    let retained = host
        .store
        .read(|tx| Ok(atoll_control::used_releases(tx, f.network)?))
        .unwrap();
    assert!(retained.contains_key(&candidate) && retained.contains_key(&initial));
    assert_eq!(consumers(&host, &f, "dev").await[0]["rejected"], 2);
}

/// Every server of the node reports ready with this release.
fn fleet(f: &Fixture, snapshot: &Value, active: ReleaseId) -> Value {
    let mut all = heartbeat(f, snapshot, active);
    let row = all["instances"][0].clone();
    let rows = snapshot["assignments"].as_array().unwrap();
    all["instances"] = rows
        .iter()
        .map(|assignment| {
            let mut row = row.clone();
            row["instance_id"] = assignment["id"].clone();
            row["generation"] = assignment["generation"].clone();
            row
        })
        .collect();
    all
}

/// Two ready servers follow dev, and a live update has started on the first.
async fn half_switched(host: &Host) -> (Fixture, Vec<Value>, Value) {
    let f = Fixture::with_replicas(host, json!({"players":20}), "lobby", 2).await;
    let initial =
        serde_json::from_value(f.template["manifest"]["content_release"].clone()).unwrap();
    let snapshot = f.node.poll(host).await;
    let servers = snapshot["assignments"].as_array().unwrap().clone();
    assert_eq!(servers.len(), 2);
    for server in &servers {
        for phase in ["preparing", "starting", "ready"] {
            f.node.report(host, server, phase).await;
        }
    }
    let snapshot = f.node.poll(host).await;
    f.node
        .client(host)
        .change(control::NODE_HEARTBEAT, fleet(&f, &snapshot, initial))
        .await;
    host.operator()
        .change(FOLLOW, follow(&f, Some("dev")))
        .await;
    publish(host, &f, "queued");
    pass(host).await;
    let begun = group(host, &f).await;
    assert_eq!(begun["rollout"]["strategy"], "live");
    (f, servers, begun)
}

/// An erasure cleans a world only after its server has stopped.
#[tokio::test]
async fn a_server_drained_for_an_erasure_ends_the_update_and_is_not_started_by_it() {
    let dir = TempDir::new().unwrap();
    let host = Host::open(&dir);
    let (f, servers, begun) = half_switched(&host).await;
    let slots = begun["rollout"]["slots"].as_array().unwrap();
    let switching = slots.iter().find(|slot| !slot["new"].is_null()).unwrap();
    let (drained, staying): (Vec<_>, Vec<_>) = servers
        .iter()
        .partition(|server| server["id"] == switching["old"]["instance"]);
    let (drained, staying) = (drained[0], staying[0]);
    let op = host.operator();
    let mut drain = f.group.clone();
    drain["instance_id"] = drained["id"].clone();
    drain["generation"] = drained["generation"].clone();
    op.change("instance.drain", drain).await;
    let ended = op.change("group.rollout.advance", f.group.clone()).await;
    assert_eq!(ended["rollout"]["status"], "rolling_back");
    assert_eq!(ended["rollout"]["failure"]["gate"], "interrupted");
    // A node replays the phases of a clean stop in order.
    for phase in ["draining", "saving", "stopped"] {
        f.node.report(&host, drained, phase).await;
    }
    let ended = op.change("group.rollout.advance", f.group.clone()).await;
    assert_eq!(ended["rollout"]["status"], "rolled_back");

    // The next pass updates the server that still runs, and only that one.
    pass(&host).await;
    let again = group(&host, &f).await;
    assert_eq!(again["rollout"]["strategy"], "live");
    assert_eq!(again["rollout"]["status"], "running");
    let slots = again["rollout"]["slots"].as_array().unwrap();
    assert_eq!(slots.len(), 1);
    assert_eq!(slots[0]["old"]["instance"], staying["id"]);
    let assigned = f.node.poll(&host).await;
    assert!(assigned["assignments"].as_array().unwrap().iter().all(|a| {
        a["id"] != drained["id"] || a["generation"] != drained["generation"] || a["intent"] != "run"
    }));
}

#[tokio::test]
async fn a_server_that_ends_before_its_turn_does_not_reject_the_release() {
    let dir = TempDir::new().unwrap();
    let host = Host::open(&dir);
    let (f, servers, begun) = half_switched(&host).await;
    let op = host.operator();
    let slots = begun["rollout"]["slots"].as_array().unwrap();
    let waiting = slots.iter().find(|slot| slot["new"].is_null()).unwrap();
    let server = servers
        .iter()
        .find(|server| server["id"] == waiting["old"]["instance"])
        .unwrap();
    f.node.report(&host, server, "failed").await;
    let ended = op.change("group.rollout.advance", f.group.clone()).await;
    assert_eq!(ended["rollout"]["status"], "rolling_back");
    assert_eq!(ended["rollout"]["failure"]["gate"], "interrupted");
    let reason = ended["rollout"]["reason"].as_str().unwrap();
    assert!(reason.contains("before its turn"), "{reason}");
}

#[tokio::test]
async fn late_activation_cannot_beat_the_next_controller_pass() {
    use atoll_control::{Boundary, Change, Heartbeat};
    use std::time::Duration;

    let dir = TempDir::new().unwrap();
    let host = Host::open(&dir);
    let (f, _) = ready(&host).await;
    let candidate = publish(&host, &f, "late");
    pass(&host).await;
    let rollout = &group(&host, &f).await["rollout"];
    assert_eq!(rollout["strategy"], "live");
    let start: Timestamp = serde_json::from_value(rollout["switching_since"].clone()).unwrap();
    let limit = rollout["settings"]["limits"]["max_startup_seconds"]
        .as_u64()
        .unwrap();
    let deadline = start.checked_add(Duration::from_secs(limit)).unwrap();
    let poll = f.node.poll(&host).await;
    let ack: Heartbeat = serde_json::from_value(heartbeat(&f, &poll, candidate)).unwrap();
    let scope = Boundary::Node(f.network, f.node.credential);
    host.store
        .write(|tx| Ok(ack.preview(tx, &host.store, scope, deadline)?.commit(tx)?))
        .unwrap();
    let state = group(&host, &f).await;
    assert_eq!(state["rollout"]["status"], "rolling_back");
    assert_eq!(state["rollout"]["failure"]["gate"], "startup");
}

#[tokio::test]
async fn a_missing_restore_drains_only_that_generation_and_releases_the_group() {
    use atoll_control::{AdvanceRollout, Boundary, Change, RolloutStatus, SlotState};
    use std::time::Duration;

    let dir = TempDir::new().unwrap();
    let host = Host::open(&dir);
    let (f, _) = ready(&host).await;
    let candidate = publish(&host, &f, "late");
    pass(&host).await;
    let assigned = f.node.poll(&host).await;
    f.node
        .client(&host)
        .change(control::NODE_HEARTBEAT, heartbeat(&f, &assigned, candidate))
        .await;
    let op = host.operator();
    let reversing = op.change("group.rollout.rollback", f.group.clone()).await;
    let refused = async || {
        op.preview("group.rollout.rollback", f.group.clone())
            .await
            .unwrap_err()
            .message
    };
    assert!(refused().await.contains("instance.drain"));
    let rollout = &reversing["rollout"];
    let start: Timestamp = serde_json::from_value(rollout["switching_since"].clone()).unwrap();
    let budget = rollout["settings"]["limits"]["max_startup_seconds"]
        .as_u64()
        .unwrap();
    let deadline = start.checked_add(Duration::from_secs(budget)).unwrap();
    let advance: AdvanceRollout = serde_json::from_value(f.group.clone()).unwrap();
    let at = |now| {
        host.store
            .write(|tx| {
                Ok(advance
                    .preview(tx, &host.store, Boundary::Installation, now)?
                    .commit(tx)?)
            })
            .unwrap()
            .rollout
            .unwrap()
    };
    assert_eq!(
        at(deadline.checked_sub(Duration::from_millis(1)).unwrap()).status,
        RolloutStatus::RollingBack
    );
    let failed = at(deadline);
    assert_eq!(failed.status, RolloutStatus::RestoreFailed);
    assert_eq!(failed.slots[0].state, SlotState::Draining);
    assert!(failed.reason.unwrap().contains("group.reconcile"));
    assert!(refused().await.contains("group.reconcile"));
    op.preview("group.scale", f.scale(1)).await.unwrap();
    op.change("group.reconcile", f.group.clone()).await;
    let pending = f.node.poll(&host).await;
    let assignments = pending["assignments"].as_array().unwrap();
    assert_eq!(assignments.len(), 1);
    assert_eq!(assignments[0]["intent"], "drain");
    assert_eq!(
        assignments[0]["generation"],
        assigned["assignments"][0]["generation"]
    );
    // Publishing may change the next boot pin, but cannot start a second
    // writer while the missing owner could still be running.
    publish(&host, &f, "later");
    pass(&host).await;
    assert_eq!(group(&host, &f).await["rollout"]["status"], "completed");
    assert_eq!(
        f.node.poll(&host).await["assignments"],
        pending["assignments"]
    );
}

#[tokio::test]
async fn canceling_a_queued_switch_requires_a_server_receipt_even_after_two_fresh_ticks() {
    let dir = TempDir::new().unwrap();
    let host = Host::open(&dir);
    let (f, initial) = ready(&host).await;
    let candidate = publish(&host, &f, "cancel");
    pass(&host).await;
    let node = f.node.client(&host);
    host.operator()
        .change("group.rollout.rollback", f.group.clone())
        .await;
    let reverting = f.node.poll(&host).await;
    let mut cached = heartbeat(&f, &reverting, initial);
    node.change(control::NODE_HEARTBEAT, cached.clone()).await;
    cached["instances"][0]["runtime"]["metrics"]["tick_count"] = json!(3);
    node.change(control::NODE_HEARTBEAT, cached).await;
    let advance = async || {
        host.operator()
            .change("group.rollout.advance", f.group.clone())
            .await
    };
    let cancel = advance().await;
    assert_eq!(cancel["rollout"]["status"], "rolling_back");
    assert!(cancel["rollout"]["reason"].is_string());
    // Tick progress during a failed withdrawal is not evidence that the
    // monitor stopped offering the candidate.
    let mut pending = heartbeat(&f, &reverting, initial);
    pending["instances"][0]["runtime"]["reload_failure"] =
        json!({"release":candidate,"message":"Pending update could not be withdrawn."});
    pending["instances"][0]["runtime"]["metrics"]["tick_count"] = json!(10);
    node.change(control::NODE_HEARTBEAT, pending).await;
    let mut clean = heartbeat(&f, &reverting, initial);
    clean["instances"][0]["runtime"]["metrics"]["tick_count"] = json!(11);
    node.change(control::NODE_HEARTBEAT, clean).await;
    assert_eq!(advance().await["rollout"]["status"], "rolling_back");
    assert_pin(&host, &f, initial).await;
    let mut late = heartbeat(&f, &reverting, candidate);
    late["instances"][0]["runtime"]["metrics"]["tick_count"] = json!(12);
    node.change(control::NODE_HEARTBEAT, late.clone()).await;
    assert_pin(&host, &f, candidate).await;
    let mut failed_restore = late.clone();
    failed_restore["instances"][0]["runtime"]["reload_failure"] =
        json!({"release":initial,"message":"Could not fetch the prior release."});
    failed_restore["instances"][0]["runtime"]["metrics"]["tick_count"] = json!(13);
    node.change(control::NODE_HEARTBEAT, failed_restore).await;
    assert_eq!(
        advance().await["rollout"]["reason"],
        cancel["rollout"]["reason"]
    );
    let mut restored = heartbeat(&f, &reverting, initial);
    restored["instances"][0]["runtime"]["metrics"]["tick_count"] = json!(14);
    let cursor = reverting["assignments"][0]["withdrawal"].as_u64().unwrap();
    restored["instances"][0]["runtime"]["withdrawn"] = json!(cursor - 1);
    node.change(control::NODE_HEARTBEAT, restored.clone()).await;
    assert_eq!(advance().await["rollout"]["status"], "rolling_back");
    restored["instances"][0]["runtime"]["withdrawn"] = json!(cursor);
    node.change(control::NODE_HEARTBEAT, restored).await;
    let done = advance().await;
    assert_eq!(done["rollout"]["status"], "rolled_back");
    assert_eq!(done["rollout"]["reason"], cancel["rollout"]["reason"]);
    assert!(node.preview(control::NODE_HEARTBEAT, late).await.is_err());
    assert_pin(&host, &f, initial).await;
}

#[tokio::test]
async fn only_the_acknowledged_candidate_is_gated_and_missing_evidence_cannot_pass() {
    let dir = TempDir::new().unwrap();
    let host = Host::open(&dir);
    let (f, initial) = ready(&host).await;
    let candidate = publish(&host, &f, "health");
    pass(&host).await;
    let node = f.node.client(&host);
    let assigned = f.node.poll(&host).await;
    let mut old = heartbeat(&f, &assigned, initial);
    old["instances"][0]["runtime"]["metrics"]["tps_milli"] = json!(0);
    node.change(control::NODE_HEARTBEAT, old).await;
    assert_eq!(group(&host, &f).await["rollout"]["status"], "running");
    let mut incomplete = heartbeat(&f, &assigned, candidate);
    incomplete["instances"][0]["runtime"]["metrics"]["tick_ns"] = json!(0);
    node.change(control::NODE_HEARTBEAT, incomplete).await;
    let result = host
        .operator()
        .change("group.rollout.advance", f.group.clone())
        .await;
    assert_eq!(result["rollout"]["status"], "running");
    let mut unhealthy = heartbeat(&f, &assigned, candidate);
    unhealthy["instances"][0]["runtime"]["metrics"]["tps_milli"] = json!(0);
    node.change(control::NODE_HEARTBEAT, unhealthy).await;
    let result = group(&host, &f).await;
    assert_eq!(result["rollout"]["failure"]["gate"], "rate");
    assert_eq!(result["rollout"]["status"], "rolling_back");
    let delivery = consumers(&host, &f, "dev").await;
    assert_eq!(delivery[0]["rejected"], 2);
    assert_eq!(delivery[0]["reason"], result["rollout"]["reason"]);
    assert_pin(&host, &f, candidate).await;
    let reverting = f.node.poll(&host).await;
    node.change(control::NODE_HEARTBEAT, heartbeat(&f, &reverting, initial))
        .await;
    assert_pin(&host, &f, initial).await;
}

#[tokio::test]
async fn a_failed_pack_build_is_visible_before_any_server_gets_an_instruction() {
    let dir = TempDir::new().unwrap();
    let host = Host::open(&dir);
    let (f, initial) = ready(&host).await;
    let cms = Kraken::new(host.store.clone(), f.network);
    cms.register_builtins(&BindingCatalog::default()).unwrap();
    let row = cms
        .create(
            "hub:ticket".parse().unwrap(),
            atoll_kraken::builtin::ITEM,
            1,
            json!({
                "material":"minecraft:paper", "display_name":[{"text":"Ticket"}],
                "model":{"path":"hub:missing.json", "hash":"1".repeat(64)}
            }),
        )
        .unwrap();
    let author = AccountId::generate();
    let draft = cms.create_draft("dev", "Ticket", author).unwrap();
    let draft = cms
        .save_draft(
            draft.id,
            draft.edit_version,
            &[DraftEdit::Pin(row.reference())],
        )
        .unwrap();
    let candidate = cms.submit_draft(draft.id, draft.edit_version).unwrap();
    let release = cms.publish(draft.id, candidate.digest, author).unwrap();
    assert_eq!(problems(&host).await.len(), 1);
    let group = group(&host, &f).await;
    assert_eq!(
        group["content"]["blocked"]["release"],
        json!(release.release)
    );
    assert!(group["rollout"].is_null());
    let delivery = consumers(&host, &f, "dev").await;
    assert_eq!(delivery[0]["active_release"], json!(initial));
    assert_eq!(delivery[0]["desired"], 2);
    assert_eq!(
        delivery[0]["blocked_reason"],
        group["content"]["blocked"]["message"]
    );
    assert!(delivery[0]["rejected"].is_null());
    assert_pin(&host, &f, initial).await;

    // Beginning by hand for the controller does not skip the build.
    let mut template = f.template.clone();
    template["manifest"]["content_release"] = json!(release.release);
    let revision = host.operator().change("template.publish", template).await;
    let mut request = f.group.clone();
    request["expected_revision"] = json!(1);
    request["revision"] = revision["revision"].clone();
    request["following"] = json!("dev");
    request["settings"] = json!({
        "canary": 1, "batch": 1,
        "limits": {"max_startup_seconds": 120, "max_tick_ns": 50_000_000,
            "max_rss_bytes": 1_048_576, "min_tps_milli": 18_000}
    });
    let error = host
        .operator()
        .preview("group.rollout.begin", request)
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);
    assert!(error.message.contains("pack.build"), "{}", error.message);
}

#[tokio::test]
async fn rolling_out_a_release_with_a_secret_needs_the_right_to_grant_it() {
    let dir = TempDir::new().unwrap();
    let host = Host::open(&dir);
    let (f, _) = ready(&host).await;
    let manager = crate::control::secrets::manager(&host);
    let mut template = f.template.clone();
    template["manifest"]["content_release"] = json!(publish(&host, &f, "secret"));
    template["manifest"]["secrets"] = json!(["database"]);
    let revision = manager.change("template.publish", template).await;
    let mut request = f.group.clone();
    request["expected_revision"] = json!(1);
    request["revision"] = revision["revision"].clone();
    request["following"] = json!("dev");
    request["settings"] = json!({
        "canary": 1, "batch": 1,
        "limits": {"max_startup_seconds": 120, "max_tick_ns": 50_000_000,
            "max_rss_bytes": 1_048_576, "min_tps_milli": 18_000}
    });
    host.operator()
        .denied("group.rollout.begin", request.clone())
        .await;
    if let Err(error) = manager.preview("group.rollout.begin", request).await {
        assert_ne!(error.code, ErrorCode::Forbidden, "{error:?}");
    }
}

#[tokio::test]
async fn an_unrecognized_change_uses_replacement_even_on_a_capable_server() {
    let dir = TempDir::new().unwrap();
    let host = Host::open(&dir);
    let (f, _) = ready(&host).await;
    next_release(&host.store, f.network);
    pass(&host).await;
    let group = group(&host, &f).await;
    assert_eq!(group["rollout"]["strategy"], "surge");
    let servers = consumers(&host, &f, "dev").await;
    assert!(!servers.is_empty());
    for server in servers {
        assert_eq!(
            server["server"]["replacement_reason"],
            group["rollout"]["reason"]
        );
    }
    let status = host
        .store
        .read(|tx| {
            let scope = atoll_control::Boundary::Node(f.network, f.node.credential);
            Ok(atoll_control::live_instances(tx, scope, f.network, f.node.id)?.0)
        })
        .unwrap();
    assert_eq!(
        json!(status[0].reload.as_ref().unwrap().reason),
        group["rollout"]["reason"]
    );
    assert!(
        group["rollout"]["reason"]
            .as_str()
            .unwrap()
            .contains("hub:rules")
    );
}

/// The only server of a development group reports its release, the last
/// command it finished and the game build of its new matches.
fn development(
    f: &Fixture,
    snapshot: &Value,
    active: ReleaseId,
    sequence: u64,
    build: Option<BlobId>,
) -> Value {
    let mut sample = heartbeat(f, snapshot, active);
    let runtime = &mut sample["instances"][0]["runtime"];
    runtime["capabilities"]
        .as_array_mut()
        .unwrap()
        .push(json!(atoll_control::DEV_CAPABILITY));
    runtime["dev"] = json!({"sequence": sequence, "accepted": sequence > 0, "build": build});
    sample
}

fn session(f: &Fixture, snapshot: &Value) -> Value {
    let mut target = f.group.clone();
    target["instance_id"] = snapshot["assignments"][0]["id"].clone();
    target["generation"] = snapshot["assignments"][0]["generation"].clone();
    target
}

#[tokio::test]
async fn a_release_and_a_development_command_reach_the_same_running_server() {
    let dir = TempDir::new().unwrap();
    let host = Host::open(&dir);
    let f = Fixture::with_distro(&host, json!({"players": 4}), "dev").await;
    f.ready_replica(&host).await;
    let initial =
        serde_json::from_value(f.template["manifest"]["content_release"].clone()).unwrap();
    let node = f.node.client(&host);
    let snapshot = f.node.poll(&host).await;
    node.change(
        control::NODE_HEARTBEAT,
        development(&f, &snapshot, initial, 0, None),
    )
    .await;
    host.operator()
        .change(FOLLOW, follow(&f, Some("dev")))
        .await;
    let developer = host.client(Principal::new("tester", ["dev.debug"]).authenticated(
        PrincipalKind::Staff,
        TokenId::generate(),
        TestAuthority,
    ));
    let mut start = session(&f, &snapshot);
    start["seconds"] = json!(4);
    let command = developer.change("dev.profile.start", start).await;
    let release = publish(&host, &f, "together");
    pass(&host).await;
    assert_eq!(group(&host, &f).await["rollout"]["strategy"], "live");
    let both = f.node.poll(&host).await;
    let work = &both["assignments"][0];
    assert_eq!(work["dev_command"], command);
    assert_eq!(work["manifest"]["content_release"], json!(release));
    assert_eq!(work["generation"], snapshot["assignments"][0]["generation"]);
    // The release is active while the command still waits for its receipt.
    node.change(
        control::NODE_HEARTBEAT,
        development(&f, &both, release, 0, None),
    )
    .await;
    assert_pin(&host, &f, release).await;
    assert_eq!(
        f.node.poll(&host).await["assignments"][0]["dev_command"],
        command
    );
    node.change(
        control::NODE_HEARTBEAT,
        development(&f, &both, release, 1, None),
    )
    .await;
    let done = host
        .operator()
        .change("group.rollout.advance", f.group.clone())
        .await;
    assert_eq!(done["rollout"]["status"], "completed");
}

#[tokio::test]
async fn a_release_replaces_a_development_match_server_and_keeps_its_game_reload() {
    use atoll_control::{Boundary, Change, DevAction, DevRequest};
    for game in [None, Some(b"guest".as_slice())] {
        let dir = TempDir::new().unwrap();
        let host = Host::open(&dir);
        let game = game.map(|bytes| host.store.blobs().put(bytes).unwrap());
        let capacity = json!({"players": 4, "matches": 1});
        let f = Fixture::with_game(&host, capacity, "dev", 1, game).await;
        f.ready_replica(&host).await;
        let initial =
            serde_json::from_value(f.template["manifest"]["content_release"].clone()).unwrap();
        let node = f.node.client(&host);
        let before = f.node.poll(&host).await;
        node.change(
            control::NODE_HEARTBEAT,
            development(&f, &before, initial, 0, game),
        )
        .await;
        host.operator()
            .change(FOLLOW, follow(&f, Some("dev")))
            .await;
        let request = || DevRequest {
            network_id: f.network,
            group_id: serde_json::from_value(f.group["group_id"].clone()).unwrap(),
            instance_id: serde_json::from_value(before["assignments"][0]["id"].clone()).unwrap(),
            generation: 1,
            action: DevAction::Reload {
                build: BlobId::digest(b"pushed"),
                manifest: BlobId::digest(b"settings"),
                restart: None,
            },
        };
        let reload = || {
            host.store.write(|tx| {
                Ok(request()
                    .preview(tx, &host.store, Boundary::Installation, Timestamp::now())
                    .map(|prepared| prepared.commit(tx).unwrap()))
            })
        };
        let command = game.map(|_| json!(reload().unwrap().unwrap()));
        publish(&host, &f, "matches");
        pass(&host).await;
        // The server even offers live updates, but its matches keep their release.
        let rollout = group(&host, &f).await["rollout"].clone();
        assert_eq!(rollout["strategy"], "surge");
        assert!(rollout["reason"].as_str().unwrap().contains("Each match"));
        let during = f.node.poll(&host).await;
        let assignments = during["assignments"].as_array().unwrap();
        assert_eq!(assignments.len(), 2);
        let old = assignments
            .iter()
            .find(|a| a["id"] == before["assignments"][0]["id"])
            .unwrap();
        assert_eq!(old["intent"], "run");
        assert_eq!(old["manifest"]["content_release"], json!(initial));
        let Some(command) = command else { continue };
        assert_eq!(old["dev_command"], command);
        // The first build is in play. Another one belongs on the new server.
        let single = json!({"generation": during["generation"], "assignments": [old]});
        node.change(
            control::NODE_HEARTBEAT,
            development(&f, &single, initial, 1, Some(BlobId::digest(b"pushed"))),
        )
        .await;
        let refused = reload().unwrap().unwrap_err();
        assert_eq!(refused.code, ErrorCode::Conflict);
        assert!(refused.message.contains("on the new server"), "{refused:?}");
    }
}
