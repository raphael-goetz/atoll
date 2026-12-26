//! Operations on one player's screen refuse a player who is elsewhere, and
//! their answer never claims more than a queued line.

use super::*;
use atoll_ops::instances::CONSOLE_GRANT;
use atoll_types::ContentId;

#[tokio::test]
async fn screen_commands_require_arrival_and_privacy_withdraws_plans_in_the_same_network() {
    let dir = TempDir::new().unwrap();
    let host = Host::open(&dir);
    let f = Fixture::create(&host).await;
    let replica = f.ready_replica(&host).await;
    let staff = host.client(
        Principal::new("tester", [CONSOLE_GRANT, "plans.read"]).authenticated(
            PrincipalKind::Staff,
            TokenId::generate(),
            TestAuthority,
        ),
    );
    let visitor = host.login(f.network, "Visitor");
    let elsewhere = host.login(f.network, "Elsewhere");
    let request = |player: atoll_types::PlayerId, extra: Value| {
        let mut input = json!({
            "network_id": f.network, "group_id": f.group["group_id"],
            "instance_id": replica.replica, "generation": replica.generation,
            "player": player,
        });
        input
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        input
    };
    let operations = [
        ("hud.clear", json!({})),
        ("menu.open", json!({"menu": ContentId::generate()})),
        ("menu.close", json!({})),
    ];

    let seats = admission::Authority::managed(host.store.clone(), f.network);
    let claim = seats
        .reserve(
            OperationId::generate(),
            visitor,
            &RouteRequest::default(),
            &replica,
            true,
        )
        .unwrap();
    seats.redeem(&claim).unwrap();
    // On the way there, but the server has not confirmed the arrival.
    for (name, extra) in &operations {
        let error = staff
            .preview(name, request(visitor.player, extra.clone()))
            .await
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::Conflict, "{name}");
        assert!(error.message.contains("has not arrived"), "{error:?}");
        assert_eq!(error.details["reason"], "arriving", "{error:?}");
        assert!(!error.retryable, "nothing was queued: {error:?}");
        let error = staff
            .preview(name, request(elsewhere.player, extra.clone()))
            .await
            .unwrap_err();
        assert!(error.message.contains("player.directory"), "{error:?}");
        assert!(error.details["reason"].is_null(), "{error:?}");
    }

    // A seat with an unknown arrival counts only while it can be confirmed.
    seats.uncertain(&claim).unwrap();
    let arriving = |now| {
        let target = (replica.replica.parse().unwrap(), replica.generation);
        host.store
            .read(|tx| {
                Ok(admission::arriving(
                    tx,
                    f.network,
                    visitor.player,
                    target,
                    now,
                )?)
            })
            .unwrap()
    };
    assert!(arriving(Timestamp::now()));
    assert!(!arriving(claim.expires_at));

    seats.confirm(&claim, visitor.epoch).unwrap();
    let mut plans = Vec::new();
    for (name, extra) in operations {
        let plan = staff
            .plan(name, &request(visitor.player, extra.clone()))
            .await;
        plans.push(json!({"plan_id": plan.plan_id}));
        let error = staff
            .preview(name, request(elsewhere.player, extra.clone()))
            .await
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::Conflict, "{name}");
        assert!(error.message.contains("player.directory"), "{error:?}");
        let answer = staff.change(name, request(visitor.player, extra)).await;
        assert_eq!(answer["state"], "queued", "{name}");
        assert_eq!(answer["instance_id"], replica.replica, "{name}");
        assert!(answer["sequence"].as_u64().is_some(), "{name}");
        let hint = answer["rejection"].as_str().unwrap();
        assert!(hint.contains("instance.logs"), "{hint}");
    }
    let erase = |network| {
        host.store
            .write(|tx| {
                atoll_ops::privacy::erase_derived(
                    tx,
                    (network, visitor.player),
                    visitor.reference.unwrap(),
                    None,
                    atoll_ops::jobs::JobId::generate(),
                )?;
                Ok(())
            })
            .unwrap()
    };
    erase(NetworkId::generate());
    for lookup in &plans {
        let view = staff.read("plan.get", lookup.clone()).await;
        assert_eq!(view["impact"]["changes"]["player"], json!(visitor.player));
    }
    erase(f.network);
    for lookup in plans {
        assert_eq!(
            staff.preview("plan.get", lookup).await.unwrap_err().code,
            ErrorCode::NotFound
        );
    }
}
