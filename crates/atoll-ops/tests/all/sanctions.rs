//! Exercise the registry transaction including failure and retry after staging.
#![cfg(test)]

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use atoll_moderation::{
    decisions::{NetworkPolicy, RoleLimits, configure},
    edge::EdgeCache,
    feed::Feed,
};
use atoll_ops::{
    AuditEvent, AuditSink, Authority, Call, Context, Mode, Plan, Principal, PrincipalKind,
    Registry, WriteServices, social::PlayerReferences,
};
use atoll_store::{ReadTransaction, Storage, Store, WriteTx};
use atoll_types::{
    AccountId, ApiError, ErrorCode, NetworkId, Timestamp, TokenId,
    moderation::{Check, CheckContext, Explanation},
    players::{PlayerRef, SessionEpoch},
};
use serde_json::{Value, json};

struct Staff;
impl Authority for Staff {
    fn check(&self, _: &Principal, _: &str, _: Option<&WriteTx>) -> Result<(), ApiError> {
        Ok(())
    }
}

struct Audit {
    fail: bool,
}
impl AuditSink for Audit {
    fn record(&self, _: &mut WriteTx, event: &AuditEvent<'_>) -> Result<(), ApiError> {
        assert!(event.approved_by.is_some());
        if self.fail {
            return Err(ApiError::new(ErrorCode::Unavailable, "Audit failed"));
        }
        Ok(())
    }
}

struct Host {
    registry: Registry,
    store: Store,
    network: NetworkId,
    policy: NetworkPolicy,
    issuer: Context,
    reviewer: Context,
    limited: Context,
    _dir: tempfile::TempDir,
}

impl Host {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let network = NetworkId::generate();
        let mut policy = NetworkPolicy::default();
        let mut staff = |permanent| {
            let id = AccountId::generate();
            policy.staff.insert(id, RoleLimits::network(1, 3600));
            let mut grants = vec!["moderation.read", "moderation.sanction", "plans.approve"];
            if permanent {
                grants.push("moderation.permanent");
            }
            let mut principal = Principal::new(id.to_string(), grants).authenticated(
                PrincipalKind::Staff,
                TokenId::generate(),
                Staff,
            );
            principal.scope = format!("network:{network}");
            Context::new(principal)
                .with_service(WriteServices::new(store.clone(), Audit { fail: false }))
        };
        let issuer = staff(true);
        let reviewer = staff(true);
        let limited = staff(false);
        store
            .write(|tx| Ok(configure(tx, network, &policy, 0)?))
            .unwrap();
        Self {
            registry: Registry::standard().unwrap(),
            store,
            network,
            policy,
            issuer,
            reviewer,
            limited,
            _dir: dir,
        }
    }

    async fn proposal(
        &self,
        ctx: &Context,
        op: &str,
        input: Value,
    ) -> Result<(Plan, Call), ApiError> {
        let request = Call {
            mode: Mode::Plan,
            input: input.clone(),
            plan_id: None,
        };
        let plan: Plan =
            serde_json::from_value(self.registry.dispatch(&ctx.fresh(), op, request).await?)
                .unwrap();
        let apply = Call {
            mode: Mode::Apply,
            input,
            plan_id: Some(plan.plan_id),
        };
        Ok((plan, apply))
    }

    async fn read(&self, op: &str, input: Value) -> Value {
        self.registry
            .dispatch(
                &self.issuer.fresh(),
                op,
                Call {
                    input,
                    ..Call::default()
                },
            )
            .await
            .unwrap()
    }
}

// The case a staff member opened about the player, joined on repeat calls.
fn issue(host: &Host, player: PlayerRef, revision: u64, kind: Value) -> Value {
    let staff = host.issuer.principal.id.parse().unwrap();
    let filed = host
        .store
        .write(|tx| {
            Ok(atoll_moderation::cases::open(
                tx,
                host.network,
                staff,
                player,
                "Rule violation".into(),
                &[],
                Timestamp::now(),
            )?)
        })
        .unwrap();
    json!({"subject":player,"expected_revision":revision,"kind":kind,
        "scope":"network","case_id":filed.case_id, "starts_at":Timestamp::now(),
        "explanation":Explanation::plain("Review the rules"), "reason":"Rule violation"})
}

#[tokio::test]
async fn permanent_grant_binds_both_parties_and_audit_failure_rolls_back_the_whole_plan() {
    let host = Host::new();
    let player = PlayerRef::generate();
    let input = issue(&host, player, 0, json!("ban"));
    let feed = Feed::new(host.store.clone(), host.network);
    let name = "sanction.issue";
    assert!(
        matches!(host.proposal(&host.limited, name, input.clone()).await, Err(e) if e.code == ErrorCode::Forbidden)
    );
    let (plan, call) = host
        .proposal(&host.issuer, name, input.clone())
        .await
        .unwrap();
    let stale = host
        .proposal(&host.issuer, name, input.clone())
        .await
        .unwrap();
    let unqualified = host
        .issuer
        .fresh()
        .with_approval(&plan, &host.limited.principal);
    assert_eq!(
        host.registry
            .dispatch(&unqualified, name, call.clone())
            .await
            .unwrap_err()
            .code,
        ErrorCode::Forbidden
    );
    let confirmed = host
        .issuer
        .fresh()
        .with_approval(&plan, &host.issuer.principal);
    let failed = confirmed
        .clone()
        .with_service(WriteServices::new(host.store.clone(), Audit { fail: true }));
    let before = host.store.read(ReadTransaction::outbox_tail).unwrap();
    assert_eq!(
        host.registry
            .dispatch(&failed, name, call.clone())
            .await
            .unwrap_err()
            .code,
        ErrorCode::Unavailable
    );
    assert_eq!(
        host.store.read(ReadTransaction::outbox_tail).unwrap(),
        before
    );
    assert_eq!(feed.snapshot().unwrap().head, 0);
    assert_eq!(
        host.read("sanction.list", json!({"subject":player})).await["subject_revision"],
        0
    );
    let result = host
        .registry
        .dispatch(&confirmed, name, call)
        .await
        .unwrap();
    assert_eq!(result["revision"], 1);
    let ctx = host
        .issuer
        .fresh()
        .with_approval(&stale.0, &host.issuer.principal);
    assert_eq!(
        host.registry
            .dispatch(&ctx, name, stale.1)
            .await
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    );
    let query = json!({"case_id":input["case_id"],"issuer":host.issuer.principal.id});
    assert_eq!(
        host.read("sanction.search", query).await["items"][0]["original"]["id"],
        result["id"]
    );
    let context = CheckContext::new(player, Check::Fallback);
    let preview = host
        .read("sanction.preview", json!({"context":context}))
        .await;
    assert_eq!(preview["allowed"], false);
    let expiry = Timestamp::now()
        .checked_add(Duration::from_secs(60))
        .unwrap();
    let input = json!({"subject":player, "expected_revision":1, "id":result["id"], "reason":"Review", "expires_at":expiry});
    let (plan, call) = host
        .proposal(&host.issuer, "sanction.reduce", input)
        .await
        .unwrap();
    let invalid = host
        .issuer
        .fresh()
        .with_approval(&plan, &host.issuer.principal);
    assert_eq!(
        host.registry
            .dispatch(&invalid, "sanction.reduce", call.clone())
            .await
            .unwrap_err()
            .code,
        ErrorCode::Forbidden
    );
    let valid = host
        .issuer
        .fresh()
        .with_approval(&plan, &host.reviewer.principal);
    host.registry
        .dispatch(&valid, "sanction.reduce", call)
        .await
        .unwrap();
    let history = host
        .read("sanction.explain", json!({"id":result["id"]}))
        .await;
    assert_eq!(history["subject_revision"], 2);
    assert!(history["sanction"]["original"]["expires_at"].is_null());
    assert_eq!(history["current"]["expires_at"], json!(expiry));
    let preview = host
        .read("sanction.preview", json!({"context":context,"at":expiry}))
        .await;
    assert_eq!(preview["allowed"], true);
    assert_eq!(feed.deltas(0).unwrap().changes.len(), 2);
}

#[tokio::test]
async fn confirmed_actions_reach_the_edge_and_changed_policy_invalidates_a_plan() {
    let host = Host::new();
    let feed = Feed::new(host.store.clone(), host.network);
    let dir = tempfile::tempdir().unwrap();
    let mut edge = EdgeCache::open(
        Store::open(dir.path()).unwrap(),
        host.network,
        Duration::from_secs(30),
    )
    .unwrap();
    edge.reconcile(&feed).unwrap();
    let player = PlayerRef::generate();
    let epoch = SessionEpoch::generate();
    let name = "sanction.issue";
    let input = issue(&host, player, 0, json!("warn"));
    let (plan, call) = host.proposal(&host.issuer, name, input).await.unwrap();
    let ctx = host
        .issuer
        .fresh()
        .with_approval(&plan, &host.issuer.principal);
    host.store
        .write(|tx| Ok(configure(tx, host.network, &host.policy, 1)?))
        .unwrap();
    assert_eq!(
        host.registry
            .dispatch(&ctx, name, call)
            .await
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    );
    let actions = [
        json!("warn"),
        json!({"kick":{"epoch":epoch}}),
        json!({"mute":{"channels":["party"]}}),
    ];
    for (revision, kind) in (0..).zip(actions) {
        let input = issue(&host, player, revision, kind);
        let (plan, call) = host.proposal(&host.issuer, name, input).await.unwrap();
        let ctx = host
            .issuer
            .fresh()
            .with_approval(&plan, &host.issuer.principal);
        host.registry.dispatch(&ctx, name, call).await.unwrap();
        edge.apply(feed.deltas(edge.cursor()).unwrap()).unwrap();
    }
    let mut live = CheckContext::new(player, Check::Live);
    live.epoch = Some(epoch);
    let decision = edge.check(&live, Timestamp::now()).unwrap().policy;
    assert!(!decision.allowed);
    assert_eq!(decision.effects.len(), 3);
    live.epoch = Some(SessionEpoch::generate());
    assert!(edge.check(&live, Timestamp::now()).unwrap().policy.allowed);
    live.check = Check::Chat {
        channel: "party".into(),
    };
    assert!(!edge.check(&live, Timestamp::now()).unwrap().policy.allowed);
}

impl Host {
    async fn confirm(&self, op: &str, input: Value, reviewer: &Context) -> Result<Value, ApiError> {
        let (plan, call) = self.proposal(&self.issuer, op, input).await?;
        self.commit(op, &plan, call, reviewer).await
    }

    async fn commit(
        &self,
        op: &str,
        plan: &Plan,
        call: Call,
        reviewer: &Context,
    ) -> Result<Value, ApiError> {
        let ctx = self.issuer.fresh().with_approval(plan, &reviewer.principal);
        self.registry.dispatch(&ctx, op, call).await
    }
}

fn lasting(host: &Host, player: PlayerRef, revision: u64, seconds: Value) -> Value {
    let mut input = issue(host, player, revision, json!("ban"));
    input.as_object_mut().unwrap().remove("starts_at");
    input["duration_seconds"] = seconds;
    input
}

fn time(value: &Value) -> Timestamp {
    serde_json::from_value(value.clone()).unwrap()
}

#[tokio::test]
async fn a_length_counts_from_the_confirmation_and_not_from_the_plan() {
    let host = Host::new();
    let player = PlayerRef::generate();
    let name = "sanction.issue";
    let input = lasting(&host, player, 0, json!(600));
    let (plan, call) = host
        .proposal(&host.issuer, name, input.clone())
        .await
        .unwrap();
    assert_eq!(plan.impact.changes["proposal"]["duration_seconds"], 600);
    assert!(plan.impact.changes["proposal"]["starts_at"].is_null());

    let confirmed = Timestamp::now();
    let receipt = host.commit(name, &plan, call, &host.issuer).await.unwrap();
    let explain = json!({"id":receipt["id"]});
    let record = host.read("sanction.explain", explain.clone()).await;
    let original = &record["sanction"]["original"];
    let start = time(&original["starts_at"]);
    assert!(start >= confirmed);
    assert_eq!(
        time(&original["expires_at"]),
        start.checked_add(Duration::from_secs(600)).unwrap()
    );

    let context = CheckContext::new(player, Check::Fallback);
    for (seconds, allowed) in [(30, false), (700, true)] {
        let later = json!({"context":context, "duration_seconds":seconds});
        assert_eq!(
            host.read("sanction.preview", later).await["allowed"],
            allowed
        );
    }

    let shorter = json!({"subject":player, "expected_revision":1, "id":receipt["id"],
        "reason":"Review", "duration_seconds":60});
    let before = Timestamp::now();
    host.confirm("sanction.reduce", shorter, &host.reviewer)
        .await
        .unwrap();
    let current = &host.read("sanction.explain", explain).await["current"];
    let left = time(&current["expires_at"]).duration_since(before).unwrap();
    assert!((60..90).contains(&left.as_secs()), "{left:?}");
}

#[tokio::test]
async fn no_end_and_an_end_after_ten_years_need_the_permanent_grant_from_both() {
    const DAY: u64 = 24 * 60 * 60;
    let mut host = Host::new();
    for limits in host.policy.staff.values_mut() {
        limits.max_duration_secs = u64::MAX;
    }
    host.store
        .write(|tx| Ok(configure(tx, host.network, &host.policy, 1)?))
        .unwrap();
    let name = "sanction.issue";
    for length in [json!(null), json!(200 * 365 * DAY), json!(3660 * DAY)] {
        let player = PlayerRef::generate();
        let input = lasting(&host, player, 0, length);
        let refused = host.proposal(&host.limited, name, input.clone()).await;
        assert_eq!(refused.unwrap_err().code, ErrorCode::Forbidden);
        let (plan, call) = host.proposal(&host.issuer, name, input).await.unwrap();
        let reviewed = host
            .issuer
            .fresh()
            .with_approval(&plan, &host.limited.principal);
        let refused = host.registry.dispatch(&reviewed, name, call.clone()).await;
        assert_eq!(refused.unwrap_err().code, ErrorCode::Forbidden);
        host.commit(name, &plan, call, &host.issuer).await.unwrap();
    }
    let years = lasting(&host, PlayerRef::generate(), 0, json!(9 * 365 * DAY));
    host.proposal(&host.limited, name, years).await.unwrap();
}

#[tokio::test]
async fn a_length_is_explicit_and_never_mixed_with_fixed_times() {
    let host = Host::new();
    let player = PlayerRef::generate();
    let permanent = lasting(&host, player, 0, json!(null));
    let receipt = host
        .confirm("sanction.issue", permanent, &host.issuer)
        .await
        .unwrap();
    let record = host
        .read("sanction.explain", json!({"id":receipt["id"]}))
        .await;
    assert!(record["sanction"]["original"]["expires_at"].is_null());

    let now = Timestamp::now();
    let mut forgotten = lasting(&host, player, 1, json!(1));
    forgotten
        .as_object_mut()
        .unwrap()
        .remove("duration_seconds");
    let mut both = lasting(&host, player, 1, json!(600));
    both["starts_at"] = json!(now);
    let mut end_only = forgotten.clone();
    end_only["expires_at"] = json!(now.checked_add(Duration::from_secs(60)).unwrap());
    let zero = lasting(&host, player, 1, json!(0));
    let beyond = lasting(&host, player, 1, json!(u64::MAX));
    for (input, says) in [
        (forgotten, "or null for no end"),
        (both, "leave out starts_at"),
        (end_only, "fixed start"),
        (zero, "at least one second"),
        (beyond, "Supply a shorter one"),
    ] {
        let error = host
            .proposal(&host.issuer, "sanction.issue", input)
            .await
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput);
        assert!(error.message.contains(says), "{}", error.message);
    }
    let unclear = json!({"subject":player, "expected_revision":1, "id":receipt["id"],
        "reason":"Review"});
    let error = host
        .proposal(&host.issuer, "sanction.reduce", unclear)
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);

    // A warning happens once and has no length to forget.
    let mut warning = issue(&host, player, 1, json!("warn"));
    warning.as_object_mut().unwrap().remove("starts_at");
    host.confirm("sanction.issue", warning, &host.issuer)
        .await
        .unwrap();
}

/// One connection: the session it has now and the one before.
struct Connection(Mutex<(Option<SessionEpoch>, SessionEpoch)>);

impl PlayerReferences for Connection {
    fn known(&self, _: NetworkId, _: PlayerRef) -> Result<bool, ApiError> {
        Ok(true)
    }
    fn live_session(
        &self,
        _: NetworkId,
        _: PlayerRef,
        epoch: SessionEpoch,
    ) -> Result<Option<SessionEpoch>, ApiError> {
        let (now, before) = *self.0.lock().unwrap();
        Ok(now.filter(|now| *now == epoch || before == epoch))
    }
    fn names(&self, _: NetworkId, _: PlayerRef) -> Result<Option<Vec<String>>, ApiError> {
        Ok(None)
    }
}

#[tokio::test]
async fn a_kick_follows_the_player_to_another_server_and_is_refused_once_they_left() {
    let mut host = Host::new();
    let player = PlayerRef::generate();
    let first = SessionEpoch::generate();
    let connection = Arc::new(Connection(Mutex::new((Some(first), first))));
    let service: Arc<dyn PlayerReferences> = connection.clone();
    host.issuer = host.issuer.clone().with_service(service);
    let mut kick = issue(&host, player, 0, json!({"kick":{"epoch":first}}));
    kick.as_object_mut().unwrap().remove("starts_at");
    let (plan, call) = host
        .proposal(&host.issuer, "sanction.issue", kick.clone())
        .await
        .unwrap();

    let second = SessionEpoch::generate();
    *connection.0.lock().unwrap() = (Some(second), first);
    let receipt = host
        .commit("sanction.issue", &plan, call, &host.issuer)
        .await
        .unwrap();
    let record = host
        .read("sanction.explain", json!({"id":receipt["id"]}))
        .await;
    assert_eq!(
        record["sanction"]["original"]["kind"]["kick"]["epoch"],
        json!(second)
    );

    *connection.0.lock().unwrap() = (None, second);
    kick["expected_revision"] = json!(1);
    let error = host
        .proposal(&host.issuer, "sanction.issue", kick)
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);
}
