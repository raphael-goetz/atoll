//! Case operations: revision-pinned plans, exactly one concurrent claim and duty checks.
#![cfg(test)]

use atoll_moderation::cases::{self, Filing, Reporter, Status};
use atoll_ops::{
    AuditEvent, AuditSink, Authority, Call, Context, Mode, Plan, Principal, PrincipalKind,
    Registry, WriteServices, audit::AuditRow,
};
use atoll_store::{Storage, Store, WriteTx};
use atoll_types::{
    AccountId, ApiError, CaseId, ErrorCode, NetworkId, Timestamp, TokenId, players::PlayerRef,
};
use serde_json::{Value, json};

struct Staff;
impl Authority for Staff {
    fn check(&self, _: &Principal, _: &str, _: Option<&WriteTx>) -> Result<(), ApiError> {
        Ok(())
    }
}

struct Audit;
impl AuditSink for Audit {
    fn record(&self, _: &mut WriteTx, _: &AuditEvent<'_>) -> Result<(), ApiError> {
        Ok(())
    }
    fn access(&self, _: &mut WriteTx, _: AuditRow) -> Result<(), ApiError> {
        Ok(())
    }
}

fn staff(store: &Store, network: NetworkId, grants: &[&str]) -> Context {
    let mut principal = Principal::new(AccountId::generate().to_string(), grants.iter().copied())
        .authenticated(PrincipalKind::Staff, TokenId::generate(), Staff);
    principal.scope = format!("network:{network}");
    Context::new(principal).with_service(WriteServices::new(store.clone(), Audit))
}

async fn plan(
    registry: &Registry,
    ctx: &Context,
    name: &str,
    input: Value,
) -> Result<Call, ApiError> {
    let mut call = Call {
        input,
        mode: Mode::Plan,
        plan_id: None,
    };
    let plan: Plan =
        serde_json::from_value(registry.dispatch(&ctx.fresh(), name, call.clone()).await?)
            .map_err(|_| ApiError::new(ErrorCode::Internal, "bad plan"))?;
    call.mode = Mode::Apply;
    call.plan_id = Some(plan.plan_id);
    Ok(call)
}

#[tokio::test]
async fn two_planned_claims_leave_one_owner_and_other_duties_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let registry = Registry::standard().unwrap();
    let network = NetworkId::generate();
    let filed = store
        .write(|tx| {
            Ok(cases::report(
                tx,
                network,
                Filing {
                    statement: CaseId::generate(),
                    reporter: Reporter::Player(PlayerRef::generate()),
                    subject: PlayerRef::generate(),
                    reason: "griefing".into(),
                    evidence: vec![],
                    at: Timestamp::now(),
                },
            )?)
        })
        .unwrap();
    let first = staff(&store, network, &["moderation.read"]);
    let second = staff(&store, network, &["moderation.read", "moderation.sanction"]);
    let claim = json!({"id": filed.case_id, "expected_revision": 1, "change": "claim"});
    let a = plan(&registry, &first, "moderation.case.claim", claim.clone())
        .await
        .unwrap();
    let b = plan(&registry, &second, "moderation.case.claim", claim.clone())
        .await
        .unwrap();
    let (one, two) = (first.fresh(), second.fresh());
    let (x, y) = tokio::join!(
        registry.dispatch(&one, "moderation.case.claim", a),
        registry.dispatch(&two, "moderation.case.claim", b),
    );
    let winners = [&x, &y].iter().filter(|r| r.is_ok()).count();
    assert_eq!(winners, 1);
    let loser = [x, y].into_iter().find_map(Result::err).unwrap();
    assert_eq!(loser.code, ErrorCode::Conflict);

    let case = store
        .read(|tx| Ok(cases::get(tx, network, filed.case_id)?))
        .unwrap();
    assert_eq!(case.status, Status::Claimed);
    assert_eq!(case.revision, 2);

    // A refreshed loser plans against the current revision and still loses.
    let refreshed = json!({"id": filed.case_id, "expected_revision": 2, "change": "claim"});
    let owner = case.assignee.unwrap().to_string();
    let (winner, other) = if first.principal.id == owner {
        (&first, &second)
    } else {
        (&second, &first)
    };
    let retry = plan(&registry, other, "moderation.case.claim", refreshed)
        .await
        .unwrap();
    let error = registry
        .dispatch(&other.fresh(), "moderation.case.claim", retry)
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);

    // Support staff and players cannot read or claim cases.
    let support = staff(&store, network, &["support.read", "support.respond"]);
    let lookup = Call {
        input: json!({"id": filed.case_id}),
        ..Call::default()
    };
    for (name, call) in [
        ("moderation.case.get", lookup.clone()),
        (
            "moderation.case.claim",
            Call {
                input: claim.clone(),
                mode: Mode::Plan,
                plan_id: None,
            },
        ),
    ] {
        let error = registry
            .dispatch(&support.fresh(), name, call)
            .await
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::Forbidden, "{name}");
    }

    // Resolution needs the sanction duty and the claim.
    let resolve = json!({
        "id": filed.case_id, "expected_revision": 2,
        "change": {"resolve": {"resolution": "no_action", "note": "Reviewed"}}
    });
    if winner.principal.allows("moderation.sanction") {
        let call = plan(&registry, winner, "moderation.case.resolve", resolve)
            .await
            .unwrap();
        registry
            .dispatch(&winner.fresh(), "moderation.case.resolve", call)
            .await
            .unwrap();
    } else {
        let error = plan(
            &registry,
            winner,
            "moderation.case.resolve",
            resolve.clone(),
        )
        .await
        .unwrap_err();
        assert_eq!(error.code, ErrorCode::Forbidden);
        let call = plan(&registry, other, "moderation.case.resolve", resolve)
            .await
            .unwrap();
        let error = registry
            .dispatch(&other.fresh(), "moderation.case.resolve", call)
            .await
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::Forbidden);
    }
    let view = registry
        .dispatch(&second.fresh(), "moderation.case.get", lookup)
        .await
        .unwrap();
    assert_eq!(view["withheld"], false);
    let kinds: Vec<_> = view["case"]["timeline"]
        .as_array()
        .unwrap()
        .iter()
        .map(|event| {
            event["kind"]
                .as_object()
                .unwrap()
                .keys()
                .next()
                .unwrap()
                .clone()
        })
        .collect();
    assert_eq!(kinds[..2], ["reported".to_owned(), "claimed".to_owned()]);
}
