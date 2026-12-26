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

#[tokio::test]
async fn revocation_of_a_secondary_grant_withholds_evidence_in_the_audit_transaction() {
    struct Revoked(&'static str);
    impl Authority for Revoked {
        fn check(&self, _: &Principal, grant: &str, tx: Option<&WriteTx>) -> Result<(), ApiError> {
            if tx.is_some() && grant == self.0 {
                return Err(ApiError::new(ErrorCode::Forbidden, "Role changed"));
            }
            Ok(())
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let registry = Registry::standard().unwrap();
    let network = NetworkId::generate();
    let case = store
        .write(|tx| {
            Ok(atoll_moderation::cases::open(
                tx,
                network,
                AccountId::generate(),
                PlayerRef::generate(),
                "Report".into(),
                &["protected excerpt".into()],
                Timestamp::now(),
            )?)
        })
        .unwrap();
    for (operation, revoked) in [
        ("moderation.case.get", "moderation.evidence"),
        ("moderation.assist.get", "moderation.read"),
    ] {
        let mut principal = Principal::new(
            AccountId::generate().to_string(),
            [
                "moderation.read",
                "moderation.evidence",
                "moderation.assist",
            ],
        )
        .authenticated(PrincipalKind::Staff, TokenId::generate(), Revoked(revoked));
        principal.scope = format!("network:{network}");
        let ctx = Context::new(principal)
            .with_service(WriteServices::new(store.clone(), Audit { fail: false }));
        let error = registry
            .dispatch(&ctx, operation, request(json!({"id":case.case_id})))
            .await
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::Forbidden);
        let row = audit(&store, &ctx);
        assert_eq!(row.outcome, Outcome::Denied);
        assert_eq!(
            row.target,
            atoll_moderation::cases::audit_reference(case.case_id)
        );
        assert_eq!(row.metadata.reason, Some(ErrorCode::Forbidden));
        assert!(
            !serde_json::to_string(&row)
                .unwrap()
                .contains("protected excerpt")
        );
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
async fn private_read_is_withheld_if_the_listener_changes_during_audit() {
    struct Listener(std::sync::Mutex<Pipeline>);
    impl Authority for Listener {
        fn policy_revision(&self) -> String {
            "link-v1/test".into()
        }

        fn check(&self, _: &Principal, _: &str, tx: Option<&WriteTx>) -> Result<(), ApiError> {
            if tx.is_some() {
                // This executes after the message was selected, before release.
                self.0.lock().unwrap().install(Configuration {
                    revision: 2,
                    ..Configuration::default()
                })?;
            }
            Ok(())
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let network = NetworkId::generate();
    let config = store
        .write(|tx| {
            let mut channel = Configuration::default()
                .channels
                .into_iter()
                .find(|c| c.name == "direct")
                .unwrap();
            channel.retention = Retention::Private(Some(Window::default()));
            let change = Configure {
                expected_revision: 0,
                change: Change::Channel(channel),
            };
            atoll_chat::config::commit(tx, network, &change)?;
            Ok(atoll_chat::config::load(tx, network)?)
        })
        .unwrap();
    let mut pipeline = Pipeline::new(network, config).unwrap();
    let sender = PlayerRef::generate();
    let recipient = PlayerRef::generate();
    let message = Message {
        sender,
        route: Route::Direct(recipient),
        raw: "short-lived private text".into(),
        origin: Origin::Unsigned,
        client_timestamp: None,
    };
    let id = pipeline
        .dispatch(
            &message,
            &CheckContext::new(sender, Check::Help),
            Enforcement::Snapshot(&[]),
            &Conversation,
            Timestamp::now(),
            |_| true,
        )
        .record
        .id;
    let history = pipeline.history();
    let mut principal = Principal::new(recipient.to_string(), ["privacy.export"]).authenticated(
        PrincipalKind::Local,
        TokenId::generate(),
        Listener(std::sync::Mutex::new(pipeline)),
    );
    principal.scope = format!("network:{network}");
    let ctx = Context::new(principal)
        .with_service(WriteServices::new(store.clone(), Audit { fail: false }))
        .with_service(history);
    let error = Registry::standard()
        .unwrap()
        .dispatch(&ctx, "chat.evidence.mine", request(json!({"id":id})))
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Forbidden);
    let row = audit(&store, &ctx);
    assert_eq!(row.outcome, Outcome::Denied);
    assert!(!serde_json::to_string(&row).unwrap().contains(&message.raw));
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
    let mut opt_in = Configure {
        expected_revision: 0,
        change: Change::Channel(direct.clone()),
    };
    let edit = request(json!(opt_in));
    let admin = staff(&store, network, "network.write");
    assert_eq!(
        registry
            .dispatch(&admin, UPDATE, edit)
            .await
            .unwrap_err()
            .code,
        ErrorCode::Forbidden
    );

    config.revision = store
        .write(|tx| Ok(atoll_chat::config::commit(tx, network, &opt_in)?))
        .unwrap();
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

    use atoll_ops::privacy::{POLICY, Policy};
    store
        .write(|tx| {
            let off = Policy {
                private_messages: 0,
                ..Policy::default()
            };
            tx.put(POLICY, &(), &off, Some(0))?;
            atoll_chat::config::disable_private_capture(tx)?;
            atoll_chat::config::disable_private_capture(tx)?;
            let disabled = atoll_chat::config::load(tx, network)?;
            assert_eq!(disabled.revision, 2);
            assert!(
                disabled
                    .channels
                    .iter()
                    .all(|c| !matches!(c.retention, Retention::Private(Some(_))))
            );
            Ok(())
        })
        .unwrap();
    // Both participants and investigators must lose access before the next
    // listener refresh. Even re-enabling a channel cannot revive old text.
    for (ctx, op, args) in [
        (&participant, mine, json!({"id":id})),
        (&reviewer, INVESTIGATE, json!({"id":id,"case_id":case_id})),
    ] {
        assert_eq!(
            registry
                .dispatch(&ctx.fresh(), op, request(args))
                .await
                .unwrap_err()
                .code,
            ErrorCode::Forbidden
        );
    }
    let mut principal = Principal::new(
        AccountId::generate().to_string(),
        ["network.write", "moderation.evidence"],
    )
    .authenticated(PrincipalKind::Staff, TokenId::generate(), Staff);
    principal.scope = format!("network:{network}");
    let editor = Context::new(principal)
        .with_service(WriteServices::new(store.clone(), Audit { fail: false }));
    opt_in.expected_revision = 2;
    let mut reenable = request(json!(opt_in));
    reenable.mode = Mode::Plan;
    assert_eq!(
        registry
            .dispatch(&editor, UPDATE, reenable)
            .await
            .unwrap_err()
            .code,
        ErrorCode::Forbidden
    );
    let next = store
        .write(|tx| {
            tx.put(POLICY, &(), &Policy::default(), None)?;
            assert_eq!(atoll_chat::config::load(tx, network)?.revision, 2);
            atoll_chat::config::commit(tx, network, &opt_in)?;
            Ok(atoll_chat::config::load(tx, network)?)
        })
        .unwrap();
    let read = request(json!({"id":id}));
    assert_eq!(
        registry
            .dispatch(&participant.fresh(), mine, read.clone())
            .await
            .unwrap_err()
            .code,
        ErrorCode::Forbidden
    );
    pipeline.install(next).unwrap();
    assert_eq!(
        registry
            .dispatch(&participant.fresh(), mine, read)
            .await
            .unwrap_err()
            .code,
        ErrorCode::NotFound
    );
}
