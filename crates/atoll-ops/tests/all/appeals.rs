//! Appeal operations through the shared registry: a banned player appeals
//! from a linked web session, the issuer is refused at every step and an
//! independent decision reaches the sanction journal, audited.
#![cfg(test)]

use std::sync::{Arc, Mutex};

use atoll_moderation::{
    decisions::{NetworkPolicy, RoleLimits, configure},
    feed::Feed,
};
use atoll_ops::{
    AuditEvent, AuditSink, Authority, Call, Context, Mode, Plan, Principal, PrincipalKind,
    Registry, WriteServices,
};
use atoll_store::{EventStream, ReadTransaction, Storage, Store, Table, WriteTx};
use atoll_types::{
    AccountId, ApiError, CaseId, ErrorCode, NetworkId, OperationId, Timestamp, TokenId,
    moderation::Explanation, players::PlayerRef,
};
use serde_json::{Value, json};

struct Allow;
impl Authority for Allow {
    fn check(&self, _: &Principal, _: &str, _: Option<&WriteTx>) -> Result<(), ApiError> {
        Ok(())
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

#[derive(Clone, Default)]
struct Audit(Arc<Mutex<Vec<Recorded>>>);

// Operation and confirming reviewer of each committed change.
type Recorded = (String, Option<String>);
impl AuditSink for Audit {
    fn record(&self, _: &mut WriteTx, event: &AuditEvent<'_>) -> Result<(), ApiError> {
        assert_eq!(event.target.len(), 64);
        self.0
            .lock()
            .unwrap()
            .push((event.operation.into(), event.approved_by.map(str::to_owned)));
        Ok(())
    }
}

struct Host {
    registry: Registry,
    store: Store,
    network: NetworkId,
    audit: Audit,
    _dir: tempfile::TempDir,
}

impl Host {
    fn receipt(&self, ctx: &Context) -> Value {
        const RECEIPTS: Table<(String, String, OperationId), Value> = Table::new("ops.receipts", 1);
        let key = (
            ctx.principal.id.clone(),
            ctx.principal.scope.clone(),
            ctx.request_id,
        );
        self.store
            .read(|tx| Ok(tx.get(RECEIPTS, &key)?.unwrap().value["output"].clone()))
            .unwrap()
    }

    fn staff(&self, id: AccountId) -> Context {
        let grants = [
            "moderation.read",
            "moderation.evidence",
            "moderation.sanction",
            "plans.approve",
        ];
        let mut principal = Principal::new(id.to_string(), grants).authenticated(
            PrincipalKind::Staff,
            TokenId::generate(),
            Allow,
        );
        principal.scope = format!("network:{}", self.network);
        Context::new(principal)
            .with_service(WriteServices::new(self.store.clone(), self.audit.clone()))
    }

    fn player(&self, reference: PlayerRef) -> Context {
        let mut principal = Principal::new(reference.to_string(), ["social.read", "social.write"])
            .authenticated(PrincipalKind::Local, TokenId::generate(), Link);
        principal.scope = format!("network:{}", self.network);
        Context::new(principal)
            .with_service(WriteServices::new(self.store.clone(), self.audit.clone()))
    }

    async fn plan(&self, ctx: &Context, op: &str, input: Value) -> Result<(Plan, Call), ApiError> {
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

    async fn run(&self, ctx: &Context, op: &str, input: Value) -> Result<Value, ApiError> {
        let (_, call) = self.plan(ctx, op, input).await?;
        self.registry.dispatch(&ctx.fresh(), op, call).await
    }

    async fn read(&self, ctx: &Context, op: &str, input: Value) -> Result<Value, ApiError> {
        let call = Call {
            input,
            ..Call::default()
        };
        self.registry.dispatch(&ctx.fresh(), op, call).await
    }
}

#[tokio::test]
async fn a_banned_player_appeals_on_the_web_and_only_an_independent_reviewer_lifts_it() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let network = NetworkId::generate();
    let (issuer, reviewer, second) = (
        AccountId::generate(),
        AccountId::generate(),
        AccountId::generate(),
    );
    let policy = NetworkPolicy {
        staff: [issuer, reviewer, second]
            .into_iter()
            .map(|id| (id, RoleLimits::network(1, 86_400)))
            .collect(),
        bindings: Default::default(),
    };
    store
        .write(|tx| Ok(configure(tx, network, &policy, 0)?))
        .unwrap();
    let host = Host {
        registry: Registry::standard().unwrap(),
        store,
        network,
        audit: Audit::default(),
        _dir: dir,
    };
    let (by_issuer, by_reviewer, by_second) =
        (host.staff(issuer), host.staff(reviewer), host.staff(second));
    let player = PlayerRef::generate();
    let opened = host
        .run(
            &by_issuer,
            "moderation.case.open",
            json!({"subject": player, "reason": "Synthetic violation"}),
        )
        .await
        .unwrap();
    let case_id: CaseId = serde_json::from_value(opened["case_id"].clone()).unwrap();
    let now = Timestamp::now();
    let ban = json!({"subject":player,"expected_revision":0,"kind":"ban","scope":"network",
        "case_id":case_id,"starts_at":now,
        "expires_at":now.checked_add(std::time::Duration::from_secs(3600)).unwrap(),
        "explanation":Explanation::plain("Suspended"),"reason":"Synthetic violation"});
    let (plan, call) = host.plan(&by_issuer, "sanction.issue", ban).await.unwrap();
    let confirmed = by_issuer.fresh().with_approval(&plan, &by_issuer.principal);
    let issued = host
        .registry
        .dispatch(&confirmed, "sanction.issue", call)
        .await
        .unwrap();
    let sanction = issued["id"].clone();
    let feed = Feed::new(host.store.clone(), network);
    let head = feed.snapshot().unwrap().head;

    // The banned player still reads their standing and appeals on the web.
    let web = host.player(player);
    let mine = host
        .read(&web, "moderation.appeal.mine", json!({}))
        .await
        .unwrap();
    assert_eq!(mine[0]["sanction"], sanction);
    assert_eq!(mine[0]["appealable"], true);
    let file = json!({"sanction": sanction, "statement": "Wrong account"});
    let file_op = "moderation.appeal.file";
    let (_, filing) = host.plan(&web, file_op, file.clone()).await.unwrap();
    let filer = web.fresh();
    let filed = host
        .registry
        .dispatch(&filer, file_op, filing.clone())
        .await
        .unwrap();
    let appeal = filed["id"].clone();
    assert_eq!(host.receipt(&filer), json!({"appeal_id": appeal}));
    assert_eq!(
        host.registry
            .dispatch(&filer, file_op, filing.clone())
            .await
            .unwrap(),
        filed
    );
    // Another player can neither appeal nor see this decision. Staff cannot file.
    let stranger = host.player(PlayerRef::generate());
    assert_eq!(
        host.run(&stranger, "moderation.appeal.file", file.clone())
            .await
            .unwrap_err()
            .code,
        ErrorCode::NotFound
    );
    let theirs = host
        .read(&stranger, "moderation.appeal.mine", json!({}))
        .await
        .unwrap();
    assert_eq!(theirs, json!([]));
    assert_eq!(
        host.plan(&by_reviewer, "moderation.appeal.file", file)
            .await
            .unwrap_err()
            .code,
        ErrorCode::Forbidden
    );
    let pending = host
        .read(
            &by_reviewer,
            "moderation.appeal.list",
            json!({"pending": true, "limit": 10}),
        )
        .await
        .unwrap();
    assert_eq!(pending[0]["id"], appeal);

    // The issuer cannot claim the appeal's case.
    let claim =
        |revision: u64| json!({"id": case_id, "expected_revision": revision, "change": "claim"});
    assert_eq!(
        host.run(&by_issuer, "moderation.case.claim", claim(2))
            .await
            .unwrap_err()
            .code,
        ErrorCode::Forbidden
    );
    host.run(&by_reviewer, "moderation.case.claim", claim(2))
        .await
        .unwrap();
    // A private staff note between the player's appeal and the answer to it.
    let note_op = "moderation.case.comment";
    let (_, comment) = host.plan(
        &by_reviewer,
        note_op,
        json!({"id": case_id, "expected_revision": 3, "change": {"comment": "Ask about the sibling"}}),
    )
    .await
    .unwrap();
    let author = by_reviewer.fresh();
    let noted = host
        .registry
        .dispatch(&author, note_op, comment.clone())
        .await
        .unwrap();
    assert!(noted.to_string().contains("Ask about the sibling"));
    assert_eq!(
        host.receipt(&author),
        json!({"case_id":case_id,"revision":4})
    );
    assert_eq!(
        host.registry
            .dispatch(&author, note_op, comment.clone())
            .await
            .unwrap(),
        noted
    );
    let decide = json!({"id": appeal, "expected_revision": 4, "outcome": "lift",
        "reason": "Shared device", "response": "The ban is lifted"});
    // Permission to reuse a code cannot bypass the linked account's own rules.
    let mut again = decide.clone();
    again["outcome"] = json!("uphold");
    again["allow_another"] = json!(true);
    assert_eq!(
        host.plan(&by_reviewer, "moderation.appeal.decide", again)
            .await
            .unwrap_err()
            .code,
        ErrorCode::InvalidInput
    );
    // The issuer can neither propose the decision nor confirm it.
    assert_eq!(
        host.plan(&by_issuer, "moderation.appeal.decide", decide.clone())
            .await
            .unwrap_err()
            .code,
        ErrorCode::Forbidden
    );
    let (plan, call) = host
        .plan(&by_reviewer, "moderation.appeal.decide", decide.clone())
        .await
        .unwrap();
    assert!(plan.impact.changes.get("allow_another").is_none());
    let by_issuer_approval = by_reviewer
        .fresh()
        .with_approval(&plan, &by_issuer.principal);
    assert_eq!(
        host.registry
            .dispatch(
                &by_issuer_approval,
                "moderation.appeal.decide",
                call.clone()
            )
            .await
            .unwrap_err()
            .code,
        ErrorCode::Forbidden
    );
    assert_eq!(feed.snapshot().unwrap().head, head);
    let approved = by_reviewer
        .fresh()
        .with_approval(&plan, &by_second.principal);
    let decided = host
        .registry
        .dispatch(&approved, "moderation.appeal.decide", call)
        .await
        .unwrap();
    assert_eq!(decided["sanction"]["id"], sanction);
    for (ctx, op, call) in [(&filer, file_op, filing), (&author, note_op, comment)] {
        let error = host.registry.dispatch(ctx, op, call).await.unwrap_err();
        assert_eq!(error.code, ErrorCode::Conflict);
    }
    // The lift is an ordinary journal entry, so every edge replica applies it.
    let snapshot = feed.snapshot().unwrap();
    assert_eq!(snapshot.head, head + 1);
    let mine = host
        .read(&web, "moderation.appeal.mine", json!({}))
        .await
        .unwrap();
    assert_eq!(mine[0]["active"], false);
    assert_eq!(mine[0]["appeals"][0]["outcome"], "lift");
    assert_eq!(mine[0]["appeals"][0]["response"], "The ban is lifted");
    assert!(!mine.to_string().contains(&reviewer.to_string()));
    assert!(!mine.to_string().contains("Ask about the sibling"));
    // The case timeline links the appeal in revision order.
    let case = host
        .read(&by_reviewer, "moderation.case.get", json!({"id": case_id}))
        .await
        .unwrap();
    let kinds: Vec<_> = case["case"]["timeline"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            e["kind"]
                .as_object()
                .unwrap()
                .keys()
                .next()
                .unwrap()
                .clone()
        })
        .collect();
    assert_eq!(
        kinds,
        [
            "reported",
            "appeal_filed",
            "claimed",
            "commented",
            "appeal_decided"
        ]
    );
    assert!(case.to_string().contains("Ask about the sibling"));
    assert_eq!(case["case"]["status"], "resolved");

    // A second case is closed with a note.
    let other = host
        .run(
            &by_issuer,
            "moderation.case.open",
            json!({"subject": PlayerRef::generate(), "reason": "Another violation"}),
        )
        .await
        .unwrap()["case_id"]
        .clone();
    host.run(
        &by_reviewer,
        "moderation.case.claim",
        json!({"id": other, "expected_revision": 1, "change": "claim"}),
    )
    .await
    .unwrap();
    let resolve = json!({"id": other, "expected_revision": 2, "change": {"resolve":
        {"resolution": "no_action", "note": "Brothers sharing a computer"}}});
    let (plan, call) = host
        .plan(&by_reviewer, "moderation.case.resolve", resolve)
        .await
        .unwrap();
    let confirmed = by_reviewer
        .fresh()
        .with_approval(&plan, &by_reviewer.principal);
    let closed = host
        .registry
        .dispatch(&confirmed, "moderation.case.resolve", call)
        .await
        .unwrap();
    assert!(closed.to_string().contains("Brothers sharing a computer"));

    // Notifications are made from outbox facts only. Filing and deciding the
    // appeal left one each, and no fact carries a text anybody wrote.
    let tail = host.store.read(|tx| tx.outbox_tail()).unwrap();
    let mut stream = host.store.subscribe_from(0);
    let mut facts = Vec::new();
    for _ in 0..tail {
        facts.push(stream.recv().await.unwrap().unwrap());
    }
    let appeals = facts
        .iter()
        .filter(|fact| fact.topic == atoll_moderation::notify::APPEAL_TOPIC)
        .count();
    assert_eq!(appeals, 2);
    assert!(
        facts
            .iter()
            .any(|fact| fact.payload["operation"] == "moderation.case.resolve")
    );
    for fact in &facts {
        let payload = fact.payload.to_string();
        for text in [
            "Wrong account",
            "Shared device",
            "The ban is lifted",
            "Suspended",
            "Synthetic violation",
            "Another violation",
            "Brothers sharing a computer",
            "Ask about the sibling",
        ] {
            assert!(!payload.contains(text), "{text} in {}", fact.topic);
        }
    }
    let audited = host.audit.0.lock().unwrap().clone();
    assert!(audited.contains(&("moderation.appeal.file".into(), None)));
    assert!(audited.contains(&("moderation.appeal.decide".into(), Some(second.to_string()))));
}
