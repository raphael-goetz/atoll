//! Backup operations: grants, configuration, the scheduler and retention.
#![cfg(test)]

use atoll_auth::Authenticator;
use atoll_ops::{Authority, Call, Context, Mode, Plan, Principal, PrincipalKind, Registry};
use atoll_store::{
    Storage, Store, Table, WriteTransaction, WriteTx,
    backup::{RecoveryKey, Repository},
};
use atoll_types::{AccountId, ApiError, ErrorCode, Timestamp, TokenId};
use serde_json::{Value, json};

struct Live;

impl Authority for Live {
    fn check(&self, _: &Principal, _: &str, _: Option<&WriteTx>) -> Result<(), ApiError> {
        Ok(())
    }
}

struct Host {
    registry: Registry,
    auth: Authenticator,
    store: Store,
    _dir: tempfile::TempDir,
}

impl Host {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path().join("control")).unwrap();
        Self {
            registry: atoll_auth::registry().unwrap(),
            auth: Authenticator::new(store.clone()),
            store,
            _dir: dir,
        }
    }

    fn client(&self, grants: &[&str]) -> Context {
        let principal = Principal::new(AccountId::generate().to_string(), grants.iter().copied())
            .authenticated(PrincipalKind::Staff, TokenId::generate(), Live);
        self.auth.context(principal)
    }

    async fn read(&self, ctx: &Context, op: &str, input: Value) -> Result<Value, ApiError> {
        let call = Call {
            input,
            ..Call::default()
        };
        self.registry.dispatch(&ctx.fresh(), op, call).await
    }

    async fn change(&self, ctx: &Context, op: &str, input: Value) -> Result<Value, ApiError> {
        let request = Call {
            mode: Mode::Plan,
            input: input.clone(),
            plan_id: None,
        };
        let plan: Plan =
            serde_json::from_value(self.registry.dispatch(&ctx.fresh(), op, request).await?)
                .unwrap();
        let confirmed = ctx.fresh().with_approval(&plan, &ctx.principal);
        let apply = Call {
            mode: Mode::Apply,
            input,
            plan_id: Some(plan.plan_id),
        };
        self.registry.dispatch(&confirmed, op, apply).await
    }
}

#[tokio::test]
async fn admins_run_backups_and_only_owners_change_where_they_go() {
    let host = Host::new();
    let repo_dir = tempfile::tempdir().unwrap();
    let key = RecoveryKey::generate().unwrap();
    let config = json!({
        "repository": repo_dir.path().join("repo"),
        "recipient": key.recipient().to_string(),
        "interval_minutes": 15,
        "retention": {"hourly": 2, "daily": 1, "weekly": 1, "max_bytes": null},
    });
    let admin = host.client(&["backups.read", "backups.run"]);
    let denied = host
        .change(&admin, "backup.configure", config.clone())
        .await;
    assert_eq!(denied.err().map(|e| e.code), Some(ErrorCode::Forbidden));
    // Pruning is destructive, so it also needs production approval.
    let owner = host.client(&[
        "backups.read",
        "backups.run",
        "backups.manage",
        "ops.production",
    ]);
    let status = host.read(&owner, "backup.status", json!({})).await.unwrap();
    assert_eq!(status["unsatisfied"], json!(["Backups are not configured"]));

    // Invalid settings are rejected before a plan exists.
    let mut inside = config.clone();
    inside["repository"] = json!(host.store.data_dir().join("backups"));
    let error = host
        .change(&owner, "backup.configure", inside)
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    let mut bad = config.clone();
    bad["recipient"] = json!("not a key");
    assert!(host.change(&owner, "backup.configure", bad).await.is_err());

    host.change(&owner, "backup.configure", config.clone())
        .await
        .unwrap();
    // The first tick backs up at once; the next only after the interval.
    let real = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let start = real - real % 3600;
    assert!(atoll_ops::backups::tick(&host.store, start).unwrap());
    assert!(!atoll_ops::backups::tick(&host.store, start + 60).unwrap());
    assert!(atoll_ops::backups::tick(&host.store, start + 7200).unwrap());
    let listed = host.read(&admin, "backup.list", json!({})).await.unwrap();
    assert_eq!(listed.as_array().map(Vec::len), Some(2));
    // A request runs on the next tick regardless of the interval.
    host.change(&admin, "backup.create", json!({}))
        .await
        .unwrap();
    assert!(atoll_ops::backups::tick(&host.store, start + 7205).unwrap());
    let status = host.read(&admin, "backup.status", json!({})).await.unwrap();
    assert_eq!(status["last_success"]["created_at"], start + 7205);
    assert_eq!(status["pending"], false);
    // Two hourly slots: the newest of each hour survives.
    assert_eq!(status["generations"], 2);
    let verified = host.read(&admin, "backup.verify", json!({})).await.unwrap();
    assert_eq!(verified["problems"], json!([]));
    let repo = Repository::open(repo_dir.path().join("repo")).unwrap();
    assert_eq!(repo.generations().unwrap().len(), 2);
    let denied = host.change(&admin, "backup.prune", json!({})).await;
    assert_eq!(denied.err().map(|e| e.code), Some(ErrorCode::Forbidden));
    host.change(&owner, "backup.prune", json!({}))
        .await
        .unwrap();

    // A privacy erasure expires every older generation before its deadline.
    const ERASURES: Table<str, Value> = Table::new("privacy.backup_expiry", 1);
    let at = |offset: u64| {
        Timestamp::now()
            .checked_add(std::time::Duration::from_secs(start + offset - real))
            .unwrap()
    };
    host.store
        .write(|tx| {
            tx.put(
                ERASURES,
                "job_fixture",
                &json!({"subject": "00", "erased_at": at(7300), "expire_at": at(7300 + 3600)}),
                Some(0),
            )
            .map(drop)
        })
        .unwrap();
    host.change(&admin, "backup.create", json!({}))
        .await
        .unwrap();
    assert!(atoll_ops::backups::tick(&host.store, start + 7400).unwrap());
    let left = repo.generations().unwrap();
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].created_at, start + 7400);
    // The recovery key never appears in any output.
    let text = status.to_string() + &listed.to_string();
    assert!(!text.contains(key.encode().trim()));
}

#[tokio::test]
async fn secrets_are_scoped_rotated_and_never_disclosed() {
    use atoll_ops::secrets::{SecretScope, reveal};

    let host = Host::new();
    // Deleting is destructive and needs production approval.
    let admin = host.client(&["secrets.read", "secrets.manage", "ops.production"]);
    let reader = host.client(&["secrets.read"]);
    // Synthetic values only.
    let first = "synthetic-credential-one";
    let second = "synthetic-credential-two";
    let input = |value: &str| json!({"environment":"production","service":"survival","name":"database","value":value});
    let denied = host.change(&reader, "secret.set", input(first)).await;
    assert_eq!(denied.err().map(|e| e.code), Some(ErrorCode::Forbidden));
    let created = host
        .change(&admin, "secret.set", input(first))
        .await
        .unwrap();
    assert_eq!(created["version"], 1);
    let production = SecretScope {
        environment: "production".into(),
        service: "survival".into(),
    };
    assert_eq!(
        &*reveal(&host.store, &production, "database").unwrap(),
        first
    );
    let rotated = host
        .change(&admin, "secret.set", input(second))
        .await
        .unwrap();
    assert_eq!(rotated["version"], 2);
    let current = reveal(&host.store, &production, "database").unwrap();
    assert_eq!(&*current, second);
    assert_ne!(&*current, first);
    for scope in [
        SecretScope {
            environment: "dev".into(),
            service: "survival".into(),
        },
        SecretScope {
            environment: "production".into(),
            service: "lobby".into(),
        },
    ] {
        let error = reveal(&host.store, &scope, "database").unwrap_err();
        assert_eq!(error.code, ErrorCode::NotFound);
    }
    let listed = host.read(&reader, "secret.list", json!({})).await.unwrap();
    assert_eq!(listed[0]["version"], 2);
    // Neither outputs, nor the store with its plans and audit rows, nor a
    // backup snapshot hold either value in plain form.
    let mut dump = Vec::new();
    host.store.export_snapshot(&mut dump).unwrap();
    let dump = String::from_utf8(dump).unwrap();
    for value in [first, second] {
        for text in [
            &listed.to_string(),
            &created.to_string(),
            &rotated.to_string(),
            &dump,
        ] {
            assert!(!text.contains(value));
        }
    }
    host.change(
        &admin,
        "secret.delete",
        json!({"environment":"production","service":"survival","name":"database"}),
    )
    .await
    .unwrap();
    assert!(reveal(&host.store, &production, "database").is_err());
}
