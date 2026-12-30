//! Exercise identity operations at the same dispatch boundary as the adapters.
#![cfg(test)]

use atoll_auth::{Authenticator, registry};
use atoll_ops::{
    Call, Context, Mode, Plan, PlanId, PrincipalKind, Registry,
    audit::{AuditRow, Outcome},
    auth::{Account, AccountState, Role, Scope},
};
use atoll_store::Store;
use atoll_types::{AccountId, ApiError, ErrorCode, OperationId, Page};
use serde_json::{Value, json};

pub(super) struct Fixture {
    pub(super) store: Store,
    pub(super) auth: Authenticator,
    pub(super) registry: Registry,
    pub(super) owner: Context,
    _dir: tempfile::TempDir,
}

pub(super) fn staff(
    auth: &Authenticator,
    handle: &str,
    password: &str,
    scope: Option<Scope>,
) -> Context {
    let session = auth.login(handle, password, "test").unwrap();
    let principal = auth
        .authenticate(&session.token, PrincipalKind::Staff, scope)
        .unwrap();
    auth.context(principal)
}

pub(super) fn apply_call(plan: &Plan, input: Value) -> Call {
    Call {
        input,
        mode: Mode::Apply,
        plan_id: Some(plan.plan_id),
    }
}

impl Fixture {
    pub(super) fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let auth = Authenticator::new(store.clone());
        let password = OperationId::generate().to_string();
        auth.bootstrap("owner", "Owner", &password).unwrap();
        Self {
            store,
            owner: staff(&auth, "owner", &password, None),
            auth,
            registry: registry().unwrap(),
            _dir: dir,
        }
    }

    pub(super) async fn plan(
        &self,
        ctx: &Context,
        name: &str,
        input: &Value,
    ) -> Result<Plan, ApiError> {
        let call = Call {
            input: input.clone(),
            mode: Mode::Plan,
            plan_id: None,
        };
        let result = self.registry.dispatch(&ctx.fresh(), name, call).await?;
        Ok(serde_json::from_value(result).unwrap())
    }

    pub(super) async fn change(
        &self,
        ctx: &Context,
        name: &str,
        input: Value,
    ) -> Result<Value, ApiError> {
        let plan = self.plan(ctx, name, &input).await?;
        let approved = ctx.fresh().with_approval(&plan, &ctx.principal);
        self.registry
            .dispatch(&approved, name, apply_call(&plan, input))
            .await
    }

    pub(super) async fn account(&self, handle: &str) -> (AccountId, String) {
        let password = OperationId::generate().to_string();
        let input = json!({"handle": handle, "display_name": "Staff", "password": password});
        let result = self
            .change(&self.owner, "account.create", input)
            .await
            .unwrap();
        // The person has already chosen their own password.
        self.auth.reset_password(handle, &password).unwrap();
        (serde_json::from_value(result).unwrap(), password)
    }

    pub(super) async fn read(&self, name: &str, input: Value) -> Value {
        self.registry
            .dispatch(
                &self.owner.fresh(),
                name,
                Call {
                    input,
                    ..Call::default()
                },
            )
            .await
            .unwrap()
    }
}

#[tokio::test]
async fn audit_capabilities_are_independent_and_each_page_is_audited() {
    let f = Fixture::new();
    let (id, password) = f.account("inspector").await;
    let assign = |role: &str, remove: bool| json!({"account_id":id, "role":role, "remove":remove});
    f.change(&f.owner, "role.assign", assign("duty.audit", false))
        .await
        .unwrap();
    let inspector = staff(&f.auth, "inspector", &password, None);
    assert!(inspector.principal.allows("audit.read"));
    assert!(!inspector.principal.allows("audit.export"));
    assert!(!inspector.principal.allows("audit.retention"));
    let preview = f
        .registry
        .dispatch(
            &inspector.fresh(),
            "privacy.retention.preview",
            Call::default(),
        )
        .await;
    assert!(matches!(preview, Err(e) if e.code == ErrorCode::Forbidden));
    let denied = inspector.fresh();
    let marker = "protected-filter-marker";
    let error = f
        .registry
        .dispatch(
            &denied,
            "audit.export",
            Call {
                input: json!({"target":marker}),
                ..Default::default()
            },
        )
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert!(!json!(error).to_string().contains(marker));

    f.change(&f.owner, "role.assign", assign("duty.audit", true))
        .await
        .unwrap();
    for (role, grant) in [
        ("archivist", "audit.export"),
        ("custodian", "audit.retention"),
    ] {
        f.change(
            &f.owner,
            "role.create",
            json!({"name":role, "capabilities":[grant]}),
        )
        .await
        .unwrap();
    }
    f.change(&f.owner, "role.assign", assign("archivist", false))
        .await
        .unwrap();
    let exporter = staff(&f.auth, "inspector", &password, None);
    assert!(!exporter.principal.allows("audit.read"));
    assert!(!exporter.principal.allows("audit.retention"));
    let read = f
        .registry
        .dispatch(&exporter.fresh(), "audit.query", Call::default())
        .await;
    assert!(matches!(read, Err(e) if e.code == ErrorCode::Forbidden));
    let exported = f
        .registry
        .dispatch(
            &exporter,
            "audit.export",
            Call {
                input: json!({"limit":1}),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let page: Page<AuditRow> = serde_json::from_value(exported).unwrap();
    assert_eq!(page.items.len(), 1);
    let cursor = page.next_cursor.unwrap();
    f.change(&f.owner, "role.assign", assign("archivist", true))
        .await
        .unwrap();
    f.change(&f.owner, "role.assign", assign("custodian", false))
        .await
        .unwrap();
    let custodian = staff(&f.auth, "inspector", &password, None);
    assert!(custodian.principal.allows("audit.retention"));
    assert!(!custodian.principal.allows("audit.export"));
    assert!(!custodian.principal.allows("audit.read"));
    let report = f
        .registry
        .dispatch(
            &custodian.fresh(),
            "privacy.retention.preview",
            Call::default(),
        )
        .await
        .unwrap();
    assert!(report["policy"]["audit"].is_number());
    assert!(report.get("items").is_none());
    let revoked = exporter.fresh();
    let retry = f
        .registry
        .dispatch(
            &revoked,
            "audit.export",
            Call {
                input: json!({"cursor":cursor}),
                ..Default::default()
            },
        )
        .await;
    assert!(matches!(retry, Err(e) if e.code == ErrorCode::Forbidden));

    let history = f
        .read("audit.query", json!({"operation":"audit.export"}))
        .await;
    assert!(!history.to_string().contains(marker));
    let page: Page<AuditRow> = serde_json::from_value(history).unwrap();
    for (request, outcome) in [
        (&denied, Outcome::Denied),
        (&exporter, Outcome::Success),
        (&revoked, Outcome::Denied),
    ] {
        let row = page
            .items
            .iter()
            .find(|row| row.request_id == request.request_id)
            .unwrap();
        assert_eq!(row.actor, id.to_string());
        assert_eq!(row.target, "audit.export");
        assert_eq!(row.outcome, outcome);
        assert!(!format!("{row:?}").contains(&id.to_string()));
    }
}

#[tokio::test]
async fn denied_exports_and_evidence_reads_leave_redacted_immutable_records_until_expiry() {
    use atoll_moderation::cases;
    use atoll_ops::{AuditEvent, AuditSink, WriteServices};
    use atoll_store::{ReadTransaction, Storage, Table, WriteTx};
    use atoll_types::{NetworkId, Timestamp, players::PlayerRef};
    use std::time::Duration;

    struct RejectRead;
    impl AuditSink for RejectRead {
        fn record(&self, _: &mut WriteTx, _: &AuditEvent<'_>) -> Result<(), ApiError> {
            unreachable!()
        }

        fn access(&self, tx: &mut WriteTx, row: AuditRow) -> Result<(), ApiError> {
            atoll_auth::AuditLog.access(tx, row)?;
            Err(ApiError::new(ErrorCode::Unavailable, "Interrupted audit"))
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let auth = Authenticator::new(store.clone());
    let secret = OperationId::generate().to_string();
    auth.bootstrap("owner", "Owner", &secret).unwrap();
    let f = Fixture {
        store: store.clone(),
        owner: staff(&auth, "owner", &secret, None),
        auth,
        registry: registry().unwrap(),
        _dir: dir,
    };
    let network = NetworkId::generate();
    let scope = Scope::Network(network);
    let (id, password) = f.account("reviewer").await;
    let mut role = json!({"account_id":id, "role":"moderator", "scope":scope});
    f.change(&f.owner, "role.assign", role.clone())
        .await
        .unwrap();
    let reviewer = staff(&f.auth, "reviewer", &password, Some(scope));
    let marker = "protected conversation excerpt";
    let subject = PlayerRef::generate();
    let case = store
        .write(|tx| {
            Ok(cases::open(
                tx,
                network,
                id,
                subject,
                "Synthetic report".into(),
                &[marker.into()],
                Timestamp::now(),
            )?
            .case_id)
        })
        .unwrap();
    let evidence = "moderation.case.get";
    let lookup = Call {
        input: json!({"id":case}),
        ..Call::default()
    };
    let read = reviewer.fresh();
    let view = f
        .registry
        .dispatch(&read, evidence, lookup.clone())
        .await
        .unwrap();
    assert!(view.to_string().contains(marker));

    let failed = reviewer
        .fresh()
        .with_service(WriteServices::new(store.clone(), RejectRead));
    let error = f
        .registry
        .dispatch(&failed, evidence, lookup.clone())
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Unavailable);
    assert!(!json!(error).to_string().contains(marker));

    let denied = reviewer.fresh();
    let request = Call {
        mode: Mode::Plan,
        input: json!({"reference":subject, "reason":"subject_request"}),
        plan_id: None,
    };
    let result = f
        .registry
        .dispatch(&denied, "privacy.export", request)
        .await;
    assert!(matches!(result, Err(error) if error.code == ErrorCode::Forbidden));
    role["remove"] = json!(true);
    f.change(&f.owner, "role.assign", role).await.unwrap();
    let revoked = reviewer.fresh();
    let result = f.registry.dispatch(&revoked, evidence, lookup).await;
    assert!(matches!(result, Err(error) if error.code == ErrorCode::Forbidden));

    let history = f
        .read(
            "audit.query",
            json!({"actor":id, "scope":reviewer.principal.scope}),
        )
        .await;
    let serialized = history.to_string();
    for private in [marker, &subject.to_string(), &case.to_string()] {
        assert!(!serialized.contains(private));
    }
    let rows: Page<AuditRow> = serde_json::from_value(history).unwrap();
    assert!(
        !rows
            .items
            .iter()
            .any(|row| row.request_id == failed.request_id)
    );
    for (ctx, op, outcome) in [
        (&read, evidence, Outcome::Success),
        (&denied, "privacy.export", Outcome::Denied),
        (&revoked, evidence, Outcome::Denied),
    ] {
        let row = rows
            .items
            .iter()
            .find(|row| row.request_id == ctx.request_id)
            .unwrap();
        assert_eq!(row.actor, id.to_string());
        assert_eq!(row.kind, PrincipalKind::Staff);
        assert_eq!(row.operation, op);
        assert_eq!(row.outcome, outcome);
        assert_eq!(
            row.metadata.reason,
            (outcome == Outcome::Denied).then_some(ErrorCode::Forbidden)
        );
        if op == evidence {
            assert_eq!(row.target, cases::audit_reference(case));
        } else {
            assert_eq!(row.target.len(), 64);
            assert!(row.target.bytes().all(|b| b.is_ascii_hexdigit()));
        }
    }
    // The audit owner appends a fresh sequence even on revocation. No caller
    // can rewrite a prior success or expose it after the policy deadline.
    const ROWS: Table<u64, AuditRow> = Table::new("auth.audit_rows", 1);
    let requests = [read.request_id, denied.request_id, revoked.request_id];
    let records = || {
        store
            .read(|tx| {
                let mut events = Vec::new();
                tx.visit(ROWS, |sequence, row| {
                    if requests.contains(&row.value.request_id) {
                        events.push((sequence, row));
                    }
                    Ok(())
                })?;
                Ok(events)
            })
            .unwrap()
    };
    let original = records();
    assert_eq!(original.len(), 3);
    let now = Timestamp::now();
    let later = |days: u64| now.checked_add(Duration::from_secs(days * 86400)).unwrap();
    f.registry.run_maintenance(&store, later(364)).unwrap();
    assert_eq!(records(), original);
    f.registry.run_maintenance(&store, later(365)).unwrap();
    assert!(records().is_empty());
}

#[tokio::test]
async fn account_creation_requires_confirmation_and_reserves_the_canonical_handle() {
    let f = Fixture::new();
    let password = OperationId::generate().to_string();
    let display = OperationId::generate().to_string();
    let mut input = json!({"handle": "Creator", "display_name": display, "password": password});
    let plan = f.plan(&f.owner, "account.create", &input).await.unwrap();
    assert!(!json!(plan).to_string().contains(&password));
    let call = apply_call(&plan, input.clone());
    let result = f
        .registry
        .dispatch(&f.owner.fresh(), "account.create", call.clone())
        .await;
    assert!(matches!(result, Err(e) if e.code == ErrorCode::Forbidden));
    let approved = f.owner.fresh().with_approval(&plan, &f.owner.principal);
    let created = f
        .registry
        .dispatch(&approved, "account.create", call)
        .await
        .unwrap();
    input["handle"] = json!("creator");
    let duplicate = f.change(&f.owner, "account.create", input).await;
    assert!(matches!(duplicate, Err(e) if e.code == ErrorCode::Conflict));

    let directory = f.read("account.list", json!({})).await;
    let accounts: Vec<Account> = serde_json::from_value(directory).unwrap();
    assert_eq!(accounts.len(), 2);
    let id: AccountId = serde_json::from_value(created).unwrap();
    let account = accounts.iter().find(|a| a.id == id).unwrap();
    assert!(account.display_name == display);
    assert_eq!(account.state, AccountState::Active);
    assert!(account.assignments.is_empty());
    assert!(account.last_login.is_none());

    let audit = f
        .read("audit.query", json!({"operation":"account.create"}))
        .await;
    let encoded = audit.to_string();
    assert!(!encoded.contains(&password));
    assert!(!encoded.contains(&display));
    assert!(!encoded.to_ascii_lowercase().contains("creator"));
    let rows: Page<AuditRow> = serde_json::from_value(audit).unwrap();
    assert!(
        rows.items
            .iter()
            .any(|r| r.request_id == approved.request_id && r.target == id.to_string())
    );
}

#[tokio::test]
async fn a_scoped_owner_can_be_assigned_without_delegating_installation_backups() {
    let f = Fixture::new();
    let (id, password) = f.account("operator").await;
    let scope = Scope::Network(atoll_types::NetworkId::generate());
    let mut input = json!({"account_id": id, "role": "owner", "scope": scope});
    let plan = f.plan(&f.owner, "role.assign", &input).await.unwrap();
    assert!(!json!(plan).to_string().contains("backups."));
    f.change(&f.owner, "role.assign", input.clone())
        .await
        .unwrap();
    let scoped = staff(&f.auth, "operator", &password, Some(scope));
    assert!(scoped.principal.allows("network.write"));
    for grant in ["backups.read", "backups.run", "backups.manage"] {
        assert!(!scoped.principal.allows(grant));
    }
    input["remove"] = json!(true);
    f.change(&f.owner, "role.assign", input).await.unwrap();
}

#[tokio::test]
async fn scoped_role_removal_invalidates_discovery_and_invocation_on_an_open_session() {
    let f = Fixture::new();
    let (id, password) = f.account("editor").await;
    let role = json!({"name": "inspector", "capabilities": ["system.read"]});
    f.change(&f.owner, "role.create", role).await.unwrap();
    let roles: Vec<Role> = serde_json::from_value(f.read("role.list", json!({})).await).unwrap();
    let custom = roles.iter().find(|r| r.name == "inspector").unwrap();
    assert_eq!(custom.capabilities.len(), 1);
    assert!(custom.capabilities.contains("system.read"));

    let scope = Scope::Namespace("drafts".into());
    let mut assignment = json!({"account_id": id, "role": "inspector", "scope": scope});
    f.change(&f.owner, "role.assign", assignment.clone())
        .await
        .unwrap();
    let scoped = staff(&f.auth, "editor", &password, Some(scope));
    let elsewhere = staff(
        &f.auth,
        "editor",
        &password,
        Some(Scope::Namespace("live".into())),
    );
    let global = staff(&f.auth, "editor", &password, None);
    let visible = |ctx: &Context| {
        f.registry
            .descriptors(&ctx.principal)
            .any(|d| d.name == "system.info")
    };
    assert!(visible(&scoped));
    f.registry
        .dispatch(&scoped, "system.info", Call::default())
        .await
        .unwrap();
    for (ctx, name) in [
        (&elsewhere, "system.info"),
        (&global, "system.info"),
        (&scoped, "account.list"),
        (&scoped, "audit.query"),
    ] {
        let result = f
            .registry
            .dispatch(&ctx.fresh(), name, Call::default())
            .await;
        assert!(matches!(result, Err(e) if e.code == ErrorCode::Forbidden));
    }

    assignment["remove"] = json!(true);
    f.change(&f.owner, "role.assign", assignment).await.unwrap();
    assert!(!visible(&scoped));
    let denied = scoped.fresh();
    let result = f
        .registry
        .dispatch(&denied, "system.info", Call::default())
        .await;
    assert!(matches!(result, Err(e) if e.code == ErrorCode::Forbidden));
    let filter =
        json!({"operation":"system.info", "outcome":"denied", "request_id": denied.request_id});
    let events: Page<AuditRow> =
        serde_json::from_value(f.read("audit.query", filter).await).unwrap();
    assert_eq!(events.items.len(), 1);
    let row = &events.items[0];
    assert_eq!(row.actor, scoped.principal.id);
    assert_eq!(row.kind, PrincipalKind::Staff);
    assert_eq!(row.scope, scoped.principal.scope);
    assert_eq!(row.metadata.reason, Some(ErrorCode::Forbidden));
}

#[tokio::test]
async fn admin_cannot_grant_owner_rights_or_approve_a_destructive_change() {
    let f = Fixture::new();
    let (id, password) = f.account("operator").await;
    let assign = json!({"account_id": id, "role": "admin"});
    f.change(&f.owner, "role.assign", assign).await.unwrap();
    let admin = staff(&f.auth, "operator", &password, None);
    assert!(admin.principal.allows("auth.admin"));
    assert!(!admin.principal.allows("ops.production"));
    for (operation, input) in [
        ("role.assign", json!({"account_id":id, "role":"owner"})),
        (
            "role.create",
            json!({"name":"elevated", "capabilities":["ops.production"]}),
        ),
    ] {
        let result = f.change(&admin, operation, input).await;
        assert!(matches!(result, Err(e) if e.code == ErrorCode::Forbidden));
    }

    let input = json!({"account_id": id});
    let plan = f.plan(&f.owner, "account.disable", &input).await.unwrap();
    assert!(plan.impact.approvals.iter().any(|a| a == "ops.production"));
    let mut altered = plan.clone();
    altered.digest.clear();
    for rejected in [
        f.owner.fresh(),
        f.owner.fresh().with_approval(&altered, &f.owner.principal),
        f.owner.fresh().with_approval(&plan, &admin.principal),
    ] {
        let call = apply_call(&plan, input.clone());
        let result = f
            .registry
            .dispatch(&rejected, "account.disable", call)
            .await;
        assert!(matches!(result, Err(e) if e.code == ErrorCode::Forbidden));
    }
    f.registry
        .dispatch(&admin, "account.list", Call::default())
        .await
        .unwrap();
    let approved = f.owner.fresh().with_approval(&plan, &f.owner.principal);
    let call = apply_call(&plan, input);
    f.registry
        .dispatch(&approved, "account.disable", call)
        .await
        .unwrap();
    let result = f
        .registry
        .dispatch(&admin.fresh(), "account.list", Call::default())
        .await;
    assert!(
        matches!(result, Err(e) if matches!(e.code, ErrorCode::Unauthorized | ErrorCode::Forbidden))
    );
    assert!(f.auth.login("operator", &password, "test").is_err());

    let directory = f.read("account.list", json!({})).await;
    assert!(!directory.to_string().contains(&password));
    assert!(!directory.to_string().contains("argon2"));
    let accounts: Vec<Account> = serde_json::from_value(directory).unwrap();
    let account = accounts.iter().find(|a| a.id == id).unwrap();
    assert_eq!(account.state, AccountState::Disabled);
    assert!(
        account
            .last_login
            .is_some_and(|time| time >= account.created_at)
    );

    let filter = json!({"operation": "account.disable", "outcome": "success"});
    let audit = f.read("audit.query", filter).await;
    assert!(!audit.to_string().contains(&password));
    let rows: Page<AuditRow> = serde_json::from_value(audit).unwrap();
    assert_eq!(rows.items.len(), 1);
    let row = &rows.items[0];
    assert_eq!(row.target, id.to_string());
    assert_eq!(row.request_id, approved.request_id);
    assert_eq!(row.outcome, Outcome::Success);
    assert_eq!(
        row.metadata.approved_by.as_ref(),
        Some(&f.owner.principal.id)
    );
    assert_eq!(row.metadata.digest, Some(plan.digest));
}

fn future() -> atoll_types::Timestamp {
    atoll_types::Timestamp::now()
        .checked_add(std::time::Duration::from_secs(3600))
        .unwrap()
}

#[tokio::test]
async fn bearer_audiences_are_distinct_and_secrets_never_reach_a_receipt() {
    let f = Fixture::new();
    let scope = Scope::Group(atoll_types::GroupId::generate());
    for (name, kind) in [
        ("api", PrincipalKind::Api),
        ("node", PrincipalKind::Node),
        ("server", PrincipalKind::Server),
        ("agent", PrincipalKind::Agent),
    ] {
        let label = OperationId::generate().to_string();
        let input = json!({"kind":name, "capabilities":["system.read"], "expires_at":future(),
            "scope":scope, "label":label});
        let plan = f.plan(&f.owner, "token.create", &input).await.unwrap();
        let ctx = f.owner.fresh().with_approval(&plan, &f.owner.principal);
        let call = apply_call(&plan, input);
        let issued = f
            .registry
            .dispatch(&ctx, "token.create", call.clone())
            .await
            .unwrap();
        let secret = issued["token"].as_str().unwrap();
        assert!(secret.starts_with(&format!("atl_{name}_")));
        assert_eq!(
            atoll_auth::looks_like_agent_token(secret),
            kind == PrincipalKind::Agent
        );
        assert!(!atoll_auth::looks_like_agent_token(
            &secret[..secret.len() - 1]
        ));
        let retry = f.registry.dispatch(&ctx, "token.create", call).await;
        assert!(matches!(retry, Err(e) if e.code == ErrorCode::Conflict));

        assert!(
            f.auth
                .authenticate(secret, PrincipalKind::Staff, Some(scope.clone()))
                .is_err()
        );
        assert!(f.auth.authenticate(secret, kind, None).is_err());
        let elsewhere = Scope::Group(atoll_types::GroupId::generate());
        assert!(f.auth.authenticate(secret, kind, Some(elsewhere)).is_err());
        let mut modified = secret.to_owned();
        let last = modified.pop().unwrap();
        modified.push(if last == 'a' { 'b' } else { 'a' });
        assert!(
            f.auth
                .authenticate(&modified, kind, Some(scope.clone()))
                .is_err()
        );
        let principal = f
            .auth
            .authenticate(secret, kind, Some(scope.clone()))
            .unwrap();
        assert_eq!(principal.kind(), kind);
        assert!(principal.allows("system.read"));
        for grant in [
            "network.read",
            "ops.production",
            "auth.admin",
            "auth.tokens",
            "auth.logout",
        ] {
            assert!(!principal.allows(grant));
        }
        let inventory = f.read("token.list", json!({})).await;
        let item = inventory
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["id"] == issued["id"])
            .unwrap();
        assert!(item["last_used"].is_string());
        assert!(item["label"] == label);
        assert!(!inventory.to_string().contains(secret));
        let caller = f.auth.context(principal);
        f.registry
            .dispatch(&caller, "system.info", Call::default())
            .await
            .unwrap();
        let events = f.read("audit.query", json!({})).await;
        assert!(!events.to_string().contains(secret));
        assert!(!events.to_string().contains(&label));
        let rows: Page<AuditRow> = serde_json::from_value(events).unwrap();
        assert!(rows.items.iter().any(|r| r.request_id == caller.request_id
            && r.kind == kind
            && r.delegation.as_deref() == issued["id"].as_str()));
        f.change(&f.owner, "token.revoke", json!({"token_id":issued["id"]}))
            .await
            .unwrap();
        assert!(
            f.auth
                .authenticate(secret, kind, Some(scope.clone()))
                .is_err()
        );
        assert!(!caller.principal.allows("system.read"));
        assert!(
            f.registry
                .dispatch(&caller.fresh(), "system.info", Call::default())
                .await
                .is_err()
        );
    }
}

#[tokio::test]
async fn rotating_node_and_agent_credentials_fences_old_connections_and_preserves_bindings() {
    let f = Fixture::new();
    let capacity = json!({"cpu_millis":1000,"memory_mib":1024});
    let network = f
        .change(
            &f.owner,
            "network.create",
            json!({"name":"test","budget":capacity}),
        )
        .await
        .unwrap();
    let network = &network["id"];
    let scope = Scope::Network(serde_json::from_value(network.clone()).unwrap());
    for (kind, grant) in [
        (PrincipalKind::Node, "node.assignments"),
        (PrincipalKind::Agent, "system.read"),
    ] {
        let delegated = json!({
            "kind":kind, "label":"test", "scope":scope, "expires_at":future(),
            "capabilities":[grant],
        });
        let issued = f.change(&f.owner, "token.create", delegated).await.unwrap();
        let (operation, input) = if kind == PrincipalKind::Node {
            let node = f
                .change(
                    &f.owner,
                    "node.register",
                    json!({
                        "network_id":network, "name":"test", "credential_id":issued["id"],
                        "capacity":capacity, "ports":[{"first":23400,"last":23401}],
                    }),
                )
                .await
                .unwrap();
            (
                "node.assignments",
                json!({"network_id":network,"node_id":node["id"]}),
            )
        } else {
            ("system.info", json!({}))
        };
        let authenticate = |token: &str| {
            if kind == PrincipalKind::Agent {
                f.auth.authenticate_agent(token, scope.clone())
            } else {
                f.auth.authenticate(token, kind, Some(scope.clone()))
            }
        };
        let read = async |ctx: &Context| {
            let call = Call {
                input: input.clone(),
                ..Call::default()
            };
            f.registry.dispatch(&ctx.fresh(), operation, call).await
        };
        let target = json!({"token_id":issued["id"]});
        let plan = f.plan(&f.owner, "token.rotate", &target).await.unwrap();
        let racing = f.plan(&f.owner, "token.rotate", &target).await.unwrap();
        let old = issued["token"].as_str().unwrap();
        let before = f.auth.context(authenticate(old).unwrap());
        read(&before).await.unwrap();
        let call = apply_call(&plan, target.clone());
        let approved = f.owner.fresh().with_approval(&plan, &f.owner.principal);
        let rotated = f
            .registry
            .dispatch(&approved, "token.rotate", call.clone())
            .await
            .unwrap();
        let new = rotated["token"].as_str().unwrap();
        assert_eq!(rotated["id"], issued["id"]);
        assert_eq!(rotated["expires_at"], issued["expires_at"]);
        assert!(authenticate(old).is_err());
        assert!(!before.principal.allows(grant));
        assert!(read(&before).await.is_err());

        // A lost response cannot be replayed and a competing plan cannot
        // overwrite the new bearer. Neither attempt breaks the new session.
        let other = f.owner.fresh().with_approval(&racing, &f.owner.principal);
        for (ctx, call) in [
            (approved, call),
            (other, apply_call(&racing, target.clone())),
        ] {
            let error = f
                .registry
                .dispatch(&ctx, "token.rotate", call)
                .await
                .unwrap_err();
            assert_eq!(error.code, ErrorCode::Conflict);
        }
        let after = f.auth.context(authenticate(new).unwrap());
        read(&after).await.unwrap();
        let elsewhere = Scope::Network(atoll_types::NetworkId::generate());
        assert!(f.auth.authenticate(new, kind, Some(elsewhere)).is_err());
        let audit = f
            .read("audit.query", json!({"operation":"token.rotate"}))
            .await;
        assert!(!audit["items"].as_array().unwrap().is_empty());
        let mut dump = Vec::new();
        f.store.export_snapshot(&mut dump).unwrap();
        let dump = String::from_utf8(dump).unwrap();
        assert!(
            dump.lines()
                .any(|line| line.contains("operation.applied") && line.contains("token.create"))
        );
        assert!(
            !dump
                .lines()
                .any(|line| line.contains("operation.applied") && line.contains("token.rotate"))
        );
        let visible = json!([plan, audit, f.read("token.list", json!({})).await]).to_string();
        assert!(!visible.contains(old) && !visible.contains(new));
        f.change(&f.owner, "token.revoke", target.clone())
            .await
            .unwrap();
        assert!(f.plan(&f.owner, "token.rotate", &target).await.is_err());
        assert!(authenticate(new).is_err());
    }
}

#[tokio::test]
async fn staff_who_may_see_who_built_what_list_it_inside_the_network() {
    let f = Fixture::new();
    let network = Scope::Network(atoll_types::NetworkId::generate());
    let elsewhere = Scope::Network(atoll_types::NetworkId::generate());
    let mut staffed = Vec::new();
    for (handle, role, scope) in [
        ("mason", "builder", Some(&network)),
        ("manager", "admin", Some(&network)),
        ("inspector", "duty.audit", Some(&network)),
        ("auditor", "duty.audit", None),
        ("stranger", "admin", Some(&elsewhere)),
    ] {
        let (id, password) = f.account(handle).await;
        let input = json!({"account_id": id, "role": role, "scope": scope});
        f.change(&f.owner, "role.assign", input).await.unwrap();
        staffed.push((handle, password));
    }
    let sign_in = |handle: &str, scope: Option<Scope>| {
        let (_, password) = staffed.iter().find(|(known, _)| *known == handle).unwrap();
        staff(&f.auth, handle, password, scope)
    };
    let mason = sign_in("mason", Some(network.clone()));
    let input = json!({"name": "Castle", "generator": "void"});
    let map = f.change(&mason, "map.create", input).await.unwrap()["id"].clone();
    let list = async |ctx: Context| {
        let call = Call {
            input: json!({"map": map}),
            ..Call::default()
        };
        f.registry.dispatch(&ctx, "build.edits", call).await
    };
    for handle in ["manager", "inspector", "auditor"] {
        let rows = list(sign_in(handle, Some(network.clone()))).await;
        assert_eq!(rows.unwrap(), json!([]), "{handle}");
    }
    for ctx in [
        mason,
        sign_in("stranger", Some(network.clone())),
        sign_in("inspector", Some(elsewhere)),
    ] {
        assert_eq!(list(ctx).await.unwrap_err().code, ErrorCode::Forbidden);
    }
    // Without a network the answer says what is missing.
    let error = list(sign_in("auditor", None)).await.unwrap_err();
    assert!(error.message.contains("Select the network"), "{error:?}");
}

#[tokio::test]
async fn delegated_grants_are_bounded_by_current_issuer_policy() {
    let f = Fixture::new();
    let (id, password) = f.account("limited").await;
    let scope = Scope::Network(atoll_types::NetworkId::generate());
    let mut assignment = json!({"account_id":id, "role":"developer", "scope":scope});
    for input in [
        json!({"account_id":id, "role":"viewer"}),
        assignment.clone(),
    ] {
        f.change(&f.owner, "role.assign", input).await.unwrap();
    }
    let staff = staff(&f.auth, "limited", &password, None);
    let mut input = json!({"kind":"agent","label":"workflow", "capabilities":["content.write"],"expires_at":future()});
    // A grant for this network cannot be delegated globally.
    let denied = f.plan(&staff, "token.create", &input).await;
    assert!(matches!(denied, Err(e) if e.code == ErrorCode::Forbidden));
    input["scope"] = json!(scope);
    let issued = f
        .change(&staff, "token.create", input.clone())
        .await
        .unwrap();
    let token = issued["token"].as_str().unwrap();
    let agent = f
        .auth
        .authenticate(token, PrincipalKind::Agent, Some(scope.clone()))
        .unwrap();
    assert!(agent.allows("content.write"));
    let other = json!({"token_id":issued["id"]});
    assert!(f.plan(&f.owner, "token.revoke", &other).await.is_err());
    assert!(f.plan(&f.owner, "token.rotate", &other).await.is_err());
    assignment["remove"] = json!(true);
    f.change(&f.owner, "role.assign", assignment).await.unwrap();
    assert!(!agent.allows("content.write"));
    assert!(f.plan(&staff, "token.rotate", &other).await.is_err());
    let current = f
        .auth
        .authenticate(token, PrincipalKind::Agent, Some(scope))
        .unwrap();
    assert!(!current.allows("content.write"));
    for grant in [
        "ops.production",
        "plans.approve",
        "auth.agent_policy",
        "auth.admin",
        "audit.read",
        atoll_ops::build::MAPS_AUDIT,
        "auth.tokens",
        "auth.logout",
    ] {
        input["capabilities"] = json!([grant]);
        assert!(
            matches!(f.plan(&f.owner, "token.create", &input).await, Err(e) if e.code == ErrorCode::Forbidden)
        );
    }
    // The owner holds the content audit in this network and cannot hand it on.
    for kind in ["agent", "api"] {
        input["kind"] = json!(kind);
        input["capabilities"] = json!(["cms.audit"]);
        assert!(
            matches!(f.plan(&f.owner, "token.create", &input).await, Err(e) if e.code == ErrorCode::Forbidden),
            "{kind}"
        );
    }
    input["kind"] = json!("agent");
    input["capabilities"] = json!(["network.read"]);
    input["expires_at"] = json!(atoll_types::Timestamp::now());
    assert!(
        matches!(f.plan(&f.owner, "token.create", &input).await, Err(e) if e.code == ErrorCode::InvalidInput)
    );
}

#[tokio::test]
async fn picture_settings_cannot_be_delegated_even_without_a_network_scope() {
    let f = Fixture::new();
    for kind in ["api", "agent"] {
        let input = json!({
            "kind":kind, "label":"pictures", "capabilities":["maps.pictures.manage"],
            "expires_at": atoll_types::Timestamp::now()
                .checked_add(std::time::Duration::from_secs(300)).unwrap()
        });
        let error = f.plan(&f.owner, "token.create", &input).await.unwrap_err();
        assert_eq!(error.code, ErrorCode::Forbidden, "{kind}");
    }
}

#[tokio::test]
async fn an_auditor_cannot_delegate_reading_content_or_the_history() {
    let f = Fixture::new();
    let (id, password) = f.account("auditor").await;
    let scope = Scope::Network(atoll_types::NetworkId::generate());
    for input in [
        json!({"account_id":id, "role":"viewer"}),
        json!({"account_id":id, "role":"duty.audit", "scope":scope}),
    ] {
        f.change(&f.owner, "role.assign", input).await.unwrap();
    }
    let auditor = staff(&f.auth, "auditor", &password, None);
    for kind in ["agent", "api"] {
        for grant in [
            "content.read",
            "content.write",
            "cms.audit",
            "audit.read",
            atoll_ops::build::MAPS_AUDIT,
        ] {
            let input = json!({"kind":kind, "label":"reader", "scope":scope,
                "capabilities":[grant], "expires_at":future()});
            assert!(
                matches!(f.plan(&auditor, "token.create", &input).await, Err(e) if e.code == ErrorCode::Forbidden),
                "{kind} {grant}"
            );
        }
    }
}

#[tokio::test]
async fn registry_session_login_rotation_logout_and_replay() {
    let f = Fixture::new();
    let (_, password) = f.account("staff").await;
    let guest = f.auth.anonymous("trusted-source");
    assert_eq!(
        f.registry
            .descriptors(&guest.principal)
            .map(|d| d.name)
            .collect::<Vec<_>>(),
        ["auth.login"]
    );
    let input = json!({"handle":"STAFF", "password":password});
    let plan = f.plan(&guest, "auth.login", &input).await.unwrap();
    assert!(!json!(plan).to_string().contains(&password));
    let login = apply_call(&plan, input);
    assert!(!format!("{login:?}").contains(&password));
    let issued = f
        .registry
        .dispatch(&guest, "auth.login", login.clone())
        .await
        .unwrap();
    let secret = issued["token"].as_str().unwrap();
    let rows = f
        .read(
            "audit.query",
            json!({
                "operation":"auth.login", "request_id":guest.request_id, "outcome":"success"
            }),
        )
        .await;
    assert_eq!(rows["items"][0]["actor"], issued["account_id"]);
    assert_eq!(rows["items"][0]["kind"], "staff");
    assert_eq!(rows["items"][0]["target"], issued["id"]);
    let retry = f.registry.dispatch(&guest, "auth.login", login).await;
    assert!(matches!(retry, Err(e) if e.code == ErrorCode::Conflict));
    let session = f
        .auth
        .authenticate(secret, PrincipalKind::Staff, None)
        .unwrap();
    assert!(session.allows("auth.logout"));
    assert!(!session.allows("system.read"));
    assert!(
        f.auth
            .authenticate(secret, PrincipalKind::Api, None)
            .is_err()
    );
    let rotated = f.auth.rotate_session(secret).unwrap();
    assert!(rotated.token != secret);
    assert!(!session.allows("auth.logout"));
    assert!(
        f.auth
            .authenticate(secret, PrincipalKind::Staff, None)
            .is_err()
    );
    let session = f
        .auth
        .authenticate(&rotated.token, PrincipalKind::Staff, None)
        .unwrap();
    let ctx = f.auth.context(session);
    f.change(&ctx, "auth.logout", json!({})).await.unwrap();
    assert!(!ctx.principal.allows("auth.logout"));
    assert!(
        f.auth
            .authenticate(&rotated.token, PrincipalKind::Staff, None)
            .is_err()
    );
    let audit = f.read("audit.query", json!({})).await.to_string();
    for marker in [&password, secret, &rotated.token] {
        assert!(!audit.contains(marker));
    }
    let path = f._dir.path().join("atoll.redb");
    let bytes = std::fs::read(path).unwrap();
    for marker in [&password, secret, &rotated.token] {
        assert!(
            !bytes
                .windows(marker.len())
                .any(|window| window == marker.as_bytes())
        );
    }
}

#[test]
fn login_quota_is_shared_across_clones_and_handle_case() {
    let f = Fixture::new();
    let invalid = OperationId::generate().to_string();
    for n in 0..5 {
        let login = f.auth.clone().login("missing", &invalid, &n.to_string());
        assert!(matches!(login, Err(e) if e.code == ErrorCode::Unauthorized));
    }
    let throttled = f.auth.login("MiSsInG", &invalid, "other");
    assert!(matches!(throttled, Err(e) if e.code == ErrorCode::RateLimited));
}

#[tokio::test]
async fn audit_failure_after_staging_an_account_rolls_back_both_and_allows_retry() {
    use atoll_ops::{AuditEvent, AuditSink, WriteServices};
    use atoll_store::WriteTx;

    struct RejectAfterAppend;
    impl AuditSink for RejectAfterAppend {
        fn record(&self, tx: &mut WriteTx, event: &AuditEvent<'_>) -> Result<(), ApiError> {
            atoll_auth::AuditLog.record(tx, event)?;
            Err(ApiError::new(ErrorCode::Unavailable, "Interrupted commit"))
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let auth = Authenticator::new(store.clone());
    let secret = OperationId::generate().to_string();
    auth.bootstrap("owner", "Owner", &secret).unwrap();
    let owner = staff(&auth, "owner", &secret, None);
    let f = Fixture {
        store: store.clone(),
        auth,
        registry: registry().unwrap(),
        owner,
        _dir: dir,
    };
    let input = json!({"handle":"pending","display_name":"Staff","password":OperationId::generate().to_string()});
    let plan = f.plan(&f.owner, "account.create", &input).await.unwrap();
    let approved = f.owner.fresh().with_approval(&plan, &f.owner.principal);
    let failed = approved
        .clone()
        .with_service(WriteServices::new(store, RejectAfterAppend));
    let call = apply_call(&plan, input);
    let result = f
        .registry
        .dispatch(&failed, "account.create", call.clone())
        .await;
    assert!(matches!(result, Err(e) if e.code == ErrorCode::Unavailable));
    let filter = json!({"request_id":approved.request_id,"outcome":"success"});
    assert_eq!(
        f.read("audit.query", filter.clone()).await["items"],
        json!([])
    );
    assert_eq!(
        f.read("account.list", json!({}))
            .await
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let id = f
        .registry
        .dispatch(&approved, "account.create", call.clone())
        .await
        .unwrap();
    let retry = f
        .registry
        .dispatch(&approved, "account.create", call)
        .await
        .unwrap();
    assert_eq!(retry, id);
    let log = f.read("audit.query", filter).await;
    assert_eq!(log["items"].as_array().unwrap().len(), 1);
    assert_eq!(log["items"][0]["target"], id);
    assert_eq!(
        f.read("account.list", json!({}))
            .await
            .as_array()
            .unwrap()
            .len(),
        2
    );
}

struct Deploy;

impl atoll_ops::Operation for Deploy {
    type Input = Value;
    type Output = bool;
    const NAME: &'static str = "network.deploy";
    const SUMMARY: &'static str = "Deploy a test release";
    const DESCRIPTION: &'static str = "Apply a production change in a test network";
    const CAPABILITY: &'static str = "network.write";
    const RISK: atoll_ops::Risk = atoll_ops::Risk::Production;
    const IDEMPOTENT: bool = true;
}

impl atoll_ops::Mutation for Deploy {
    fn preview(
        &self,
        _: &Context,
        input: &Value,
        _: &impl atoll_store::ReadTransaction,
    ) -> Result<atoll_ops::Preview, ApiError> {
        Ok(atoll_ops::Preview {
            observed: Value::Null,
            impact: atoll_ops::Impact {
                changes: input.clone(),
                ..Default::default()
            },
        })
    }

    fn apply(&self, _: &Context, _: Value, _: &mut atoll_store::WriteTx) -> Result<bool, ApiError> {
        Ok(true)
    }
}

#[tokio::test]
async fn agent_plan_requires_live_staff_approval_and_revocation_cancels_pending_apply() {
    let mut f = Fixture::new();
    f.registry.register_mutation(Deploy).unwrap();
    let input = json!({"kind":"agent","label":"workflow", "capabilities":["network.write"],"expires_at":future()});
    let token = f.change(&f.owner, "token.create", input).await.unwrap();
    assert!(
        f.auth
            .authenticate_agent(
                token["token"].as_str().unwrap(),
                Scope::Namespace("another".into())
            )
            .is_err()
    );
    let agent = f.auth.context(
        f.auth
            .authenticate(token["token"].as_str().unwrap(), PrincipalKind::Agent, None)
            .unwrap(),
    );
    assert!(!agent.principal.allows("ops.production"));
    let input = json!({"generation":1});
    let plan = f.plan(&agent, "network.deploy", &input).await.unwrap();
    let call = apply_call(&plan, input.clone());
    let attempted = agent.fresh().with_approval(&plan, &agent.principal);
    let result = f
        .registry
        .dispatch(&attempted, "network.deploy", call.clone())
        .await;
    assert!(matches!(result, Err(e) if e.code == ErrorCode::Forbidden));
    let approved = agent.fresh().with_approval(&plan, &f.owner.principal);
    assert_eq!(
        f.registry
            .dispatch(&approved, "network.deploy", call)
            .await
            .unwrap(),
        true
    );
    let changes = json!({"generation":2});
    let next = f.plan(&agent, "network.deploy", &changes).await.unwrap();
    let approved = agent.fresh().with_approval(&next, &f.owner.principal);
    f.change(&f.owner, "token.revoke", json!({"token_id":token["id"]}))
        .await
        .unwrap();
    let result = f
        .registry
        .dispatch(&approved, "network.deploy", apply_call(&next, changes))
        .await;
    assert!(matches!(result, Err(e) if e.code == ErrorCode::Unauthorized));
    let history = f
        .read(
            "audit.query",
            json!({"operation":"network.deploy","outcome":"success"}),
        )
        .await;
    let events: Page<AuditRow> = serde_json::from_value(history).unwrap();
    assert_eq!(events.items.len(), 1);
    let row = &events.items[0];
    assert_eq!(row.kind, PrincipalKind::Agent);
    assert_eq!(
        row.metadata.approved_by.as_ref(),
        Some(&f.owner.principal.id)
    );
    assert_eq!(row.metadata.digest.as_ref(), Some(&plan.digest));
    assert_eq!(row.delegation.as_deref(), token["id"].as_str());
}

#[tokio::test]
async fn delegated_map_changes_respect_scope_and_live_agent_policy() {
    let f = Fixture::new();
    let scope = Scope::Namespace("build".into());
    let issued = f
        .change(
            &f.owner,
            "token.create",
            json!({
                "kind":"agent", "label":"builder", "scope":scope, "expires_at":future(),
                "capabilities":["maps.read","maps.write"]
            }),
        )
        .await
        .unwrap();
    let connect = || {
        f.auth.context(
            f.auth
                .authenticate_agent(issued["token"].as_str().unwrap(), scope.clone())
                .unwrap(),
        )
    };
    let agent = connect();
    let job_owner = atoll_ops::jobs::JobOwner::from(&agent.principal);
    let restored = f.auth.job_context(&job_owner).unwrap();
    assert!(restored.principal.allows("maps.write"));
    assert_eq!(restored.principal.scope, agent.principal.scope);
    let input = json!({"generator":"void","name":"Arena"});
    let plan = f.plan(&agent, "map.create", &input).await.unwrap();
    let map = f
        .registry
        .dispatch(&agent.fresh(), "map.create", apply_call(&plan, input))
        .await
        .unwrap();
    let rows = f
        .read(
            "audit.query",
            json!({"operation":"map.create","outcome":"success"}),
        )
        .await;
    assert_eq!(rows["items"][0]["delegation"], issued["id"]);
    assert_eq!(rows["items"][0]["target"], map["id"]);
    assert_eq!(f.read("map.list", json!({})).await, json!([]));
    let metadata = Call {
        input: json!({"map":map["id"], "branch":"main"}),
        ..Call::default()
    };
    let elsewhere = f
        .registry
        .dispatch(&f.owner.fresh(), "map.metadata", metadata.clone())
        .await;
    assert!(matches!(elsewhere, Err(e) if e.code == ErrorCode::NotFound));

    let rename = json!({"map":map["id"],"name":"Updated"});
    let pending = f.plan(&agent, "map.rename", &rename).await.unwrap();
    f.change(
        &f.owner,
        "agent.policy.set",
        json!({"scope":scope,"rules":{"allow":["maps.read"]}}),
    )
    .await
    .unwrap();
    let rejected = f
        .registry
        .dispatch(
            &agent.fresh(),
            "map.rename",
            apply_call(&pending, rename.clone()),
        )
        .await;
    assert!(matches!(rejected, Err(e) if e.code == ErrorCode::Forbidden));
    assert!(f.auth.job_context(&job_owner).is_err());

    let reader = connect();
    let visible: Vec<_> = f
        .registry
        .descriptors(&reader.principal)
        .map(|d| d.name)
        .filter(|name| name.starts_with("map.") || name.starts_with("kraken.import."))
        .collect();
    // The reduced delegation can discover map reads, but no import operations.
    assert_eq!(
        visible,
        [
            "map.candidate.get",
            "map.comments",
            "map.compare",
            "map.list",
            "map.metadata",
            "map.metadata.validate",
            "map.release.get",
            "map.release.list",
        ]
    );
    let denied = f.plan(&reader, "map.rename", &rename).await;
    assert!(matches!(denied, Err(e) if e.code == ErrorCode::Forbidden));
    let target = json!({"map":map["id"], "branch":"main", "revision":map["branches"]["main"]});
    for (name, input) in [
        ("map.comments", target.clone()),
        ("map.compare", json!({"target":target})),
    ] {
        let call = Call {
            input,
            ..Call::default()
        };
        f.registry
            .dispatch(&reader.fresh(), name, call.clone())
            .await
            .unwrap();
        let outside = f.registry.dispatch(&f.owner.fresh(), name, call).await;
        assert!(matches!(outside, Err(e) if e.code == ErrorCode::NotFound));
    }
    let note = json!({"target":target,"change":{
        "action":"start","dimension":"minecraft:overworld","position":[0,64,0],"text":"Check this spawn"
    }});
    let denied = f.plan(&reader, "map.comment", &note).await;
    assert!(matches!(denied, Err(e) if e.code == ErrorCode::Forbidden));
    let view = f
        .registry
        .dispatch(&reader.fresh(), "map.metadata", metadata)
        .await
        .unwrap();
    assert_eq!(view["revision"], map["branches"]["main"]);
    assert_eq!(
        f.registry
            .dispatch(&reader, "map.list", Call::default())
            .await
            .unwrap(),
        json!([map])
    );
}

#[tokio::test]
async fn project_policy_limits_delegation_and_invalidates_an_unchanged_pending_action() {
    let mut f = Fixture::new();
    f.registry.register_mutation(Deploy).unwrap();
    let scope = Scope::Namespace("build".into());
    let delegation = json!({
        "kind":"agent", "label":"build", "scope":scope, "expires_at":future(),
        "capabilities":["network.write", "system.read"]
    });
    let issued = f
        .change(&f.owner, "token.create", delegation.clone())
        .await
        .unwrap();
    let secret = issued["token"].as_str().unwrap();
    let connect = || f.auth.authenticate_agent(secret, scope.clone()).unwrap();
    let agent = f.auth.context(connect());
    assert!(agent.principal.allows("network.write"));
    assert!(!agent.principal.allows("network.read"));
    assert!(!agent.principal.allows("plans.approve"));
    assert!(!agent.principal.allows("auth.tokens"));
    let owner = atoll_ops::jobs::JobOwner::from(&agent.principal);
    assert!(f.auth.job_context(&owner).is_ok());
    let input = json!({"generation":1});
    let plan = f.plan(&agent, "network.deploy", &input).await.unwrap();
    let rules = json!({"scope":scope, "rules":{"allow":["system.read"]}});
    let policy = f.plan(&f.owner, "agent.policy.set", &rules).await.unwrap();
    assert!(!policy.impact.approvals.is_empty());
    let unconfirmed = f
        .registry
        .dispatch(
            &f.owner.fresh(),
            "agent.policy.set",
            apply_call(&policy, rules.clone()),
        )
        .await;
    assert!(matches!(unconfirmed, Err(e) if e.code == ErrorCode::Forbidden));
    f.change(&f.owner, "agent.policy.set", rules.clone())
        .await
        .unwrap();
    assert_eq!(
        f.read("agent.policy.get", json!({"scope":scope})).await,
        rules
    );
    assert!(!agent.principal.allows("network.write"));
    assert!(f.auth.job_context(&owner).is_err());
    let restricted = connect();
    assert!(restricted.allows("system.read"));
    assert!(!restricted.allows("network.write"));
    assert!(f.owner.principal.allows("network.write"));
    // Choosing an API token in a local profile must not bypass agent policy.
    let mut personal = delegation.clone();
    personal["kind"] = json!("api");
    let personal = f.change(&f.owner, "token.create", personal).await.unwrap();
    let bearer = personal["token"].as_str().unwrap();
    let api = f
        .auth
        .authenticate(bearer, PrincipalKind::Api, Some(scope.clone()))
        .unwrap();
    assert!(api.allows("network.write"));
    let local = f
        .auth
        .authenticate_mcp(bearer, PrincipalKind::Api, scope.clone())
        .unwrap();
    assert!(local.allows("system.read"));
    assert!(!local.allows("network.write"));
    assert!(f.auth.authenticate_agent(bearer, scope.clone()).is_err());
    let restored = f
        .auth
        .job_context(&atoll_ops::jobs::JobOwner::from(&local))
        .unwrap();
    assert!(!restored.principal.allows("network.write"));
    let rejected = f.plan(&f.owner, "token.create", &delegation).await;
    assert!(matches!(rejected, Err(e) if e.code == ErrorCode::Forbidden));

    // Resetting policy grants no new access beyond the original delegation.
    // Even when every effective grant is restored the old approval is stale.
    f.change(
        &f.owner,
        "agent.policy.set",
        json!({"scope":scope,"rules":"inherit"}),
    )
    .await
    .unwrap();
    let restored = f.auth.context(connect());
    assert!(restored.principal.allows("network.write"));
    assert!(!restored.principal.allows("network.read"));
    assert!(f.auth.job_context(&owner).is_err());
    let stale = f
        .registry
        .dispatch(&restored, "network.deploy", apply_call(&plan, input))
        .await;
    assert!(matches!(stale, Err(e) if e.code == ErrorCode::Conflict));

    f.change(
        &f.owner,
        "agent.policy.set",
        json!({"rules":{"allow":["system.read"]}}),
    )
    .await
    .unwrap();
    f.change(
        &f.owner,
        "agent.policy.set",
        json!({"scope":scope,"rules":{"allow":["network.write"]}}),
    )
    .await
    .unwrap();
    let restricted = connect();
    assert!(!restricted.allows("system.read"));
    assert!(!restricted.allows("network.write"));
}

#[tokio::test]
async fn a_separate_human_session_can_confirm_an_agent_plan_until_rotation_or_revocation() {
    let mut f = Fixture::new();
    f.registry.register_mutation(Deploy).unwrap();
    let scope = Scope::Network(atoll_types::NetworkId::generate());
    let (reviewer_id, password) = f.account("reviewer").await;
    let role = json!({"account_id":reviewer_id,"role":"owner","scope":scope});
    f.change(&f.owner, "role.assign", role.clone())
        .await
        .unwrap();
    let session = f.auth.login("reviewer", &password, "test").unwrap();
    let staff = |secret: &str| {
        f.auth.context(
            f.auth
                .authenticate(secret, PrincipalKind::Staff, Some(scope.clone()))
                .unwrap(),
        )
    };
    let reviewer = staff(&session.token);
    let issued = f
        .change(
            &f.owner,
            "token.create",
            json!({
                "kind":"agent","label":"workflow","scope":scope,
                "capabilities":["plans.read","network.write"],"expires_at":future()
            }),
        )
        .await
        .unwrap();
    let agent = f.auth.context(
        f.auth
            .authenticate_agent(issued["token"].as_str().unwrap(), scope.clone())
            .unwrap(),
    );
    let input = json!({"generation":1});
    let plan = f.plan(&agent, "network.deploy", &input).await.unwrap();
    let call = apply_call(&plan, input);
    let read = Call {
        input: json!({"plan_id":plan.plan_id}),
        ..Default::default()
    };
    let review = json!({"plan_id":plan.plan_id, "digest":plan.digest});
    let pending = f
        .registry
        .dispatch(&agent.fresh(), "plan.get", read.clone())
        .await
        .unwrap();
    assert_eq!(pending["approval"], "pending");
    assert_eq!(pending["digest"], plan.digest);
    let denied = f
        .registry
        .dispatch(&agent.fresh(), "network.deploy", call.clone())
        .await;
    assert!(matches!(denied, Err(e) if e.code == ErrorCode::Forbidden));
    let self_approval = f.plan(&agent, "plan.approve", &review).await;
    assert!(matches!(self_approval, Err(e) if e.code == ErrorCode::Forbidden));
    let wrong = json!({"plan_id":plan.plan_id, "digest":"different"});
    assert!(f.plan(&reviewer, "plan.approve", &wrong).await.is_err());
    f.change(&reviewer, "plan.approve", review.clone())
        .await
        .unwrap();
    let confirmed = f
        .registry
        .dispatch(&agent.fresh(), "plan.get", read.clone())
        .await
        .unwrap();
    assert_eq!(confirmed["approval"], "confirmed");

    let worker = atoll_ops::jobs::JobOwner::from(&reviewer.principal);
    assert!(f.auth.job_context(&worker).is_ok());
    let rotated = f.auth.rotate_session(&session.token).unwrap();
    assert!(f.auth.job_context(&worker).is_err());
    let status = f
        .registry
        .dispatch(&agent.fresh(), "plan.get", read)
        .await
        .unwrap();
    assert_eq!(status["approval"], "stale");
    let stale = f
        .registry
        .dispatch(&agent.fresh(), "network.deploy", call.clone())
        .await;
    // The agent's own credential is valid, so this must not be a 401.
    let stale = stale.unwrap_err();
    assert_eq!(stale.code, ErrorCode::Forbidden);
    let guidance = stale.details["guidance"].as_str().unwrap();
    assert!(guidance.contains("plan.approve"), "{guidance}");

    let reviewer = staff(&rotated.token);
    f.change(&reviewer, "plan.approve", review).await.unwrap();
    let apply = agent.fresh();
    for _ in 0..2 {
        assert_eq!(
            f.registry
                .dispatch(&apply, "network.deploy", call.clone())
                .await
                .unwrap(),
            true
        );
    }
    let rows = f
        .read(
            "audit.query",
            json!({"operation":"network.deploy","outcome":"success"}),
        )
        .await;
    assert_eq!(rows["items"].as_array().unwrap().len(), 1);
    assert_eq!(
        rows["items"][0]["metadata"]["approved_by"],
        json!(reviewer_id)
    );
    assert_eq!(rows["items"][0]["delegation"], issued["id"]);

    let input = json!({"generation":2});
    let plan = f.plan(&agent, "network.deploy", &input).await.unwrap();
    f.change(
        &reviewer,
        "plan.approve",
        json!({"plan_id":plan.plan_id,"digest":plan.digest}),
    )
    .await
    .unwrap();
    let mut revoked = role;
    revoked["remove"] = json!(true);
    f.change(&f.owner, "role.assign", revoked).await.unwrap();
    let denied = f
        .registry
        .dispatch(&agent.fresh(), "network.deploy", apply_call(&plan, input))
        .await;
    assert!(matches!(denied, Err(e) if e.code == ErrorCode::Forbidden));
}

#[tokio::test]
async fn second_factor_policy_is_enforced_by_both_login_paths() {
    struct RequireProof(String);
    impl atoll_auth::SecondFactor for RequireProof {
        fn verify(&self, _: AccountId, proof: Option<&str>) -> Result<(), ApiError> {
            if proof == Some(self.0.as_str()) {
                return Ok(());
            }
            Err(ApiError::new(
                ErrorCode::Unauthorized,
                "Additional verification required",
            ))
        }
    }

    let f = Fixture::new();
    let (_, password) = f.account("protected").await;
    let proof = OperationId::generate().to_string();
    let auth = f
        .auth
        .clone()
        .with_second_factor(RequireProof(proof.clone()));
    assert!(auth.login("protected", &password, "local").is_err());
    let guest = auth.anonymous("local");
    let mut input = json!({"handle":"protected", "password":password});
    let rejected = f.change(&guest, "auth.login", input.clone()).await;
    assert!(matches!(rejected, Err(e) if e.code == ErrorCode::Unauthorized));
    input["second_factor"] = json!(proof);
    let plan = f.plan(&guest, "auth.login", &input).await.unwrap();
    assert!(!json!(plan).to_string().contains(&proof));
    let issued = f
        .registry
        .dispatch(&guest, "auth.login", apply_call(&plan, input))
        .await
        .unwrap();
    assert!(issued["token"].is_string());
    let audit = f.read("audit.query", json!({})).await;
    assert!(!audit.to_string().contains(&proof));
}

#[test]
fn concurrent_bootstrap_has_exactly_one_winner_across_restart() {
    let dir = tempfile::tempdir().unwrap();
    let auth = Authenticator::new(Store::open(dir.path()).unwrap());
    let results = std::thread::scope(|scope| {
        let start = |handle: &'static str| {
            let service = auth.clone();
            scope.spawn(move || {
                service.bootstrap(handle, "Owner", &OperationId::generate().to_string())
            })
        };
        let first = start("first");
        let second = start("second");
        [first.join().unwrap(), second.join().unwrap()]
    });
    assert_eq!(results.iter().filter(|result| result.is_ok()).count(), 1);
    assert_eq!(
        results
            .iter()
            .filter(|result| matches!(result, Err(e) if e.code == ErrorCode::Conflict))
            .count(),
        1
    );
    drop(auth);
    let reopened = Authenticator::new(Store::open(dir.path()).unwrap());
    let another = reopened.bootstrap("third", "Owner", &OperationId::generate().to_string());
    assert!(matches!(another, Err(e) if e.code == ErrorCode::Conflict));
}

#[tokio::test]
async fn waiting_plans_are_found_and_name_their_scope() {
    let mut f = Fixture::new();
    f.registry.register_mutation(Deploy).unwrap();
    let network = atoll_types::NetworkId::generate();
    let scope = Scope::Network(network);
    let (reader, reader_password) = f.account("reader").await;
    f.change(
        &f.owner,
        "role.create",
        json!({"name":"plan-reader","capabilities":["plans.read"]}),
    )
    .await
    .unwrap();
    f.change(
        &f.owner,
        "role.assign",
        json!({"account_id":reader,"role":"plan-reader"}),
    )
    .await
    .unwrap();
    let reader = staff(&f.auth, "reader", &reader_password, None);
    let (account, password) = f.account("operator").await;
    f.change(
        &f.owner,
        "role.assign",
        json!({"account_id":account,"role":"owner","scope":scope}),
    )
    .await
    .unwrap();
    let operator = staff(&f.auth, "operator", &password, Some(scope.clone()));
    let token = json!({
        "kind":"agent","label":"workflow","scope":scope,
        "capabilities":["plans.read","network.write"],"expires_at":future()
    });
    let issued = f.change(&f.owner, "token.create", token).await.unwrap();
    let agent = f.auth.context(
        f.auth
            .authenticate_agent(issued["token"].as_str().unwrap(), scope.clone())
            .unwrap(),
    );
    let list = async |ctx: &Context| {
        let call = Call {
            input: json!({}),
            ..Call::default()
        };
        let plans = f.registry.dispatch(&ctx.fresh(), "plan.list", call).await;
        let plans = plans.unwrap();
        assert_eq!(plans["more"], false);
        plans["plans"].as_array().unwrap().clone()
    };
    let first = json!({"generation":1});
    let second = json!({"generation":2});
    let older = f.plan(&agent, "network.deploy", &first).await.unwrap();
    // Plan IDs order by the millisecond.
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    let newer = f.plan(&agent, "network.deploy", &second).await.unwrap();

    // The whole installation and the network itself both show them, newest
    // first, with who asked for what.
    for ctx in [&f.owner, &operator] {
        let plans = list(ctx).await;
        let ids: Vec<_> = plans.iter().map(|plan| plan["plan_id"].clone()).collect();
        assert_eq!(ids, [json!(newer.plan_id), json!(older.plan_id)]);
        assert_eq!(plans[0]["operation"], "network.deploy");
        assert_eq!(plans[0]["requester"], "agent");
        assert_eq!(plans[0]["approval"], "pending");
        assert_eq!(plans[0]["scope"], json!(scope));
        assert_eq!(plans[0]["requested_by"], agent.principal.id);
        // The digest comes only with the full plan.
        assert!(plans[0].get("digest").is_none());
    }
    assert_eq!(list(&agent).await.len(), 2);
    assert!(list(&reader).await.is_empty());

    // Reading one from the wrong scope names the right one, but only to a
    // caller who may read it there.
    let get = async |ctx: &Context| {
        let call = Call {
            input: json!({"plan_id":newer.plan_id}),
            ..Call::default()
        };
        f.registry.dispatch(&ctx.fresh(), "plan.get", call).await
    };
    let error = get(&f.owner).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::NotFound);
    assert!(
        error
            .message
            .contains(&format!("Select the network {network}"))
    );
    assert_eq!(error.details["scope"], json!(scope));
    let error = get(&reader).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::NotFound);
    assert!(!json!(error).to_string().contains(&network.to_string()));

    // An unconfirmed apply tells each caller what they themselves can do.
    let refused = f
        .registry
        .dispatch(&agent.fresh(), "network.deploy", apply_call(&newer, second))
        .await
        .unwrap_err();
    let guidance = refused.details["guidance"].as_str().unwrap();
    assert!(guidance.contains("Ask a staff member"), "{guidance}");
    let own = f.plan(&operator, "network.deploy", &first).await.unwrap();
    let refused = f
        .registry
        .dispatch(&operator.fresh(), "network.deploy", apply_call(&own, first))
        .await
        .unwrap_err();
    let guidance = refused.details["guidance"].as_str().unwrap();
    assert!(guidance.contains("X-Atoll-Confirm-Plan"), "{guidance}");

    // A confirmed plan no longer waits.
    let review = json!({"plan_id":older.plan_id,"digest":older.digest});
    f.change(&operator, "plan.approve", review).await.unwrap();
    let left = list(&operator).await;
    assert!(
        left.iter()
            .all(|plan| plan["plan_id"] != json!(older.plan_id))
    );

    // Once its reviewer is signed out, it waits again.
    f.change(&operator, "auth.logout", json!({})).await.unwrap();
    let again = list(&agent).await;
    let entry = |id: PlanId| again.iter().find(|plan| plan["plan_id"] == json!(id));
    assert_eq!(entry(older.plan_id).unwrap()["approval"], "stale");
    assert_eq!(entry(newer.plan_id).unwrap()["approval"], "pending");
    let operator = staff(&f.auth, "operator", &password, Some(scope.clone()));

    // An installation-wide read refused in a network says to leave it.
    let error = f
        .registry
        .dispatch(
            &operator.fresh(),
            "privacy.retention.preview",
            Call::default(),
        )
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Forbidden);
    let guidance = error.details["guidance"].as_str().unwrap();
    assert!(guidance.contains("whole installation"), "{guidance}");
}

#[tokio::test]
async fn valid_confirmations_neither_count_as_waiting_nor_hide_an_older_stale_plan() {
    let mut f = Fixture::new();
    f.registry.register_mutation(Deploy).unwrap();
    let (id, password) = f.account("reviewer").await;
    f.change(
        &f.owner,
        "role.assign",
        json!({"account_id":id,"role":"owner"}),
    )
    .await
    .unwrap();
    let reviewer = staff(&f.auth, "reviewer", &password, None);
    let mut plans = Vec::new();
    for generation in 0..101 {
        let input = json!({"generation":generation});
        plans.push(f.plan(&f.owner, "network.deploy", &input).await.unwrap());
    }
    let oldest = plans.iter().map(|plan| plan.plan_id).min().unwrap();
    for plan in plans {
        let who = if plan.plan_id == oldest {
            &reviewer
        } else {
            &f.owner
        };
        let review = json!({"plan_id":plan.plan_id,"digest":plan.digest});
        f.change(who, "plan.approve", review).await.unwrap();
    }
    let listing = f.read("plan.list", json!({})).await;
    assert_eq!(listing["plans"], json!([]));
    assert_eq!(listing["more"], false);

    f.change(&reviewer, "auth.logout", json!({})).await.unwrap();
    let listing = f.read("plan.list", json!({})).await;
    assert_eq!(listing["plans"].as_array().unwrap().len(), 1);
    assert_eq!(listing["plans"][0]["plan_id"], json!(oldest));
    assert_eq!(listing["plans"][0]["approval"], "stale");
    assert_eq!(listing["more"], false);
}

#[tokio::test]
async fn the_list_of_waiting_plans_is_bounded_and_says_so() {
    let mut f = Fixture::new();
    f.registry.register_mutation(Deploy).unwrap();
    let mut newest = None;
    for generation in 0..101 {
        let input = json!({"generation":generation});
        let plan = f.plan(&f.owner, "network.deploy", &input).await.unwrap();
        newest = newest.max(Some(plan.plan_id));
    }
    let listing = f.read("plan.list", json!({})).await;
    let plans = listing["plans"].as_array().unwrap();
    assert_eq!(plans.len(), 100);
    assert_eq!(listing["more"], true);
    assert_eq!(plans[0]["plan_id"], json!(newest.unwrap()));
}

/// A protected change that its rules keep from some reviewers.
struct Restricted<const PRIVATE: bool>;

impl<const PRIVATE: bool> atoll_ops::Operation for Restricted<PRIVATE> {
    type Input = Value;
    type Output = bool;
    const NAME: &'static str = if PRIVATE {
        "network.private"
    } else {
        "network.appeal"
    };
    const SUMMARY: &'static str = "Change something with a restricted review";
    const DESCRIPTION: &'static str = "Exercise who may see a waiting plan";
    const CAPABILITY: &'static str = "network.write";
    const RISK: atoll_ops::Risk = atoll_ops::Risk::Production;
    const IDEMPOTENT: bool = true;
}

impl<const PRIVATE: bool> atoll_ops::Mutation for Restricted<PRIVATE> {
    const PRIVATE_REVIEW: bool = PRIVATE;

    fn review_rules(
        _: &Context,
        input: &Value,
        _: &impl atoll_store::ReadTransaction,
    ) -> Result<atoll_ops::ReviewRules, ApiError> {
        Ok(atoll_ops::ReviewRules {
            excluded_reviewers: input["excluded"]
                .as_str()
                .map(str::to_owned)
                .into_iter()
                .collect(),
            ..Default::default()
        })
    }

    fn preview(
        &self,
        ctx: &Context,
        input: &Value,
        tx: &impl atoll_store::ReadTransaction,
    ) -> Result<atoll_ops::Preview, ApiError> {
        atoll_ops::Mutation::preview(&Deploy, ctx, input, tx)
    }

    fn apply(&self, _: &Context, _: Value, _: &mut atoll_store::WriteTx) -> Result<bool, ApiError> {
        Ok(true)
    }
}

#[tokio::test]
async fn a_waiting_plan_is_listed_only_for_those_who_may_act_on_it() {
    let mut f = Fixture::new();
    f.registry.register_mutation(Deploy).unwrap();
    f.registry.register_mutation(Restricted::<true>).unwrap();
    f.registry.register_mutation(Restricted::<false>).unwrap();
    let (second, password) = f.account("second").await;
    let role = json!({"account_id":second,"role":"owner"});
    f.change(&f.owner, "role.assign", role).await.unwrap();
    let second = staff(&f.auth, "second", &password, None);
    let listed = async |ctx: &Context| -> Vec<PlanId> {
        let call = Call {
            input: json!({}),
            ..Call::default()
        };
        let plans = f
            .registry
            .dispatch(&ctx.fresh(), "plan.list", call)
            .await
            .unwrap();
        plans["plans"]
            .as_array()
            .unwrap()
            .iter()
            .map(|plan| serde_json::from_value(plan["plan_id"].clone()).unwrap())
            .collect()
    };

    // The second staff member sees an ordinary plan, so what is missing below
    // is missing because of its own rule.
    let ordinary = f
        .plan(&f.owner, "network.deploy", &json!({}))
        .await
        .unwrap();
    assert_eq!(listed(&second).await, [ordinary.plan_id]);

    // A private review stays with the person who asked.
    let private = f
        .plan(&f.owner, "network.private", &json!({}))
        .await
        .unwrap();
    assert!(listed(&f.owner).await.contains(&private.plan_id));
    assert_eq!(listed(&second).await, [ordinary.plan_id]);

    // Someone who took part in the earlier decision is not asked to confirm.
    let input = json!({"excluded":second.principal.id});
    let appeal = f.plan(&f.owner, "network.appeal", &input).await.unwrap();
    assert!(listed(&f.owner).await.contains(&appeal.plan_id));
    assert_eq!(listed(&second).await, [ordinary.plan_id]);
    // The same operation without the exclusion is shown.
    let open = f
        .plan(&f.owner, "network.appeal", &json!({}))
        .await
        .unwrap();
    assert!(listed(&second).await.contains(&open.plan_id));

    // An agent sees its own plans and not those of another one.
    let mut agents = Vec::new();
    for label in ["one", "two"] {
        let token = json!({
            "kind":"agent","label":label,"scope":{"namespace":"build"},
            "capabilities":["plans.read","network.write"],"expires_at":future()
        });
        let issued = f.change(&f.owner, "token.create", token).await.unwrap();
        let principal = f
            .auth
            .authenticate_agent(
                issued["token"].as_str().unwrap(),
                Scope::Namespace("build".into()),
            )
            .unwrap();
        let agent = f.auth.context(principal);
        let plan = f.plan(&agent, "network.deploy", &json!({})).await.unwrap();
        agents.push((agent, plan.plan_id));
    }
    for (agent, plan) in &agents {
        assert_eq!(listed(agent).await, [*plan]);
    }
    assert!(
        agents
            .iter()
            .all(|(agent, _)| agent.principal.id == f.owner.principal.id)
    );
}
