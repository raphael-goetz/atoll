use super::*;
use crate::{AuditSink, Call, Mode, Plan, Principal, jobs::JobEvent};
use atoll_store::{EventStream, Table};
use serde::Deserialize;
use serde_json::json;

const PUBLISHED: Table<(), u64> = Table::new("fixture.published", 1);

#[derive(Serialize, Deserialize, schemars::JsonSchema)]
struct Input {
    count: u64,
    #[serde(default)]
    draft: String,
}

struct Demo;

impl Operation for Demo {
    type Input = Input;
    type Output = JobRef;
    const NAME: &'static str = "demo.build";
    const RISK: Risk = Risk::Write;
    const CAPABILITY: &'static str = "content.write";
    const SUMMARY: &'static str = "Queue a test build";
    const DESCRIPTION: &'static str = "Checkpoint, resume and publish a single revision.";
    const IDEMPOTENT: bool = true;
}

impl JobOperation for Demo {
    fn preview(
        &self,
        _: &Context,
        input: &Input,
        tx: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        Ok(Preview {
            observed: json!(tx.get(PUBLISHED, &())?.map(|row| row.version)),
            impact: Impact {
                changes: json!({"count":input.count}),
                ..Default::default()
            },
        })
    }

    fn step(&self, ctx: &Context, input: &Input, checkpoint: Value) -> Result<Step, ApiError> {
        // What a menu may name has to be known in a job too.
        assert!(ctx.service::<crate::Changes>()?.0.contains_key(Self::NAME));
        if checkpoint.is_null() {
            return Ok(Step::Progress {
                percent: 40,
                checkpoint: json!({"private-stage":input.count}),
            });
        }
        Ok(Step::Ready(checkpoint))
    }

    fn publish(
        &self,
        _: &Context,
        input: &Input,
        ready: Value,
        tx: &mut WriteTx,
    ) -> Result<Option<BlobId>, ApiError> {
        assert_eq!(ready["private-stage"], input.count);
        tx.put(PUBLISHED, &(), &input.count, Some(0))?;
        Ok(Some(BlobId::digest(&input.count.to_le_bytes())))
    }
}

struct Audit {
    fail_publication: bool,
}

impl AuditSink for Audit {
    fn record(&self, _: &mut WriteTx, event: &AuditEvent<'_>) -> Result<(), ApiError> {
        if self.fail_publication && event.operation == "job.publish" {
            return Err(ApiError::new(ErrorCode::Unavailable, "private-error"));
        }
        Ok(())
    }
}

fn context(store: &Store) -> Context {
    Context::new(Principal::new(
        "builder",
        [Demo::CAPABILITY, "jobs.read", "jobs.cancel"],
    ))
    .with_service(WriteServices::new(
        store.clone(),
        Audit {
            fail_publication: false,
        },
    ))
}

fn registry() -> Registry {
    let mut registry = Registry::standard().unwrap();
    registry.register_job(Demo).unwrap();
    registry
}

#[test]
fn upload_cleanup_retries_without_ending_maintenance() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let registry = registry();
    let path = dir.path().join("blobs/uploads");
    std::fs::write(&path, b"fixture").unwrap();
    assert!(registry.uploads().sweep(&store).is_err());
    registry.run_maintenance(&store, Timestamp::now()).unwrap();
    std::fs::remove_file(&path).unwrap();
    registry.run_maintenance(&store, Timestamp::now()).unwrap();
    assert!(path.is_dir());
}

async fn apply(
    registry: &Registry,
    ctx: &Context,
    name: &str,
    input: Value,
) -> Result<Value, ApiError> {
    let ctx = ctx.fresh();
    let plan = Call {
        mode: Mode::Plan,
        input,
        plan_id: None,
    };
    let output = registry.dispatch(&ctx, name, plan.clone()).await?;
    let plan_id = Some(serde_json::from_value::<Plan>(output).unwrap().plan_id);
    let request = Call {
        mode: Mode::Apply,
        plan_id,
        ..plan
    };
    let response = registry.dispatch(&ctx, name, request.clone()).await?;
    assert_eq!(registry.dispatch(&ctx, name, request).await?, response);
    Ok(response)
}

async fn submit(registry: &Registry, ctx: &Context) -> JobRef {
    let result = apply(registry, ctx, Demo::NAME, json!({"count":7}))
        .await
        .unwrap();
    serde_json::from_value(result).unwrap()
}

async fn get(registry: &Registry, ctx: &Context, job: JobRef) -> Job {
    let value = registry
        .dispatch(
            ctx,
            "job.get",
            Call {
                input: json!(job),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(!value.to_string().contains("private-"));
    serde_json::from_value(value).unwrap()
}

fn step(registry: &Registry, store: &Store) -> bool {
    registry
        .run_job_step(store, |_| Ok(context(store)))
        .unwrap()
}

fn assert_clean(store: &Store, id: JobId, published: bool) {
    store
        .read(|tx| {
            assert!(tx.get(STAGING, &id)?.is_none());
            assert_eq!(tx.get(PUBLISHED, &())?.is_some(), published);
            assert!(queue(tx)?.iter().all(|slot| slot.id != id));
            Ok(())
        })
        .unwrap();
}

// Expire a lease deterministically without making the tests sleep thirty seconds.
fn expire(store: &Store, id: JobId, staging: bool) {
    store
        .write(|tx| {
            let mut active = queue(tx)?;
            let slot = active.iter_mut().find(|s| s.id == id).unwrap();
            slot.available_at = Timestamp::now();
            if staging {
                slot.expires_at = slot.available_at;
            }
            tx.put(ACTIVE, &(), &active, None)?;
            Ok(())
        })
        .unwrap();
}

#[tokio::test]
async fn privacy_lease_renewal_never_extends_staging_or_revives_a_lost_claim() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let job = submit(&registry(), &context(&store)).await;
    let first = claim(&store).unwrap().unwrap();
    let slot = || store.read(|tx| Ok(queue(tx)?.remove(0))).unwrap();
    let before = slot();
    let later = before.available_at.checked_sub(LEASE / 2).unwrap();
    assert!(first.renew(&store, later).unwrap());
    assert!(slot().available_at > before.available_at);
    assert_eq!(slot().expires_at, before.expires_at);
    expire(&store, job.job_id, false);
    assert!(!first.renew(&store, Timestamp::now()).unwrap());
    let replacement = claim(&store).unwrap().unwrap();
    assert!(!first.renew(&store, Timestamp::now()).unwrap());
    assert!(replacement.renew(&store, Timestamp::now()).unwrap());
    expire(&store, job.job_id, true);
    assert!(!replacement.renew(&store, Timestamp::now()).unwrap());
}

#[tokio::test]
async fn progress_survives_reopening_and_abandoned_lease_is_fenced() {
    let dir = tempfile::tempdir().unwrap();
    let (job, abandoned) = {
        let store = Store::open(dir.path()).unwrap();
        let ctx = context(&store);
        let registry = registry();
        let job = submit(&registry, &ctx).await;
        assert_eq!(get(&registry, &ctx, job).await.state, State::Queued);
        assert!(step(&registry, &store));
        assert_eq!(get(&registry, &ctx, job).await.progress, 40);
        let abandoned = claim(&store).unwrap().unwrap();
        assert!(!step(&registry, &store));
        (job, abandoned)
    };
    let store = Store::open(dir.path()).unwrap();
    let ctx = context(&store);
    let registry = registry();
    assert!(!step(&registry, &store));
    expire(&store, job.job_id, false);
    assert!(step(&registry, &store));
    abandoned
        .update(&store, |_, _| panic!("late worker reached commit"))
        .unwrap();
    let done = get(&registry, &ctx, job).await;
    assert_eq!(done.state, State::Committed);
    assert_eq!(done.progress, 100);
    assert!(done.result_ref.as_deref().unwrap().starts_with("blake3:"));
    assert!(!step(&registry, &store));
    let late = apply(&registry, &ctx, "job.cancel", json!(job))
        .await
        .unwrap();
    assert_eq!(late["state"], "committed");
    assert_eq!(late["cancellation_after_commit"], true);
    assert_clean(&store, job.job_id, true);
}

#[tokio::test]
async fn retryable_failure_keeps_the_checkpoint_until_the_next_lease() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let ctx = context(&store);
    let registry = registry();
    let job = submit(&registry, &ctx).await;
    assert!(step(&registry, &store));
    let mut transient = ApiError::new(ErrorCode::Unavailable, "temporary failure");
    transient.retryable = true;
    assert!(registry.run_job_step(&store, |_| Err(transient)).unwrap());
    let suspended = get(&registry, &ctx, job).await;
    assert_eq!(suspended.progress, 40);
    assert_eq!(suspended.state, State::Running);
    assert!(suspended.diagnostic.is_none());
    assert!(!step(&registry, &store));
    expire(&store, job.job_id, false);
    assert!(step(&registry, &store));
    assert_eq!(get(&registry, &ctx, job).await.state, State::Committed);
    assert_clean(&store, job.job_id, true);
}

#[tokio::test]
async fn cancelling_a_running_job_discards_private_staging_and_fences_worker() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let registry = registry();
    let ctx = context(&store);
    let job = submit(&registry, &ctx).await;
    assert!(step(&registry, &store));
    let pending = claim(&store).unwrap().unwrap();
    let result = apply(&registry, &ctx, "job.cancel", json!(job))
        .await
        .unwrap();
    assert_eq!(result["state"], "cancelled");
    pending
        .update(&store, |_, _| panic!("cancelled worker reached commit"))
        .unwrap();
    assert_clean(&store, job.job_id, false);
}

#[tokio::test]
async fn erasure_fences_other_work_and_does_not_restore_the_removed_owner() {
    use crate::privacy::{ERASE_JOB, erase_derived, expired_derived, job_history, prune_derived};
    use atoll_types::{AccountId, players::PlayerRef};

    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let registry = registry();
    let player = PlayerRef::generate();
    let account = AccountId::generate();
    let mut own = context(&store);
    own.principal.id = player.to_string();
    let mut linked = context(&store);
    linked.principal.id = account.to_string();
    let other = context(&store);
    let current = submit(&registry, &own).await;
    let queued = submit(&registry, &linked).await;
    let unrelated = submit(&registry, &other).await;
    let mut plan = Call {
        mode: Mode::Plan,
        input: json!({"count":1}),
        plan_id: None,
    };
    registry
        .dispatch(&own, Demo::NAME, plan.clone())
        .await
        .unwrap();
    plan.input = json!({"count":2});
    registry.dispatch(&other, Demo::NAME, plan).await.unwrap();
    let future = Timestamp::now()
        .checked_add(Duration::from_secs(3600))
        .unwrap();
    let cutoff = Timestamp::now()
        .checked_sub(Duration::from_secs(3600))
        .unwrap();
    let rows = store
        .read(|tx| Ok(job_history(tx, player, Some(account), cutoff)?))
        .unwrap();
    assert_eq!(rows.len(), 2);
    assert!(
        rows.iter()
            .all(|row| row.as_object().unwrap().len() == 4 && row["operation"] == Demo::NAME)
    );
    let claim = claim(&store).unwrap().unwrap();
    assert_eq!(claim.record.job.job_id, current.job_id);
    claim
        .update(&store, |record, tx| {
            assert_eq!(expired_derived(tx, future)?, 2);
            erase_derived(
                tx,
                (
                    atoll_types::NetworkId::generate(),
                    atoll_types::PlayerId(Default::default()),
                ),
                player,
                Some(account),
                current.job_id,
            )?;
            assert_eq!(expired_derived(tx, future)?, 1);
            assert_eq!(prune_derived(tx, future)?, 1);
            assert_eq!(prune_derived(tx, future)?, 0);
            record.job.operation = ERASE_JOB.into();
            record.finish(tx, State::Committed)
        })
        .unwrap();
    store
        .read(|tx| {
            let terminal = tx.get(JOBS, &current.job_id)?.unwrap().value;
            assert_eq!(terminal.job.state, State::Committed);
            assert_eq!(terminal.owner.kind, crate::PrincipalKind::Anonymous);
            assert!(!terminal.visible(&own.principal));
            assert!(tx.get(STAGING, &current.job_id)?.is_none());
            assert!(tx.get(STAGING, &queued.job_id)?.is_none());
            assert!(tx.get(JOBS, &queued.job_id)?.is_none());
            assert!(job_history(tx, player, Some(account), cutoff)?.is_empty());
            assert_eq!(queue(tx)?.len(), 1);
            assert_eq!(queue(tx)?[0].id, unrelated.job_id);
            Ok(())
        })
        .unwrap();
}

#[tokio::test]
async fn known_job_and_replayed_event_are_hidden_without_all_live_grants() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let registry = registry();
    let ctx = context(&store);
    let job = submit(&registry, &ctx).await;
    let event = store.subscribe_from(0).recv().await.unwrap().unwrap();
    assert_eq!(event.topic, JobEvent::TOPIC);
    let event: JobEvent = serde_json::from_value(event.payload).unwrap();
    assert!(event.visible(&store, &ctx.principal).unwrap());
    let mut foreign = ctx.fresh();
    foreign.principal.id = "other".into();
    let mut outside = ctx.fresh();
    outside.principal.scope = "other".into();
    let mut revoked = ctx.fresh();
    revoked.principal = Principal::new("builder", ["jobs.read", "jobs.cancel"]);
    for denied in [&foreign, &outside, &revoked] {
        assert_eq!(
            registry
                .dispatch(denied, "job.list", Call::default())
                .await
                .unwrap(),
            json!([])
        );
        assert!(!event.visible(&store, &denied.principal).unwrap());
        for name in ["job.get", "job.cancel"] {
            let call = Call {
                input: json!(job),
                ..Default::default()
            };
            assert_eq!(
                registry
                    .dispatch(denied, name, call)
                    .await
                    .unwrap_err()
                    .code,
                ErrorCode::NotFound
            );
        }
    }
    // The same answer as for a job that never existed.
    let unknown = Call {
        input: json!({"job_id": JobId::generate()}),
        ..Default::default()
    };
    let error = registry
        .dispatch(&ctx, "job.cancel", unknown)
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::NotFound);
    registry.run_job_step(&store, |_| Ok(revoked)).unwrap();
    let failed = get(&registry, &ctx, job).await;
    assert_eq!(failed.diagnostic.unwrap().code, ErrorCode::Forbidden);
    assert_clean(&store, job.job_id, false);
}

#[tokio::test]
async fn admission_quota_and_staging_expiry_release_only_the_failed_slot() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let registry = registry();
    let ctx = context(&store);
    let oversized = json!({"count":7, "draft":"x".repeat(crate::jobs::STAGING_BYTES)});
    let error = apply(&registry, &ctx, Demo::NAME, oversized)
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::RateLimited);
    assert_eq!(
        registry
            .dispatch(&ctx, "job.list", Call::default())
            .await
            .unwrap(),
        json!([])
    );
    let job = submit(&registry, &ctx).await;
    for _ in 1..ACTIVE_LIMIT {
        submit(&registry, &ctx).await;
    }
    let error = apply(&registry, &ctx, Demo::NAME, json!({"count":7}))
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::RateLimited);
    expire(&store, job.job_id, true);
    assert!(!step(&registry, &store));
    assert_clean(&store, job.job_id, false);
    assert_eq!(get(&registry, &ctx, job).await.state, State::Failed);
    submit(&registry, &ctx).await;
}

#[tokio::test]
async fn stale_revision_or_failed_audit_cannot_publish() {
    for stale in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let registry = registry();
        let ctx = context(&store);
        let job = submit(&registry, &ctx).await;
        assert!(step(&registry, &store));
        if stale {
            store.write(|tx| tx.put(PUBLISHED, &(), &1, None)).unwrap();
        }
        let worker = ctx.fresh().with_service(WriteServices::new(
            store.clone(),
            Audit {
                fail_publication: true,
            },
        ));
        assert!(registry.run_job_step(&store, |_| Ok(worker)).unwrap());
        let result = get(&registry, &ctx, job).await;
        assert_eq!(result.state, State::Failed);
        assert_eq!(
            result.diagnostic.unwrap().code,
            if stale {
                ErrorCode::Conflict
            } else {
                ErrorCode::Unavailable
            }
        );
        assert_clean(&store, job.job_id, stale);
        if stale {
            assert_eq!(
                store
                    .read(|tx| tx.get(PUBLISHED, &()))
                    .unwrap()
                    .unwrap()
                    .value,
                1
            );
        }
    }
}

#[tokio::test]
async fn history_sweep_expires_private_replay_and_jobs_but_not_running_work() {
    use crate::{Applied, jobs::HISTORY, privacy};

    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let registry = registry();
    let ctx = context(&store);
    let mut events = store.subscribe_from(0);
    let job = submit(&registry, &ctx).await;
    let applied = loop {
        let event = events.recv().await.unwrap().unwrap();
        if event.topic == Applied::TOPIC {
            assert!(!event.payload.to_string().contains(&ctx.principal.id));
            break serde_json::from_value::<Applied>(event.payload).unwrap();
        }
    };
    assert!(applied.visible(&store, &ctx.principal).unwrap());
    assert!(step(&registry, &store));
    assert!(step(&registry, &store));
    let cutoff = get(&registry, &ctx, job).await.updated_at;
    let active = submit(&registry, &ctx).await;
    store
        .write(|tx| {
            let count = privacy::expired_history(tx, cutoff)?;
            // Both the completed job and its receipt are due.
            assert!(count >= 2);
            assert_eq!(privacy::prune_history(tx, cutoff)?, count);
            assert_eq!(privacy::prune_history(tx, cutoff)?, 0);
            assert!(tx.get(JOBS, &job.job_id)?.is_none());
            assert!(tx.get(HISTORY, ctx.principal.id.as_str())?.is_none());
            assert!(tx.get(STAGING, &active.job_id)?.is_some());
            Ok(())
        })
        .unwrap();
    assert!(!applied.visible(&store, &ctx.principal).unwrap());
    assert_eq!(get(&registry, &ctx, active).await.state, State::Queued);
}
