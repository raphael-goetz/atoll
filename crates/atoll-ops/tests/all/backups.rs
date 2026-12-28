//! Backup operations: grants, configuration, the scheduler and retention.
#![cfg(test)]

use atoll_auth::Authenticator;
use atoll_ops::{Authority, Call, Context, Mode, Plan, Principal, PrincipalKind, Registry};
use atoll_store::{
    Storage, Store, Table, WriteTransaction, WriteTx,
    backup::{BackupError, BackupOptions, RecoveryKey, Repository},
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
async fn only_people_who_run_the_installation_learn_its_folders() {
    let host = Host::new();
    let data = host.store.data_dir().to_owned();
    let folder = json!({"path": data.to_string_lossy(), "default": false});
    for (grants, shown) in [
        (&["system.read"][..], &Value::Null),
        (&["system.read", "network.write"], &folder),
        (&["system.read", "backups.manage"], &folder),
    ] {
        let info = host
            .read(&host.client(grants), "system.info", json!({}))
            .await
            .unwrap();
        assert_eq!(&info["data_folder"], shown, "{grants:?}");
    }
    let status = async |grants: &[&str]| {
        host.read(&host.client(grants), "backup.status", json!({}))
            .await
            .unwrap()
    };
    let reader = status(&["backups.read"]).await;
    assert!(reader["suggested_folder"].is_null());
    let owner = status(&["backups.read", "backups.manage"]).await;
    // A machine without a place for backups has none to suggest.
    if let Some(path) = owner["suggested_folder"]["path"].as_str() {
        let path = std::path::Path::new(path);
        assert!(path.is_absolute() && !path.starts_with(&data) && !data.starts_with(path));
        assert!(owner["suggested_folder"]["free_bytes"].is_u64());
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
                &json!({"subject": atoll_store::BlobId::digest(b"fixture"), "erased_at": at(7300), "expire_at": at(7300 + 3600)}),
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

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

fn instant(seconds: u64) -> Timestamp {
    "1970-01-01T00:00:00Z"
        .parse::<Timestamp>()
        .unwrap()
        .checked_add(std::time::Duration::from_secs(seconds))
        .unwrap()
}

/// Replaces one large record, so that every generation needs its own object.
fn fill(store: &Store, letter: &str) {
    const FILL: Table<str, String> = Table::new("fixture.fill", 1);
    store
        .write(|tx| {
            tx.put(FILL, "large", &letter.repeat(400_000), None)
                .map(drop)
        })
        .unwrap();
}

fn erased(store: &Store, at: u64, deadline: u64) {
    const ERASURES: Table<str, Value> = Table::new("privacy.backup_expiry", 1);
    store
        .write(|tx| {
            tx.put(
                ERASURES,
                "job_fixture",
                &json!({"subject": atoll_store::BlobId::digest(b"fixture"), "erased_at": instant(at), "expire_at": instant(deadline)}),
                Some(0),
            )
            .map(drop)
        })
        .unwrap();
}

const OWNER: &[&str] = &[
    "backups.read",
    "backups.run",
    "backups.manage",
    "ops.production",
];

// Fails on main: a backup that fails at the limit returned from `tick` before
// retention ran, so nothing ever freed the space it needed.
#[tokio::test]
async fn a_full_repository_recovers_by_itself() {
    let host = Host::new();
    let owner = host.client(OWNER);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("repo");
    let key = RecoveryKey::generate().unwrap();
    let config = |max: Option<u64>| {
        json!({
            "repository": path,
            "recipient": key.recipient().to_string(),
            "retention": {"hourly": 2, "daily": 0, "weekly": 0, "max_bytes": max},
        })
    };
    host.change(&owner, "backup.configure", config(None))
        .await
        .unwrap();
    let start = unix_now() / 3600 * 3600;
    for (hour, letter) in ["a", "b"].into_iter().enumerate() {
        fill(&host.store, letter);
        assert!(atoll_ops::backups::tick(&host.store, start + hour as u64 * 3600).unwrap());
    }
    let repo = Repository::open(&path).unwrap();
    assert_eq!(repo.generations().unwrap().len(), 2);
    // Room for two such generations, not for three.
    let limit = repo.usage().unwrap() + 100_000;
    host.change(&owner, "backup.configure", config(Some(limit)))
        .await
        .unwrap();
    fill(&host.store, "c");
    assert!(atoll_ops::backups::tick(&host.store, start + 2 * 3600).unwrap());
    let times: Vec<_> = repo
        .generations()
        .unwrap()
        .iter()
        .map(|g| g.created_at)
        .collect();
    assert_eq!(times, [start + 3600, start + 2 * 3600]);

    // A limit below one generation cannot be met. Deleting would not help, so
    // both stay and the status names the problem.
    host.change(&owner, "backup.configure", config(Some(1)))
        .await
        .unwrap();
    assert!(atoll_ops::backups::tick(&host.store, start + 3 * 3600).unwrap());
    assert_eq!(
        repo.generations().unwrap().len(),
        2,
        "a generation was given up for nothing"
    );
    let status = host.read(&owner, "backup.status", json!({})).await.unwrap();
    assert!(
        status["unsatisfied"].to_string().contains("storage limit"),
        "{status}"
    );
}

// Fails on main: `tick` returned before retention when backups are disabled
// and when the backup failed, so the old generation stayed.
#[tokio::test]
async fn erasure_deadlines_hold_while_backups_fail_or_are_disabled() {
    for (enabled, max) in [(true, Some(1)), (false, None::<u64>)] {
        let host = Host::new();
        let owner = host.client(OWNER);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("repo");
        let key = RecoveryKey::generate().unwrap();
        let config = |enabled: bool, max: Option<u64>| {
            json!({
                "repository": path,
                "recipient": key.recipient().to_string(),
                "retention": {"hourly": 24, "daily": 7, "weekly": 4, "max_bytes": max},
                "enabled": enabled,
            })
        };
        host.change(&owner, "backup.configure", config(true, None))
            .await
            .unwrap();
        let start = unix_now() / 3600 * 3600;
        assert!(atoll_ops::backups::tick(&host.store, start).unwrap());
        host.change(&owner, "backup.configure", config(enabled, max))
            .await
            .unwrap();
        let day = 24 * 3600;
        erased(&host.store, start + 100, start + 100 + 10 * day);
        let repo = Repository::open(&path).unwrap();
        // Long before the deadline the generation stays.
        assert!(atoll_ops::backups::tick(&host.store, start + 4000).unwrap());
        assert_eq!(repo.generations().unwrap().len(), 1);
        let expired = |store: &Store| {
            store
                .read(|tx| {
                    Ok(atoll_ops::backups::erasure_expired(
                        tx,
                        instant(start + 100),
                    )?)
                })
                .unwrap()
        };
        assert!(!expired(&host.store));
        assert!(atoll_ops::backups::tick(&host.store, start + 200 + 9 * day).unwrap());
        // A deadline cannot authorize losing the only recovery point.
        assert_eq!(repo.generations().unwrap().len(), 1);
        assert!(atoll_ops::backups::tick(&host.store, start + 10 * day - 3600).unwrap());
        assert_eq!(repo.generations().unwrap().len(), 1);
        assert!(!expired(&host.store));
        host.change(&owner, "backup.configure", config(true, None))
            .await
            .unwrap();
        assert!(atoll_ops::backups::tick(&host.store, start + 11 * day).unwrap());
        assert_eq!(repo.generations().unwrap().len(), 1);
        assert!(expired(&host.store));
    }
}

async fn planned(host: &Host, ctx: &Context, op: &str, input: Value) -> Plan {
    let call = Call {
        mode: Mode::Plan,
        input,
        plan_id: None,
    };
    serde_json::from_value(
        host.registry
            .dispatch(&ctx.fresh(), op, call)
            .await
            .unwrap(),
    )
    .unwrap()
}

fn ids(listed: &Value) -> Vec<String> {
    listed
        .as_array()
        .unwrap()
        .iter()
        .map(|g| g["generation"].as_str().unwrap().to_owned())
        .collect()
}

// Fails on main: the plan held nothing but `prune_requested: true`.
#[tokio::test]
async fn the_prune_plan_names_what_it_deletes_and_what_stays() {
    let host = Host::new();
    let owner = host.client(OWNER);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("repo");
    let key = RecoveryKey::generate().unwrap();
    let config = json!({
        "repository": path,
        "recipient": key.recipient().to_string(),
        "retention": {"hourly": 3, "daily": 0, "weekly": 0, "max_bytes": null},
    });
    host.change(&owner, "backup.configure", config)
        .await
        .unwrap();
    let start = unix_now() / 3600 * 3600 - 3 * 3600;
    for (hour, letter) in ["a", "b"].into_iter().enumerate() {
        fill(&host.store, letter);
        assert!(atoll_ops::backups::tick(&host.store, start + hour as u64 * 3600).unwrap());
    }
    let repo = Repository::open(&path).unwrap();

    // The scheduler has applied the policy, so nothing is left to do.
    assert!(!atoll_ops::backups::tick(&host.store, start + 3600 + 60).unwrap());
    let plan = planned(&host, &owner, "backup.prune", json!({})).await;
    assert_eq!(plan.impact.changes["removed"], json!([]));
    assert_eq!(plan.impact.recovery, ["Nothing is deleted"]);
    // An erasure whose deadline is near covers the first two.
    erased(&host.store, start + 3600 + 10, unix_now() + 3600);
    fill(&host.store, "c");
    host.store
        .backup(
            &repo,
            &atoll_store::backup::BackupOptions {
                dedup_key: [7; 32].into(),
                max_bytes: None,
                created_at: Some(start + 2 * 3600),
            },
        )
        .unwrap();
    let before = repo.generations().unwrap();
    assert_eq!(before.len(), 3);
    let plan = planned(&host, &owner, "backup.prune", json!({})).await;
    let changes = &plan.impact.changes;
    for (listed, generation) in [
        (&changes["removed"][0], &before[0]),
        (&changes["removed"][1], &before[1]),
        (&changes["kept"][0], &before[2]),
    ] {
        assert_eq!(listed["generation"], generation.id);
        assert_eq!(listed["created_at"], json!(instant(generation.created_at)));
        assert_eq!(listed["stored_bytes"], generation.stored_bytes);
    }
    assert_eq!(changes["removed"].as_array().map(Vec::len), Some(2));
    assert_eq!(changes["kept"].as_array().map(Vec::len), Some(1));
    assert!(changes["bytes_freed"].as_u64().unwrap() > 0);
    assert!(plan.impact.recovery[0].contains("cannot be brought back"));
    // Planning deletes nothing.
    assert_eq!(repo.generations().unwrap(), before);
}

// Fails without the fix: the plan showed only the settings and asked for no
// approval, and the next tick deleted most of the generations.
#[tokio::test]
async fn a_configuration_that_deletes_generations_says_so_and_needs_approval() {
    let host = Host::new();
    let owner = host.client(OWNER);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("repo");
    let key = RecoveryKey::generate().unwrap();
    let input = json!({
        "repository": path,
        "recipient": key.recipient().to_string(),
        "retention": {"hourly": 300, "daily": 0, "weekly": 0, "max_bytes": null},
    });
    host.change(&owner, "backup.configure", input)
        .await
        .unwrap();
    let repo = Repository::open(&path).unwrap();
    let start = unix_now() / 3600 * 3600;
    for hour in (1..=200).rev() {
        let options = BackupOptions {
            dedup_key: [7; 32].into(),
            max_bytes: None,
            created_at: Some(start - hour * 3600),
        };
        host.store.backup(&repo, &options).unwrap();
    }
    assert!(atoll_ops::backups::tick(&host.store, start).unwrap());
    let before = repo.generations().unwrap();
    assert_eq!(before.len(), 201);

    // Retention is left out, so the default of 24, 7 and 4 applies.
    let input = json!({
        "repository": path,
        "recipient": key.recipient().to_string(),
        "enabled": false,
    });
    let unapproved = host.client(&["backups.read", "backups.manage"]);
    let plan = planned(&host, &unapproved, "backup.configure", input.clone()).await;
    assert_eq!(plan.impact.approvals, ["ops.production"]);
    let words = plan.impact.warnings.join("\n");
    assert!(
        words.contains("latest 24 hours, 7 days and 4 weeks"),
        "{words}"
    );
    assert!(words.contains("the default"), "{words}");
    assert!(plan.impact.recovery[0].contains("cannot be brought back"));
    let removed = ids(&plan.impact.changes["removed"]);
    assert!(removed.len() > 160, "{}", removed.len());

    let denied = host
        .change(&unapproved, "backup.configure", input.clone())
        .await;
    assert_eq!(denied.err().map(|e| e.code), Some(ErrorCode::Forbidden));
    atoll_ops::backups::tick(&host.store, start + 60).unwrap();
    assert_eq!(repo.generations().unwrap(), before);

    host.change(&owner, "backup.configure", input)
        .await
        .unwrap();
    assert!(atoll_ops::backups::tick(&host.store, start + 120).unwrap());
    let left: Vec<_> = repo
        .generations()
        .unwrap()
        .into_iter()
        .map(|g| g.id)
        .collect();
    let expected: Vec<_> = before
        .into_iter()
        .map(|g| g.id)
        .filter(|id| !removed.contains(id))
        .collect();
    assert_eq!(left, expected);
}

// Fails without the fix: applying the plan only set a flag, and the scheduler
// deleted by the policy of that later moment, here the first generation too.
#[tokio::test]
async fn a_prune_deletes_only_what_its_plan_listed_and_a_stale_plan_is_refused() {
    let host = Host::new();
    let owner = host.client(OWNER);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("repo");
    let key = RecoveryKey::generate().unwrap();
    let config = json!({
        "repository": path,
        "recipient": key.recipient().to_string(),
        "retention": {"hourly": 3, "daily": 0, "weekly": 0, "max_bytes": null},
    });
    host.change(&owner, "backup.configure", config)
        .await
        .unwrap();
    let start = unix_now() / 3600 * 3600 - 4 * 3600;
    let repo = Repository::open(&path).unwrap();
    // Taken outside the scheduler, so that no retention runs in between.
    let backup = |created_at: u64| {
        let options = BackupOptions {
            dedup_key: [7; 32].into(),
            max_bytes: None,
            created_at: Some(created_at),
        };
        host.store.backup(&repo, &options).unwrap().id
    };
    assert!(atoll_ops::backups::tick(&host.store, start).unwrap());
    let first = repo.latest().unwrap().id;
    let second = backup(start + 100);
    let third = backup(start + 3600);
    let plan = planned(&host, &owner, "backup.prune", json!({})).await;
    assert_eq!(
        ids(&plan.impact.changes["removed"]),
        std::slice::from_ref(&first)
    );

    // Another backup in the hour of the third one changes what goes.
    let fourth = backup(start + 3700);
    let apply = |plan: &Plan| {
        let ctx = owner.fresh().with_approval(plan, &owner.principal);
        let call = Call {
            mode: Mode::Apply,
            input: json!({}),
            plan_id: Some(plan.plan_id),
        };
        (ctx, call)
    };
    let (ctx, call) = apply(&plan);
    let stale = host.registry.dispatch(&ctx, "backup.prune", call).await;
    assert_eq!(stale.err().map(|e| e.code), Some(ErrorCode::Conflict));

    let plan = planned(&host, &owner, "backup.prune", json!({})).await;
    assert_eq!(
        ids(&plan.impact.changes["removed"]),
        [first.clone(), third.clone()]
    );
    let (ctx, call) = apply(&plan);
    host.registry
        .dispatch(&ctx, "backup.prune", call)
        .await
        .unwrap();
    // A backup that finishes after the approval makes more generations
    // redundant. They wait for the next retention run.
    let fifth = backup(start + 3800);
    // Neither a backup nor the hourly run is due yet.
    assert!(atoll_ops::backups::tick(&host.store, start + 60).unwrap());
    let left: Vec<_> = repo
        .generations()
        .unwrap()
        .into_iter()
        .map(|g| g.id)
        .collect();
    assert_eq!(left, [second, fourth, fifth]);
}

// Fails without the fix: reading the first damaged manifest ended the whole
// retention run, so the generation from before the erasure stayed.
#[tokio::test]
async fn an_unreadable_generation_does_not_stop_an_erasure_deadline() {
    let host = Host::new();
    let owner = host.client(OWNER);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("repo");
    let key = RecoveryKey::generate().unwrap();
    let config = json!({
        "repository": path,
        "recipient": key.recipient().to_string(),
    });
    host.change(&owner, "backup.configure", config)
        .await
        .unwrap();
    let start = unix_now() / 3600 * 3600;
    for (hour, letter) in ["a", "b", "c"].into_iter().enumerate() {
        fill(&host.store, letter);
        assert!(atoll_ops::backups::tick(&host.store, start + hour as u64 * 3600).unwrap());
    }
    let repo = Repository::open(&path).unwrap();
    let before = repo.generations().unwrap();
    let manifest = path
        .join("generations")
        .join(format!("{}.json", before[1].id));
    let intact = std::fs::read(&manifest).unwrap();
    std::fs::write(&manifest, b"{ damaged").unwrap();
    let erased_at = start + 100;
    erased(&host.store, erased_at, start + 5 * 3600);
    let covered = |store: &Store| {
        store
            .read(|tx| Ok(atoll_ops::backups::erasure_expired(tx, instant(erased_at))?))
            .unwrap()
    };
    assert!(atoll_ops::backups::tick(&host.store, start + 3 * 3600).unwrap());
    let manifests = |id: &str| {
        path.join("generations")
            .join(format!("{id}.json"))
            .is_file()
    };
    assert!(!manifests(&before[0].id));
    assert!(manifests(&before[1].id));
    // All three were published before the erasure was recorded.
    assert!(!manifests(&before[2].id));
    // The deadline stays on the books and the operator is told.
    assert!(!covered(&host.store));
    let status = host.read(&owner, "backup.status", json!({})).await.unwrap();
    assert!(
        status["unsatisfied"].to_string().contains(&before[1].id),
        "{status}"
    );
    assert!(
        status["unsatisfied"]
            .to_string()
            .contains("Keep the manifests")
    );
    // The list still works and marks the generation that cannot be restored.
    let listed = host.read(&owner, "backup.list", json!({})).await.unwrap();
    let marked: Vec<_> = listed
        .as_array()
        .unwrap()
        .iter()
        .filter(|g| g.get("unreadable").is_some())
        .collect();
    assert_eq!(marked.len(), 1);
    assert_eq!(marked[0]["id"], before[1].id);
    assert_eq!(marked[0]["created_at"], before[1].created_at);
    assert_eq!(marked[0]["unreadable"], format!("{}.json", before[1].id));
    // Nothing the damaged generation needs was collected.
    std::fs::write(&manifest, intact).unwrap();
    let report = repo.verify(&before[1].id, Some(&key)).unwrap();
    assert!(report.problems.is_empty(), "{:?}", report.problems);
    assert!(atoll_ops::backups::tick(&host.store, start + 4 * 3600).unwrap());
    assert!(covered(&host.store));
}

// Fails without the fix: the expiry ran before the backup, so a backup that
// failed right after it left an empty repository a day early, and the status
// said nothing about either.
#[tokio::test]
async fn expiry_takes_a_backup_before_it_deletes_the_last_generation() {
    let host = Host::new();
    let owner = host.client(OWNER);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("repo");
    let key = RecoveryKey::generate().unwrap();
    let config = json!({
        "repository": path,
        "recipient": key.recipient().to_string(),
        "interval_minutes": 7 * 24 * 60,
    });
    host.change(&owner, "backup.configure", config)
        .await
        .unwrap();
    let start = unix_now() - 24 * 3600;
    assert!(atoll_ops::backups::tick(&host.store, start).unwrap());
    let repo = Repository::open(&path).unwrap();
    let old = repo.latest().unwrap().id;
    // The deadline is close, and the next backup is not due for days.
    erased(&host.store, start + 100, start + 24 * 3600);
    let status = host.read(&owner, "backup.status", json!({})).await.unwrap();
    assert!(
        status["unsatisfied"]
            .to_string()
            .contains("from before a privacy erasure"),
        "{status}"
    );
    assert!(atoll_ops::backups::tick(&host.store, start + 3600).unwrap());
    let left = repo.generations().unwrap();
    assert_eq!(left.len(), 1);
    assert_ne!(left[0].id, old);
    assert_eq!(left[0].created_at, start + 3600);

    // An empty repository is reported although the last backup succeeded.
    for name in std::fs::read_dir(path.join("generations")).unwrap() {
        std::fs::remove_file(name.unwrap().path()).unwrap();
    }
    let status = host.read(&owner, "backup.status", json!({})).await.unwrap();
    assert!(
        status["unsatisfied"]
            .to_string()
            .contains("holds no generation that can be read"),
        "{status}"
    );
}

// Fails without the fix: both times were compared with `now >=` only, so
// nothing ran for years, and the generation from the future was older than no
// erasure.
#[tokio::test]
async fn a_clock_that_was_ahead_stops_neither_backups_nor_erasures() {
    let host = Host::new();
    let owner = host.client(OWNER);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("repo");
    let key = RecoveryKey::generate().unwrap();
    let config = json!({
        "repository": path,
        "recipient": key.recipient().to_string(),
    });
    host.change(&owner, "backup.configure", config)
        .await
        .unwrap();
    let start = unix_now();
    assert!(atoll_ops::backups::tick(&host.store, start + 4 * 365 * 24 * 3600).unwrap());
    let repo = Repository::open(&path).unwrap();
    let future = repo.latest().unwrap().id;
    // The clock is right again.
    assert!(atoll_ops::backups::tick(&host.store, start).unwrap());
    assert_eq!(repo.latest().unwrap().created_at, start);
    assert!(!atoll_ops::backups::tick(&host.store, start + 60).unwrap());
    erased(&host.store, start + 100, start + 5 * 3600);
    assert!(atoll_ops::backups::tick(&host.store, start + 3600).unwrap());
    let left = repo.generations().unwrap();
    assert!(left.iter().all(|g| g.id != future));
    assert_eq!(left.last().unwrap().created_at, start + 3600);
}

// Fails without the fix: the plan did not mention the repository it leaves.
#[tokio::test]
async fn leaving_a_repository_names_it_and_its_open_erasures() {
    let host = Host::new();
    let owner = host.client(OWNER);
    let dir = tempfile::tempdir().unwrap();
    let key = RecoveryKey::generate().unwrap();
    let config = |name: &str| {
        json!({
            "repository": dir.path().join(name),
            "recipient": key.recipient().to_string(),
        })
    };
    host.change(&owner, "backup.configure", config("old"))
        .await
        .unwrap();
    let warnings = |plan: Plan| plan.impact.warnings.join("\n");
    let same = warnings(planned(&host, &owner, "backup.configure", config("old")).await);
    assert!(!same.contains("by hand"), "{same}");
    let moved = warnings(planned(&host, &owner, "backup.configure", config("new")).await);
    let old = dir.path().join("old").display().to_string();
    assert!(moved.contains(&old) && moved.contains("by hand"), "{moved}");
    assert!(!moved.contains("erased players"), "{moved}");
    erased(&host.store, unix_now(), unix_now() + 30 * 24 * 3600);
    let moved = warnings(planned(&host, &owner, "backup.configure", config("new")).await);
    assert!(moved.contains("erased players"), "{moved}");
}

// Fails without the fix: with one unreadable generation the others no longer
// counted as the last ones, so they went a day before the deadline without a
// word in the status, although the backup kept failing.
#[tokio::test]
async fn an_unreadable_generation_does_not_expose_the_last_readable_one() {
    let host = Host::new();
    let owner = host.client(OWNER);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("repo");
    let key = RecoveryKey::generate().unwrap();
    let config = |max: Option<u64>| {
        json!({
            "repository": path,
            "recipient": key.recipient().to_string(),
            "retention": {"hourly": 24, "daily": 7, "weekly": 4, "max_bytes": max},
        })
    };
    host.change(&owner, "backup.configure", config(None))
        .await
        .unwrap();
    let start = unix_now() / 3600 * 3600;
    for (hour, letter) in ["a", "b"].into_iter().enumerate() {
        fill(&host.store, letter);
        assert!(atoll_ops::backups::tick(&host.store, start + hour as u64 * 3600).unwrap());
    }
    let repo = Repository::open(&path).unwrap();
    let before = repo.generations().unwrap();
    let manifest = |id: &str| path.join("generations").join(format!("{id}.json"));
    std::fs::write(manifest(&before[0].id), b"{ damaged").unwrap();
    // From now on every backup fails.
    host.change(&owner, "backup.configure", config(Some(1)))
        .await
        .unwrap();
    let day = 24 * 3600;
    let erased_at = start + 3700;
    erased(&host.store, erased_at, start + 5 * day);
    let status = async || {
        host.read(&owner, "backup.status", json!({})).await.unwrap()["unsatisfied"].to_string()
    };
    let text = status().await;
    assert!(text.contains(&before[0].id), "{text}");
    assert!(text.contains("from before a privacy erasure"), "{text}");

    // Within the day before the deadline, but the last readable one waits.
    assert!(atoll_ops::backups::tick(&host.store, start + 4 * day + 3600).unwrap());
    assert!(manifest(&before[1].id).is_file());
    // Even at the deadline a damaged generation cannot serve as a replacement.
    assert!(atoll_ops::backups::tick(&host.store, start + 5 * day - 3600).unwrap());
    assert!(manifest(&before[1].id).is_file());
    assert!(manifest(&before[0].id).is_file());
    let text = status().await;
    assert!(text.contains(&before[0].id), "{text}");
    assert!(text.contains("verified replacement"), "{text}");
}

// Fails without the fix: the plan said "Nothing is deleted", asked for no
// approval, and applying it created a second repository in the mount point.
#[tokio::test]
async fn a_repository_that_is_not_mounted_refuses_the_plan() {
    let host = Host::new();
    let owner = host.client(OWNER);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("repo");
    let away = dir.path().join("unmounted");
    let key = RecoveryKey::generate().unwrap();
    let config = |path: &std::path::Path, hourly: u32| {
        json!({
            "repository": path,
            "recipient": key.recipient().to_string(),
            "retention": {"hourly": hourly, "daily": 0, "weekly": 0, "max_bytes": null},
        })
    };
    // The first configuration of a path creates it.
    host.change(&owner, "backup.configure", config(&path, 24))
        .await
        .unwrap();
    let start = unix_now() / 3600 * 3600;
    for hour in 0..2 {
        assert!(atoll_ops::backups::tick(&host.store, start + hour * 3600).unwrap());
    }
    let plan = planned(&host, &owner, "backup.configure", config(&path, 1)).await;
    let ctx = owner.fresh().with_approval(&plan, &owner.principal);
    // An unmounted share leaves an empty directory.
    std::fs::rename(&path, &away).unwrap();
    std::fs::create_dir(&path).unwrap();
    let refused = |result: Result<Value, ApiError>| {
        let error = result.unwrap_err();
        assert!(error.message.contains("is mounted"), "{}", error.message);
    };
    for (op, input) in [
        ("backup.configure", config(&path, 1)),
        ("backup.configure", config(&path.join(""), 1)),
        ("backup.prune", json!({})),
    ] {
        let call = Call {
            mode: Mode::Plan,
            input,
            plan_id: None,
        };
        refused(host.registry.dispatch(&owner.fresh(), op, call).await);
    }
    // Neither does a plan from before that apply.
    let call = Call {
        mode: Mode::Apply,
        input: config(&path, 1),
        plan_id: Some(plan.plan_id),
    };
    refused(host.registry.dispatch(&ctx, "backup.configure", call).await);
    assert_eq!(std::fs::read_dir(&path).unwrap().count(), 0);

    // Another path is a new repository, and the old one works again later.
    let other = dir.path().join("other");
    planned(&host, &owner, "backup.configure", config(&other, 1)).await;
    std::fs::remove_dir(&path).unwrap();
    std::fs::rename(&away, &path).unwrap();
    let plan = planned(&host, &owner, "backup.configure", config(&path, 1)).await;
    assert_eq!(ids(&plan.impact.changes["removed"]).len(), 1);
    assert_eq!(plan.impact.approvals, ["ops.production"]);
}

// Fails without the fix: the backup stopped at the first object that did not
// fit, which was short by less than the old generation frees, so that one was
// deleted although the rest never had room.
#[tokio::test]
async fn a_backup_far_over_the_limit_costs_no_generation() {
    let host = Host::new();
    let owner = host.client(OWNER);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("repo");
    let key = RecoveryKey::generate().unwrap();
    let config = |max: Option<u64>| {
        json!({
            "repository": path,
            "recipient": key.recipient().to_string(),
            "retention": {"hourly": 2, "daily": 0, "weekly": 0, "max_bytes": max},
        })
    };
    host.change(&owner, "backup.configure", config(None))
        .await
        .unwrap();
    let start = unix_now() / 3600 * 3600;
    for (hour, letter) in ["a", "b"].into_iter().enumerate() {
        fill(&host.store, letter);
        assert!(atoll_ops::backups::tick(&host.store, start + hour as u64 * 3600).unwrap());
    }
    let repo = Repository::open(&path).unwrap();
    let before = repo.generations().unwrap();
    let held = repo.usage().unwrap();
    // Room for the store of the next backup, and for a little of the rest.
    let limit = held + 600_000;
    host.change(&owner, "backup.configure", config(Some(limit)))
        .await
        .unwrap();
    // Twenty files of 200 kB, each with content of its own. One generation
    // frees about 400 kB, more than the first of them that does not fit needs.
    for file in 0..20u8 {
        let content = vec![file; 200_000];
        std::fs::write(
            host.store.data_dir().join(format!("fixture-{file}")),
            content,
        )
        .unwrap();
    }
    assert!(atoll_ops::backups::tick(&host.store, start + 2 * 3600).unwrap());
    assert_eq!(repo.generations().unwrap(), before);
    // The failed run left nothing behind and says how much it needed.
    assert_eq!(repo.usage().unwrap(), held);
    let options = BackupOptions {
        dedup_key: [7; 32].into(),
        max_bytes: Some(limit),
        created_at: Some(start + 2 * 3600),
    };
    let error = host.store.backup(&repo, &options).unwrap_err();
    let BackupError::LimitReached { needed, .. } = error else {
        panic!("{error:?}");
    };
    assert!(needed > held + 20 * 200_000, "{needed}");
}

// Fails without the fix: every configuration of the missing repository was
// refused, so failing backups could not even be switched off.
#[tokio::test]
async fn backups_can_be_switched_off_while_the_repository_is_missing() {
    let host = Host::new();
    let owner = host.client(OWNER);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("repo");
    let away = dir.path().join("unmounted");
    let key = RecoveryKey::generate().unwrap();
    let config = |key: &RecoveryKey, hourly: u32, enabled: bool| {
        json!({
            "repository": path,
            "recipient": key.recipient().to_string(),
            "retention": {"hourly": hourly, "daily": 0, "weekly": 0, "max_bytes": null},
            "enabled": enabled,
        })
    };
    host.change(&owner, "backup.configure", config(&key, 24, true))
        .await
        .unwrap();
    let start = unix_now() / 3600 * 3600;
    assert!(atoll_ops::backups::tick(&host.store, start).unwrap());
    let before = Repository::open(&path).unwrap().generations().unwrap();
    std::fs::rename(&path, &away).unwrap();
    std::fs::create_dir(&path).unwrap();

    // Another policy or another key still needs the repository.
    let other = RecoveryKey::generate().unwrap();
    for input in [config(&key, 1, false), config(&other, 24, false)] {
        let call = Call {
            mode: Mode::Plan,
            input,
            plan_id: None,
        };
        let error = host
            .registry
            .dispatch(&owner.fresh(), "backup.configure", call)
            .await
            .unwrap_err();
        assert!(error.message.contains("is mounted"), "{}", error.message);
    }
    let off = config(&key, 24, false);
    let plan = planned(&host, &owner, "backup.configure", off.clone()).await;
    let words = plan.impact.warnings.join("\n");
    assert!(words.contains("is mounted"), "{words}");
    assert_eq!(plan.impact.changes["removed"], json!([]));
    assert!(plan.impact.approvals.is_empty());
    host.change(&owner, "backup.configure", off).await.unwrap();
    assert_eq!(std::fs::read_dir(&path).unwrap().count(), 0);
    let status = host.read(&owner, "backup.status", json!({})).await.unwrap();
    assert_eq!(status["config"]["enabled"], false);
    // The scheduler creates nothing there either.
    atoll_ops::backups::tick(&host.store, start + 3600).unwrap();
    assert_eq!(std::fs::read_dir(&path).unwrap().count(), 0);

    // Once it is back, nothing is lost.
    std::fs::remove_dir(&path).unwrap();
    std::fs::rename(&away, &path).unwrap();
    assert!(atoll_ops::backups::tick(&host.store, start + 7200).unwrap());
    let after = Repository::open(&path).unwrap().generations().unwrap();
    assert_eq!(after, before);
}

#[tokio::test]
async fn expiry_uses_the_generations_present_at_erasure_and_records_a_failed_deadline() {
    use atoll_ops::backups::{erasure_settled, prepare_erasure, tick};
    use atoll_store::backup::Erasure;
    const EXPIRY: Table<str, Erasure> = Table::new("privacy.backup_expiry", 1);

    let host = Host::new();
    let owner = host.client(OWNER);
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("repo");
    let key = RecoveryKey::generate().unwrap();
    host.change(
        &owner,
        "backup.configure",
        json!({
            "repository":path, "recipient":key.recipient().to_string(), "enabled":false
        }),
    )
    .await
    .unwrap();
    let repo = Repository::open(&path).unwrap();
    let now = unix_now();
    let backup = |created_at| {
        host.store
            .backup(
                &repo,
                &BackupOptions {
                    dedup_key: [1; 32].into(),
                    max_bytes: None,
                    created_at: Some(created_at),
                },
            )
            .unwrap()
    };
    let old = backup(now + 3600);
    let id = "fixture";
    let at = instant(now);
    let mut entry = Erasure {
        subject: None,
        erased_at: at,
        expire_at: instant(now + 3600),
        repository: None,
        generations: None,
        replay: Some(json!({"selector":"opaque"})),
    };
    let erasure_key = host.store.erasure_key().unwrap();
    let lease = repo.read_lock().unwrap();
    assert!(
        prepare_erasure(&host.store, &erasure_key, id, &mut entry)
            .unwrap()
            .is_none()
    );
    drop(lease);
    let publication = prepare_erasure(&host.store, &erasure_key, id, &mut entry)
        .unwrap()
        .unwrap();
    host.store
        .write(|tx| {
            publication.check(tx)?;
            tx.put(EXPIRY, id, &entry, Some(0)).map(drop)
        })
        .unwrap();
    publication.finish().unwrap();
    drop(publication);
    let fresh = backup(now);
    let away = root.path().join("offline");
    std::fs::rename(&path, &away).unwrap();
    assert!(tick(&host.store, now + 3600).unwrap());
    let status = async || host.read(&owner, "backup.status", json!({})).await.unwrap();
    assert!(
        status().await["unsatisfied"]
            .to_string()
            .contains("Retention failed")
    );
    let settled = || {
        host.store
            .read(|tx| Ok(erasure_settled(tx, id, at)?))
            .unwrap()
    };
    assert!(!settled());
    // An empty repository at exactly the same path, even with the same
    // recipient, cannot issue receipts for generations on another disk.
    Repository::init(&path, &key.recipient()).unwrap();
    assert!(tick(&host.store, now + 3660).unwrap());
    assert!(!settled());
    assert!(
        status().await["unsatisfied"]
            .to_string()
            .contains("unavailable or has changed")
    );
    std::fs::rename(&path, root.path().join("replacement")).unwrap();
    std::fs::rename(away, &path).unwrap();
    assert!(tick(&host.store, now + 7260).unwrap());
    assert!(settled());
    assert_eq!(repo.generations().unwrap(), [fresh]);
    assert!(
        !path
            .join("generations")
            .join(format!("{}.json", old.id))
            .exists()
    );
    assert!(
        !status().await["unsatisfied"]
            .to_string()
            .contains("Retention failed")
    );
    let list: Value =
        serde_json::from_slice(&std::fs::read(path.join("erasures.json")).unwrap()).unwrap();
    assert_eq!(list["list"]["entries"], json!({}));
}
mod safety;
mod sources;
