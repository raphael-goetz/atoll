//! Operations on one player's screen refuse a player who is elsewhere, and
//! their answer never claims more than a queued line.

use super::*;
use atoll_ops::instances::CONSOLE_GRANT;
use atoll_types::ContentId;

#[tokio::test]
async fn a_private_scene_rechecks_every_seat_and_queues_one_reviewed_line() {
    use atoll_ops::{
        instances::{CONSOLE, NODE_ACCESS},
        scene_live::{Command, PREFIX},
    };

    let dir = TempDir::new().unwrap();
    let host = Host::open(&dir);
    let f = Fixture::create(&host).await;
    let replica = f.ready_replica(&host).await;
    let staff = host.client(
        Principal::new("tester", [CONSOLE_GRANT, "players.read"]).authenticated(
            PrincipalKind::Staff,
            TokenId::generate(),
            TestAuthority,
        ),
    );
    let seats = admission::Authority::managed(host.store.clone(), f.network);
    let claims = ["First", "Second", "Third", "Fourth"].map(|name| {
        let member = host.login(f.network, name);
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
        claim
    });
    let viewers: Vec<_> = claims.iter().map(|c| c.member.player).collect();
    let mut target = f.group.clone();
    target["instance_id"] = json!(replica.replica);
    target["generation"] = json!(replica.generation);
    let mut stop = target.clone();
    stop["viewers"] = json!(viewers);
    let mut play = stop.clone();
    let scene = ContentId::generate();
    play["scene"] = json!(scene);
    host.operator().denied("scene.play", play.clone()).await;
    host.operator().denied("scene.stop", stop.clone()).await;
    let blind = host.client(Principal::new("console", [CONSOLE_GRANT]).authenticated(
        PrincipalKind::Api,
        TokenId::generate(),
        TestAuthority,
    ));
    for (name, request) in [("scene.play", &play), ("scene.stop", &stop)] {
        for mode in [Mode::DryRun, Mode::Plan] {
            let denied = async |input| {
                blind
                    .registry
                    .dispatch(
                        &blind.ctx.fresh(),
                        name,
                        Call {
                            input,
                            mode,
                            plan_id: None,
                        },
                    )
                    .await
                    .unwrap_err()
            };
            let mut absent = request.clone();
            absent["viewers"] = json!([atoll_types::PlayerId(uuid::Uuid::new_v4())]);
            let mut online = denied(request.clone()).await;
            let mut offline = denied(absent).await;
            assert_eq!(online.code, ErrorCode::Forbidden);
            // Each dispatch has its own diagnostic ID, regardless of audience.
            for error in [&mut online, &mut offline] {
                assert!(error.details["trace_id"].take().is_string());
            }
            assert_eq!(
                serde_json::to_value(online).unwrap(),
                serde_json::to_value(offline).unwrap()
            );
        }
    }
    for bad in [
        json!([]),
        json!([viewers[0], viewers[0]]),
        json!(vec![viewers[0]; 5]),
    ] {
        let mut input = play.clone();
        input["viewers"] = bad;
        let error = staff.preview("scene.play", input).await.unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput);
    }
    let node = f.node.client(&host);
    let mut cursor = f.node.reference();
    cursor["console"] = json!([{
        "instance_id": replica.replica, "generation": replica.generation, "after": 0
    }]);
    let queued = async || node.read(NODE_ACCESS, cursor.clone()).await["console"].clone();
    let plan = staff.plan("scene.play", &play).await;
    assert_eq!(
        plan.impact.changes["action"]["play"]["viewers"],
        json!(viewers)
    );
    assert_eq!(queued().await, json!([]));
    let receipt = staff
        .apply("scene.play", play.clone(), &plan)
        .await
        .unwrap();
    assert_eq!(receipt["state"], "queued");
    let lines = queued().await;
    assert_eq!(lines.as_array().unwrap().len(), 1);
    let line = lines[0]["command"].as_str().unwrap();
    let command = serde_json::from_str::<Command>(line.strip_prefix(PREFIX).unwrap()).unwrap();
    assert!(
        matches!(command, Command::Play {scene: id, viewers: audience} if id == scene && audience == viewers)
    );
    target["command"] = json!(format!("/ {line}"));
    staff.denied(CONSOLE, target).await;

    let stale = staff.plan("scene.play", &play).await;
    seats.release(&claims[3]).unwrap();
    let error = staff.apply("scene.play", play, &stale).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(queued().await, lines);
    stop["viewers"] = json!(&viewers[..3]);
    assert_eq!(staff.change("scene.stop", stop).await["state"], "queued");
    let lines = queued().await;
    let line = lines[1]["command"].as_str().unwrap();
    let command = serde_json::from_str::<Command>(line.strip_prefix(PREFIX).unwrap()).unwrap();
    assert!(matches!(command, Command::Stop {viewers: audience} if audience == viewers[..3]));
}

#[tokio::test]
async fn console_acknowledgement_forgets_only_delivered_lines() {
    use atoll_ops::instances::{CONSOLE, NODE_ACCESS};

    let dir = TempDir::new().unwrap();
    let host = Host::open(&dir);
    let f = Fixture::create(&host).await;
    let replica = f.ready_replica(&host).await;
    let sender = host.client(Principal::new("tester", [CONSOLE_GRANT]));
    let node = f.node.client(&host);
    let mut request = f.group.clone();
    request["instance_id"] = json!(replica.replica);
    request["generation"] = json!(replica.generation);
    for line in ["say first", "say second"] {
        request["command"] = json!(line);
        sender.change(CONSOLE, request.clone()).await;
    }
    let poll = async |generation: u64, after: u64| {
        let mut exchange = f.node.reference();
        exchange["console"] = json!([{
            "instance_id": replica.replica, "generation": generation, "after": after,
        }]);
        node.read(NODE_ACCESS, exchange).await["console"].clone()
    };
    let generation = replica.generation;
    assert_eq!(poll(generation + 1, 2).await, json!([]));
    let original = poll(generation, 0).await;
    assert_eq!(original[0]["command"], "say first");
    assert_eq!(poll(generation, 0).await, original, "lost reply must retry");
    assert_eq!(poll(generation, 1).await, json!([original[1]]));
    assert_eq!(
        poll(generation, 0).await,
        json!([original[1]]),
        "stale cursor replayed text"
    );
    assert_eq!(poll(generation, 2).await, json!([]));
    request["command"] = json!("list");
    assert_eq!(sender.change(CONSOLE, request).await["sequence"], 3);
}

#[tokio::test]
async fn screen_commands_require_arrival_and_privacy_withdraws_plans_in_the_same_network() {
    let dir = TempDir::new().unwrap();
    let host = Host::open(&dir);
    let f = Fixture::create(&host).await;
    let replica = f.ready_replica(&host).await;
    let staff = host.client(
        Principal::new("tester", [CONSOLE_GRANT, "plans.read", "players.read"]).authenticated(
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
    for (name, extra) in [
        ("scene.play", json!({"scene": ContentId::generate()})),
        ("scene.stop", json!({})),
    ] {
        let mut input = request(visitor.player, extra);
        let player = input.as_object_mut().unwrap().remove("player").unwrap();
        input["viewers"] = json!([player]);
        let plan = staff.plan(name, &input).await;
        plans.push(json!({"plan_id": plan.plan_id}));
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
        let changes = view["impact"]["changes"].to_string();
        assert!(changes.contains(&visitor.player.to_string()), "{changes}");
    }
    erase(f.network);
    for lookup in plans {
        assert_eq!(
            staff.preview("plan.get", lookup).await.unwrap_err().code,
            ErrorCode::NotFound
        );
    }
}
