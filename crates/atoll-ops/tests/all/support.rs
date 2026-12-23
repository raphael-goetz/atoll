//! Support operations through the shared registry: a person answers, nothing
//! else does, a race has one winner, notes stay with staff, and neither
//! plans nor audit records nor events hold any text.
#![cfg(test)]

use std::sync::{Arc, Mutex};

use atoll_ops::{
    AuditEvent, AuditSink, Authority, Call, Context, Mode, Plan, Principal, PrincipalKind,
    Registry, WriteServices, moderation_staff::StaffAccounts, support::TOPIC,
};
use atoll_store::{EventStream, ReadTransaction, Storage, Store, WriteTx};
use atoll_types::{
    AccountId, ApiError, ErrorCode, NetworkId, OperationId, TokenId, players::PlayerRef,
};
use serde_json::{Value, json};

// Revision "link-v1/…" marks a linked player session.
struct Grant(&'static str);
impl Authority for Grant {
    fn policy_revision(&self) -> String {
        self.0.into()
    }
    fn check(&self, _: &Principal, _: &str, _: Option<&WriteTx>) -> Result<(), ApiError> {
        Ok(())
    }
}

#[derive(Clone, Default)]
struct Audit(Arc<Mutex<Vec<String>>>);
impl AuditSink for Audit {
    fn record(&self, _: &mut WriteTx, event: &AuditEvent<'_>) -> Result<(), ApiError> {
        assert_eq!(event.target.len(), 64, "{}", event.operation);
        let row = serde_json::to_string(event).unwrap();
        self.0.lock().unwrap().push(row);
        Ok(())
    }
}

struct Everyone;
impl StaffAccounts for Everyone {
    fn known(&self, _: AccountId) -> Result<bool, ApiError> {
        Ok(true)
    }
    fn names(&self, _: AccountId) -> Result<Option<Vec<String>>, ApiError> {
        Ok(None)
    }
    fn moderates(&self, _: NetworkId, _: AccountId) -> Result<bool, ApiError> {
        Ok(false)
    }
    fn supports(&self, _: NetworkId, _: AccountId) -> Result<bool, ApiError> {
        Ok(true)
    }
}

const SUPPORTER: &[&str] = &["support.read", "support.respond", "support.notes"];
const LEAD: &[&str] = &[
    "support.read",
    "support.respond",
    "support.notes",
    "support.assign",
];

struct Host {
    registry: Registry,
    store: Store,
    network: NetworkId,
    audit: Audit,
    _dir: tempfile::TempDir,
}

impl Host {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        Self {
            registry: Registry::standard().unwrap(),
            store: Store::open(dir.path()).unwrap(),
            network: NetworkId::generate(),
            audit: Audit::default(),
            _dir: dir,
        }
    }

    fn context(&self, id: String, kind: PrincipalKind, grants: &[&str]) -> Context {
        let revision = if kind == PrincipalKind::Local {
            "link-v1/test"
        } else {
            "test"
        };
        let mut principal = Principal::new(id, grants.iter().copied()).authenticated(
            kind,
            TokenId::generate(),
            Grant(revision),
        );
        principal.scope = format!("network:{}", self.network);
        Context::new(principal)
            .with_service(WriteServices::new(self.store.clone(), self.audit.clone()))
            .with_service(Arc::new(Everyone) as Arc<dyn StaffAccounts>)
    }

    fn staff(&self, id: AccountId, grants: &[&str]) -> Context {
        self.context(id.to_string(), PrincipalKind::Staff, grants)
    }

    fn player(&self) -> Context {
        self.context(
            PlayerRef::generate().to_string(),
            PrincipalKind::Local,
            &["social.read", "social.write"],
        )
    }

    async fn plan(&self, ctx: &Context, op: &str, input: &Value) -> Result<Plan, ApiError> {
        let request = Call {
            mode: Mode::Plan,
            input: input.clone(),
            plan_id: None,
        };
        let plan = self.registry.dispatch(&ctx.fresh(), op, request).await?;
        Ok(serde_json::from_value(plan).unwrap())
    }

    // Apply with the caller's own confirmation, as Studio does.
    async fn apply(
        &self,
        ctx: &Context,
        op: &str,
        input: Value,
        plan: &Plan,
    ) -> Result<Value, ApiError> {
        let call = Call {
            mode: Mode::Apply,
            input,
            plan_id: Some(plan.plan_id),
        };
        let mut confirmed = ctx.fresh();
        if ctx.principal.kind() == PrincipalKind::Staff {
            confirmed = confirmed.with_approval(plan, &ctx.principal);
        }
        self.registry.dispatch(&confirmed, op, call).await
    }

    async fn run(&self, ctx: &Context, op: &str, input: Value) -> Result<Value, ApiError> {
        let plan = self.plan(ctx, op, &input).await?;
        self.apply(ctx, op, input, &plan).await
    }

    async fn read(&self, ctx: &Context, op: &str, input: Value) -> Result<Value, ApiError> {
        let call = Call {
            input,
            ..Call::default()
        };
        self.registry.dispatch(&ctx.fresh(), op, call).await
    }

    async fn open(&self, player: &Context, body: &str) -> Value {
        let input = json!({"key": OperationId::generate(), "body": body});
        let sent = self.run(player, "support.send", input).await.unwrap();
        sent["ticket"].clone()
    }

    async fn step(&self, ctx: &Context, op: &str, id: &Value) -> Result<Value, ApiError> {
        let input = json!({"id": id, "expected_revision": self.revision(ctx, id).await});
        self.run(ctx, op, input).await
    }

    async fn revision(&self, ctx: &Context, id: &Value) -> Value {
        let lead = self.staff(ctx.principal.id.parse().unwrap(), LEAD);
        let thread = self
            .read(&lead, "support.get", json!({"id": id, "limit": 1}))
            .await
            .unwrap();
        thread["ticket"]["revision"].clone()
    }
}

fn reply(id: &Value, body: &str) -> Value {
    json!({"id": id, "key": OperationId::generate(), "body": body})
}

fn code(result: Result<impl std::fmt::Debug, ApiError>) -> ErrorCode {
    result.unwrap_err().code
}

#[tokio::test]
async fn a_player_and_staff_talk_and_no_text_leaves_the_conversation() {
    let host = Host::new();
    let owner = host.staff(AccountId::generate(), SUPPORTER);
    let player = host.player();
    assert_eq!(
        host.read(&player, "support.mine", json!({})).await.unwrap(),
        Value::Null
    );
    let id = host.open(&player, "BODY-QUESTION").await;
    let inbox = host
        .read(
            &owner,
            "support.list",
            json!({"show": "waiting_for_staff", "limit": 10}),
        )
        .await
        .unwrap();
    assert_eq!(inbox[0]["id"], id);
    host.step(&owner, "support.claim", &id).await.unwrap();
    let answer = reply(&id, "BODY-ANSWER");
    let first = host
        .run(&owner, "support.reply", answer.clone())
        .await
        .unwrap();
    // The sender lost the answer and sends the same key again.
    let again = host.run(&owner, "support.reply", answer).await.unwrap();
    assert_eq!(first["seq"], again["seq"]);
    let note = json!({"id": id, "key": OperationId::generate(), "body": "BODY-NOTE"});
    host.run(&owner, "support.note.add", note).await.unwrap();
    host.step(&owner, "support.close", &id).await.unwrap();

    let get = json!({"id": id, "limit": 50});
    let before = host.read(&owner, "support.get", get.clone()).await.unwrap();
    assert_eq!(before["messages"].as_array().unwrap().len(), 2);
    assert_eq!(before["messages"][1]["delivery"], "queued");
    let mine = host.read(&player, "support.mine", json!({})).await.unwrap();
    assert_eq!(mine["state"], "closed");
    assert_eq!(mine["messages"][1]["body"], "BODY-ANSWER");
    let mine = mine.to_string();
    assert!(!mine.contains("BODY-NOTE") && !mine.contains(&owner.principal.id));
    let after = host.read(&owner, "support.get", get).await.unwrap();
    assert_eq!(after["messages"][1]["delivery"], "read");
    assert!(!after.to_string().contains("BODY-NOTE"));

    // Another player has no conversation and no way to name this one.
    let stranger = host.player();
    let theirs = host.read(&stranger, "support.mine", json!({})).await;
    assert_eq!(theirs.unwrap(), Value::Null);
    for (op, input) in [
        ("support.get", json!({"id": id, "limit": 1})),
        ("support.note.list", json!({"id": id})),
    ] {
        assert_eq!(
            code(host.read(&player, op, input).await),
            ErrorCode::Forbidden
        );
    }

    let audit = host.audit.0.lock().unwrap().join("\n");
    for operation in ["claim", "reply", "note.add", "close"] {
        assert!(audit.contains(&format!("support.{operation}")), "{audit}");
    }
    assert!(!audit.contains("BODY-"), "{audit}");
    let tail = host.store.read(|tx| tx.outbox_tail()).unwrap();
    let mut events = host.store.subscribe_from(0);
    let mut announced = 0;
    loop {
        let event = events.recv().await.unwrap().unwrap();
        announced += u32::from(event.topic == TOPIC);
        let payload = event.payload.to_string();
        assert!(!payload.contains("BODY-"), "{payload}");
        assert!(!payload.contains(id.as_str().unwrap()), "{payload}");
        if event.seq == tail {
            break;
        }
    }
    assert!(announced >= 5, "{announced}");
}

#[tokio::test]
async fn only_a_person_replies() {
    let host = Host::new();
    let account = AccountId::generate();
    let owner = host.staff(account, LEAD);
    let id = host.open(&host.player(), "Help").await;
    host.step(&owner, "support.claim", &id).await.unwrap();
    // Models are never offered the operations that carry text.
    for op in [
        "support.reply",
        "support.send",
        "support.note.add",
        "support.note.list",
    ] {
        assert!(!host.registry.mcp_allowed(op), "{op}");
    }
    assert!(host.registry.mcp_allowed("support.get"));
    // Nor does calling it directly help: same account, same grants.
    let api = host.context(account.to_string(), PrincipalKind::Api, LEAD);
    let agent = host.context(account.to_string(), PrincipalKind::Agent, LEAD);
    let tern = host.staff(account, LEAD).with_agent_surface("assistant");
    for ctx in [&api, &agent, &tern] {
        let input = reply(&id, "From a machine");
        assert_eq!(
            code(host.plan(ctx, "support.reply", &input).await),
            ErrorCode::Forbidden
        );
        let note = json!({"id": id, "key": OperationId::generate(), "body": "From a machine"});
        assert_eq!(
            code(host.plan(ctx, "support.note.add", &note).await),
            ErrorCode::Forbidden
        );
        let notes = host.read(ctx, "support.note.list", json!({"id": id}));
        assert_eq!(code(notes.await), ErrorCode::Forbidden);
        // A plan that a person made does not carry over either.
        let plan = host.plan(&owner, "support.reply", &input).await.unwrap();
        let call = Call {
            mode: Mode::Apply,
            input: input.clone(),
            plan_id: Some(plan.plan_id),
        };
        let confirmed = ctx.fresh().with_approval(&plan, &owner.principal);
        let result = host.registry.dispatch(&confirmed, "support.reply", call);
        assert!(result.await.is_err());
    }
    // A person who has not confirmed sends nothing.
    let input = reply(&id, "Unconfirmed");
    let plan = host.plan(&owner, "support.reply", &input).await.unwrap();
    let call = Call {
        mode: Mode::Apply,
        input,
        plan_id: Some(plan.plan_id),
    };
    let bare = owner.fresh();
    let result = host.registry.dispatch(&bare, "support.reply", call);
    assert_eq!(code(result.await), ErrorCode::Forbidden);
    // Machines read the state, not the text. Only staff reading is delivery.
    let get = json!({"id": host.open(&host.player(), "New").await, "limit": 10});
    for (ctx, state) in [
        (&agent, "queued"),
        (&api, "queued"),
        (&tern, "queued"),
        (&owner, "queued"),
        (&agent, "delivered"),
    ] {
        let read = host.read(ctx, "support.get", get.clone()).await.unwrap();
        assert_eq!(read["messages"][0]["delivery"], state);
        let body = read["messages"][0]["body"].as_str().unwrap();
        let person = ctx.principal.kind() == PrincipalKind::Staff && ctx.agent_surface().is_none();
        assert_eq!(body == "New", person, "{body}");
        assert!(person || body.contains("needs a staff session"));
        assert!(
            !read["actions"]
                .as_array()
                .unwrap()
                .contains(&json!("reply"))
        );
    }
    let thread = host
        .read(&owner, "support.get", json!({"id": id, "limit": 10}))
        .await
        .unwrap();
    assert_eq!(thread["messages"].as_array().unwrap().len(), 1);
    let actions = thread["actions"].as_array().unwrap();
    assert!(actions.contains(&json!("reply")) && actions.contains(&json!("assign")));
}

#[tokio::test]
async fn planned_claims_have_one_winner_and_leads_assign() {
    let host = Host::new();
    let staff = [AccountId::generate(), AccountId::generate()];
    let [one, two] = staff.map(|id| host.staff(id, SUPPORTER));
    let id = host.open(&host.player(), "Help").await;
    let claim = json!({"id": id, "expected_revision": 1});
    // Both reviewed the same free conversation before either applied.
    let first = host.plan(&one, "support.claim", &claim).await.unwrap();
    let second = host.plan(&two, "support.claim", &claim).await.unwrap();
    host.apply(&one, "support.claim", claim.clone(), &first)
        .await
        .unwrap();
    let lost = host
        .apply(&two, "support.claim", claim, &second)
        .await
        .unwrap_err();
    assert_eq!(lost.code, ErrorCode::Conflict);
    assert!(lost.message.contains(&staff[0].to_string()), "{lost:?}");

    // A colleague cannot escalate it, a moderator without support.respond can
    // assign and escalate but neither claim nor answer.
    let escalate = json!({"id": id, "expected_revision": 2});
    let refused = host.run(&two, "support.escalate", escalate).await;
    assert_eq!(code(refused), ErrorCode::Forbidden);
    let assign = json!({"id": id, "expected_revision": 2, "assignee": staff[1]});
    let refused = host.run(&one, "support.assign", assign.clone()).await;
    assert_eq!(code(refused), ErrorCode::Forbidden);
    let lead = host.staff(AccountId::generate(), &["support.read", "support.assign"]);
    for op in ["support.claim", "support.close"] {
        assert_eq!(
            code(host.step(&lead, op, &id).await),
            ErrorCode::Forbidden,
            "{op}"
        );
    }
    let moved = host.run(&lead, "support.assign", assign).await.unwrap();
    assert_eq!(moved["assignee"], json!(staff[1]));
    assert_eq!(
        code(host.run(&one, "support.reply", reply(&id, "Hi")).await),
        ErrorCode::Forbidden
    );
    host.run(&two, "support.reply", reply(&id, "Hi"))
        .await
        .unwrap();
    let stale = json!({"id": id, "expected_revision": 2});
    assert_eq!(
        code(host.run(&two, "support.resolve", stale).await),
        ErrorCode::Conflict
    );
    // The owner escalates their own, the moderator hands it on.
    let escalated = host.step(&two, "support.escalate", &id).await.unwrap();
    assert_eq!(escalated["state"], "escalated");
    let assign = json!({"id": id, "expected_revision": escalated["revision"],
        "assignee": staff[0]});
    host.run(&lead, "support.assign", assign).await.unwrap();
    host.step(&lead, "support.escalate", &id).await.unwrap();
}
