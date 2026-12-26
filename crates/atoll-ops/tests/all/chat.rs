//! Network-scoped chat policy, read authorization and transactional audit.
#![cfg(test)]

use std::time::Duration;

use atoll_chat::{Audience, Enforcement, Pipeline, Preference, evidence::Investigation};
use atoll_ops::{
    AuditEvent, AuditSink, Authority, Call, Context, Mode, Plan, Principal, PrincipalKind,
    Registry, WriteServices,
    audit::{AuditRow, Outcome},
};
use atoll_store::{ReadTransaction, Storage, Store, Table, WriteTransaction, WriteTx};
use atoll_types::{
    AccountId, ApiError, CaseId, ErrorCode, NetworkId, OperationId, Timestamp, TokenId,
    chat::{
        Change, Configuration, Configure, Message, MessageId, Origin, Retention, Route, Window,
        filter::{Action, FilterSet, Matcher, Rule},
    },
    moderation::{Check, CheckContext},
    players::PlayerRef,
};
use serde_json::{Value, json};

const ACCESS: Table<OperationId, AuditRow> = Table::new("test.chat.access", 1);
const UPDATE: &str = "chat.config.update";
const GET: &str = "chat.config.get";
const INVESTIGATE: &str = "chat.evidence.investigate";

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

    fn access(&self, tx: &mut WriteTx, row: AuditRow) -> Result<(), ApiError> {
        if self.fail && row.outcome == Outcome::Success {
            return Err(ApiError::new(ErrorCode::Unavailable, "Audit failed"));
        }
        tx.put(ACCESS, &row.request_id, &row, None)?;
        Ok(())
    }
}

fn staff(store: &Store, network: NetworkId, grant: &str) -> Context {
    let mut principal = Principal::new(AccountId::generate().to_string(), [grant]).authenticated(
        PrincipalKind::Staff,
        TokenId::generate(),
        Staff,
    );
    principal.scope = format!("network:{network}");
    Context::new(principal).with_service(WriteServices::new(store.clone(), Audit { fail: false }))
}

fn audit(store: &Store, ctx: &Context) -> AuditRow {
    store
        .read(|tx| tx.get(ACCESS, &ctx.request_id))
        .unwrap()
        .unwrap()
        .value
}

fn request(input: Value) -> Call {
    Call {
        input,
        ..Call::default()
    }
}

async fn configuration(registry: &Registry, ctx: &Context) -> Configuration {
    let value = registry
        .dispatch(&ctx.fresh(), GET, Call::default())
        .await
        .unwrap();
    serde_json::from_value(value).unwrap()
}

async fn proposal(registry: &Registry, ctx: &Context, input: &Value) -> (Plan, Call) {
    let mut call = request(input.clone());
    call.mode = Mode::Plan;
    let result = registry
        .dispatch(&ctx.fresh(), UPDATE, call.clone())
        .await
        .unwrap();
    let plan: Plan = serde_json::from_value(result).unwrap();
    call.mode = Mode::Apply;
    call.plan_id = Some(plan.plan_id);
    (plan, call)
}

#[tokio::test]
async fn insights_count_only_committed_filter_exceptions_that_change_the_ordered_result() {
    use atoll_store::insights::oversight;
    use atoll_types::insights::Range;

    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let registry = Registry::standard().unwrap();
    let network = NetworkId::generate();
    let ctx = staff(&store, network, "network.write");
    let overrides = || {
        store
            .read(|tx| oversight(tx, network, Range::Hours24, Timestamp::now()))
            .unwrap()
            .filter_overrides
    };
    let block = Rule {
        matcher: Matcher::Pattern("sample".into()),
        action: Action::Hold,
    };
    let allow = Rule {
        matcher: Matcher::Exact("sample exception".into()),
        action: Action::Allow,
    };
    let unrelated = Rule {
        matcher: Matcher::Exact("always allowed".into()),
        action: Action::Allow,
    };
    for (revision, rules, expected) in [
        (0, vec![block.clone()], 0),
        (1, vec![block.clone(), allow.clone(), unrelated.clone()], 0),
        (2, vec![allow.clone(), block.clone(), unrelated], 1),
        (3, vec![allow, block], 1),
        // Removing the restriction gives a default allow, not an exception.
        (4, vec![], 1),
    ] {
        let input = json!(Configure {
            expected_revision: revision,
            change: Change::Filter {
                name: "default".into(),
                rules
            },
        });
        let before = overrides();
        let (plan, call) = proposal(&registry, &ctx, &input).await;
        assert_eq!(overrides(), before);
        let confirmed = ctx.fresh().with_approval(&plan, &ctx.principal);
        if revision == 2 {
            let failed = confirmed
                .clone()
                .with_service(WriteServices::new(store.clone(), Audit { fail: true }));
            assert_eq!(
                registry
                    .dispatch(&failed, UPDATE, call.clone())
                    .await
                    .unwrap_err()
                    .code,
                ErrorCode::Unavailable
            );
            assert_eq!(overrides(), before);
        }
        registry
            .dispatch(&confirmed, UPDATE, call.clone())
            .await
            .unwrap();
        registry.dispatch(&confirmed, UPDATE, call).await.unwrap();
        assert_eq!(overrides(), expected);
    }
}

#[tokio::test]
async fn filter_preview_is_pure_and_publication_is_confirmed_atomic_and_revision_checked() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let registry = Registry::standard().unwrap();
    let ctx = staff(&store, NetworkId::generate(), "network.write");
    let profile = FilterSet {
        name: "default".into(),
        revision: 2,
        rules: vec![Rule {
            matcher: Matcher::Pattern("sample".into()),
            action: Action::Mask,
        }],
    };
    let sample = "private-test-sample";
    let evaluation = request(json!({"profile":profile, "text":sample}));
    assert_eq!(
        registry
            .dispatch(&ctx, "chat.filter.evaluate", evaluation)
            .await
            .unwrap(),
        json!(Action::Mask)
    );
    assert!(
        !serde_json::to_string(&audit(&store, &ctx))
            .unwrap()
            .contains(sample)
    );
    let input = json!(Configure {
        expected_revision: 0,
        change: Change::Filter {
            name: profile.name.clone(),
            rules: profile.rules.clone()
        },
    });
    registry
        .dispatch(&ctx.fresh(), UPDATE, request(input.clone()))
        .await
        .unwrap();
    let (plan, call) = proposal(&registry, &ctx, &input).await;
    let (stale, other) = proposal(&registry, &ctx, &input).await;
    assert!(!plan.impact.approvals.is_empty());
    assert_eq!(
        registry
            .dispatch(&ctx.fresh(), UPDATE, call.clone())
            .await
            .unwrap_err()
            .code,
        ErrorCode::Forbidden
    );
    let confirmed = ctx.fresh().with_approval(&plan, &ctx.principal);
    let failed = confirmed
        .clone()
        .with_service(WriteServices::new(store.clone(), Audit { fail: true }));
    let tail = store.read(ReadTransaction::outbox_tail).unwrap();
    assert_eq!(
        registry
            .dispatch(&failed, UPDATE, call.clone())
            .await
            .unwrap_err()
            .code,
        ErrorCode::Unavailable
    );
    assert_eq!(store.read(ReadTransaction::outbox_tail).unwrap(), tail);
    let before = configuration(&registry, &ctx).await;
    assert_eq!(before.revision, 0);
    assert_eq!(before.filters, Configuration::default().filters);
    let version = request(json!({"name":"default", "revision":2}));
    assert_eq!(
        registry
            .dispatch(&ctx.fresh(), "chat.filter.get", version.clone())
            .await
            .unwrap_err()
            .code,
        ErrorCode::NotFound
    );
    for _ in 0..2 {
        assert_eq!(
            registry
                .dispatch(&confirmed, UPDATE, call.clone())
                .await
                .unwrap(),
            1
        );
    }
    let approved = ctx.fresh().with_approval(&stale, &ctx.principal);
    assert_eq!(
        registry
            .dispatch(&approved, UPDATE, other)
            .await
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    );
    let after = configuration(&registry, &ctx).await;
    assert_eq!(after.revision, 1);
    assert_eq!(
        registry
            .dispatch(&ctx.fresh(), "chat.filter.get", version)
            .await
            .unwrap(),
        json!(profile)
    );
    assert_eq!(after.filters, vec![profile]);
    let another = staff(&store, NetworkId::generate(), "network.write");
    assert_eq!(configuration(&registry, &another).await.revision, 0);
}

#[tokio::test]
async fn evidence_queries_require_independent_grants_and_an_exact_investigation() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let registry = Registry::standard().unwrap();
    let network = NetworkId::generate();
    let pipeline = Pipeline::new(network, Configuration::default()).unwrap();
    let reader = staff(&store, network, "moderation.evidence").with_service(pipeline.history());
    let support = staff(&store, network, "support.read").with_service(pipeline.history());
    assert!(
        !registry
            .descriptors(&support.principal)
            .any(|d| d.name.starts_with("chat."))
    );
    let list = request(json!({"limit":10}));
    assert_eq!(
        registry
            .dispatch(&support, "chat.delivery.list", list.clone())
            .await
            .unwrap_err()
            .code,
        ErrorCode::Forbidden
    );
    assert_eq!(audit(&store, &support).outcome, Outcome::Denied);
    let unaudited = Context::new(reader.principal.clone()).with_service(pipeline.history());
    let failing = reader
        .fresh()
        .with_service(WriteServices::new(store.clone(), Audit { fail: true }));
    for rejected in [unaudited, failing] {
        assert_eq!(
            registry
                .dispatch(&rejected, "chat.delivery.list", list.clone())
                .await
                .unwrap_err()
                .code,
            ErrorCode::Unavailable
        );
    }
    assert_eq!(
        registry
            .dispatch(&reader, "chat.delivery.list", list)
            .await
            .unwrap(),
        json!([])
    );
    assert_eq!(audit(&store, &reader).outcome, Outcome::Success);
    assert_eq!(
        registry
            .dispatch(&reader.fresh(), GET, Call::default())
            .await
            .unwrap_err()
            .code,
        ErrorCode::Forbidden
    );
    let id = MessageId::generate();
    let case_id = CaseId::generate();
    let public = request(json!({"id":id}));
    assert_eq!(
        registry
            .dispatch(&reader.fresh(), "chat.evidence.public", public)
            .await
            .unwrap_err()
            .code,
        ErrorCode::NotFound
    );
    let query = request(json!({"id":id, "case_id":case_id}));
    let investigator = reader.principal.id.parse().unwrap();
    let now = Timestamp::now();
    let future = now.checked_add(Duration::from_secs(60)).unwrap();
    let scoped = |investigator, case_id, id, expires_at| {
        reader.fresh().with_service(Investigation {
            network,
            investigator,
            case_id,
            id,
            expires_at,
        })
    };
    for invalid in [
        reader.fresh(),
        scoped(AccountId::generate(), case_id, id, future),
        scoped(investigator, CaseId::generate(), id, future),
        scoped(investigator, case_id, MessageId::generate(), future),
        scoped(investigator, case_id, id, now),
    ] {
        assert_eq!(
            registry
                .dispatch(&invalid, INVESTIGATE, query.clone())
                .await
                .unwrap_err()
                .code,
            ErrorCode::Forbidden
        );
        let row = audit(&store, &invalid);
        assert_eq!(row.operation, INVESTIGATE);
        assert_eq!(row.outcome, Outcome::Denied);
        let encoded = serde_json::to_string(&row).unwrap();
        assert!(!encoded.contains(&case_id.to_string()));
        assert!(!encoded.contains(&id.to_string()));
    }
    let authorized = scoped(investigator, case_id, id, future);
    assert_eq!(
        registry
            .dispatch(&authorized, INVESTIGATE, query)
            .await
            .unwrap_err()
            .code,
        ErrorCode::NotFound
    );
}

struct Conversation;

impl Audience for Conversation {
    fn candidates(&self, _: &Route) -> &[PlayerRef] {
        &[]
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
    fn visible(&self, _: PlayerRef, _: PlayerRef) -> bool {
        true
    }
    fn blocked(&self, _: PlayerRef, _: PlayerRef) -> bool {
        false
    }
    fn preference(&self, _: PlayerRef, _: &Route) -> Preference {
        Preference::Receive
    }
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

#[tokio::test]
async fn private_read_uses_authenticated_participant_or_case_scope_and_redacts_audit() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let registry = Registry::standard().unwrap();
    let network = NetworkId::generate();
    let mut config = Configuration::default();
    let direct = config
        .channels
        .iter_mut()
        .find(|c| c.name == "direct")
        .unwrap();
    direct.retention = Retention::Private(Some(Window::default()));
    let edit = request(json!(Configure {
        expected_revision: 0,
        change: Change::Channel(direct.clone())
    }));
    let admin = staff(&store, network, "network.write");
    assert_eq!(
        registry
            .dispatch(&admin, UPDATE, edit)
            .await
            .unwrap_err()
            .code,
        ErrorCode::Forbidden
    );

    let mut pipeline = Pipeline::new(network, config).unwrap();
    let sender = PlayerRef::generate();
    let recipient = PlayerRef::generate();
    let now = Timestamp::now();
    let body = "synthetic held-out sample";
    let message = Message {
        sender,
        route: Route::Direct(recipient),
        raw: body.into(),
        origin: Origin::Unsigned,
        client_timestamp: None,
    };
    let id = pipeline
        .dispatch(
            &message,
            &CheckContext::new(sender, Check::Help),
            Enforcement::Snapshot(&[]),
            &Conversation,
            now,
            |_| true,
        )
        .record
        .id;

    let linked = |who: PlayerRef| {
        let mut principal = Principal::new(who.to_string(), ["privacy.export"]).authenticated(
            PrincipalKind::Local,
            TokenId::generate(),
            Link,
        );
        principal.scope = format!("network:{network}");
        Context::new(principal)
            .with_service(WriteServices::new(store.clone(), Audit { fail: false }))
            .with_service(pipeline.history())
    };
    let read = request(json!({"id":id}));
    let mine = "chat.evidence.mine";
    let participant = linked(recipient);
    let response = registry
        .dispatch(&participant, mine, read.clone())
        .await
        .unwrap();
    assert_eq!(response["displays"][0]["text"], body);
    assert!(!response.to_string().contains(&sender.to_string()));
    assert_eq!(
        registry
            .dispatch(&linked(PlayerRef::generate()), mine, read.clone())
            .await
            .unwrap_err()
            .code,
        ErrorCode::NotFound
    );
    let reader = staff(&store, network, "moderation.evidence").with_service(pipeline.history());
    assert_eq!(
        registry
            .dispatch(&reader.fresh(), "chat.evidence.public", read)
            .await
            .unwrap_err()
            .code,
        ErrorCode::NotFound
    );
    let case_id = CaseId::generate();
    let grant = Investigation {
        investigator: reader.principal.id.parse().unwrap(),
        network,
        id,
        case_id,
        expires_at: now.checked_add(Duration::from_secs(60)).unwrap(),
    };
    let reviewer = reader.with_service(grant);
    let reviewed = registry
        .dispatch(
            &reviewer,
            INVESTIGATE,
            request(json!({"id":id, "case_id":case_id})),
        )
        .await
        .unwrap();
    assert_eq!(
        reviewed["dispatch"]["displayed"][0]["recipients"],
        json!([recipient])
    );
    for ctx in [&participant, &reviewer] {
        let row = audit(&store, ctx);
        assert_eq!(row.outcome, Outcome::Success);
        assert_eq!(row.target.len(), 64);
        assert!(!serde_json::to_string(&row).unwrap().contains(body));
    }
}
