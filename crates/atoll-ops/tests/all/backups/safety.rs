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
async fn installation_backups_are_hidden_and_refused_in_a_scope() {
    let host = Host::new();
    for kind in [
        PrincipalKind::Staff,
        PrincipalKind::Api,
        PrincipalKind::Agent,
    ] {
        let mut principal = Principal::new(
            AccountId::generate().to_string(),
            OWNER.iter().copied(),
        )
        .authenticated(kind, TokenId::generate(), Live);
        principal.scope = "namespace:build".into();
        let ctx = host.auth.context(principal);
        let visible = host
            .registry
            .descriptors(&ctx.principal)
            .any(|d| d.capability.starts_with("backups."));
        let read = host.read(&ctx, "backup.status", json!({})).await;
        assert!(!visible && read.is_err(), "{kind:?}");
    }
}

#[tokio::test]
async fn redirection_and_reduction_need_staff_even_with_an_empty_repository() {
    let host = Host::new();
    let owner = host.client(OWNER);
    let key = RecoveryKey::generate().unwrap();
    let path = host._dir.path().join("repo");
    host.change(&owner, "backup.configure", settings(&path, &key, 24))
        .await
        .unwrap();
    for input in [
        settings(&path, &key, 1),
        settings(&path.with_file_name("new"), &key, 24),
    ] {
        let plan = planned(&host, &owner, "backup.configure", input).await;
        assert_eq!(plan.impact.approvals, ["ops.production"]);
    }
}

#[tokio::test]
async fn a_restore_cannot_displace_newer_recovery_points_until_reattached() {
    let host = Host::new();
    let owner = host.client(OWNER);
    let key = RecoveryKey::generate().unwrap();
    let path = host._dir.path().join("repo");
    let config = settings(&path, &key, 1);
    host.change(&owner, "backup.configure", config.clone())
        .await
        .unwrap();
    let now = unix_now();
    atoll_ops::backups::tick(&host.store, now).unwrap();
    let repo = Repository::open(&path).unwrap();
    let target = host._dir.path().join("restore");
    repo.restore(None, &key, &target).unwrap();
    atoll_ops::backups::tick(&host.store, now + 8 * 86400).unwrap();
    let before = repo.generations().unwrap();
    let restored = Store::open(&target).unwrap();
    assert!(!atoll_ops::backups::tick(&restored, now + 16 * 86400).unwrap());
    assert_eq!(repo.generations().unwrap(), before);
    let ctx = Authenticator::new(restored.clone()).context(owner.principal.clone());
    let status = host.read(&ctx, "backup.status", json!({})).await.unwrap();
    assert!(status["unsatisfied"].to_string().contains("suspended"));
    assert!(host.change(&ctx, "backup.prune", json!({})).await.is_err());
    host.change(&ctx, "backup.configure", config).await.unwrap();
    assert!(atoll_ops::backups::tick(&restored, now + 16 * 86400).unwrap());
}

#[tokio::test]
async fn expiry_within_one_minute_and_approved_pruning_keep_a_replacement() {
    for approved in [false, true] {
        let host = Host::new();
        let owner = host.client(OWNER);
        let key = RecoveryKey::generate().unwrap();
        let path = host._dir.path().join("repo");
        host.change(&owner, "backup.configure", settings(&path, &key, 1))
            .await
            .unwrap();
        let now = unix_now();
        atoll_ops::backups::tick(&host.store, now - 3600).unwrap();
        let repo = Repository::open(&path).unwrap();
        let first = repo.latest().unwrap();
        erased(&host.store, now - 10, now + 86400 - 10);
        if approved {
            host.change(&owner, "backup.prune", json!({}))
                .await
                .unwrap();
        }
        atoll_ops::backups::tick(&host.store, now).unwrap();
        let replacement = repo.latest().unwrap();
        assert_ne!(replacement.id, first.id);
        assert!(
            repo.verify(&replacement.id, Some(&key))
                .unwrap()
                .problems
                .is_empty()
        );
    }
}

#[tokio::test]
async fn the_limit_cannot_spend_an_object_that_the_incoming_backup_reuses() {
    let host = Host::new();
    let owner = host.client(OWNER);
    let key = RecoveryKey::generate().unwrap();
    let path = host._dir.path().join("repo");
    let mut config = settings(&path, &key, 2);
    config["interval_minutes"] = json!(15);
    host.change(&owner, "backup.configure", config.clone())
        .await
        .unwrap();
    let file = host.store.data_dir().join("fixture");
    let now = unix_now();
    fs::write(&file, vec![1; 600_000]).unwrap();
    atoll_ops::backups::tick(&host.store, now).unwrap();
    fs::remove_file(&file).unwrap();
    atoll_ops::backups::tick(&host.store, now + 3600).unwrap();
    let repo = Repository::open(&path).unwrap();
    let before = repo.generations().unwrap();
    config["retention"]["max_bytes"] = json!(repo.usage().unwrap() + 100_000);
    host.change(&owner, "backup.configure", config)
        .await
        .unwrap();
    fs::write(&file, vec![1; 600_000]).unwrap();
    fs::write(file.with_file_name("extra"), vec![2; 300_000]).unwrap();
    atoll_ops::backups::tick(&host.store, now + 7200).unwrap();
    assert_eq!(repo.generations().unwrap(), before);
}

#[tokio::test]
async fn scoped_sessions_and_delegations_receive_no_installation_grant() {
    use atoll_ops::auth::Scope;
    use atoll_types::{NetworkId, OperationId};
    let host = Host::new();
    let password = OperationId::generate().to_string();
    host.auth.bootstrap("owner", "Owner", &password).unwrap();
    let session = host.auth.login("owner", &password, "test").unwrap();
    let scope = Scope::Network(NetworkId::generate());
    let owner = host.auth.context(
        host.auth
            .authenticate(&session.token, PrincipalKind::Staff, None)
            .unwrap(),
    );
    let scoped = host.auth.context(
        host.auth
            .authenticate(&session.token, PrincipalKind::Staff, Some(scope.clone()))
            .unwrap(),
    );
    assert!(owner.principal.allows("backups.manage"));
    assert!(!scoped.principal.allows("backups.read"));
    for kind in ["agent", "api"] {
        let input = json!({
            "kind":kind, "label":"backup", "capabilities":["backups.read", "backups.run", "backups.manage"],
            "scope":scope, "expires_at":instant(unix_now() + 3600)
        });
        let result = host.change(&owner, "token.create", input).await;
        assert!(
            matches!(result, Err(error) if error.code == ErrorCode::Forbidden),
            "{kind}"
        );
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
async fn a_recent_clock_error_cannot_hide_a_pre_erasure_snapshot() {
    let host = Host::new();
    let owner = host.client(OWNER);
    let key = RecoveryKey::generate().unwrap();
    let path = host._dir.path().join("repo");
    let input = settings(&path, &key, 24);
    host.change(&owner, "backup.configure", input)
        .await
        .unwrap();
    let now = unix_now() / 3600 * 3600;
    atoll_ops::backups::tick(&host.store, now + 7200).unwrap();
    let repo = Repository::open(&path).unwrap();
    let first = repo.latest().unwrap();
    erased(&host.store, now, now + 30 * 86400);
    atoll_ops::backups::tick(&host.store, now + 30 * 86400).unwrap();
    assert!(repo.generations().unwrap().iter().all(|g| g.id != first.id));
}

#[tokio::test]
async fn expiry_at_another_repository_cannot_settle_an_old_obligation() {
    let host = Host::new();
    let owner = host.client(OWNER);
    let key = RecoveryKey::generate().unwrap();
    let path = host._dir.path().join("repo");
    host.change(&owner, "backup.configure", settings(&path, &key, 1))
        .await
        .unwrap();
    let now = unix_now();
    atoll_ops::backups::tick(&host.store, now - 3600).unwrap();
    erased(&host.store, now, now + 86400);
    let other = host._dir.path().join("other");
    host.change(&owner, "backup.configure", settings(&other, &key, 1))
        .await
        .unwrap();
    atoll_ops::backups::tick(&host.store, now + 3600).unwrap();
    let settled = || {
        host.store
            .read(|tx| Ok(atoll_ops::backups::erasure_expired(tx, instant(now))?))
            .unwrap()
    };
    assert!(!settled());
    host.change(&owner, "backup.configure", settings(&path, &key, 1))
        .await
        .unwrap();
    atoll_ops::backups::tick(&host.store, now + 7200).unwrap();
    assert!(settled());
}

#[tokio::test]
async fn prune_budget_includes_the_retained_manifests() {
    let host = Host::new();
    let owner = host.client(OWNER);
    let path = host._dir.path().join("repo");
    let mut config = settings(&path, &RecoveryKey::generate().unwrap(), 2);
    config["interval_minutes"] = json!(15);
    host.change(&owner, "backup.configure", config.clone())
        .await
        .unwrap();
    let now = unix_now();
    fs::write(host.store.data_dir().join("shared"), b"same in both").unwrap();
    for at in [now - 3600, now] {
        assert!(atoll_ops::backups::tick(&host.store, at).unwrap());
    }
    let held = Repository::open(&path).unwrap().usage().unwrap();
    config["retention"]["max_bytes"] = json!(held - 1);
    host.change(&owner, "backup.configure", config)
        .await
        .unwrap();
    let plan = planned(&host, &owner, "backup.prune", json!({})).await;
    assert_eq!(plan.impact.changes["kept"].as_array().unwrap().len(), 2);
    assert_eq!(plan.impact.changes["bytes_kept"], held);
    assert!(
        plan.impact
            .warnings
            .iter()
            .any(|w| w.contains("exceed the storage limit"))
    );
    assert!(atoll_ops::backups::tick(&host.store, now + 1).unwrap());
    let status = host.read(&owner, "backup.status", json!({})).await.unwrap();
    assert_eq!(status["last_prune"]["bytes_held"], held);
    assert_eq!(status["last_prune"]["over_limit"], true);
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
async fn missing_last_manifest_exposes_the_age_of_the_remaining_copy() {
    let host = Host::new();
    let owner = host.client(OWNER);
    let path = host._dir.path().join("repo");
    let mut config = settings(&path, &RecoveryKey::generate().unwrap(), 2);
    config["interval_minutes"] = json!(15);
    host.change(&owner, "backup.configure", config)
        .await
        .unwrap();
    let now = unix_now();
    for at in [now - 7200, now] {
        assert!(atoll_ops::backups::tick(&host.store, at).unwrap());
    }
    let before = host.read(&owner, "backup.status", json!({})).await.unwrap();
    assert_eq!(before["unsatisfied"], json!([]));
    let lost = before["last_success"]["id"].as_str().unwrap();
    fs::remove_file(path.join("generations").join(format!("{lost}.json"))).unwrap();
    let after = host.read(&owner, "backup.status", json!({})).await.unwrap();
    assert_eq!(after["generations"], 1);
    assert_eq!(after["last_success"], before["last_success"]);
    let warnings = after["unsatisfied"].to_string();
    assert!(warnings.contains(lost) && warnings.contains("twice the interval"));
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
    let writer = fs::File::open(&path).unwrap();
    writer.try_lock().unwrap();
    let busy = host.read(&owner, "backup.status", json!({})).await.unwrap();
    assert!(busy["unsatisfied"].to_string().contains("busy"), "{busy}");
    assert!(busy["generations"].is_null());
    drop(writer);
    fs::rename(&path, path.with_file_name("away")).unwrap();
    let status = host.read(&owner, "backup.status", json!({})).await.unwrap();
    assert!(
        status["unsatisfied"].to_string().contains("unavailable"),
        "{status}"
    );
    assert!(status["generations"].is_null());
}

#[tokio::test]
async fn each_abandoned_repository_must_settle_its_own_erasure() {
    let host = Host::new();
    let owner = host.client(OWNER);
    let key = RecoveryKey::generate().unwrap();
    let switch = async |name: &str| {
        let path = host._dir.path().join(name);
        host.change(&owner, "backup.configure", settings(&path, &key, 1))
            .await
            .unwrap();
    };
    let now = unix_now();
    switch("second").await;
    atoll_ops::backups::tick(&host.store, now - 7200).unwrap();
    switch("first").await;
    atoll_ops::backups::tick(&host.store, now - 3600).unwrap();
    erased(&host.store, now, now + 86400);
    switch("second").await;
    switch("third").await;
    atoll_ops::backups::tick(&host.store, now + 3600).unwrap();
    let settled = || {
        host.store
            .read(|tx| Ok(atoll_ops::backups::erasure_expired(tx, instant(now))?))
            .unwrap()
    };
    switch("first").await;
    atoll_ops::backups::tick(&host.store, now + 7200).unwrap();
    assert!(!settled());
    switch("second").await;
    atoll_ops::backups::tick(&host.store, now + 10800).unwrap();
    assert!(settled());
}

#[tokio::test]
async fn a_different_directory_needs_approval_even_for_a_copy() {
    let host = Host::new();
    let owner = host.client(OWNER);
    let key = RecoveryKey::generate().unwrap();
    let a = host._dir.path().join("first");
    let b = host._dir.path().join("second");
    host.change(&owner, "backup.configure", settings(&a, &key, 1))
        .await
        .unwrap();
    for dir in ["objects", "generations"] {
        std::fs::create_dir_all(b.join(dir)).unwrap();
    }
    let marker = "atoll-backup.json";
    std::fs::copy(a.join(marker), b.join(marker)).unwrap();
    let plan = planned(&host, &owner, "backup.configure", settings(&b, &key, 1)).await;
    assert_eq!(plan.impact.approvals, ["ops.production"]);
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

#[tokio::test]
async fn the_worker_records_which_request_produced_a_generation() {
    use atoll_store::EventStream;
    let host = Host::new();
    let owner = host.client(OWNER);
    let key = RecoveryKey::generate().unwrap();
    let path = host._dir.path().join("repo");
    host.change(&owner, "backup.configure", settings(&path, &key, 1))
        .await
        .unwrap();
    host.change(&owner, "backup.create", json!({}))
        .await
        .unwrap();
    atoll_ops::backups::tick(&host.store, unix_now()).unwrap();
    let end = host.store.write(|tx| tx.append("test.end", ())).unwrap();
    let id = Repository::open(&path).unwrap().latest().unwrap().id;
    let mut stream = host.store.subscribe_from(0);
    let mut request = None;
    let mut completed = false;
    while let Some(event) = stream.recv().await.unwrap() {
        if event.seq == end {
            break;
        }
        if event.payload["operation"] == "backup.create" {
            request = event.payload.get("request_id").cloned();
        }
        if event.topic == "backup.outcome" && event.payload["generation"] == id {
            assert_eq!(
                event.payload["requests"],
                json!([request.as_ref().unwrap()])
            );
            assert!(event.payload["revision"].as_u64().unwrap() > 0);
            completed = true;
        }
    }
    assert!(completed, "no correlated worker result");
}

#[tokio::test]
async fn setup_recovers_only_the_marker_committed_for_this_location() {
    const CONFIG: Table<(), Value> = Table::new("backup.config", 1);
    const BINDING: Table<(), Value> = Table::new("backup.binding", 1);
    let host = Host::new();
    let owner = host.client(OWNER);
    let key = RecoveryKey::generate().unwrap();
    let path = host._dir.path().join("repo");
    let id = "13".repeat(16);
    let marker = |id: &str| {
        serde_json::to_vec(&json!({
            "format":1, "id":id, "recipient":key.recipient().to_string()
        }))
        .unwrap()
    };
    let config = settings(&path, &key, 1);
    host.store
        .write(|tx| {
            let version = tx.put(CONFIG, &(), &config, Some(0))?;
            tx.put(
                BINDING,
                &(),
                &json!({
                    "target":{"revision":version, "id":id, "recipient":config["recipient"]},
                    "pending":"Create"
                }),
                Some(0),
            )?;
            Ok(())
        })
        .unwrap();
    fs::create_dir(&path).unwrap();
    let file = path.join("atoll-backup.json");
    // A replacement appeared after the settings commit.
    fs::write(&file, marker(&"14".repeat(16))).unwrap();
    let now = unix_now();
    assert!(atoll_ops::backups::tick(&host.store, now).is_err());
    assert_eq!(fs::read_dir(&path).unwrap().count(), 1);
    // A retry after our own marker was published may finish the layout.
    fs::write(&file, marker(&id)).unwrap();
    assert!(atoll_ops::backups::tick(&host.store, now).unwrap());
    assert_eq!(
        Repository::open(&path)
            .unwrap()
            .generations()
            .unwrap()
            .len(),
        1
    );
    let status = host.read(&owner, "backup.status", json!({})).await.unwrap();
    assert_eq!(status["repository_id"], id);
    assert_eq!(status["settings_revision"], 1);
}

#[tokio::test]
async fn default_verification_reports_the_damaged_newest_generation_and_a_fallback() {
    let host = Host::new();
    let owner = host.client(OWNER);
    let path = host._dir.path().join("repo");
    let key = RecoveryKey::generate().unwrap();
    host.change(&owner, "backup.configure", settings(&path, &key, 2))
        .await
        .unwrap();
    let repo = Repository::open(&path).unwrap();
    let options = BackupOptions {
        dedup_key: [7; 32].into(),
        max_bytes: None,
        created_at: Some(1_000),
    };
    let good = host.store.backup(&repo, &options).unwrap();
    let lose_object = |bytes: &[u8; 4]| {
        fs::write(host.store.data_dir().join("new"), bytes).unwrap();
        let generation = host.store.backup(&repo, &options).unwrap();
        let manifest: Value = serde_json::from_slice(
            &fs::read(
                path.join("generations")
                    .join(format!("{}.json", generation.id)),
            )
            .unwrap(),
        )
        .unwrap();
        let object = manifest["objects"]
            .as_array()
            .unwrap()
            .iter()
            .find(|o| o["size"] == 20)
            .unwrap()["id"]
            .as_str()
            .unwrap();
        fs::remove_file(path.join("objects").join(&object[..2]).join(&object[2..])).unwrap();
        (generation, object.to_owned())
    };
    let (middle, missing) = lose_object(b"lost");
    let (bad, object) = lose_object(b"last");
    let report = host.read(&owner, "backup.verify", json!({})).await.unwrap();
    assert_eq!(report["generation"], bad.id);
    let problems = report["problems"].to_string();
    assert!(
        problems.contains(&object)
            && problems.contains(&middle.id)
            && problems.contains(&missing)
            && problems.contains(&good.id),
        "{report}"
    );
    let offline = repo.verify_latest(Some(&key)).unwrap();
    assert_eq!(offline.generation, bad.id);
    assert!(
        offline
            .problems
            .iter()
            .any(|problem| problem.contains(&good.id))
    );
    assert!(
        repo.verify(&good.id, Some(&key))
            .unwrap()
            .problems
            .is_empty()
    );
}

/// Take write access to a folder away. `false` for a user who may write
/// anywhere, for whom there is nothing to test.
#[cfg(unix)]
fn lock(folder: &Path, locked: bool) -> bool {
    use std::os::unix::fs::PermissionsExt;
    let mode = if locked { 0o500 } else { 0o700 };
    fs::set_permissions(folder, fs::Permissions::from_mode(mode)).unwrap();
    let probe = folder.join("probe");
    let refused = fs::create_dir(&probe).is_err();
    let _ = fs::remove_dir(&probe);
    refused
}

// Fails without the fix: the host answered "unavailable", which a client
// shows as a machine that does not answer.
#[cfg(unix)]
#[tokio::test]
async fn a_folder_that_cannot_be_used_is_refused_with_its_reason() {
    let host = Host::new();
    let owner = host.client(OWNER);
    let key = RecoveryKey::generate().unwrap();
    let root = host._dir.path();
    let full = root.join("full");
    fs::create_dir_all(full.join("lost+found")).unwrap();
    let foreign = root.join("foreign");
    Repository::init(&foreign, &RecoveryKey::generate().unwrap().recipient()).unwrap();
    let file = root.join("file");
    fs::write(&file, "text").unwrap();
    let locked = root.join("locked");
    fs::create_dir(&locked).unwrap();
    let mut cases = vec![
        (full.clone(), "not empty", Value::Null),
        (foreign, "another recovery key", json!("other_key")),
        (file.join("copies"), "through a file or a link", Value::Null),
    ];
    if lock(&locked, true) {
        cases.push((locked.clone(), "may not write", Value::Null));
        cases.push((locked.join("a/b"), "may not write", Value::Null));
    }
    for (path, reason, kind) in cases {
        for mode in [Mode::DryRun, Mode::Plan] {
            let call = Call {
                mode,
                input: settings(&path, &key, 1),
                plan_id: None,
            };
            let error = host
                .registry
                .dispatch(&owner.fresh(), "backup.configure", call)
                .await
                .unwrap_err();
            assert_eq!(error.code, ErrorCode::InvalidInput, "{path:?}");
            assert!(error.message.contains(reason), "{}", error.message);
            assert_eq!(error.details["path"], "/repository");
            assert_eq!(error.details["reason"], kind);
        }
    }
    lock(&locked, false);
    assert_eq!(fs::read_dir(&locked).unwrap().count(), 0);

    // A folder that does not exist yet is fine, and stays that way.
    let fresh = full.join("atoll/copies");
    planned(&host, &owner, "backup.configure", settings(&fresh, &key, 1)).await;
    assert_eq!(fs::read_dir(&full).unwrap().count(), 1);
}

// Fails without the fix: the reason went to the log only, and the status said
// that the repository was unavailable or had changed.
#[cfg(unix)]
#[tokio::test]
async fn a_setup_that_fails_later_names_its_reason_until_it_works() {
    const CONFIG: Table<(), Value> = Table::new("backup.config", 1);
    const BINDING: Table<(), Value> = Table::new("backup.binding", 1);
    let host = Host::new();
    let owner = host.client(OWNER);
    let key = RecoveryKey::generate().unwrap();
    let disk = host._dir.path().join("disk");
    fs::create_dir(&disk).unwrap();
    let config = settings(&disk.join("copies"), &key, 1);
    host.store
        .write(|tx| {
            let version = tx.put(CONFIG, &(), &config, Some(0))?;
            let target =
                json!({"revision":version, "id":"13".repeat(16), "recipient":config["recipient"]});
            tx.put(
                BINDING,
                &(),
                &json!({"target":target, "pending":"Create"}),
                Some(0),
            )?;
            Ok(())
        })
        .unwrap();
    if !lock(&disk, true) {
        return;
    }
    let now = unix_now();
    for _ in 0..2 {
        assert!(atoll_ops::backups::tick(&host.store, now).is_err());
    }
    let status = host.read(&owner, "backup.status", json!({})).await.unwrap();
    let reason = status["last_failure"]["message"].as_str().unwrap();
    assert!(reason.contains("may not write there"), "{status}");
    assert!(status["unsatisfied"].to_string().contains(reason));
    assert!(!reason.contains("disk/copies"));
    lock(&disk, false);
    assert!(atoll_ops::backups::tick(&host.store, now).unwrap());
    let status = host.read(&owner, "backup.status", json!({})).await.unwrap();
    assert!(status["last_failure"].is_null() && status["last_success"].is_object());
}
