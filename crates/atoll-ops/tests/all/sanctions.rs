//! Exercise the registry transaction including failure and retry after staging.
#![cfg(test)]

use std::time::Duration;

use atoll_moderation::{
    decisions::{NetworkPolicy, RoleLimits, configure},
    edge::EdgeCache,
    feed::Feed,
};
use atoll_ops::{
    AuditEvent, AuditSink, Authority, Call, Context, Mode, Plan, Principal, PrincipalKind,
    Registry, WriteServices,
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
