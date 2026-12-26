use std::{fs, path::Path};

use super::*;

fn settings(path: &Path, key: &RecoveryKey, hourly: u32) -> Value {
    json!({
        "repository": path, "recipient": key.recipient().to_string(),
        "interval_minutes": 10080,
        "retention": {"hourly": hourly, "daily": 0, "weekly": 0, "max_bytes": null}
    })
}

#[tokio::test]
async fn a_refused_apply_creates_nothing() {
    let host = Host::new();
    let owner = host.client(OWNER);
    let key = RecoveryKey::generate().unwrap();
    let path = host._dir.path().join("repo");
    let input = settings(&path, &key, 1);
    let plan = planned(&host, &owner, "backup.configure", input.clone()).await;
    let call = Call {
        mode: Mode::Apply,
        input,
        plan_id: Some(atoll_types::PlanId::generate()),
    };
    let ctx = owner.fresh().with_approval(&plan, &owner.principal);
    assert!(
        host.registry
            .dispatch(&ctx, "backup.configure", call)
            .await
            .is_err()
    );
    assert!(!path.exists());
}

#[tokio::test]
async fn another_valid_disk_cannot_receive_data_or_lose_generations() {
    let host = Host::new();
    let owner = host.client(OWNER);
    let key = RecoveryKey::generate().unwrap();
    let path = host._dir.path().join("repo");
    let input = settings(&path, &key, 1);
    host.change(&owner, "backup.configure", input)
        .await
        .unwrap();
    let now = unix_now();
    atoll_ops::backups::tick(&host.store, now).unwrap();
    fs::rename(&path, host._dir.path().join("away")).unwrap();
    let other = Repository::init(&path, &key.recipient()).unwrap();
    for at in [now - 7200, now - 3600] {
        host.store
            .backup(
                &other,
                &BackupOptions {
                    created_at: Some(at),
                    max_bytes: None,
                    dedup_key: [6; 32].into(),
                },
            )
            .unwrap();
    }
    let before = other.generations().unwrap();
    atoll_ops::backups::tick(&host.store, now + 8 * 86400).unwrap();
    assert_eq!(other.generations().unwrap(), before);
    let status = host.read(&owner, "backup.status", json!({})).await.unwrap();
    assert!(status["unsatisfied"].to_string().contains("repository"));
}

#[tokio::test]
async fn changing_configuration_invalidates_plans_and_pending_work() {
    let host = Host::new();
    let owner = host.client(OWNER);
    let key = RecoveryKey::generate().unwrap();
    let path = host._dir.path().join("repo");
    host.change(&owner, "backup.configure", settings(&path, &key, 1))
        .await
        .unwrap();
    let create = planned(&host, &owner, "backup.create", json!({})).await;
    let prune = planned(&host, &owner, "backup.prune", json!({})).await;
    host.change(&owner, "backup.create", json!({}))
        .await
        .unwrap();
    host.change(&owner, "backup.prune", json!({}))
        .await
        .unwrap();
    host.change(&owner, "backup.configure", settings(&path, &key, 2))
        .await
        .unwrap();
    let status = host.read(&owner, "backup.status", json!({})).await.unwrap();
    assert_eq!(status["pending"], false);
    for (op, plan) in [("backup.create", create), ("backup.prune", prune)] {
        let ctx = owner.fresh().with_approval(&plan, &owner.principal);
        let call = Call {
            mode: Mode::Apply,
            input: json!({}),
            plan_id: Some(plan.plan_id),
        };
        let error = host.registry.dispatch(&ctx, op, call).await.unwrap_err();
        assert_eq!(error.code, ErrorCode::Conflict);
    }
}

#[tokio::test]
async fn moving_resets_attempts_but_an_alias_keeps_the_same_history() {
    let host = Host::new();
    let owner = host.client(OWNER);
    let key = RecoveryKey::generate().unwrap();
    let path = host._dir.path().join("repo");
    host.change(&owner, "backup.configure", settings(&path, &key, 1))
        .await
        .unwrap();
    let now = unix_now();
    atoll_ops::backups::tick(&host.store, now).unwrap();
    let alias = planned(
        &host,
        &owner,
        "backup.configure",
        settings(&path.join(""), &key, 1),
    )
    .await;
    assert!(!alias.impact.warnings.join(" ").contains("by hand"));
    let other = host._dir.path().join("other");
    host.change(&owner, "backup.configure", settings(&other, &key, 1))
        .await
        .unwrap();
    let status = host.read(&owner, "backup.status", json!({})).await.unwrap();
    assert!(status["last_success"].is_null());
    atoll_ops::backups::tick(&host.store, now + 1).unwrap();
    assert_eq!(
        Repository::open(other)
            .unwrap()
            .generations()
            .unwrap()
            .len(),
        1
    );
}

#[tokio::test]
async fn disabled_creation_cannot_be_queued_for_later() {
    let host = Host::new();
    let owner = host.client(OWNER);
    let path = host._dir.path().join("repo");
    let mut input = settings(&path, &RecoveryKey::generate().unwrap(), 1);
    input["enabled"] = json!(false);
    host.change(&owner, "backup.configure", input)
        .await
        .unwrap();
    assert!(
        host.change(&owner, "backup.create", json!({}))
            .await
            .is_err()
    );
}

#[tokio::test]
async fn an_unavailable_repository_is_visible_before_the_next_tick() {
    let host = Host::new();
    let owner = host.client(OWNER);
    let path = host._dir.path().join("repo");
    host.change(
        &owner,
        "backup.configure",
        settings(&path, &RecoveryKey::generate().unwrap(), 1),
    )
    .await
    .unwrap();
    atoll_ops::backups::tick(&host.store, unix_now()).unwrap();
    fs::rename(&path, path.with_file_name("away")).unwrap();
    let status = host.read(&owner, "backup.status", json!({})).await.unwrap();
    assert!(status["unsatisfied"].to_string().contains("repository"));
}

#[tokio::test]
async fn upgrading_legacy_settings_discards_unbound_prune_requests() {
    const CONFIG: Table<(), Value> = Table::new("backup.config", 1);
    const STATUS: Table<(), Value> = Table::new("backup.status", 1);
    let host = Host::new();
    let owner = host.client(OWNER);
    let key = RecoveryKey::generate().unwrap();
    let path = host._dir.path().join("repo");
    let repo = Repository::init(&path, &key.recipient()).unwrap();
    let now = unix_now();
    let previous = host
        .store
        .backup(
            &repo,
            &BackupOptions {
                dedup_key: [4; 32].into(),
                created_at: Some(now - 3600),
                max_bytes: None,
            },
        )
        .unwrap();
    for shard in fs::read_dir(path.join("objects")).unwrap() {
        let marker = shard.unwrap().path().join(".atoll-shard");
        if marker.exists() {
            fs::remove_file(marker).unwrap();
        }
    }
    fs::write(
        path.join("atoll-backup.json"),
        serde_json::to_vec(&json!({
            "format":1, "recipient":key.recipient().to_string()
        }))
        .unwrap(),
    )
    .unwrap();
    let original = settings(&path, &key, 24);
    host.store
        .write(|tx| {
            tx.put(CONFIG, &(), &original, Some(0))?;
            tx.put(
                STATUS,
                &(),
                &json!({
                    "requested":true, "prune_requested":true,
                    "prune_planned":[previous.id], "expired_before": now,
                }),
                Some(0),
            )?;
            Ok(())
        })
        .unwrap();
    assert!(atoll_ops::backups::tick(&host.store, now).unwrap());
    let reopened = Repository::open(&path).unwrap();
    assert!(reopened.id().is_some());
    assert!(
        reopened
            .verify(&previous.id, Some(&key))
            .unwrap()
            .problems
            .is_empty()
    );
    assert_eq!(reopened.generations().unwrap().len(), 2);
    let status = host.read(&owner, "backup.status", json!({})).await.unwrap();
    assert_eq!(status["pending"], false);
    assert_eq!(status["unsatisfied"], json!([]));
}
