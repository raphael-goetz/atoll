//! Kraken lifecycle invariants across the operation registry's plan and apply boundary.
#![cfg(test)]

use atoll_kraken::{
    Kraken, Schema, builtin,
    history::{Reason, Subject},
};
use atoll_ops::{
    AuditEvent, AuditSink, Authority, Call, Context, Mode, Plan, Principal, PrincipalKind,
    Registry, WriteServices,
};
use atoll_store::{Store, WriteTx};
use atoll_types::{AccountId, ApiError, ErrorCode, NetworkId, TokenId};
use serde_json::{Value, json};

struct TestHost;

impl Authority for TestHost {
    fn check(&self, _: &Principal, _: &str, _: Option<&WriteTx>) -> Result<(), ApiError> {
        Ok(())
    }
}

impl AuditSink for TestHost {
    fn record(&self, _: &mut WriteTx, _: &AuditEvent<'_>) -> Result<(), ApiError> {
        Ok(())
    }
}

struct Fixture {
    ops: Registry,
    store: Store,
    network: NetworkId,
    cms: Kraken,
    _dir: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let network = NetworkId::generate();
        let cms = Kraken::new(store.clone(), network);
        let mut schema = Schema::new("card", 1, json!({"type":"object"}));
        schema.references.insert("/target".into(), "card".into());
        cms.register_schema(schema).unwrap();
        // Menus name operations of the control plane, as on a real host.
        let mut ops = Registry::standard().unwrap();
        atoll_ops::control::register(&mut ops).unwrap();
        Self {
            ops,
            store,
            network,
            cms,
            _dir: dir,
        }
    }

    fn client(&self, account: AccountId, kind: PrincipalKind) -> Client<'_> {
        self.client_with_grants(
            account,
            kind,
            [
                "content.read",
                "cms.write",
                "cms.review",
                "content.publish",
                "ops.production",
            ],
        )
    }

    fn client_with_grants(
        &self,
        account: AccountId,
        kind: PrincipalKind,
        grants: impl IntoIterator<Item = &'static str>,
    ) -> Client<'_> {
        let mut principal = Principal::new(account.to_string(), grants).authenticated(
            kind,
            TokenId::generate(),
            TestHost,
        );
        principal.scope = format!("network:{}", self.network);
        Client {
            ops: &self.ops,
            ctx: Context::new(principal)
                .with_service(WriteServices::new(self.store.clone(), TestHost)),
        }
    }
}

struct Client<'a> {
    ops: &'a Registry,
    ctx: Context,
}

impl Client<'_> {
    async fn inspect(&self, name: &str, input: Value) -> Result<Value, ApiError> {
        self.ops
            .dispatch(
                &self.ctx.fresh(),
                name,
                Call {
                    input,
                    ..Call::default()
                },
            )
            .await
    }

    async fn plan(&self, name: &str, input: Value) -> (Plan, Call) {
        let call = Call {
            mode: Mode::Plan,
            input: input.clone(),
            plan_id: None,
        };
        let plan: Plan = serde_json::from_value(
            self.ops
                .dispatch(&self.ctx.fresh(), name, call)
                .await
                .unwrap(),
        )
        .unwrap();
        let apply = Call {
            mode: Mode::Apply,
            input,
            plan_id: Some(plan.plan_id),
        };
        (plan, apply)
    }

    async fn change(&self, name: &str, input: Value) -> Value {
        let (_, apply) = self.plan(name, input).await;
        self.ops
            .dispatch(&self.ctx.fresh(), name, apply)
            .await
            .unwrap()
    }

    async fn submit(&self, id: &Value, expected: u64) -> Value {
        let result = self
            .change(
                "kraken.review.request",
                json!({"draft_id":id, "expected":expected}),
            )
            .await;
        json!({"draft_id":id,"candidate":result["candidate"]})
    }
}

const REGISTER: &str = "kraken.schema.register";

#[tokio::test]
async fn schema_registration_requires_interactive_staff_and_both_grants() {
    let f = Fixture::new();
    assert!(f.ops.mcp_allowed(REGISTER));
    assert_eq!(
        f.ops
            .descriptor_by_tool("kraken_schema_register")
            .unwrap()
            .name,
        REGISTER
    );
    let account = AccountId::generate();
    let input = json!({"schema":Schema::new("quest", 1, json!({"type":"object"}))});
    for client in [
        f.client_with_grants(account, PrincipalKind::Staff, ["cms.review"]),
        f.client_with_grants(account, PrincipalKind::Staff, ["content.read", "cms.write"]),
        f.client(account, PrincipalKind::Agent),
        f.client(account, PrincipalKind::Api),
    ] {
        let call = Call {
            mode: Mode::Plan,
            input: input.clone(),
            plan_id: None,
        };
        let error = f
            .ops
            .dispatch(&client.ctx, REGISTER, call)
            .await
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::Forbidden);
    }
    assert!(f.cms.schema("quest", 1).unwrap().is_none());
}

struct RejectAudit;

impl AuditSink for RejectAudit {
    fn record(&self, _: &mut WriteTx, event: &AuditEvent<'_>) -> Result<(), ApiError> {
        assert_eq!(event.operation, REGISTER);
        Err(ApiError::new(ErrorCode::Unavailable, "Audit unavailable"))
    }
}

#[tokio::test]
async fn schema_registration_commits_definition_receipt_and_audit_together() {
    let f = Fixture::new();
    let account = AccountId::generate();
    let staff = f.client_with_grants(
        account,
        PrincipalKind::Staff,
        ["content.read", "cms.review"],
    );
    let definition = Schema::new("quest", 1, json!({"type":"object"}));
    let input = json!({"schema":definition});
    let previous = f.cms.mutation_history(20, None).unwrap().items;
    let catalog = staff
        .inspect("kraken.schema.list", json!({}))
        .await
        .unwrap();
    let impact = staff.inspect(REGISTER, input.clone()).await.unwrap();
    let (plan, apply) = staff.plan(REGISTER, input.clone()).await;
    assert_eq!(impact, json!(plan.impact));
    assert!(f.cms.schema("quest", 1).unwrap().is_none());

    // Fail the host audit after the domain write. The original plan and
    // request must still be usable and neither catalog nor evidence may leak.
    let request = staff.ctx.fresh();
    let failing = request
        .clone()
        .with_service(WriteServices::new(f.store.clone(), RejectAudit));
    let error = f
        .ops
        .dispatch(&failing, REGISTER, apply.clone())
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Unavailable);
    assert!(f.cms.schema("quest", 1).unwrap().is_none());
    assert_eq!(
        staff
            .inspect("kraken.schema.list", json!({}))
            .await
            .unwrap(),
        catalog
    );
    assert_eq!(f.cms.mutation_history(20, None).unwrap().items, previous);

    let first = f
        .ops
        .dispatch(&request, REGISTER, apply.clone())
        .await
        .unwrap();
    assert_eq!(first, json!({"schema":"quest","version":1}));
    assert_eq!(
        f.ops.dispatch(&request, REGISTER, apply).await.unwrap(),
        first
    );
    assert_eq!(
        staff.inspect("kraken.schema.get", first).await.unwrap(),
        json!(definition)
    );
    let duplicate = staff.inspect(REGISTER, input).await.unwrap_err();
    assert_eq!(duplicate.code, ErrorCode::Conflict);
    assert_eq!(duplicate.details["path"], "/version");

    let evidence = f.cms.mutation_history(20, None).unwrap().items;
    assert_eq!(evidence.len(), previous.len() + 1);
    let event = &evidence[0];
    assert_eq!(event.network, f.network);
    assert_eq!(event.actor, Subject::Account(account));
    assert_eq!(event.delegation, None);
    assert_eq!(event.action, REGISTER);
    assert_eq!(event.reason, Reason::Plan(plan.plan_id));
    assert_eq!(event.correlation, request.request_id);
    assert_ne!(event.before, event.after);
}

#[tokio::test]
async fn custom_registration_cannot_replace_trusted_catalog_families() {
    let f = Fixture::new();
    let staff = f.client(AccountId::generate(), PrincipalKind::Staff);
    for builtin in builtin::BindingCatalog::default().schemas() {
        let schema = Schema::new(&builtin.id, builtin.version + 1, json!({"type":"object"}));
        let error = staff
            .inspect(REGISTER, json!({"schema":schema}))
            .await
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput, "{}", builtin.id);
        assert_eq!(error.details["path"], "/id");
        assert_eq!(error.details["schema"], builtin.id);
    }
}

#[tokio::test]
async fn schema_registration_rechecks_live_entries_and_preserves_existing_pins() {
    let f = Fixture::new();
    let staff = f.client(AccountId::generate(), PrincipalKind::Staff);
    for (definition, path) in [
        (Schema::new("card", 0, json!({})), "/version"),
        (Schema::new("card", 2, json!({"type":"unknown"})), "/type"),
    ] {
        let error = staff
            .inspect(REGISTER, json!({"schema":definition}))
            .await
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput);
        assert_eq!(error.details["path"], path);
    }

    let original = f.cms.schema("card", 1).unwrap().unwrap();
    let mut next = original.clone();
    next.version = 2;
    next.json_schema = json!({"type":"object","required":["rank"]});
    let input = json!({"schema":next});
    let (_, apply) = staff.plan(REGISTER, input.clone()).await;
    let entry = f
        .cms
        .create(
            "hub:notice".parse().unwrap(),
            "card",
            1,
            json!({"title":"Notice"}),
        )
        .unwrap();
    let stale = f
        .ops
        .dispatch(&staff.ctx.fresh(), REGISTER, apply)
        .await
        .unwrap_err();
    let fresh = staff.inspect(REGISTER, input).await.unwrap_err();
    for error in [stale, fresh] {
        assert_eq!(error.code, ErrorCode::InvalidInput);
        assert_eq!(error.details["path"], "/rank");
        assert_eq!(error.details["key"], "hub:notice");
        assert_eq!(error.details["id"], json!(entry.id));
    }
    assert!(f.cms.schema("card", 2).unwrap().is_none());

    next.json_schema = json!({
        "type":"object","required":["title"],"properties":{"title":{"type":"string"}}
    });
    let (plan, apply) = staff.plan(REGISTER, json!({"schema":next})).await;
    assert_eq!(plan.impact.changes["checked"], 1);
    let result = f
        .ops
        .dispatch(&staff.ctx.fresh(), REGISTER, apply)
        .await
        .unwrap();
    assert_eq!(result, json!({"schema":"card","version":2}));
    assert_eq!(f.cms.schema("card", 1).unwrap(), Some(original));
    assert_eq!(f.cms.schema("card", 2).unwrap(), Some(next));
    assert_eq!(f.cms.get(entry.id, None).unwrap(), Some(entry));
}

#[tokio::test]
async fn schema_registration_checks_references_beyond_the_first_page() {
    let f = Fixture::new();
    let staff = f.client(AccountId::generate(), PrincipalKind::Staff);
    for i in 0..32 {
        f.cms
            .create(
                format!("hub:card-{i}").parse().unwrap(),
                "card",
                1,
                json!({}),
            )
            .unwrap();
    }
    let last = f
        .cms
        .create(
            "hub:last".parse().unwrap(),
            "card",
            1,
            json!({"icon":atoll_types::ContentId::generate()}),
        )
        .unwrap();
    let mut next = Schema::new("card", 2, json!({"type":"object"}));
    next.references.insert("/icon".into(), "card".into());
    let input = json!({"schema":next});
    let first = staff
        .inspect("kraken.schema.check", json!({"schema":next,"limit":32}))
        .await
        .unwrap();
    assert!(
        first["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|row| row["issue"].is_null())
    );
    assert!(!first["next_cursor"].is_null());
    let rejected = staff.inspect(REGISTER, input).await.unwrap_err();
    assert_eq!(rejected.code, ErrorCode::InvalidInput);
    assert_eq!(rejected.details["id"], json!(last.id));
    assert_eq!(rejected.details["path"], "/icon");
    assert!(f.cms.schema("card", 2).unwrap().is_none());
}

#[tokio::test]
async fn review_discussion_and_rename_preserve_draft_local_references() {
    let f = Fixture::new();
    let author = f.client(AccountId::generate(), PrincipalKind::Agent);
    let staff = f.client(AccountId::generate(), PrincipalKind::Staff);
    let brief =
        json!({"source":"menu brief","assumptions":["Two cards"],"questions":["Which icon?"]});
    let draft = author
        .change(
            "kraken.draft.create",
            json!({
                "environment":"dev", "name":"Menu", "brief":brief
            }),
        )
        .await;
    let id = &draft["draft_id"];
    let details = staff
        .inspect("kraken.draft.get", json!({"draft_id":id}))
        .await
        .unwrap();
    assert_eq!(details["brief"], brief);
    let leaf = author.change("kraken.draft.add", json!({
        "draft_id":id, "expected":0, "key":"hub:leaf", "schema":"card", "version":1, "payload":{}
    })).await;
    let target = &leaf["entry_id"];
    let menu = author
        .change(
            "kraken.draft.add",
            json!({
                "draft_id":id, "expected":1, "key":"hub:menu", "schema":"card", "version":1,
                "payload":{"target":target}
            }),
        )
        .await;
    let filter = json!({"references":target,"key":"hub:menu"});
    let hits = staff
        .inspect("kraken.entry.search", filter.clone())
        .await
        .unwrap();
    assert_eq!(hits["items"], json!([]));
    let first = author.submit(id, 2).await;
    let page = staff
        .inspect("kraken.draft.diff", json!({"draft_id":id, "limit":1}))
        .await
        .unwrap();
    assert_eq!(page["items"].as_array().unwrap().len(), 1);
    assert!(page["next_cursor"].is_string());
    let next = json!({"draft_id":id, "limit":1, "cursor":page["next_cursor"]});
    let last = staff
        .inspect("kraken.draft.diff", next.clone())
        .await
        .unwrap();
    assert_ne!(last["items"][0]["id"], page["items"][0]["id"]);
    assert!(last["next_cursor"].is_null());
    let mut discussion = first.clone();
    discussion["text"] = json!("Check the new link");
    let comment = author
        .change("kraken.review.comment", discussion.clone())
        .await;
    assert_eq!(comment["status"], "in_review");
    discussion["text"] = json!("Use a descriptive key");
    let blocked = staff
        .change("kraken.review.request_changes", discussion)
        .await;
    assert_eq!(blocked["status"], "changes_requested");
    let reviews = staff
        .inspect("kraken.review.list", json!({"draft_id":id}))
        .await
        .unwrap();
    assert_eq!(reviews["items"][0]["agent"], draft["agent"]);
    assert_eq!(
        reviews["items"][1]["decision"]["request_changes"],
        "Use a descriptive key"
    );
    let skipped = author
        .inspect("kraken.review.request", json!({"draft_id":id,"expected":2}))
        .await;
    assert_eq!(skipped.unwrap_err().code, ErrorCode::Conflict);
    author
        .change(
            "kraken.draft.rename",
            json!({
                "draft_id":id,"expected":2,"id":target,"key":"hub:details"
            }),
        )
        .await;
    let old = staff.inspect("kraken.review.approve", first).await;
    assert_eq!(old.unwrap_err().code, ErrorCode::Conflict);
    let stale = staff.inspect("kraken.draft.diff", next).await;
    assert_eq!(stale.unwrap_err().code, ErrorCode::Conflict);
    let current = author.submit(id, 3).await;
    staff.change("kraken.review.approve", current.clone()).await;
    staff.change("kraken.release.publish", current).await;
    let hits = staff.inspect("kraken.entry.search", filter).await.unwrap();
    assert_eq!(hits["items"].as_array().unwrap().len(), 1);
    assert_eq!(hits["items"][0]["id"], menu["entry_id"]);
    let renamed = staff
        .inspect("kraken.entry.get", json!({"id":target}))
        .await
        .unwrap();
    assert_eq!(renamed["key"], "hub:details");
}

#[tokio::test]
async fn discard_is_terminal_and_retirement_requires_confirmation_even_in_dev() {
    let f = Fixture::new();
    let entry = f
        .cms
        .create("hub:old".parse().unwrap(), "card", 1, json!({}))
        .unwrap();
    let issuer = AccountId::generate();
    let author = f.client(issuer, PrincipalKind::Agent);
    let sibling = f.client(issuer, PrincipalKind::Agent);
    let staff = f.client(AccountId::generate(), PrincipalKind::Staff);
    let input = json!({"name":"Retire card","environment":"dev"});
    let draft = author.change("kraken.draft.create", input.clone()).await;
    let retire = |draft: &Value| json!({"draft_id":draft["draft_id"],"id":entry.id,"expected":0});
    let denied = sibling
        .inspect("kraken.draft.tombstone", retire(&draft))
        .await;
    assert_eq!(denied.unwrap_err().code, ErrorCode::Forbidden);
    author
        .change("kraken.draft.tombstone", retire(&draft))
        .await;
    let version = json!({"draft_id":draft["draft_id"],"expected":1});
    let closed = author.change("kraken.draft.discard", version.clone()).await;
    assert_eq!(closed["status"], "discarded");
    let rejected = author.inspect("kraken.review.request", version).await;
    assert_eq!(rejected.unwrap_err().code, ErrorCode::Conflict);
    assert_eq!(f.cms.get(entry.id, None).unwrap(), Some(entry.clone()));

    let draft = author.change("kraken.draft.create", input).await;
    author
        .change("kraken.draft.tombstone", retire(&draft))
        .await;
    let decision = author.submit(&draft["draft_id"], 1).await;
    staff
        .change("kraken.review.approve", decision.clone())
        .await;
    let name = "kraken.release.publish";
    let (plan, apply) = staff.plan(name, decision).await;
    assert_eq!(plan.impact.approvals, ["ops.production"]);
    assert_eq!(plan.impact.changes["retirements"], json!([entry.id]));
    let denied = f
        .ops
        .dispatch(&staff.ctx.fresh(), name, apply.clone())
        .await;
    assert_eq!(denied.unwrap_err().code, ErrorCode::Forbidden);
    assert!(!f.cms.get(entry.id, None).unwrap().unwrap().tombstone);
    let confirmed = staff.ctx.fresh().with_approval(&plan, &staff.ctx.principal);
    f.ops.dispatch(&confirmed, name, apply).await.unwrap();
    assert!(f.cms.get(entry.id, None).unwrap().unwrap().tombstone);
    assert!(
        f.cms
            .active_release("dev")
            .unwrap()
            .unwrap()
            .content
            .is_empty()
    );
}

#[tokio::test]
async fn api_delegation_cannot_use_staff_drafts_and_validation_keeps_the_reviewed_graph() {
    let f = Fixture::new();
    let account = AccountId::generate();
    let staff = f.client(account, PrincipalKind::Staff);
    let api = f.client(account, PrincipalKind::Api);
    let leaf = f
        .cms
        .create(
            "hub:leaf".parse().unwrap(),
            "card",
            1,
            json!({"title":"original"}),
        )
        .unwrap();
    let menu = f
        .cms
        .create(
            "hub:menu".parse().unwrap(),
            "card",
            1,
            json!({"target":leaf.id}),
        )
        .unwrap();
    let open = json!({"name":"Copy", "environment":"dev"});
    let personal = staff.change("kraken.draft.create", open.clone()).await;
    let patch = |draft: &Value| {
        json!({"draft_id":draft["draft_id"],"id":menu.id,"expected":0,
        "edits":[{"path":"/title","value":"New title"}]})
    };
    let denied = api.inspect("kraken.draft.patch", patch(&personal)).await;
    assert_eq!(denied.unwrap_err().code, ErrorCode::Forbidden);

    let draft = api.change("kraken.draft.create", open).await;
    assert_eq!(
        draft["agent"],
        json!(api.ctx.principal.credential().unwrap())
    );
    api.change("kraken.draft.patch", patch(&draft)).await;
    let inspect = json!({"draft_id":draft["draft_id"],"expected":1});
    let decision = api.submit(&draft["draft_id"], 1).await;
    let before = staff
        .inspect("kraken.draft.validate", inspect.clone())
        .await
        .unwrap();
    let blocked = staff
        .inspect("kraken.release.publish", decision.clone())
        .await;
    assert_eq!(blocked.unwrap_err().code, ErrorCode::Conflict);
    f.cms
        .update(leaf.id, 1, 1, json!({"title":"newer"}))
        .unwrap();
    let after = staff
        .inspect("kraken.draft.validate", inspect)
        .await
        .unwrap();
    assert_eq!(before, after);
    staff
        .change("kraken.review.approve", decision.clone())
        .await;
    staff.change("kraken.release.publish", decision).await;
    let live = f.cms.active_release("dev").unwrap().unwrap();
    assert_eq!(live.content[&leaf.id].reference(), leaf.reference());
    assert_eq!(json!(live.digest), before["digest"]);
}

#[tokio::test]
async fn an_old_route_to_a_missing_group_does_not_stop_another_edit() {
    let f = Fixture::new();
    let staff = f.client(AccountId::generate(), PrincipalKind::Staff);
    staff
        .change("kraken.schema.install_gameplay", json!({}))
        .await;
    // A release whose group disappeared later. This handle asks for no group.
    let gone = atoll_types::GroupId::generate();
    let settings = |routes: Value| json!({"routes": routes, "events": {}, "flags": {}});
    let row = f
        .cms
        .create(
            "hub:network".parse().unwrap(),
            builtin::NETWORK_SETTINGS,
            1,
            settings(json!({"duel": gone, "race": gone})),
        )
        .unwrap();
    let author = AccountId::generate();
    let draft = f.cms.create_draft("dev", "Routes", author).unwrap();
    let edits = [atoll_kraken::DraftEdit::Pin(row.reference())];
    let draft = f
        .cms
        .save_draft(draft.id, draft.edit_version, &edits)
        .unwrap();
    let candidate = f.cms.submit_draft(draft.id, draft.edit_version).unwrap();
    f.cms.publish(draft.id, candidate.digest, author).unwrap();

    let opened = staff
        .change(
            "kraken.draft.create",
            json!({"environment":"dev", "name":"One route less"}),
        )
        .await;
    let id = &opened["draft_id"];
    let patch = |expected: u64, edits: Value| json!({"draft_id": id, "expected": expected, "id": row.id, "edits": edits});
    let removed = json!([{"remove": "/routes/race"}]);
    staff.change("kraken.draft.patch", patch(0, removed)).await;
    let check = |expected: u64| {
        let input = json!({"draft_id": id, "expected": expected});
        staff.inspect("kraken.draft.validate", input)
    };
    check(1).await.unwrap();
    let other = atoll_types::GroupId::generate();
    let moved = json!([{"path": "/routes/duel", "value": other}]);
    staff.change("kraken.draft.patch", patch(1, moved)).await;
    let error = check(2).await.unwrap_err();
    assert_eq!(error.details["path"], "/routes/duel", "{error:?}");
}

#[tokio::test]
async fn a_route_to_an_unknown_group_cannot_enter_review() {
    let f = Fixture::new();
    let staff = f.client(AccountId::generate(), PrincipalKind::Staff);
    staff
        .change("kraken.schema.install_gameplay", json!({}))
        .await;
    let draft = staff
        .change(
            "kraken.draft.create",
            json!({"environment":"dev", "name":"Routes"}),
        )
        .await;
    let id = &draft["draft_id"];
    let entry = staff
        .change(
            "kraken.draft.add",
            json!({"draft_id":id, "expected":0, "key":"hub:network",
                "schema":builtin::NETWORK_SETTINGS, "version":1,
                "payload":{"routes":{"duel":atoll_types::GroupId::generate()}}}),
        )
        .await;
    let input = json!({"draft_id":id, "expected":1});
    for operation in ["kraken.review.request", "kraken.draft.validate"] {
        let error = staff.inspect(operation, input.clone()).await.unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput);
        assert_eq!(error.details["id"], entry["entry_id"]);
        assert_eq!(error.details["path"], "/routes/duel");
    }
    let draft = f
        .cms
        .draft(serde_json::from_value(id.clone()).unwrap())
        .unwrap();
    assert!(draft.candidate.is_none());
}

// A fresh installation: built-in schemas, and an author with only the grants
// of the developer role.
#[tokio::test]
async fn binding_a_menu_reward_also_needs_the_settlement_grant() {
    let f = Fixture::new();
    let staff = f.client(AccountId::generate(), PrincipalKind::Staff);
    for op in ["schema.install_packs", "schema.install_interactions"] {
        staff.change(&format!("kraken.{op}"), json!({})).await;
    }
    let account = AccountId::generate();
    let author = f.client_with_grants(account, PrincipalKind::Staff, ["content.read", "cms.write"]);
    let reader = f.client_with_grants(account, PrincipalKind::Staff, ["content.read"]);
    let draft = author
        .change(
            "kraken.draft.create",
            json!({"environment": "dev", "name": "Shop"}),
        )
        .await;
    let id = &draft["draft_id"];
    let add = |key: &str, expected: u64, schema: &str, payload: Value| {
        let version = match schema {
            builtin::MENU => builtin::INTERACTION_VERSION,
            _ => 1,
        };
        json!({"draft_id": id, "expected": expected, "key": key, "schema": schema,
            "version": version, "payload": payload})
    };
    let icon = author
        .change(
            "kraken.draft.add",
            add(
                "hub:ticket",
                0,
                builtin::ITEM,
                json!({
                    "display_name": [{"text": "Ticket"}], "material": "minecraft:paper"
                }),
            ),
        )
        .await["entry_id"]
        .clone();
    let menu = |action: Value| {
        json!({
            "locales": {"network_default": "en", "required": []},
            "opened_by": [icon],
            "pages": [{
                "title": {"translations": {}, "packaged": "Shop"}, "rows": 1,
                "slots": [{"index": 0, "item": icon, "action": action,
                    "label": {"translations": {}, "packaged": "Ticket"}}]
            }]
        })
    };
    let target = author
        .change(
            "kraken.draft.add",
            add("hub:games", 1, builtin::MENU, menu(Value::Null)),
        )
        .await["entry_id"]
        .clone();
    let open = menu(json!({"kind": "open_menu", "menu": target}));
    author
        .change("kraken.draft.add", add("hub:shop", 2, builtin::MENU, open))
        .await;
    let check = json!({"draft_id": id, "expected": 3});
    author
        .inspect("kraken.draft.validate", check.clone())
        .await
        .unwrap();
    // Validating never lends a reader the author's authority.
    let denied = reader.inspect("kraken.draft.validate", check).await;
    assert_eq!(
        denied.unwrap_err().details["path"],
        "/pages/0/slots/0/action/menu"
    );

    // Editing a menu alone must not grant the power to create money.
    let call = Call {
        mode: Mode::Plan,
        input: add(
            "hub:refused",
            3,
            builtin::MENU,
            menu(json!({"kind": "give_reward", "reward": target})),
        ),
        plan_id: None,
    };
    let error = author
        .ops
        .dispatch(&author.ctx.fresh(), "kraken.draft.add", call)
        .await
        .unwrap_err();
    assert_eq!(error.details["path"], "/pages/0/slots/0/action/reward");

    // The remaining kinds need the schemas of a game, a kit and the network.
    staff
        .change("kraken.schema.install_gameplay", json!({}))
        .await;
    let kit = json!({"inventory_slots": 9, "entries": [
        {"id": "kitentry_01J00000000000000000000001", "slot": 0, "item": icon, "quantity": 1}]});
    let kit = author
        .change("kraken.draft.add", add("hub:kit", 3, builtin::KIT, kit))
        .await["entry_id"]
        .clone();
    let routes = json!({"routes": {"duel": atoll_types::GroupId::generate()}});
    let settings = author
        .change(
            "kraken.draft.add",
            add("hub:network", 4, builtin::NETWORK_SETTINGS, routes),
        )
        .await["entry_id"]
        .clone();
    for (n, action) in [
        json!({"kind": "give_kit", "kit": kit}),
        json!({"kind": "transfer", "network": settings, "route": "duel"}),
        json!({"kind": "run_operation", "operation": "group.scale", "parameters": {"replicas": 1}}),
    ]
    .into_iter()
    .enumerate()
    {
        let input = add(
            &format!("hub:menu{n}"),
            5 + n as u64,
            builtin::MENU,
            menu(action),
        );
        author.change("kraken.draft.add", input).await;
    }
    let unknown = json!({"kind": "run_operation", "operation": "group.scal", "parameters": {}});
    let input = add("hub:typo", 8, builtin::MENU, menu(unknown));
    let error = author.inspect("kraken.draft.add", input).await.unwrap_err();
    assert_eq!(error.details["path"], "/pages/0/slots/0/action/operation");
    let reward = author
        .change(
            "kraken.draft.add",
            add(
                "hub:bonus",
                8,
                builtin::REWARD,
                json!({"grants":[
                    {"kind":"currency","currency":"hub:tokens","amount":10}
                ]}),
            ),
        )
        .await["entry_id"]
        .clone();
    let allowed = f.client_with_grants(
        account,
        PrincipalKind::Staff,
        ["content.read", "cms.write", "rewards.settle"],
    );
    allowed
        .change(
            "kraken.draft.add",
            add(
                "hub:claim",
                9,
                builtin::MENU,
                menu(json!({"kind":"give_reward","reward":reward})),
            ),
        )
        .await;
    // Every action binds. This host has no groups, so the operation refuses
    // the route, and the check of the actions runs without it.
    let draft = serde_json::from_value(id.clone()).unwrap();
    let cms = Kraken::new(f.store.clone(), f.network)
        .with_binding_permissions(["cms.write", "rewards.settle"]);
    cms.submit_draft(draft, 10).unwrap();
}

// The state of every host that installed the menu schema before this build.
#[tokio::test]
async fn a_host_with_the_first_menu_schema_gets_the_current_one_and_keeps_its_menus() {
    let f = Fixture::new();
    let staff = f.client(AccountId::generate(), PrincipalKind::Staff);
    staff.change("kraken.schema.install_packs", json!({})).await;
    for mut schema in builtin::BindingCatalog::default().schemas() {
        if [builtin::MENU, builtin::NPC].contains(&schema.id.as_str()) {
            schema.version = 1;
            schema.migrations.clear();
            let actions = &mut schema.json_schema["x-atoll-actions"];
            actions.as_object_mut().unwrap().remove("unlisted").unwrap();
            for (kind, grant) in [("give_kit", "kits.give"), ("transfer", "routes.transfer")] {
                actions["destinations"][kind]["permission"] = json!(grant);
            }
            f.cms.register_schema(schema).unwrap();
        }
    }
    let draft = staff
        .change(
            "kraken.draft.create",
            json!({"environment": "dev", "name": "Shop"}),
        )
        .await;
    let id = &draft["draft_id"];
    let icon = staff
        .change(
            "kraken.draft.add",
            json!({"draft_id": id, "expected": 0, "key": "hub:gem", "schema": builtin::ITEM,
                "version": 1, "payload": {
                    "display_name": [{"text": "Gem"}], "material": "minecraft:emerald"}}),
        )
        .await["entry_id"]
        .clone();
    let text = json!({"translations": {}, "packaged": "Shop"});
    let menu = json!({"locales": {"network_default": "en", "required": []},
        "pages": [{"title": text, "rows": 1, "slots": [
            {"index": 0, "item": icon, "label": text, "action": null}]}]});
    let menu = staff
        .change(
            "kraken.draft.add",
            json!({"draft_id": id, "expected": 1, "key": "hub:shop", "schema": builtin::MENU,
                "version": 1, "payload": menu}),
        )
        .await["entry_id"]
        .clone();
    let action = json!([{"path": "/pages/0/slots/0/action", "value":
        {"kind": "run_operation", "operation": "group.scale", "parameters": {}}}]);
    let edit = |edits: &Value, version: Value| json!({"draft_id": id, "expected": 2, "id": menu, "edits": edits, "version": version});
    // The first version has no operations, and the current one is not there yet.
    let patch = "kraken.draft.patch";
    let current = json!(builtin::INTERACTION_VERSION);
    let refused = staff.inspect(patch, edit(&action, Value::Null)).await;
    assert_eq!(refused.unwrap_err().code, ErrorCode::InvalidInput);
    let refused = staff.inspect(patch, edit(&action, current.clone())).await;
    assert_eq!(refused.unwrap_err().code, ErrorCode::NotFound);

    let install = "kraken.schema.install_interactions";
    let added = staff.change(install, json!({})).await;
    assert_eq!(
        added["added"],
        json!([builtin::MENU, builtin::NPC, builtin::HOLOGRAM])
    );
    assert_eq!(staff.change(install, json!({})).await["added"], json!([]));

    // The menu of the first version is still valid as it is. It takes the new
    // actions once an edit moves it to the current version.
    let check = json!({"draft_id": id, "expected": 2});
    staff.inspect("kraken.draft.validate", check).await.unwrap();
    staff
        .inspect(patch, edit(&json!([]), Value::Null))
        .await
        .unwrap_err();
    staff.change(patch, edit(&action, current)).await;
    let check = json!({"draft_id": id, "expected": 3});
    staff.inspect("kraken.draft.validate", check).await.unwrap();
}

// Schema versions are immutable, and mobs gained fields within version 1.
#[tokio::test]
async fn an_older_mob_type_does_not_stop_the_pack_types() {
    let f = Fixture::new();
    let staff = f.client(AccountId::generate(), PrincipalKind::Staff);
    let schemas = builtin::BindingCatalog::default().schemas();
    let mut old = schemas
        .into_iter()
        .find(|schema| schema.id == builtin::MOB)
        .unwrap();
    let fields = old.json_schema["properties"].as_object_mut().unwrap();
    fields.remove("animations").unwrap();
    f.cms.register_schema(old).unwrap();

    let done = staff.change("kraken.schema.install_packs", json!({})).await;
    assert_eq!(done["differing"], json!([builtin::MOB]));
    let added = done["added"].as_array().unwrap();
    assert!(added.contains(&json!(builtin::RIG)), "{done}");
    assert!(!added.contains(&json!(builtin::MOB)), "{done}");
}
