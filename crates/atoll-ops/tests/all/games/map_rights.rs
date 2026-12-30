//! Real staff sessions, plan review, audit and job reauthorization. Only the lab is simulated.

use std::time::Duration;

use atoll_auth::{Authenticator, Scope};
use atoll_types::Timestamp;

use super::*;

struct Accounts {
    f: Fixture,
    auth: Authenticator,
    global: Context,
    scope: Scope,
}

impl Accounts {
    async fn new() -> Self {
        let mut f = Fixture::new().await;
        f.ops = atoll_auth::registry().unwrap();
        let auth = Authenticator::new(f.store.clone());
        let password = OperationId::generate().to_string();
        auth.bootstrap("owner", "Owner", &password).unwrap();
        let session = auth.login("owner", &password, "fixture").unwrap();
        let owner = |scope| {
            auth.context(
                auth.authenticate(&session.token, PrincipalKind::Staff, scope)
                    .unwrap(),
            )
        };
        let global = owner(None);
        let scope = Scope::Network(serde_json::from_value(f.network()).unwrap());
        f.ctx = owner(Some(scope.clone())).with_service(Lab(f.lab.clone()));
        Self {
            f,
            auth,
            global,
            scope,
        }
    }

    async fn call(
        &self,
        actor: &Context,
        name: &str,
        mode: Mode,
        input: Value,
    ) -> Result<Value, ApiError> {
        self.f
            .ops
            .dispatch(
                &actor.fresh(),
                name,
                Call {
                    input,
                    mode,
                    plan_id: None,
                },
            )
            .await
    }

    async fn administer(&self, name: &str, input: Value) -> Value {
        let plan: Plan = serde_json::from_value(
            self.call(&self.global, name, Mode::Plan, input.clone())
                .await
                .unwrap(),
        )
        .unwrap();
        let staff = self
            .global
            .fresh()
            .with_approval(&plan, &self.global.principal);
        self.f
            .ops
            .dispatch(
                &staff,
                name,
                Call {
                    input,
                    mode: Mode::Apply,
                    plan_id: Some(plan.plan_id),
                },
            )
            .await
            .unwrap()
    }

    async fn staff(&self, handle: &str, role: &str, scope: Scope) -> Context {
        let password = OperationId::generate().to_string();
        let id = self
            .administer(
                "account.create",
                json!({
                    "handle":handle, "display_name":"Staff", "password":password,
                }),
            )
            .await;
        self.administer(
            "role.assign",
            json!({
                "account_id":id, "scope":scope, "role":role,
            }),
        )
        .await;
        self.auth.reset_password(handle, &password).unwrap();
        let session = self.auth.login(handle, &password, "fixture").unwrap();
        self.auth
            .context(
                self.auth
                    .authenticate(&session.token, PrincipalKind::Staff, Some(scope))
                    .unwrap(),
            )
            .with_service(Lab(self.f.lab.clone()))
    }

    async fn proposal(&self, game: &Value) -> Plan {
        let delegation = self
            .administer(
                "token.create",
                json!({
                    "kind":"agent", "label":"proposal", "scope":self.scope,
                    "capabilities":["plans.read","content.read","content.write","cms.write",
                        "maps.read","maps.write","maps.release"],
                    "expires_at":Timestamp::now().checked_add(Duration::from_secs(3600)).unwrap()
                }),
            )
            .await;
        let agent = self
            .auth
            .context(
                self.auth
                    .authenticate_agent(delegation["token"].as_str().unwrap(), self.scope.clone())
                    .unwrap(),
            )
            .with_service(Lab(self.f.lab.clone()));
        serde_json::from_value(
            self.call(&agent, "game.scaffold", Mode::Plan, game.clone())
                .await
                .unwrap(),
        )
        .unwrap()
    }

    async fn audit(&self, outcome: &str) -> Value {
        self.call(
            &self.global,
            "audit.query",
            Mode::default(),
            json!({
                "operation":"game.scaffold", "outcome":outcome,
            }),
        )
        .await
        .unwrap()["items"]
            .take()
    }
}

fn house(source: &Value) -> Value {
    json!({"template":"ghost-house","key":"night","name":"Lantern House","map":source})
}

fn assert_private(value: &Value, source: &Value) {
    let text = value.to_string();
    for private in [source["map"].as_str().unwrap(), "lock_1", "In the study"] {
        assert!(!text.contains(private), "{text}");
    }
}

#[tokio::test]
async fn saved_map_requires_network_and_map_access_and_audits_the_author() {
    let accounts = Accounts::new().await;
    let f = &accounts.f;
    let developer = accounts
        .staff("creator", "developer", accounts.scope.clone())
        .await;
    let reviewer = accounts
        .staff("reviewer", "admin", accounts.scope.clone())
        .await;
    let second = accounts
        .administer(
            "network.create",
            json!({
                "name":"other", "budget":{"cpu_millis":8000,"memory_mib":8192}
            }),
        )
        .await;
    let other = accounts
        .staff(
            "visitor",
            "admin",
            Scope::Network(serde_json::from_value(second["id"].clone()).unwrap()),
        )
        .await;
    let source = saved_map::saved(f);
    let game = house(&source);
    let key = json!({"key":"night"});
    // Staff install both schemas before a delegated creator can propose a game.
    f.change("kraken.schema.install_gameplay", json!({})).await;
    f.change("kraken.schema.install_packs", json!({})).await;
    let rights = json!(["read", "edit", "admin", "release", "review"]);
    f.change(
        "map.access.set",
        json!({"map":source["map"],"version":0,
            "policy":{"world":{
                (f.ctx.principal.id.clone()):rights,
                (developer.principal.id.clone()):rights,
                (other.principal.id.clone()):rights,
            }}
        }),
    )
    .await;

    // Each caller lacks just one prerequisite. The map policy names a creator
    // without map grants and an admin whose grants cover a different network.
    assert!(developer.principal.allows("cms.write"));
    assert!(!developer.principal.allows("maps.read"));
    assert!(reviewer.principal.allows("maps.read"));
    assert!(other.principal.allows("maps.read"));
    for actor in [&developer, &reviewer, &other] {
        let error = accounts
            .call(actor, "game.scaffold", Mode::Plan, game.clone())
            .await
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::Forbidden, "{error}");
        assert_private(&json!(error), &source);

        let error = accounts
            .call(
                actor,
                "map.metadata",
                Mode::default(),
                json!({"map":source["map"],"branch":"main","game":"ghost-house"}),
            )
            .await
            .unwrap_err();
        let expected = if actor.principal.scope == f.ctx.principal.scope {
            ErrorCode::Forbidden
        } else {
            ErrorCode::NotFound
        };
        assert_eq!(error.code, expected, "{error}");
        assert_private(&json!(error), &source);
    }
    assert_eq!(f.read("asset.list", json!({})).await["total"], 0);
    let denied = accounts.audit("denied").await;
    assert_private(&denied, &source);
    for actor in [&developer, &reviewer, &other] {
        assert!(
            denied.as_array().unwrap().iter().any(|row| {
                row["actor"] == actor.principal.id && row["scope"] == actor.principal.scope
            }),
            "{denied}"
        );
    }

    let proposal = accounts.proposal(&game).await;
    let lookup = json!({"plan_id":proposal.plan_id});
    let review = accounts
        .call(&reviewer, "plan.get", Mode::default(), lookup.clone())
        .await
        .unwrap();
    assert_eq!(review["approval"], "pending");
    assert_eq!(review["digest"], proposal.digest);
    assert_private(&review, &source);
    let changes = &review["impact"]["changes"];
    assert!(changes["manifest"]["guest"].is_null());
    assert!(changes["manifest"]["scenario"].is_null());
    assert!(changes["entry"]["map"].is_null());
    assert!(
        changes["assets"]
            .as_object()
            .is_some_and(|files| !files.is_empty())
    );
    for actor in [&developer, &other] {
        let error = accounts
            .call(actor, "plan.get", Mode::default(), lookup.clone())
            .await
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::NotFound);
    }

    let plan: Plan =
        serde_json::from_value(f.call("game.scaffold", Mode::Plan, &game).await.unwrap()).unwrap();
    let request = f.ctx.fresh();
    let apply = Call {
        input: game,
        mode: Mode::Apply,
        plan_id: Some(plan.plan_id),
    };
    let saved = f
        .ops
        .dispatch(&request, "game.scaffold", apply.clone())
        .await
        .unwrap();
    assert_eq!(saved["source_map"], source);
    assert_eq!(
        f.ops
            .dispatch(&request, "game.scaffold", apply)
            .await
            .unwrap(),
        saved
    );
    let committed = accounts.audit("success").await;
    assert_eq!(committed.as_array().unwrap().len(), 1, "{committed}");
    let row = &committed[0];
    assert_eq!(row["actor"], f.ctx.principal.id);
    assert_eq!(row["scope"], f.ctx.principal.scope);
    assert_eq!(row["request_id"], json!(request.request_id));
    assert_eq!(row["metadata"]["plan_id"], json!(plan.plan_id));
    assert_eq!(row["metadata"]["digest"], plan.digest);
    assert_private(&committed, &source);
    assert!(
        !committed
            .to_string()
            .contains(source["revision"].as_str().unwrap())
    );

    for actor in [&developer, &reviewer, &other] {
        let list = accounts
            .call(actor, "game.list", Mode::default(), json!({}))
            .await
            .unwrap();
        assert_eq!(list, json!([]));
        for operation in ["game.get", "game.report", "game.test"] {
            let error = accounts
                .call(actor, operation, Mode::DryRun, key.clone())
                .await
                .unwrap_err();
            let expected = if actor.principal.scope == f.ctx.principal.scope {
                ErrorCode::Forbidden
            } else {
                ErrorCode::NotFound
            };
            assert_eq!(error.code, expected, "{operation}: {error}");
            assert_private(&json!(error), &source);
        }
    }
    // Creators can read the bundled art. No map files or places belong in the library.
    let files = accounts
        .call(&developer, "asset.list", Mode::default(), json!({}))
        .await
        .unwrap();
    assert_eq!(files["total"], changes["assets"].as_object().unwrap().len());
    assert_private(&files, &source);
    assert!(
        !files
            .to_string()
            .contains(source["revision"].as_str().unwrap())
    );
}

#[tokio::test]
async fn revoking_map_read_while_the_lab_plays_prevents_a_report() {
    let accounts = Accounts::new().await;
    let f = &accounts.f;
    let source = saved_map::saved(f);
    f.change("game.scaffold", house(&source)).await;
    let key = json!({"key":"night"});
    let job = f.change("game.test", key.clone()).await;
    let step = || {
        f.ops
            .run_job_step(&f.store, |owner| {
                Ok(accounts
                    .auth
                    .job_context(owner)?
                    .with_service(Lab(f.lab.clone())))
            })
            .unwrap()
    };
    tokio::time::timeout(Duration::from_secs(60), async {
        while f.lab.trials.lock().unwrap().is_empty() {
            if !step() {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            assert!(matches!(
                f.read("job.get", job.clone()).await["state"].as_str(),
                Some("queued" | "running")
            ));
        }
        let restricted = f
            .change(
                "map.access.set",
                json!({"map":source["map"],"version":0,
                    "policy":{"world":{(f.ctx.principal.id.clone()):["admin"]}}
                }),
            )
            .await;
        loop {
            if !step() {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            let status = f.read("job.get", job.clone()).await;
            match serde_json::from_value::<State>(status["state"].clone()).unwrap() {
                State::Queued | State::Running => continue,
                State::Failed => {
                    assert_eq!(
                        status["diagnostic"]["code"],
                        json!(ErrorCode::Forbidden),
                        "{status}"
                    );
                    assert_private(&status, &source);
                    break;
                }
                _ => panic!("a revoked test should fail: {status}"),
            }
        }
        f.change(
            "map.access.set",
            json!({"map":source["map"],"version":restricted["version"],"policy":null}),
        )
        .await;
    })
    .await
    .expect("waiting for the lab and the revoked job");
    let restored = f.read("game.get", key).await;
    assert_eq!(restored["reports"], json!([]));
    assert_eq!(restored["releasable"], false);
}
