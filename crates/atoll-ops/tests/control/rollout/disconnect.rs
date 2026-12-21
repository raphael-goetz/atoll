use super::*;

#[tokio::test]
async fn a_confirmed_canary_disconnect_invalidates_the_advance_plan_and_rolls_back() {
    let dir = TempDir::new().unwrap();
    let host = Host::open(&dir);
    let (f, remote) = lobbies(&host, 2).await;
    let op = host.operator();
    let to = publish(&host, &f.template, b"canary").await;
    let mut policy = settings(1, 1);
    policy["max_disconnects"] = json!(0);
    let group = op.change(BEGIN, begin(&f.group, 1, to, policy)).await;
    let candidate = &group["rollout"]["slots"][0]["new"];
    for node in [&f.node, &remote] {
        serve(&host, node, &f.group, 100_000, None).await;
    }

    let replica = admitting(&host, &f.group)
        .await
        .into_iter()
        .find(|i| i.assignment.revision == to)
        .unwrap()
        .routing_replica(Timestamp::now());
    let seats = admission::Authority::managed(host.store.clone(), f.network);
    let member = host.login(f.network, "CanaryBot");
    let claim = seats
        .reserve(
            OperationId::generate(),
            member,
            &RouteRequest::default(),
            &replica,
            true,
        )
        .unwrap();
    seats.redeem(&claim).unwrap();
    seats.confirm(&claim, member.epoch).unwrap();

    // The health check changes between review and apply, before another heartbeat.
    let plan = op.plan(ADVANCE, &f.group).await;
    seats.edge_lost(&claim).unwrap();
    assert_eq!(
        op.apply(ADVANCE, f.group.clone(), &plan)
            .await
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    );
    let group = op.change(ADVANCE, f.group.clone()).await;
    assert_eq!(group["rollout"]["failure"]["gate"], "disconnects");
    assert_eq!(&group["rollout"]["failure"]["lifetime"], candidate);
    assert_eq!(group["revision"], 1);
    let serving = admitting(&host, &f.group).await;
    assert_eq!(serving.len(), 2);
    assert!(serving.iter().all(|i| i.assignment.revision == 1));
}
