use atoll_ops::{
    Call, Mode, Plan,
    privacy::{Grounds, Policy},
};
use atoll_store::{Table, WriteTransaction};
use atoll_types::OperationId;

use super::*;
use crate::{Authenticator, register_with_privacy};

const FUTURE: Table<u64, Timestamp> = Table::new("fixture.messages", 1);

fn expired(tx: &impl ReadTransaction, limits: &Retention) -> Result<Vec<u64>, ApiError> {
    let policy = limits.policy;
    let mut keys = Vec::new();
    for (id, row) in tx.scan(FUTURE)? {
        let days = match id {
            1 => policy.messages,
            2 => policy.private_messages,
            3 => policy.evidence,
            4 => policy.staff_notes,
            _ => policy.annotations,
        };
        let remove = match limits.disposition("fixture", &id)? {
            Disposition::Protected => false,
            Disposition::Purge => true,
            Disposition::Ordinary => row.value <= limits.cutoff(days)?,
        };
        if remove {
            keys.push(id);
        }
    }
    Ok(keys)
}

fn fixture() -> Source {
    Source {
        name: "fixture",
        tables: &[FUTURE.name],
        discover: |tx, _| Ok(!tx.scan(FUTURE)?.is_empty()),
        export: |tx, _, limits| {
            let removed = expired(tx, limits)?;
            let retained: Vec<_> = tx
                .scan(FUTURE)?
                .into_iter()
                .filter_map(|(id, row)| (!removed.contains(&id)).then_some(row.value))
                .collect();
            Ok(Some(json!(retained)))
        },
        redact: |_, timestamps| Ok(timestamps),
        erase: |tx, _, limits, _| {
            for (id, _) in tx.scan(FUTURE)? {
                if limits.disposition("fixture", &id)? != Disposition::Protected {
                    tx.delete(FUTURE, &id, None)?;
                }
            }
            Ok(())
        },
        preview: |tx, limits| Ok(expired(tx, limits)?.len()),
        retain: |tx, limits| {
            let ids = expired(tx, limits)?;
            for id in &ids {
                tx.delete(FUTURE, id, None)?;
            }
            Ok(ids.len())
        },
    }
}

#[test]
fn startup_requires_every_catalogued_store_and_rejects_duplicate_owners() {
    let mut catalog = atoll_ops::Registry::new();
    let mut inventory = Registry::default();
    inventory.check().unwrap();
    inventory.require(&[FUTURE.name]);
    assert_eq!(
        register_with_privacy(&mut catalog, inventory),
        Err(RegistrationError::PrivacyCoverage)
    );
    assert!(catalog.all_descriptors().next().is_none());

    let mut inventory = Registry::default();
    inventory.require(&[FUTURE.name]);
    inventory.register(fixture());
    inventory.check().unwrap();
    inventory.register(fixture());
    assert_eq!(inventory.check(), Err(RegistrationError::PrivacyCoverage));

    for owner in Registry::default().sources.iter().map(|s| s.name) {
        let mut missing = Registry::default();
        missing.sources.retain(|source| source.name != owner);
        assert_eq!(missing.check(), Err(RegistrationError::PrivacyCoverage));
    }
}

#[test]
fn legacy_policy_keeps_custom_periods_and_sets_new_defaults() {
    let mut previous = json!(Policy::default());
    previous["messages"] = json!(2);
    let fields = previous.as_object_mut().unwrap();
    fields.remove("support");
    fields.remove("game_results");
    fields.remove("webhooks");
    let policy: Policy = serde_json::from_value(previous).unwrap();
    assert_eq!(policy.messages, 2);
    assert_eq!(policy.support, 180);
    assert_eq!(policy.game_results, 90);
    assert_eq!(policy.webhooks, 30);
}

async fn administer(
    registry: &atoll_ops::Registry,
    ctx: &Context,
    input: Value,
) -> Result<(), ApiError> {
    let operation = "privacy.retention.change";
    let call = Call {
        mode: Mode::Plan,
        input,
        plan_id: None,
    };
    let plan: Plan = serde_json::from_value(
        registry
            .dispatch(&ctx.fresh(), operation, call.clone())
            .await?,
    )
    .unwrap();
    let call = Call {
        mode: Mode::Apply,
        plan_id: Some(plan.plan_id),
        ..call
    };
    assert_eq!(
        registry
            .dispatch(&ctx.fresh(), operation, call.clone())
            .await
            .unwrap_err()
            .code,
        ErrorCode::Forbidden
    );
    registry
        .dispatch(
            &ctx.fresh().with_approval(&plan, &ctx.principal),
            operation,
            call,
        )
        .await?;
    Ok(())
}

#[test]
fn renewal_previews_the_expiry_it_writes() -> atoll_store::Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let now = Timestamp::now();
    let day = |n| now.checked_add(retention::days(n)).unwrap();
    store.write(|tx| {
        let id = Retention::load(tx, now)?.protect(
            tx,
            "audit",
            &1_u64,
            Grounds::SecurityAudit,
            day(1),
            Some(day(2)),
        )?;
        let renew = Change::Renew {
            id,
            reason: Grounds::LegalObligation,
            review_at: day(3),
        };
        let plan = retention::review(tx, &renew, now)?.impact.changes;
        assert_eq!(plan["hold"]["reason"], "security_audit");
        assert_eq!(plan["hold"]["review_at"], json!(day(1)));
        assert_eq!(plan["hold"]["until"], json!(day(2)));
        assert_eq!(plan["renewed_until"], json!(day(3)));
        retention::change(tx, renew)?;
        let release = Change::Release {
            id,
            expected_revision: 2,
        };
        let saved = retention::review(tx, &release, now)?.impact.changes;
        assert_eq!(saved["hold"]["until"], plan["renewed_until"]);
        Ok(())
    })
}

#[tokio::test]
async fn preview_clock_holds_review_and_atomic_enforcement() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let auth = Authenticator::new(store.clone());
    let mut sources = Registry::default();
    sources.require(&[FUTURE.name]);
    sources.register(fixture());
    let mut registry = atoll_ops::Registry::standard().unwrap();
    register_with_privacy(&mut registry, sources).unwrap();
    let password = OperationId::generate().to_string();
    auth.bootstrap("operator", "Operator", &password).unwrap();
    let login = auth.login("operator", &password, "fixture").unwrap();
    let ctx = auth.context(
        auth.authenticate(&login.token, PrincipalKind::Staff, None)
            .unwrap(),
    );
    let mut policy = Policy {
        messages: 1,
        private_messages: 2,
        evidence: 3,
        staff_notes: 4,
        annotations: 5,
        ..Policy::default()
    };
    administer(&registry, &ctx, json!({"configure":policy}))
        .await
        .unwrap();
    for (field, invalid) in [
        ("support", 0),
        ("game_results", 3651),
        ("webhooks", 0),
        ("private_messages", 3651),
    ] {
        let mut bad = json!(policy);
        bad[field] = json!(invalid);
        assert!(
            administer(&registry, &ctx, json!({"configure":bad}))
                .await
                .is_err()
        );
    }
    policy.export_hours = 0;
    assert!(
        administer(&registry, &ctx, json!({"configure":policy}))
            .await
            .is_err()
    );

    let now = Timestamp::now();
    let past = now.checked_sub(retention::days(4)).unwrap();
    let review = now.checked_add(retention::days(1)).unwrap();
    let id = store
        .write(|tx| {
            for key in 1..=5 {
                tx.put(FUTURE, &key, &past, Some(0))?;
            }
            let limits = Retention::load(tx, now)?;
            let id = limits.protect(tx, "fixture", &3_u64, Grounds::ActiveCase, review, None)?;
            assert_eq!(
                id,
                limits.protect(tx, "fixture", &3_u64, Grounds::ActiveCase, review, None)?
            );
            Ok(id)
        })
        .unwrap();
    let report = registry
        .dispatch(&ctx.fresh(), "privacy.retention.preview", Call::default())
        .await
        .unwrap();
    assert_eq!(report["eligible"]["fixture"], 3);
    assert_eq!(report["protected"].as_array().unwrap().len(), 1);
    assert_eq!(report["protected"][0]["id"], json!(id));
    assert_eq!(report["protected"][0]["review_at"], json!(review));
    assert_eq!(report["policy"]["export_hours"], 24);
    let stale =
        json!({"release":{"id":id, "expected_revision":report["protected"][0]["revision"]}});
    let remaining = || {
        store
            .read(|tx| {
                Ok(tx
                    .scan(FUTURE)?
                    .into_iter()
                    .map(|(key, _)| key)
                    .collect::<Vec<_>>())
            })
            .unwrap()
    };
    assert_eq!(remaining().len(), 5);
    registry.run_maintenance(&store, now).unwrap();
    assert_eq!(remaining(), [3, 5]);
    let tail = store.read(|tx| tx.outbox_tail()).unwrap();
    registry.run_maintenance(&store, now).unwrap();
    assert_eq!(store.read(|tx| tx.outbox_tail()).unwrap(), tail);
    administer(&registry, &ctx, json!({"renew":{"id":id,"reason":"legal_obligation","review_at":now.checked_add(retention::days(2))}})).await.unwrap();
    let report = registry
        .dispatch(&ctx.fresh(), "privacy.retention.preview", Call::default())
        .await
        .unwrap();
    assert_eq!(report["protected"][0]["reason"], "legal_obligation");
    let error = administer(&registry, &ctx, stale).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);
    let hold = &report["protected"][0];
    let release = json!({"release":{"id":id,"expected_revision":hold["revision"]}});
    let plan = registry
        .dispatch(
            &ctx.fresh(),
            "privacy.retention.change",
            Call {
                mode: Mode::Plan,
                input: release.clone(),
                plan_id: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(plan["impact"]["changes"]["hold"], *hold);
    administer(&registry, &ctx, release).await.unwrap();
    store
        .write(|tx| {
            let limits = Retention::load(tx, now)?;
            let result = limits.protect(tx, "fixture", &3_u64, Grounds::ActiveCase, review, None);
            assert!(matches!(result, Err(error) if error.code == ErrorCode::Conflict));
            Ok(())
        })
        .unwrap();
    registry.run_maintenance(&store, review).unwrap();
    assert!(remaining().is_empty());
}

#[test]
fn private_capture_stops_across_networks_and_requires_another_opt_in() -> atoll_store::Result<()> {
    use atoll_types::chat::{
        Change as ChatChange, Configuration, Configure, Retention as Capture, Window,
    };
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let networks = [NetworkId::generate(), NetworkId::generate()];
    let mut channel = Configuration::default()
        .channels
        .into_iter()
        .find(|c| c.name == "direct")
        .unwrap();
    channel.retention = Capture::Private(Some(Window::default()));
    let input = Configure {
        expected_revision: 0,
        change: ChatChange::Channel(channel),
    };
    let off = Change::Configure(Policy {
        private_messages: 0,
        ..Policy::default()
    });
    store.write(|tx| {
        for network in networks {
            atoll_chat::config::commit(tx, network, &input)?;
        }
        Ok(())
    })?;
    // A failed retention commit must not leave the channels disabled.
    let aborted: atoll_store::Result<()> = store.write(|tx| {
        retention::change(tx, off)?;
        Err(unavailable().into())
    });
    assert!(aborted.is_err());
    store.write(|tx| {
        assert_eq!(retention::policy(tx)?.1.private_messages, 7);
        for network in networks {
            assert_eq!(atoll_chat::config::load(tx, network)?.revision, 1);
        }
        retention::change(
            tx,
            Change::Configure(Policy {
                private_messages: 0,
                ..Policy::default()
            }),
        )?;
        assert_eq!(retention::policy(tx)?.1.private_messages, 0);
        retention::change(tx, Change::Configure(Policy::default()))?;
        for network in networks {
            let config = atoll_chat::config::load(tx, network)?;
            assert_eq!(config.revision, 2);
            assert!(
                config
                    .channels
                    .iter()
                    .all(|c| !matches!(c.retention, Capture::Private(Some(_))))
            );
        }
        Ok(())
    })
}

#[test]
fn failing_owner_rolls_back_sweep_and_schedule() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let mut sources = Registry::default();
    let now = Timestamp::now();
    let old = now.checked_sub(retention::days(200)).unwrap();
    store
        .write(|tx| {
            tx.put(FUTURE, &1, &old, Some(0))?;
            Ok(())
        })
        .unwrap();
    let mut source = fixture();
    source.retain = |tx, _| {
        tx.delete(FUTURE, &1, None)?;
        Err(unavailable())
    };
    sources.register(source);
    assert!(sources.maintain(&store, now).is_err());
    assert!(store.read(|tx| tx.get(FUTURE, &1)).unwrap().is_some());
    sources.sources.pop();
    sources.register(fixture());
    sources.maintain(&store, now).unwrap();
    assert!(store.read(|tx| tx.get(FUTURE, &1)).unwrap().is_none());
}

#[tokio::test]
async fn insights_history_is_hidden_on_configuration_and_pruned_on_the_next_sweep() {
    use atoll_store::insights::{self, Fact};
    use atoll_types::{NetworkId, insights::Range};

    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let auth = Authenticator::new(store.clone());
    let registry = crate::registry().unwrap();
    let password = OperationId::generate().to_string();
    auth.bootstrap("operator", "Operator", &password).unwrap();
    let login = auth.login("operator", &password, "fixture").unwrap();
    let ctx = auth.context(
        auth.authenticate(&login.token, PrincipalKind::Staff, None)
            .unwrap(),
    );
    let network = NetworkId::generate();
    let now = Timestamp::now();
    let old = now.checked_sub(retention::days(4)).unwrap();
    let replay = || {
        store
            .write(|tx| {
                insights::record(tx, network, 1, old, Fact::Reversal)?;
                insights::record(tx, network, 2, now, Fact::Reversal)
            })
            .unwrap()
    };
    let count = || {
        store
            .read(|tx| {
                Ok(insights::oversight(tx, network, Range::Days90, Timestamp::now())?.reversals)
            })
            .unwrap()
    };
    replay();
    assert_eq!(count(), 2);
    let policy = Policy {
        history: 2,
        ..Policy::default()
    };
    administer(&registry, &ctx, json!({"configure":policy}))
        .await
        .unwrap();
    assert_eq!(count(), 1);
    let report = registry
        .dispatch(&ctx.fresh(), "privacy.retention.preview", Call::default())
        .await
        .unwrap();
    // One hour, one day and the receipt for the old event.
    assert_eq!(report["eligible"]["insights"], 3);
    registry.run_maintenance(&store, Timestamp::now()).unwrap();
    let report = registry
        .dispatch(&ctx.fresh(), "privacy.retention.preview", Call::default())
        .await
        .unwrap();
    assert_eq!(report["eligible"]["insights"], 0);
    administer(&registry, &ctx, json!({"configure":Policy::default()}))
        .await
        .unwrap();
    replay();
    assert_eq!(count(), 1);
}

#[test]
fn insights_scheduler_resumes_an_interrupted_cleanup_before_the_next_deadline() {
    check_interrupted_cleanup(false);
}

#[test]
fn restored_insights_cleanup_waits_for_review() {
    check_interrupted_cleanup(true);
}

fn check_interrupted_cleanup(restored: bool) {
    use atoll_store::insights::{self, Fact};
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let registry = Registry::default();
    let now = Timestamp::now();
    let old = now.checked_sub(retention::days(10)).unwrap();
    let network = atoll_types::NetworkId::generate();
    registry.maintain(&store, now).unwrap();
    store
        .write(|tx| {
            for id in 0..2100 {
                insights::record(tx, network, id, old, Fact::Reversal)?;
            }
            let removed = insights::retain(tx, now, 1)?;
            assert!(removed > 0 && removed < 2100);
            assert!(insights::cleanup_pending(tx)?);
            Ok(())
        })
        .unwrap();
    drop(store);
    let store = Store::open(dir.path()).unwrap();
    let resume = if restored {
        store
            .write(|tx| tx.put(atoll_store::backup::REVIEW_PENDING, &(), &(), None))
            .unwrap();
        registry.replay(&store).unwrap();
        registry.maintain(&store, now).unwrap();
        assert!(store.read(insights::cleanup_pending).unwrap());
        store.read(restore_review_until).unwrap().unwrap()
    } else {
        now
    };
    registry.maintain(&store, resume).unwrap();
    assert!(!store.read(insights::cleanup_pending).unwrap());
    assert_eq!(store.read(|tx| insights::expired(tx, now, 1)).unwrap(), 0);
}
