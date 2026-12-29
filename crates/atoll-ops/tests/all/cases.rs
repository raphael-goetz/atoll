//! Case operations: revision-pinned plans, exactly one concurrent claim and duty checks.
#![cfg(test)]

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use atoll_chat::{Audience, Enforcement, Pipeline, Preference};
use atoll_moderation::cases::{self, Filing, Reporter, Status};
use atoll_ops::{
    AuditEvent, AuditSink, Authority, Call, Context, Mode, Plan, Principal, PrincipalKind,
    RecentReads, Registry, WriteServices,
    audit::{AuditRow, Outcome},
};
use atoll_store::{Storage, Store, WriteTx};
use atoll_types::{
    AccountId, ApiError, CaseId, ErrorCode, NetworkId, Timestamp, TokenId,
    chat::{Configuration, Message, Origin, Route},
    moderation::{Check, CheckContext},
    players::PlayerRef,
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
    fn record(&self, _: &mut WriteTx, event: &AuditEvent<'_>) -> Result<(), ApiError> {
        assert_eq!(event.target.len(), 64);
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
    Ok(proposal(registry, ctx, name, input).await?.1)
}

async fn proposal(
    registry: &Registry,
    ctx: &Context,
    name: &str,
    input: Value,
) -> Result<(Plan, Call), ApiError> {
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
    Ok((plan, call))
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
    let first = staff(&store, network, &["moderation.read", "moderation.sanction"]);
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
    let operation = "moderation.case.resolve";
    for grant in ["moderation.read", "moderation.sanction"] {
        let restricted = staff(&store, network, &[grant]);
        let error = plan(&registry, &restricted, operation, resolve.clone())
            .await
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::Forbidden);
    }
    for actor in [other, winner] {
        let (proposal, call) = proposal(&registry, actor, operation, resolve.clone())
            .await
            .unwrap();
        let unconfirmed = registry
            .dispatch(&actor.fresh(), operation, call.clone())
            .await
            .unwrap_err();
        assert_eq!(unconfirmed.code, ErrorCode::Forbidden);
        let approved = actor.fresh().with_approval(&proposal, &actor.principal);
        let result = registry.dispatch(&approved, operation, call).await;
        if actor.principal.id == owner {
            assert_eq!(result.unwrap()["case"]["status"], "resolved");
        } else {
            assert_eq!(result.unwrap_err().code, ErrorCode::Forbidden);
        }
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

struct Link;

impl Authority for Link {
    fn policy_revision(&self) -> String {
        "link-v1/test".into()
    }
    fn check(&self, _: &Principal, _: &str, _: Option<&WriteTx>) -> Result<(), ApiError> {
        Ok(())
    }
}

struct Room(PlayerRef);

impl Audience for Room {
    fn candidates(&self, _: &Route) -> &[PlayerRef] {
        std::slice::from_ref(&self.0)
    }
    fn reply_target(&self, _: PlayerRef) -> Option<PlayerRef> {
        None
    }
    fn member(&self, _: PlayerRef, _: &Route) -> bool {
        true
    }
    fn muted(&self, _: PlayerRef, _: &Route) -> bool {
        false
    }
    fn blocked(&self, _: PlayerRef, _: PlayerRef) -> bool {
        false
    }
    fn visible(&self, _: PlayerRef, _: PlayerRef) -> bool {
        true
    }
    fn preference(&self, _: PlayerRef, _: &Route) -> Preference {
        Preference::Receive
    }
}

struct RejectAudit;

impl AuditSink for RejectAudit {
    fn record(&self, _: &mut WriteTx, _: &AuditEvent<'_>) -> Result<(), ApiError> {
        Err(ApiError::new(ErrorCode::Unavailable, "Audit failed"))
    }
    fn access(&self, _: &mut WriteTx, _: AuditRow) -> Result<(), ApiError> {
        Ok(())
    }
}

#[tokio::test]
async fn linked_reports_preserve_delivered_sources_and_only_evidence_readers_see_them() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let registry = Registry::standard().unwrap();
    let network = NetworkId::generate();
    let subject = PlayerRef::generate();
    let reporter = PlayerRef::generate();
    let now = Timestamp::now();
    let mut pipeline = Pipeline::new(network, Configuration::default()).unwrap();
    let mut send = |sender, recipient, text: &str| {
        let message = Message {
            sender,
            route: Route::Public,
            raw: text.into(),
            origin: Origin::Unsigned,
            client_timestamp: None,
        };
        pipeline
            .dispatch(
                &message,
                &CheckContext::new(sender, Check::Help),
                Enforcement::Snapshot(&[]),
                &Room(recipient),
                now,
                |_| true,
            )
            .record
            .id
    };
    let source = send(subject, reporter, "synthetic source");
    let unseen = send(subject, PlayerRef::generate(), "unseen source");
    let another = PlayerRef::generate();
    let unrelated = send(another, reporter, "unrelated source");
    let mut principal = Principal::new(reporter.to_string(), ["social.write"]).authenticated(
        PrincipalKind::Local,
        TokenId::generate(),
        Link,
    );
    principal.scope = format!("network:{network}");
    let linked = Context::new(principal)
        .with_service(WriteServices::new(store.clone(), Audit))
        .with_service(pipeline.history());
    let name = "moderation.case.report";
    let input =
        json!({"subject": subject, "reason": "abuse", "messages": [source, unseen, unrelated]});
    let unlinked = staff(&store, network, &["social.write"]);
    assert_eq!(
        plan(&registry, &unlinked, name, input.clone())
            .await
            .unwrap_err()
            .code,
        ErrorCode::Forbidden
    );
    let call = plan(&registry, &linked, name, input).await.unwrap();
    let failed = linked
        .fresh()
        .with_service(WriteServices::new(store.clone(), RejectAudit));
    assert_eq!(
        registry
            .dispatch(&failed, name, call.clone())
            .await
            .unwrap_err()
            .code,
        ErrorCode::Unavailable
    );
    assert!(
        store
            .read(|tx| Ok(cases::list(tx, network, None, 1)?))
            .unwrap()
            .is_empty()
    );
    let filed = registry
        .dispatch(&linked.fresh(), name, call)
        .await
        .unwrap();
    assert_eq!(filed["evidence"], "preserved");
    assert!(!filed.to_string().contains("synthetic source"));
    let case = &filed["case_id"];
    // A profile report without selected ids preserves recent visible context.
    let recent = json!({"subject": another, "reason": "separate incident"});
    let call = plan(&registry, &linked, name, recent).await.unwrap();
    let automatic = registry
        .dispatch(&linked.fresh(), name, call)
        .await
        .unwrap();
    assert_ne!(automatic["case_id"], *case);
    assert_eq!(automatic["evidence"], "preserved");
    let history = pipeline.history();
    history
        .expire(now.checked_add(Duration::from_secs(901)).unwrap())
        .unwrap();
    let lookup = Call {
        input: json!({"id": case}),
        ..Call::default()
    };
    let reviewer = staff(&store, network, &["moderation.read", "moderation.evidence"]);
    let read = "moderation.case.get";
    let full = registry
        .dispatch(&reviewer.fresh(), read, lookup.clone())
        .await
        .unwrap();
    assert_eq!(full["intact"], json!([true]));
    assert_eq!(full["case"]["evidence"][0]["case_id"], *case);
    assert!(full.to_string().contains("synthetic source"));
    assert!(!full.to_string().contains("unseen source"));
    assert!(!full.to_string().contains("unrelated source"));
    let reader = staff(&store, network, &["moderation.read"]);
    let restricted = registry.dispatch(&reader, read, lookup).await.unwrap();
    let list = Call {
        input: json!({"limit": 2}),
        ..Call::default()
    };
    let listed = registry
        .dispatch(&reviewer.fresh(), "moderation.case.list", list)
        .await
        .unwrap();
    let claim = json!({"id": case, "expected_revision": 2, "change": "claim"});
    let call = plan(&registry, &reviewer, "moderation.case.claim", claim)
        .await
        .unwrap();
    let receipt = registry
        .dispatch(&reviewer.fresh(), "moderation.case.claim", call)
        .await
        .unwrap();
    let listed_case = listed
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["case"]["id"] == *case)
        .unwrap();
    for redacted in [&restricted, listed_case, &receipt] {
        assert_eq!(redacted["withheld"], true);
        assert_eq!(redacted["intact"], json!([]));
        assert_eq!(redacted["case"]["evidence"], json!([]));
        assert!(!redacted.to_string().contains(&source.to_string()));
        assert!(!redacted.to_string().contains("synthetic source"));
    }
    let expired = json!({"subject": subject, "reason": "new incident", "messages": [source]});
    let call = plan(&registry, &linked, name, expired).await.unwrap();
    let filed = registry
        .dispatch(&linked.fresh(), name, call)
        .await
        .unwrap();
    assert_eq!(filed["evidence"], "unavailable");
    assert_eq!(filed["case_id"], *case);
}

#[tokio::test]
async fn inbox_filters_mine_and_orders_by_wait_before_limiting() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let registry = Registry::standard().unwrap();
    let network = NetworkId::generate();
    let first = staff(&store, network, &["moderation.read"]);
    let second = staff(&store, network, &["moderation.read"]);
    let now = Timestamp::now();
    let assigned = |owner: &Context, seconds| {
        let actor = owner.principal.id.parse().unwrap();
        let at = now.checked_sub(Duration::from_secs(seconds)).unwrap();
        store
            .write(|tx| {
                let filed = cases::report(
                    tx,
                    network,
                    Filing {
                        statement: CaseId::generate(),
                        reporter: Reporter::Player(PlayerRef::generate()),
                        subject: PlayerRef::generate(),
                        reason: "Chat".into(),
                        evidence: vec![],
                        at,
                    },
                )?;
                cases::edit(
                    tx,
                    network,
                    filed.case_id,
                    1,
                    actor,
                    cases::Edit::Claim,
                    now,
                )?;
                Ok(filed.case_id)
            })
            .unwrap()
    };
    let oldest = assigned(&second, 90);
    let mine = assigned(&first, 60);
    let newest = assigned(&second, 30);
    let list = |input| Call {
        input,
        ..Call::default()
    };
    let name = "moderation.case.list";
    for (input, expected) in [
        (json!({"limit":1}), newest),
        (json!({"limit":1,"oldest_first":true}), oldest),
        (json!({"limit":1,"mine":true}), mine),
        (
            json!({"limit":1,"mine":true,"oldest_first":true,"status":"claimed"}),
            mine,
        ),
    ] {
        let result = registry
            .dispatch(&first.fresh(), name, list(input))
            .await
            .unwrap();
        assert_eq!(result.as_array().unwrap().len(), 1);
        assert_eq!(result[0]["case"]["id"], json!(expected));
    }
    let empty = registry
        .dispatch(
            &first.fresh(),
            name,
            list(json!({"limit":10,"mine":true,"status":"open"})),
        )
        .await
        .unwrap();
    assert_eq!(empty, json!([]));
}

#[tokio::test]
async fn cases_of_one_person_are_found_behind_any_number_of_others() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let registry = Registry::standard().unwrap();
    let network = NetworkId::generate();
    let reader = staff(&store, network, &["moderation.read"]);
    let actor = reader.principal.id.parse().unwrap();
    let person = PlayerRef::generate();
    let now = Timestamp::now();
    let open = |network, subject, seconds| {
        let at = now.checked_sub(Duration::from_secs(seconds)).unwrap();
        store
            .write(|tx| {
                Ok(cases::open(
                    tx,
                    network,
                    actor,
                    subject,
                    "Chat".into(),
                    &[],
                    at,
                )?)
            })
            .unwrap()
            .case_id
    };
    let closed = open(network, person, 500);
    store
        .write(|tx| {
            for (revision, edit) in [
                (1, cases::Edit::Claim),
                (
                    2,
                    cases::Edit::Resolve(cases::Resolution::NoAction, "Talked".into()),
                ),
            ] {
                cases::edit(tx, network, closed, revision, actor, edit, now)?;
            }
            Ok(())
        })
        .unwrap();
    let waiting = open(network, person, 400);
    open(NetworkId::generate(), person, 300);
    for _ in 0..5 {
        open(network, PlayerRef::generate(), 10);
    }
    let ids = async |input| {
        let call = Call {
            input,
            ..Call::default()
        };
        let rows = registry
            .dispatch(&reader.fresh(), "moderation.case.list", call)
            .await
            .unwrap();
        rows.as_array()
            .unwrap()
            .iter()
            .map(|row| row["case"]["id"].clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        ids(json!({"limit":2, "subject":person})).await,
        [json!(waiting), json!(closed)]
    );
    assert_eq!(
        ids(json!({"limit":1, "subject":person, "status":"open"})).await,
        [json!(waiting)]
    );
    assert!(
        ids(json!({"limit":9, "subject":PlayerRef::generate()}))
            .await
            .is_empty()
    );
}

#[derive(Default)]
struct Rows(Arc<Mutex<Vec<AuditRow>>>);
impl AuditSink for Rows {
    fn record(&self, _: &mut WriteTx, _: &AuditEvent<'_>) -> Result<(), ApiError> {
        Ok(())
    }
    fn access(&self, _: &mut WriteTx, row: AuditRow) -> Result<(), ApiError> {
        self.0.lock().unwrap().push(row);
        Ok(())
    }
}

struct Revocable(Arc<AtomicBool>);
impl Authority for Revocable {
    fn check(&self, _: &Principal, _: &str, _: Option<&WriteTx>) -> Result<(), ApiError> {
        if self.0.load(Ordering::SeqCst) {
            return Err(ApiError::new(ErrorCode::Forbidden, "Role changed"));
        }
        Ok(())
    }
}

#[tokio::test]
async fn a_repeated_read_is_checked_each_time_and_recorded_once() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let registry = Registry::standard().unwrap();
    let network = NetworkId::generate();
    let revoked = Arc::new(AtomicBool::new(false));
    let rows = Arc::new(Mutex::new(vec![]));
    let recent = Arc::new(RecentReads::default());
    let reader = || {
        let mut principal = Principal::new(AccountId::generate().to_string(), ["moderation.read"])
            .authenticated(
                PrincipalKind::Staff,
                TokenId::generate(),
                Revocable(revoked.clone()),
            );
        principal.scope = format!("network:{network}");
        // Each request builds its own services, as the host does.
        let services =
            WriteServices::new(store.clone(), Rows(rows.clone())).with_recent_reads(recent.clone());
        Context::new(principal).with_service(services)
    };
    let read = async |ctx: &Context, input: Value| {
        let call = Call {
            input,
            ..Call::default()
        };
        registry
            .dispatch(&ctx.fresh(), "moderation.case.list", call)
            .await
    };
    let first = reader();
    let any = json!({"limit":5});
    for _ in 0..4 {
        read(&first, any.clone()).await.unwrap();
    }
    assert_eq!(rows.lock().unwrap().len(), 1);
    // Another subject and another session are other reads.
    let one = json!({"limit":5, "subject":PlayerRef::generate()});
    read(&first, one.clone()).await.unwrap();
    read(&first, one).await.unwrap();
    assert_eq!(rows.lock().unwrap().len(), 2);
    read(&reader(), any.clone()).await.unwrap();
    assert_eq!(rows.lock().unwrap().len(), 3);
    // So is every other filter, also without a subject to name.
    let closed = json!({"limit":5, "status":"resolved"});
    read(&first, closed.clone()).await.unwrap();
    read(&first, closed).await.unwrap();
    assert_eq!(rows.lock().unwrap().len(), 4);

    // A lost right refuses the next read, and each refusal is on record.
    revoked.store(true, Ordering::SeqCst);
    for _ in 0..2 {
        let error = read(&first, any.clone()).await.unwrap_err();
        assert_eq!(error.code, ErrorCode::Forbidden);
    }
    let seen = rows.lock().unwrap();
    assert_eq!(seen.len(), 6);
    assert!(seen[4..].iter().all(|row| row.outcome == Outcome::Denied));
}
