//! Exercise the real network directory, linked-session proof, audit and outbox.
#![cfg(test)]

use atoll_auth::{Authenticator, Scope, players::Subject};
use atoll_ops::{
    AuditEvent, AuditSink, Call, Context, Mode, Plan, Principal, PrincipalKind, Registry,
    WriteServices,
};
use atoll_store::{EventStream, ReadTransaction, Storage, Store, WriteTx};
use atoll_types::{
    ApiError, ErrorCode, InstanceId, NetworkId, OperationId,
    players::{Destination, PlayerRef, Profile},
    social::{Preferences, Visibility},
};
use serde_json::{Value, json};

async fn plan(registry: &Registry, actor: &Context, op: &str, input: Value) -> (Plan, Call) {
    let request = Call {
        input: input.clone(),
        mode: Mode::Plan,
        plan_id: None,
    };
    let value = registry
        .dispatch(&actor.fresh(), op, request)
        .await
        .unwrap();
    let plan: Plan = serde_json::from_value(value).unwrap();
    let apply = Call {
        input,
        mode: Mode::Apply,
        plan_id: Some(plan.plan_id),
    };
    (plan, apply)
}

async fn change(registry: &Registry, actor: &Context, op: &str, input: Value) -> Value {
    let (plan, apply) = plan(registry, actor, op, input).await;
    let request = actor.fresh().with_approval(&plan, &actor.principal);
    registry.dispatch(&request, op, apply).await.unwrap()
}

struct Host {
    registry: Registry,
    store: Store,
    linked: Context,
    game: Context,
    staff: Context,
    peer: PlayerRef,
    foreign: PlayerRef,
    _dir: tempfile::TempDir,
}

impl Host {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let auth = Authenticator::new(store.clone());
        let registry = atoll_auth::registry().unwrap();
        let network = NetworkId::generate();
        let password = OperationId::generate().to_string();
        auth.bootstrap("owner", "Owner", &password).unwrap();
        let session = auth.login("owner", &password, "fixture").unwrap();
        let staff = auth.context(
            auth.authenticate(
                &session.token,
                PrincipalKind::Staff,
                Some(Scope::Network(network)),
            )
            .unwrap(),
        );
        let login = |network, name: &str| {
            let raw: u128 = OperationId::generate().into_ulid().into();
            let subject = Subject {
                network,
                player: format!("{raw:032x}").parse().unwrap(),
            };
            let game = auth
                .player_login(
                    subject,
                    Profile {
                        name: name.into(),
                        skin: None,
                    },
                    Destination {
                        proxy: InstanceId::generate(),
                        backend: InstanceId::generate(),
                        world: "hub".into(),
                    },
                )
                .unwrap();
            let reference: PlayerRef = auth
                .player_context(&game)
                .unwrap()
                .principal
                .id
                .parse()
                .unwrap();
            (game, reference)
        };
        let (game, reference) = login(network, "Player");
        let (_, peer) = login(network, "Peer");
        let (_, foreign) = login(NetworkId::generate(), "Peer");
        let verify = || {
            auth.verify_external(network, "atoll", &session.token)
                .unwrap()
        };
        let challenge = change(
            &registry,
            &staff.fresh().with_service(verify()),
            "player.link.start",
            json!({"reference":reference, "provider":"atoll"}),
        )
        .await;
        let code = challenge["confirmation"].as_str().unwrap();
        change(
            &registry,
            &staff.fresh().with_service(game.link_decision(code, true)),
            "player.link.confirm",
            json!({"reference":reference, "confirmation":code, "accept":true}),
        )
        .await;
        let link = auth.linked_session(&verify()).unwrap();
        Self {
            registry,
            store,
            linked: auth.linked_context(&link).unwrap(),
            game: auth.player_context(&game).unwrap(),
            staff,
            peer,
            foreign,
            _dir: dir,
        }
    }

    async fn query(&self, actor: &Context, op: &str, input: Value) -> Result<Value, ApiError> {
        self.registry
            .dispatch(
                &actor.fresh(),
                op,
                Call {
                    input,
                    ..Call::default()
                },
            )
            .await
    }

    fn tail(&self) -> u64 {
        self.store.read(ReadTransaction::outbox_tail).unwrap()
    }
}

#[tokio::test]
async fn only_a_current_link_can_act_as_a_player_and_staff_cannot_reveal_hidden_identities() {
    let host = Host::new().await;
    let linked = &host.linked;
    let mut forged = linked.clone();
    forged.principal = Principal::new(linked.principal.id.clone(), ["social.read", "social.write"]);
    forged.principal.scope.clone_from(&linked.principal.scope);
    for actor in [&host.game, &host.staff, &forged] {
        assert_eq!(
            host.query(actor, "social.overview", json!({}))
                .await
                .unwrap_err()
                .code,
            ErrorCode::Forbidden
        );
    }
    let peer = json!({"target":host.peer});
    assert_eq!(
        host.query(linked, "social.lookup", peer.clone())
            .await
            .unwrap(),
        json!({"online":true,"destination":null})
    );
    assert_eq!(
        host.query(linked, "social.inspect", peer.clone())
            .await
            .unwrap_err()
            .code,
        ErrorCode::Forbidden
    );
    assert_eq!(
        host.query(
            linked,
            "social.friend",
            json!({"action":"request","actor":host.foreign,"target":host.peer})
        )
        .await
        .unwrap_err()
        .code,
        ErrorCode::InvalidInput
    );
    change(
        &host.registry,
        &host.staff,
        "social.hide",
        json!({"target":host.peer,"hidden":true}),
    )
    .await;
    for target in [host.peer, host.foreign, PlayerRef::generate()] {
        for (actor, op) in [(linked, "social.lookup"), (&host.staff, "social.inspect")] {
            assert_eq!(
                host.query(actor, op, json!({"target":target}))
                    .await
                    .unwrap(),
                Value::Null
            );
        }
        let denied = host
            .query(
                linked,
                "social.friend",
                json!({"action":"request","target":target}),
            )
            .await
            .unwrap_err();
        let unavailable = atoll_social::unavailable();
        assert_eq!(
            (denied.code, denied.message),
            (unavailable.code, unavailable.message)
        );
    }
    let (_, create) = plan(
        &host.registry,
        linked,
        "social.party",
        json!({"action":"create"}),
    )
    .await;
    change(
        &host.registry,
        &host.staff,
        "player.unlink",
        json!({"reference":linked.principal.id,"provider":"atoll"}),
    )
    .await;
    assert!(
        host.registry
            .dispatch(&linked.fresh(), "social.party", create)
            .await
            .is_err()
    );
    assert!(
        host.query(linked, "social.overview", json!({}))
            .await
            .is_err()
    );
}

struct Reject;

impl AuditSink for Reject {
    fn record(&self, _: &mut WriteTx, _: &AuditEvent<'_>) -> Result<(), ApiError> {
        Err(ApiError::new(ErrorCode::Unavailable, "Audit unavailable"))
    }
}

#[tokio::test]
async fn social_changes_require_a_current_plan_and_commit_one_private_event_with_the_receipt() {
    let host = Host::new().await;
    let linked = &host.linked;
    let op = "social.friend";
    let input = json!({"target":host.peer, "action":"request"});
    let before = host.tail();
    let impact = host.query(linked, op, input.clone()).await.unwrap();
    let (proposal, apply) = plan(&host.registry, linked, op, input).await;
    assert_eq!(impact, json!(proposal.impact));
    assert!(!impact.to_string().contains(&host.peer.to_string()));
    assert_eq!(before, host.tail());

    let request = linked.fresh();
    let failed = request
        .clone()
        .with_service(WriteServices::new(host.store.clone(), Reject));
    assert_eq!(
        host.registry
            .dispatch(&failed, op, apply.clone())
            .await
            .unwrap_err()
            .code,
        ErrorCode::Unavailable
    );
    assert_eq!(before, host.tail());
    let receipt = host
        .registry
        .dispatch(&request, op, apply.clone())
        .await
        .unwrap();
    assert_eq!(
        receipt,
        host.registry
            .dispatch(&request, op, apply.clone())
            .await
            .unwrap()
    );
    assert_eq!(host.tail(), before + 1);
    let mut events = host.store.subscribe_from(before);
    let event = events.recv().await.unwrap().unwrap();
    assert_eq!(event.topic, "social.changed");
    assert_eq!(event.payload["revision"], receipt["revision"]);
    assert!(!event.payload.to_string().contains(PlayerRef::PREFIX));
    let mut altered = apply;
    altered.input["action"] = json!("block");
    assert_eq!(
        host.registry
            .dispatch(&request, op, altered)
            .await
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    );
    let state = host
        .query(linked, "social.overview", json!({}))
        .await
        .unwrap();
    assert_eq!(state["outgoing"], json!([host.peer]));

    let prefs = |visibility| {
        json!(Preferences {
            visibility,
            ..Preferences::default()
        })
    };
    let op = "social.preferences";
    let (_, stale) = plan(&host.registry, linked, op, prefs(Visibility::Friends)).await;
    change(&host.registry, linked, op, prefs(Visibility::Nobody)).await;
    let inspected = host
        .query(
            &host.staff,
            "social.inspect",
            json!({"target":linked.principal.id}),
        )
        .await
        .unwrap();
    assert_eq!(inspected, json!({"online":true,"destination":null}));
    assert_eq!(
        host.registry
            .dispatch(&linked.fresh(), op, stale)
            .await
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    );
    assert_eq!(host.tail(), before + 2);
}

#[tokio::test]
async fn a_reviewed_safety_block_still_wins_if_another_edge_accepts_first() {
    use atoll_types::{
        Timestamp,
        social::{FriendAction, FriendChange},
    };
    let host = Host::new().await;
    let actor = &host.linked;
    let player = actor.principal.id.parse().unwrap();
    let network = actor
        .principal
        .scope
        .strip_prefix("network:")
        .unwrap()
        .parse()
        .unwrap();
    let op = "social.friend";
    change(
        &host.registry,
        actor,
        op,
        json!({"action":"request","target":host.peer}),
    )
    .await;
    let (_, block) = plan(
        &host.registry,
        actor,
        op,
        json!({"action":"block","target":host.peer}),
    )
    .await;
    host.store
        .write(|tx| {
            let accept = atoll_social::Change::Friend(FriendChange {
                action: FriendAction::Accept,
                target: player,
            });
            atoll_social::commit(tx, network, host.peer, &accept, Timestamp::now())?;
            Ok(())
        })
        .unwrap();
    host.registry
        .dispatch(&actor.fresh(), op, block)
        .await
        .unwrap();
    let state = host
        .query(actor, "social.overview", json!({}))
        .await
        .unwrap();
    assert_eq!(state["blocked"], json!([host.peer]));
    assert_eq!(state["friends"], json!([]));
    let other = host
        .store
        .read(|tx| {
            Ok(atoll_social::overview(
                tx,
                network,
                host.peer,
                Timestamp::now(),
            )?)
        })
        .unwrap();
    assert!(other.friends.is_empty() && other.incoming.is_empty());
}
