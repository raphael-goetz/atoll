//! Exercise history, guarded rollout and retention through authenticated plans.

use atoll_kraken::{
    DraftEdit, Kraken, ReleaseManifest, Schema,
    builtin::BindingCatalog,
    history::{Reason, Subject},
};
use atoll_ops::{
    AuditEvent, AuditSink, Authority, Call, Context, Mode, Plan, Principal, PrincipalKind,
    Registry, WriteServices,
};
use atoll_store::{Store, WriteTx};
use atoll_types::{AccountId, ApiError, ErrorCode, NetworkId, TokenId};
use serde_json::{Value, json};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

struct Host;
impl Authority for Host {
    fn check(&self, _: &Principal, _: &str, _: Option<&WriteTx>) -> Result<(), ApiError> {
        Ok(())
    }
}
impl AuditSink for Host {
    fn record(&self, _: &mut WriteTx, _: &AuditEvent<'_>) -> Result<(), ApiError> {
        Ok(())
    }
}

struct Fixture {
    _dir: tempfile::TempDir,
    cms: Kraken,
    store: Store,
    network: NetworkId,
    account: AccountId,
    registry: Registry,
}

impl Fixture {
    fn new() -> TestResult<Self> {
        let dir = tempfile::tempdir()?;
        let store = Store::open(dir.path())?;
        let network = NetworkId::generate();
        let cms = Kraken::new(store.clone(), network);
        cms.register_schema(Schema::new("card", 1, json!({"type":"string"})))?;
        Ok(Self {
            _dir: dir,
            store,
            network,
            cms,
            account: AccountId::generate(),
            registry: Registry::standard()?,
        })
    }

    fn context(&self, kind: PrincipalKind) -> Context {
        let mut p = Principal::new(
            self.account.to_string(),
            [
                "content.read",
                "content.publish",
                "ops.production",
                "cms.audit",
                "cms.review",
                "cms.write",
            ],
        )
        .authenticated(kind, TokenId::generate(), Host);
        p.scope = format!("network:{}", self.network);
        Context::new(p).with_service(WriteServices::new(self.store.clone(), Host))
    }

    fn publish(&self, value: &str) -> TestResult<ReleaseManifest> {
        let card = self
            .cms
            .create(format!("hub:{value}").parse()?, "card", 1, json!(value))?;
        let draft = self.cms.create_draft("dev", value, self.account)?;
        let draft = self
            .cms
            .save_draft(draft.id, 0, &[DraftEdit::Pin(card.reference())])?;
        let candidate = self.cms.submit_draft(draft.id, draft.edit_version)?;
        Ok(self.cms.publish(draft.id, candidate.digest, self.account)?)
    }

    async fn read(&self, ctx: &Context, action: &str, input: Value) -> Result<Value, ApiError> {
        self.registry
            .dispatch(
                &ctx.fresh(),
                action,
                Call {
                    input,
                    ..Call::default()
                },
            )
            .await
    }

    async fn plan(&self, ctx: &Context, action: &str, input: Value) -> TestResult<(Plan, Call)> {
        let output = self
            .registry
            .dispatch(
                &ctx.fresh(),
                action,
                Call {
                    input: input.clone(),
                    mode: Mode::Plan,
                    plan_id: None,
                },
            )
            .await?;
        let plan: Plan = serde_json::from_value(output)?;
        let call = Call {
            mode: Mode::Apply,
            input,
            plan_id: Some(plan.plan_id),
        };
        Ok((plan, call))
    }
}

#[tokio::test]
async fn restore_uses_ordinary_publication_and_consent_covers_the_gate() -> TestResult {
    let f = Fixture::new()?;
    let staff = f.context(PrincipalKind::Staff);
    let agent = f.context(PrincipalKind::Agent);
    let old = f.publish("first")?;
    let current = f.publish("newer")?;
    let deployments = f
        .read(
            &staff,
            "kraken.release.history",
            json!({"environment":"dev","limit":1}),
        )
        .await?;
    assert_eq!(
        deployments["items"][0]["release_id"],
        json!(current.release)
    );
    let older = f
        .read(
            &staff,
            "kraken.release.history",
            json!({"environment":"dev","limit":1,"cursor":deployments["next_cursor"]}),
        )
        .await?;
    assert_eq!(older["items"][0]["release_id"], json!(old.release));
    let source = json!({"release_id":old.release});
    let action = "kraken.release.restore";
    assert_eq!(
        f.read(&agent, action, source.clone())
            .await
            .unwrap_err()
            .code,
        ErrorCode::Forbidden
    );
    let (_, apply) = f.plan(&staff, action, source).await?;
    let request = staff.fresh();
    let draft = f.registry.dispatch(&request, action, apply.clone()).await?;
    assert_eq!(f.registry.dispatch(&request, action, apply).await?, draft);
    assert_eq!(f.cms.active_release("dev")?, Some(current.clone()));
    let changes = f
        .read(
            &staff,
            "kraken.release.diff",
            json!({
                "from":current.release, "to":{"draft":draft["draft_id"]}, "limit":1
            }),
        )
        .await?;
    assert_eq!(changes["summary"]["removed"], 1);
    assert!(changes["next_cursor"].is_string());

    let publish = "kraken.release.publish";
    let args = json!({"draft_id":draft["draft_id"],"candidate":draft["candidate"]});
    let (_, stale) = f.plan(&staff, publish, args.clone()).await?;
    let schedule = "kraken.rollout.schedule";
    let (_, start) = f
        .plan(
            &staff,
            schedule,
            json!({
                "environment":"dev", "candidate":draft["candidate"],
                "plan":{"generation":3,"groups":["canary"],"reject_at":1}
            }),
        )
        .await?;
    f.registry.dispatch(&staff.fresh(), schedule, start).await?;
    assert_eq!(
        f.registry
            .dispatch(&staff.fresh(), publish, stale)
            .await
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    );
    let (_, release) = f.plan(&staff, publish, args).await?;
    let receipt = f
        .registry
        .dispatch(&staff.fresh(), publish, release)
        .await?;
    assert_eq!(receipt["generation"], 3);
    assert_eq!(receipt["digest"], json!(old.digest));
    let state = f
        .read(&staff, "kraken.rollout.get", json!({"environment":"dev"}))
        .await?;
    assert_eq!(state["baseline"], json!(current.release));
    let finish = "kraken.rollout.finish";
    let (_, end) = f
        .plan(&staff, finish, json!({"environment":"dev","generation":3}))
        .await?;
    f.registry.dispatch(&staff.fresh(), finish, end).await?;
    let events = f.cms.mutation_history(100, None)?;
    assert_eq!(
        events
            .items
            .iter()
            .filter(|r| r.correlation == request.request_id)
            .count(),
        1
    );
    Ok(())
}

#[tokio::test]
async fn delegated_audit_and_confirmed_collection_use_the_authenticated_scope() -> TestResult {
    let f = Fixture::new()?;
    let staff = f.context(PrincipalKind::Staff);
    let agent = f.context(PrincipalKind::Agent);
    let old = f.publish("old")?;
    f.publish("active")?;
    let create = "kraken.draft.create";
    let (plan, apply) = f
        .plan(
            &agent,
            create,
            json!({"environment":"dev","name":"private draft text"}),
        )
        .await?;
    let request = agent.fresh();
    f.registry.dispatch(&request, create, apply).await?;
    let evidence = f.cms.mutation_history(1, None)?.items.remove(0);
    assert_eq!(evidence.network, f.network);
    assert_eq!(evidence.actor, Subject::Account(f.account));
    assert_eq!(evidence.delegation, agent.principal.credential());
    assert_eq!(evidence.correlation, request.request_id);
    assert_eq!(evidence.reason, Reason::Plan(plan.plan_id));
    let log = f
        .read(&staff, "kraken.history.audit", json!({"limit":1}))
        .await?;
    assert_eq!(log["items"][0], json!(evidence));
    assert!(!log.to_string().contains("private draft text"));

    // The audit grant alone opens this log and nothing else.
    let mut auditor = Principal::new(f.account.to_string(), ["cms.audit"]).authenticated(
        PrincipalKind::Staff,
        TokenId::generate(),
        Host,
    );
    auditor.scope = format!("network:{}", f.network);
    let auditor = Context::new(auditor).with_service(WriteServices::new(f.store.clone(), Host));
    let same = f
        .read(&auditor, "kraken.history.audit", json!({"limit":1}))
        .await?;
    assert_eq!(same, log);
    for (action, input) in [
        ("kraken.draft.list", json!({"environment":"dev"})),
        ("kraken.release.history", json!({"environment":"dev"})),
    ] {
        let error = f.read(&auditor, action, input).await.unwrap_err();
        assert_eq!(error.code, ErrorCode::Forbidden, "{action}");
    }

    let policy = json!({"keep_releases":1,"keep_revisions":1});
    let inspected = f
        .read(&staff, "kraken.retention.plan", json!({"policy":policy}))
        .await?;
    assert_eq!(inspected["releases"], json!([old.release]));
    let collect = "kraken.retention.apply";
    let (plan, apply) = f
        .plan(
            &staff,
            collect,
            json!({"policy":policy,"digest":inspected["digest"]}),
        )
        .await?;
    assert_eq!(
        f.registry
            .dispatch(&staff.fresh(), collect, apply.clone())
            .await
            .unwrap_err()
            .code,
        ErrorCode::Forbidden
    );
    assert_eq!(f.cms.release(old.release)?, old);
    let request = staff.fresh().with_approval(&plan, &staff.principal);
    let receipt = f.registry.dispatch(&request, collect, apply).await?;
    assert_eq!(receipt["releases"], 1);
    assert_eq!(
        f.cms.release(old.release).unwrap_err().code,
        ErrorCode::NotFound
    );
    let audit = f.cms.release_audit(old.release)?;
    let details = f
        .read(&staff, "kraken.draft.get", json!({"draft_id":audit.draft}))
        .await?;
    assert_eq!(details["candidate"], json!(audit.candidate));
    assert!(details["proposal"].is_null());
    let event = f.cms.mutation_history(1, None)?.items.remove(0);
    assert_eq!(event.approvals, [f.account].into());
    assert_eq!(event.correlation, request.request_id);
    Ok(())
}

#[tokio::test]
async fn enrolment_after_review_keeps_the_release_until_the_last_record_is_gone() -> TestResult {
    use atoll_control::settlement::{Pins, clock, records::State};
    use atoll_store::Storage;
    use atoll_types::{Timestamp, players::PlayerRef};

    let f = Fixture::new()?;
    let staff = f.context(PrincipalKind::Staff);
    let old = f.publish("old")?;
    f.publish("active")?;
    let policy = json!({"keep_releases":1,"keep_revisions":1});
    let inspect = "kraken.retention.plan";
    let apply = "kraken.retention.apply";
    let inspected = f.read(&staff, inspect, json!({"policy":policy})).await?;
    assert_eq!(inspected["releases"], json!([old.release]));
    let (plan, call) = f
        .plan(
            &staff,
            apply,
            json!({"policy":policy,"digest":inspected["digest"]}),
        )
        .await?;

    let pins = Pins {
        release: old.release,
        root: old
            .content
            .values()
            .next()
            .ok_or("missing card")?
            .reference(),
        family: "card".into(),
    };
    let item = serde_json::from_value(json!({
        "kind":"state","id":"test.progress","file":"state.json","retention_days":30,
        "key":[{"name":"card","kind":"entry","definition":"card"},{"name":"member","kind":"player"}]
    }))?;
    let definition = serde_json::from_value(json!({"version":1,"json_schema":{"type":"object"}}))?;
    let record = State::new(f.network, "test.part", &item, &definition)?;
    let key = json!({"card":pins.root.id,"member":PlayerRef::generate()});
    f.store.write(|tx| {
        let row = record.get(tx, &key)?;
        record.change(tx, &row, Some(json!({})), Some(&pins), Timestamp::now())
    })?;
    let request = staff.fresh().with_approval(&plan, &staff.principal);
    let error = f
        .registry
        .dispatch(&request, apply, call)
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(f.cms.release(old.release)?, old);
    let held = f.read(&staff, inspect, json!({"policy":policy})).await?;
    assert_eq!(held["releases"], json!([]));

    f.store.write(|tx| {
        let row = record.get(tx, &key)?;
        record.change(tx, &row, None, None, Timestamp::now())
    })?;
    let unpinned = f.read(&staff, inspect, json!({"policy":policy})).await?;
    assert_eq!(unpinned["releases"], json!([old.release]));

    // An alarm can be the only remaining reader of an old entry.
    let schedule = |tx: &mut atoll_store::WriteTx| {
        clock::set_with_pins(
            tx,
            f.network,
            "test.part",
            "close",
            Some(1),
            "",
            Some(&pins),
        )
    };
    f.store.write(schedule)?;
    let sleeping = f.read(&staff, inspect, json!({"policy":policy})).await?;
    assert_eq!(sleeping["releases"], json!([]));
    f.store
        .write(|tx| clock::set(tx, f.network, "test.part", "close", None, ""))?;
    let unpinned = f.read(&staff, inspect, json!({"policy":policy})).await?;
    assert_eq!(unpinned["releases"], json!([old.release]));

    // The opposite interleaving must fail too. A delivery prepared against
    // the old graph may not resurrect its enrolment after collection.
    let prepared = f.store.read(|tx| record.get(tx, &key))?;
    let (plan, call) = f
        .plan(
            &staff,
            apply,
            json!({"policy":policy,"digest":unpinned["digest"]}),
        )
        .await?;
    let request = staff.fresh().with_approval(&plan, &staff.principal);
    f.registry.dispatch(&request, apply, call).await?;
    let late = f.store.write(|tx| {
        record.change(
            tx,
            &prepared,
            Some(json!({})),
            Some(&pins),
            Timestamp::now(),
        )
    });
    assert_eq!(ApiError::from(late.unwrap_err()).code, ErrorCode::Conflict);
    assert_eq!(
        ApiError::from(f.store.write(schedule).unwrap_err()).code,
        ErrorCode::Conflict
    );
    f.store.read(|tx| prepared.recheck(tx))?;
    Ok(())
}

#[tokio::test]
async fn differing_built_in_types_are_named_and_the_others_installed() -> TestResult {
    let f = Fixture::new()?;
    // An earlier build installed another definition of one type.
    let catalog = BindingCatalog::default();
    let current = Kraken::new(f.store.clone(), NetworkId::generate());
    current.register_builtins(&catalog)?;
    let mut old = current.schema("atoll.motd", 1)?.ok_or("missing type")?;
    old.json_schema["title"] = json!("Earlier message of the day");
    f.cms.register_schema(old.clone())?;
    let staff = f.context(PrincipalKind::Staff);
    let install = "kraken.schema.install_builtins";
    let (plan, call) = f.plan(&staff, install, json!({})).await?;
    assert!(plan.impact.warnings[0].contains("atoll.motd"));
    let done = f.registry.dispatch(&staff.fresh(), install, call).await?;
    assert_eq!(done["differing"], json!(["atoll.motd"]));
    let added = done["added"].as_array().ok_or("missing list")?;
    assert_eq!(added.len(), catalog.schemas().len() - 1);
    assert!(added.contains(&json!(atoll_kraken::builtin::SCENE)));
    assert!(!added.contains(&json!("atoll.motd")));
    assert_eq!(f.cms.schema("atoll.motd", 1)?, Some(old));
    let sync = f.cms.install_missing_builtins(&catalog)?;
    assert!(sync.added().is_empty());
    assert_eq!(sync.differing, ["atoll.motd"]);
    Ok(())
}

#[tokio::test]
async fn relaxed_and_live_review_rules_need_a_production_confirmation() -> TestResult {
    let f = Fixture::new()?;
    let staff = f.context(PrincipalKind::Staff);
    let configure = "kraken.environment.configure";
    let set = async |environment: &str, approvals: u16| -> TestResult<Plan> {
        let version = f.cms.environment(environment)?.settings_version;
        let input = json!({"environment":environment, "expected_version":version,
            "required_approvals":approvals, "exclude_author":false});
        let (plan, call) = f.plan(&staff, configure, input).await?;
        if plan.impact.approvals.is_empty() {
            f.registry.dispatch(&staff.fresh(), configure, call).await?;
        } else {
            // Without the confirmation nothing changes.
            let refused = f.registry.dispatch(&staff.fresh(), configure, call).await;
            assert!(refused.is_err());
            assert_eq!(f.cms.environment(environment)?.settings_version, version);
        }
        Ok(plan)
    };
    let stricter = set("dev", 2).await?;
    assert!(stricter.impact.approvals.is_empty());
    let relaxed = set("dev", 1).await?;
    assert_eq!(relaxed.impact.approvals, ["ops.production"]);
    let live = set("production", 3).await?;
    assert_eq!(live.impact.approvals, ["ops.production"]);
    Ok(())
}
