//! Groups that follow a Kraken environment, and the ports their rollouts need.

use super::*;
use atoll_ops::follow::follow_content;

async fn pass(host: &Host) {
    let controller = host.client(Principal::new("rollout-controller", ["network.write"]));
    let errors = follow_content(&host.registry, &controller.ctx)
        .await
        .unwrap();
    assert!(errors.is_empty(), "{errors:?}");
}

/// Publish another entry on top of the fixture's first release.
fn next_release(store: &Store, network: NetworkId) -> ReleaseId {
    let cms = Kraken::new(store.clone(), network);
    let author = AccountId::generate();
    let row = cms
        .create("hub:rules".parse().unwrap(), "message", 1, json!("Rules"))
        .unwrap();
    let draft = cms.create_draft("dev", "Rules", author).unwrap();
    let edits = [DraftEdit::Pin(row.reference())];
    let draft = cms
        .save_draft(draft.id, draft.edit_version, &edits)
        .unwrap();
    let candidate = cms.submit_draft(draft.id, draft.edit_version).unwrap();
    cms.publish(draft.id, candidate.digest, author)
        .unwrap()
        .release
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
    let mut follow = f.group.clone();
    follow["follow"] = json!("dev");
    op.change("group.content.set", follow.clone()).await;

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
    pass(&host).await;
    let group = op.read("group.get", f.group.clone()).await;
    assert_eq!(group["rollout"]["status"], "rolled_back");
    assert_eq!(group["rollout"]["failure"]["gate"], "exited");
    assert_eq!(group["revision"], 1);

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
