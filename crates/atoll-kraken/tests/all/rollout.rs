//! Exercise guarded publication and recovery over real distribution sessions.
#![cfg(test)]

use std::{num::NonZeroU32, time::Duration};

use atoll_kraken::{
    Candidate, DraftEdit, Kraken, ReleaseKind, Schema,
    distribution::{
        Acknowledgement, ClientMessage, ConsumerKind, Controller, Grant, Hub, Phase, ReleaseTrial,
        ResetReason, Rollout, ServerMessage, SettleReason, Settled, Snapshot, Subscription,
    },
    history::{Attribution, Reason, Subject},
    operations::{
        Actor, Change, DiscardDraft, FinishRollout, GetRelease, GetRollout, Publish, Query,
        ScheduleRollout,
    },
};
use atoll_store::{BlobId, ReadTransaction, Storage, Store, Table, WriteTransaction};
use atoll_types::{AccountId, ApiError, ErrorCode, NetworkId, Timestamp};
use serde_json::json;
use tokio::time::timeout;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

fn submit(cms: &Kraken, author: AccountId, value: &str) -> TestResult<Candidate> {
    let entry = cms.create(format!("hub:{value}").parse()?, "message", 1, json!(value))?;
    let draft = cms.create_draft("dev", value, author)?;
    let draft = cms.save_draft(draft.id, 0, &[DraftEdit::Pin(entry.reference())])?;
    Ok(cms.submit_draft(draft.id, draft.edit_version)?)
}

fn plan() -> Rollout {
    Rollout {
        generation: 2,
        groups: ["canary".to_owned()].into(),
        start_at: None,
        reject_at: NonZeroU32::new(2).unwrap(),
    }
}

fn grant(name: &str) -> Grant {
    Grant::new(name, ConsumerKind::Server, "dev").allow_schema("message")
}

async fn connect(hub: &Hub, grant: Grant) -> TestResult<(Subscription, Snapshot)> {
    let hello = grant.hello();
    let mut sub = hub.subscribe(grant, hello).await?;
    let view = snapshot(&mut sub).await?;
    Ok((sub, view))
}

async fn snapshot(sub: &mut Subscription) -> TestResult<Snapshot> {
    let ServerMessage::Snapshot(view) = timeout(Duration::from_secs(5), sub.next()).await?? else {
        return Err("expected full snapshot".into());
    };
    view.verify()?;
    Ok(view)
}

fn rejection(name: &str) -> ClientMessage {
    ClientMessage::Ack(Acknowledgement::new(
        name,
        2,
        Phase::Rejected(ApiError::new(ErrorCode::InvalidInput, "activation refused")),
    ))
}

#[tokio::test]
async fn distinct_rejections_recover_only_the_canary_and_skip_the_failure_on_replay() -> TestResult
{
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let cms = Kraken::new(store.clone(), NetworkId::generate());
    cms.register_schema(Schema::new("message", 1, json!({"type":"string"})))?;
    let hub = Hub::new(cms.clone(), "dev", 8)?;
    let actor = AccountId::generate();
    let first = submit(&cms, actor, "first")?;
    let baseline = cms.publish(first.draft, first.digest, actor)?;
    let (mut regular, before) = connect(&hub, grant("regular")).await?;
    let canary = submit(&cms, actor, "second")?;
    let competing = submit(&cms, actor, "other")?;
    hub.schedule_guarded(plan(), canary.digest, actor)?;
    let env = cms.environment("dev")?;
    assert!(
        cms.configure_environment("dev", env.settings_version, env.settings)
            .is_err()
    );
    assert_eq!(
        cms.publish(competing.draft, competing.digest, actor)
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    );
    let failed = cms.publish(canary.draft, canary.digest, actor)?;
    let trial = |id| store.read(|tx| Ok(cms.release_trial(tx, id)?));
    assert_eq!(trial(baseline.release)?, ReleaseTrial::Available);
    assert_eq!(trial(failed.release)?, ReleaseTrial::OnTrial);
    let (mut a, observed) = connect(&hub, grant("a").group("canary")).await?;
    assert_eq!(observed.release, Some(failed.release));
    let (mut b, _) = connect(&hub, grant("b").group("canary")).await?;
    let (mut c, _) = connect(&hub, grant("c").group("canary")).await?;
    assert_eq!(connect(&hub, grant("new")).await?.1.release, before.release);
    // Management reads with the same grant must also respect the gate.
    let get: GetRelease = serde_json::from_value(json!({"release_id": baseline.release}))?;
    assert_eq!(
        store.read(|tx| Ok(get.query(tx, &cms, Some(&grant("regular")))?.release))?,
        baseline.release
    );
    assert!(regular.receive(rejection("regular")).await.is_err());
    assert!(a.receive(rejection("b")).await.is_err());
    a.receive(rejection("a")).await?;
    a.receive(rejection("a")).await?;
    assert_eq!(hub.rollout()?.unwrap().rejected.len(), 1);
    assert_eq!(trial(failed.release)?, ReleaseTrial::OnTrial);
    assert_eq!(cms.environment("dev")?.active, Some(failed.release));
    // Both reach the threshold concurrently. Only one recovery may commit.
    let (b_ack, c_ack) = tokio::join!(b.receive(rejection("b")), c.receive(rejection("c")));
    b_ack?;
    c_ack?;
    let hub = Hub::new(cms.clone(), "dev", 8)?;
    let gate = hub.rollout()?.unwrap();
    let restored = cms.active_release("dev")?.unwrap();
    assert_eq!(restored.generation, 3);
    assert_eq!(restored.parent, Some(failed.release));
    assert_eq!(restored.digest, baseline.digest);
    assert_eq!(gate.recovery.unwrap().restored, Some(restored.release));
    let evidence = cms.release_audit(restored.release)?;
    assert_eq!(evidence.kind, ReleaseKind::Rollback(baseline.release));
    assert!(evidence.guard_recovery);
    assert_eq!(trial(failed.release)?, ReleaseTrial::Withdrawn);
    assert_eq!(trial(restored.release)?, ReleaseTrial::Available);
    assert_eq!(evidence.automatic_rejections, Some(2));
    assert_eq!(evidence.publisher, actor);
    let history = cms.mutation_history(100, None)?;
    let decisions: Vec<_> = history
        .items
        .iter()
        .filter(|r| r.action == "kraken.rollout.rollback")
        .collect();
    assert_eq!(decisions.len(), 1);
    assert_eq!(decisions[0].actor, Subject::System);
    assert_eq!(decisions[0].reason, Reason::RejectionThreshold(2));
    assert!(decisions[0].approvals.contains(&actor));
    assert_ne!(decisions[0].before, decisions[0].after);
    assert!(
        history
            .items
            .iter()
            .any(|r| r.action == "kraken.rollout.acknowledge"
                && r.correlation == decisions[0].correlation)
    );

    assert_eq!(
        timeout(Duration::from_secs(5), a.next()).await??,
        ServerMessage::Reset(ResetReason::Compacted)
    );
    assert_eq!(snapshot(&mut a).await?.release, Some(restored.release));
    assert_eq!(
        connect(&hub, grant("late").group("canary"))
            .await?
            .1
            .release,
        before.release
    );
    assert!(
        timeout(Duration::from_millis(50), regular.next())
            .await
            .is_err()
    );
    assert_eq!(hub.status("regular")?.unwrap().desired, 1);
    hub.finish_rollout(2)?;
    assert_eq!(trial(failed.release)?, ReleaseTrial::Withdrawn);
    assert_eq!(trial(baseline.release)?, ReleaseTrial::Available);
    assert_eq!(
        timeout(Duration::from_secs(5), regular.next()).await??,
        ServerMessage::Reset(ResetReason::Compacted)
    );
    let after = snapshot(&mut regular).await?;
    assert_eq!(after.release, Some(restored.release));
    assert_eq!(after.entries, before.entries);
    Ok(())
}

#[test]
fn guarded_plans_require_staff_and_a_published_parent() -> TestResult {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let cms = Kraken::new(store.clone(), NetworkId::generate());
    cms.register_schema(Schema::new("message", 1, json!({"type":"string"})))?;
    let actor = AccountId::generate();
    let first = submit(&cms, actor, "first")?;
    let hub = Hub::new(cms.clone(), "dev", 8)?;
    assert!(
        hub.schedule_guarded(
            Rollout {
                generation: 1,
                ..plan()
            },
            first.digest,
            actor
        )
        .is_err()
    );
    cms.publish(first.draft, first.digest, actor)?;
    let canary = submit(&cms, actor, "canary")?;
    let request: ScheduleRollout = serde_json::from_value(json!({
        "environment":"dev", "candidate":canary.digest, "plan":plan(),
    }))?;
    let user = Actor {
        account: actor,
        agent: None,
        staff: false,
    };
    let denied = store.read(|tx| Ok(request.preview(tx, &cms, user).err().unwrap().code))?;
    assert_eq!(denied, ErrorCode::Forbidden);
    let staff = Actor {
        staff: true,
        ..user
    };
    store.read(|tx| {
        let plan = request.preview(tx, &cms, staff)?;
        let times = &plan.impact.warnings[0];
        assert!(times.contains("30 minutes") && times.contains("30 seconds"));
        assert!(times.contains("withdrawn"));
        Ok(())
    })?;
    assert!(hub.rollout()?.is_none());
    store.write(|tx| {
        request.preview(tx, &cms, staff)?.commit_audited(
            tx,
            &cms,
            "kraken.rollout.schedule",
            Attribution::account(actor),
        )?;
        Ok(())
    })?;
    assert_eq!(hub.rollout()?.unwrap().plan, plan());
    let audit = cms.mutation_history(1, None)?.items.remove(0);
    assert_eq!(audit.actor, Subject::Account(actor));
    assert_ne!(audit.before, audit.after);
    let inspect: GetRollout = serde_json::from_value(json!({"environment":"dev"}))?;
    let state = store.read(|tx| Ok(json!(inspect.query(tx, &cms, None)?)))?;
    assert_eq!(state["candidate"], json!(canary.digest));
    assert_eq!(state["rejections"], 0);
    assert!(store.read(|tx| Ok(inspect.query(tx, &cms, Some(&grant("regular"))).is_err()))?);
    hub.finish_rollout(2)?;
    assert!(hub.rollout()?.is_none());
    Ok(())
}

#[tokio::test]
async fn damaged_baseline_halts_delivery_without_committing_unverified_bytes() -> TestResult {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let cms = Kraken::new(store.clone(), NetworkId::generate());
    cms.register_schema(Schema::new("message", 1, json!({"type":"string"})))?;
    let actor = AccountId::generate();
    let first = submit(&cms, actor, "first")?;
    let baseline = cms.publish(first.draft, first.digest, actor)?;
    let next = submit(&cms, actor, "second")?;
    let hub = Hub::new(cms.clone(), "dev", 8)?;
    hub.schedule_guarded(
        Rollout {
            reject_at: NonZeroU32::MIN,
            ..plan()
        },
        next.digest,
        actor,
    )?;
    let failed = cms.publish(next.draft, next.digest, actor)?;
    let (mut session, _) = connect(&hub, grant("canary").group("canary")).await?;
    let address = baseline.content.values().next().unwrap().digest.to_string();
    std::fs::write(
        dir.path()
            .join("blobs")
            .join(&address[..2])
            .join(&address[2..]),
        b"damaged",
    )?;
    session.receive(rejection("canary")).await?;
    let gate = hub.rollout()?.unwrap();
    assert!(gate.halted());
    assert_eq!(gate.recovery.unwrap().restored, None);
    assert_eq!(cms.environment("dev")?.active, Some(failed.release));
    assert!(hub.finish_rollout(2).is_err());
    assert!(
        cms.mutation_history(20, None)?
            .items
            .iter()
            .any(|entry| entry.action == "kraken.rollout.recovery_blocked")
    );
    Ok(())
}

#[tokio::test]
async fn a_submission_that_nobody_checked_reserves_no_rollout() -> TestResult {
    let bench = Bench::new()?;
    let old = submit(&bench.cms, bench.actor, "old")?;
    let host = bench.cms.clone().with_release_check(|_| Ok(None));
    let hub = Hub::new(host.clone(), "dev", 8)?;
    let refused = hub
        .schedule_guarded(plan(), old.digest, bench.actor)
        .unwrap_err();
    assert_eq!(refused.code, ErrorCode::Conflict);
    assert!(refused.message.contains("before the upgrade"), "{refused}");
    assert!(hub.rollout()?.is_none());
    // So another release still goes out.
    let next = submit(&host, bench.actor, "next")?;
    host.publish(next.draft, next.digest, bench.actor)?;
    Ok(())
}

/// One environment with a published baseline.
struct Bench {
    _dir: tempfile::TempDir,
    store: Store,
    network: NetworkId,
    cms: Kraken,
    hub: Hub,
    actor: AccountId,
}

impl Bench {
    fn new() -> TestResult<Self> {
        let dir = tempfile::tempdir()?;
        let store = Store::open(dir.path())?;
        let network = NetworkId::generate();
        let cms = Kraken::new(store.clone(), network);
        cms.register_schema(Schema::new("message", 1, json!({"type":"string"})))?;
        let hub = Hub::new(cms.clone(), "dev", 8)?;
        let bench = Self {
            _dir: dir,
            store,
            network,
            cms,
            hub,
            actor: AccountId::generate(),
        };
        bench.publish("baseline")?;
        Ok(bench)
    }

    fn generation(&self) -> TestResult<u64> {
        Ok(self.cms.environment("dev")?.generation)
    }

    fn publish(&self, value: &str) -> TestResult {
        let next = submit(&self.cms, self.actor, value)?;
        self.cms.publish(next.draft, next.digest, self.actor)?;
        Ok(())
    }

    /// Submit a candidate and schedule a gate for its generation.
    fn guard(&self, value: &str, start_at: Option<Timestamp>) -> TestResult<Candidate> {
        let next = submit(&self.cms, self.actor, value)?;
        let plan = Rollout {
            generation: self.generation()? + 1,
            start_at,
            reject_at: NonZeroU32::new(3).unwrap(),
            ..plan()
        };
        self.hub.schedule_guarded(plan, next.digest, self.actor)?;
        Ok(next)
    }

    fn guarded(&self, value: &str) -> TestResult<u64> {
        let next = self.guard(value, None)?;
        let release = self.cms.publish(next.draft, next.digest, self.actor)?;
        Ok(release.generation)
    }

    fn state(&self) -> TestResult<serde_json::Value> {
        let inspect: GetRollout = serde_json::from_value(json!({"environment":"dev"}))?;
        Ok(self
            .store
            .read(|tx| Ok(json!(inspect.query(tx, &self.cms, None)?)))?)
    }

    /// Edit the stored gate the way an older version left it.
    fn edit_gate(&self, edit: impl FnOnce(&mut serde_json::Value)) -> TestResult {
        const POLICY: Table<(NetworkId, String), serde_json::Value> =
            Table::new("kraken.distribution", 1);
        let scope = (self.network, "dev".to_owned());
        self.store.write(|tx| {
            let mut row = tx.get(POLICY, &scope)?.unwrap().value;
            edit(&mut row);
            tx.put(POLICY, &scope, &row, None)?;
            Ok(())
        })?;
        Ok(())
    }

    /// One pass at this controller uptime, with an ordinary wall clock.
    fn pass(&self, controller: &mut Controller, minutes: u64) -> TestResult<Vec<Settled>> {
        self.pass_at(controller, minutes, Timestamp::now())
    }

    fn pass_at(
        &self,
        controller: &mut Controller,
        minutes: u64,
        now: Timestamp,
    ) -> TestResult<Vec<Settled>> {
        let uptime = Duration::from_secs(minutes * 60);
        controller
            .pass(&self.store, uptime, now)?
            .into_iter()
            .map(|(_, environment, end)| -> TestResult<Settled> {
                assert_eq!(environment, "dev");
                Ok(end?)
            })
            .collect()
    }
}

fn hours(hours: u64) -> Timestamp {
    Timestamp::now()
        .checked_add(Duration::from_secs(hours * 60 * 60))
        .unwrap()
}

fn activation(name: &str, view: &Snapshot) -> ClientMessage {
    ClientMessage::Ack(Acknowledgement::new(
        name,
        view.cursor.generation,
        Phase::Activated,
    ))
}

#[tokio::test]
async fn a_gate_that_nobody_decides_about_ends_and_never_blocks_the_next_release() -> TestResult {
    let bench = Bench::new()?;
    let mut controller = Controller::new();
    let generation = bench.guarded("second")?;
    let blocked = submit(&bench.cms, bench.actor, "blocked")?;
    let error = bench
        .cms
        .publish(blocked.draft, blocked.digest, bench.actor)
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);
    assert!(bench.pass(&mut controller, 0)?.is_empty());
    let state = bench.state()?;
    assert_eq!(state["completion"], "no_consumer");
    assert!(state["completes_at"].is_string());

    // Nobody has ever followed this environment, so nobody tried the release.
    let ended = bench.pass(&mut controller, 1)?;
    assert_eq!(ended.len(), 1);
    assert_eq!(ended[0].reason, SettleReason::NoConsumer);
    assert_eq!(ended[0].generation, generation);
    let head = bench.cms.active_release("dev")?.unwrap();
    assert_eq!(ended[0].restored, Some(head.release));
    assert_eq!(head.generation, generation + 1);
    assert!(bench.hub.rollout()?.is_none());
    assert_eq!(bench.state()?["completed"]["reason"], "no_consumer");
    bench.publish("third")?;
    let evidence = bench.cms.mutation_history(100, None)?;
    let settled = evidence
        .items
        .iter()
        .filter(|row| row.action == "kraken.rollout.settle" && row.actor == Subject::System);
    assert_eq!(settled.count(), 1);
    Ok(())
}

#[tokio::test]
async fn a_release_that_every_canary_rejects_never_reaches_the_others() -> TestResult {
    let bench = Bench::new()?;
    let baseline = bench.cms.active_release("dev")?.unwrap();
    let (mut regular, before) = connect(&bench.hub, grant("regular")).await?;
    let mut controller = Controller::new();
    bench.guarded("broken")?;
    // Two canaries exist, and the threshold of three is never reached.
    let (mut a, _) = connect(&bench.hub, grant("a").group("canary")).await?;
    let (mut b, _) = connect(&bench.hub, grant("b").group("canary")).await?;
    a.receive(rejection("a")).await?;
    b.receive(rejection("b")).await?;
    assert!(!bench.hub.rollout()?.unwrap().halted());
    assert!(bench.pass(&mut controller, 0)?.is_empty());
    assert!(bench.pass(&mut controller, 29)?.is_empty());
    let ended = bench.pass(&mut controller, 30)?;
    assert_eq!(ended[0].reason, SettleReason::Rejected);
    let head = bench.cms.active_release("dev")?.unwrap();
    assert_eq!(ended[0].restored, Some(head.release));
    assert_eq!(head.digest, baseline.digest);
    let audit = bench.cms.release_audit(head.release)?;
    assert!(audit.guard_recovery);
    assert_eq!(audit.automatic_rejections, Some(2));
    // The others skip the rejected generation.
    let after = loop {
        match timeout(Duration::from_secs(5), regular.next()).await?? {
            ServerMessage::Snapshot(view) => break view,
            ServerMessage::Reset(_) => {}
            other => return Err(format!("the rejected release was delivered: {other:?}").into()),
        }
    };
    assert_eq!(after.release, Some(head.release));
    assert_eq!(after.entries, before.entries);
    bench.publish("replacement")?;
    Ok(())
}

#[tokio::test]
async fn time_without_a_running_controller_never_ends_a_gate() -> TestResult {
    let bench = Bench::new()?;
    let (_canary, _) = connect(&bench.hub, grant("canary").group("canary")).await?;
    let mut controller = Controller::new();
    let generation = bench.guarded("second")?;
    assert!(bench.pass(&mut controller, 0)?.is_empty());

    // The host stops for an hour. The next controller counts from its start.
    let mut controller = Controller::new();
    let later = hours(1);
    assert!(bench.pass_at(&mut controller, 0, later)?.is_empty());
    assert!(bench.pass_at(&mut controller, 29, later)?.is_empty());
    // A clock that jumps ahead by a year does not count either.
    assert!(
        bench
            .pass_at(&mut controller, 29, hours(365 * 24))?
            .is_empty()
    );
    assert_eq!(bench.generation()?, generation);
    let ended = bench.pass_at(&mut controller, 30, later)?;
    assert_eq!(ended[0].reason, SettleReason::NotTried);
    assert_eq!(bench.generation()?, generation + 1);
    Ok(())
}

#[tokio::test]
async fn one_activation_without_a_rejection_widens_the_release() -> TestResult {
    let bench = Bench::new()?;
    let mut controller = Controller::new();
    let (mut regular, _) = connect(&bench.hub, grant("regular")).await?;
    let generation = bench.guarded("second")?;
    let (mut canary, view) = connect(&bench.hub, grant("canary").group("canary")).await?;
    assert_eq!(view.cursor.generation, generation);
    canary.receive(activation("canary", &view)).await?;
    assert!(bench.pass(&mut controller, 0)?.is_empty());
    assert_eq!(bench.state()?["completion"], "accepted");
    let ended = bench.pass(&mut controller, 30)?;
    assert_eq!(ended[0].reason, SettleReason::Accepted);
    assert_eq!(ended[0].restored, None);
    assert!(bench.hub.rollout()?.is_none());
    assert_eq!(bench.generation()?, generation);
    let message = timeout(Duration::from_secs(5), regular.next()).await??;
    assert!(!matches!(message, ServerMessage::Reset(_)), "{message:?}");
    assert_eq!(bench.hub.status("regular")?.unwrap().desired, generation);
    Ok(())
}

#[tokio::test]
async fn an_expired_guard_still_protects_its_own_candidate() -> TestResult {
    let bench = Bench::new()?;
    let mut controller = Controller::new();
    let next = bench.guard("friday", None)?;
    let publish = |drop_guard: bool| -> TestResult<Publish> {
        let mut input = json!({"draft_id": next.draft, "candidate": next.digest});
        if drop_guard {
            input["drop_guard"] = json!(true);
        }
        Ok(serde_json::from_value(input)?)
    };
    let staff = Actor {
        account: bench.actor,
        agent: None,
        staff: true,
    };
    // An open gate cannot be dropped in passing.
    let refused = |input: Publish| -> TestResult<ApiError> {
        Ok(bench.store.read(|tx| {
            Ok(input
                .preview(tx, &bench.cms, staff)
                .err()
                .expect("publication accepted"))
        })?)
    };
    assert_eq!(refused(publish(true)?)?.code, ErrorCode::InvalidInput);
    assert!(bench.pass_at(&mut controller, 0, hours(23))?.is_empty());
    let ended = bench.pass_at(&mut controller, 0, hours(25))?;
    assert_eq!(ended[0].reason, SettleReason::NotPublished);
    assert_eq!(bench.state()?["expired"], json!([next.draft]));
    let error = refused(publish(false)?)?;
    assert_eq!(error.code, ErrorCode::Conflict);
    assert!(error.message.contains("drop_guard"), "{error:?}");
    assert!(
        bench
            .cms
            .publish(next.draft, next.digest, bench.actor)
            .is_err()
    );

    // A new gate restores the protection, and cancelling it is a decision.
    let head = bench.generation()?;
    let plan = Rollout {
        generation: head + 1,
        ..plan()
    };
    bench.hub.schedule_guarded(plan, next.digest, bench.actor)?;
    assert_eq!(bench.state()?["expired"], json!([]));
    assert_eq!(
        bench.pass_at(&mut controller, 0, hours(25))?[0].reason,
        SettleReason::NotPublished
    );

    // The explicit decision is visible in the plan and then publishes.
    let input = publish(true)?;
    bench.store.write(|tx| {
        let prepared = input.preview(tx, &bench.cms, staff)?;
        assert!(
            prepared
                .impact
                .warnings
                .iter()
                .any(|text| text.contains("without a canary"))
        );
        prepared.commit_audited(
            tx,
            &bench.cms,
            "kraken.release.publish",
            Attribution::account(bench.actor),
        )?;
        Ok(())
    })?;
    assert_eq!(bench.generation()?, head + 1);
    assert_eq!(bench.state()?["expired"], json!([]));
    Ok(())
}

#[tokio::test]
async fn an_expired_guard_follows_its_draft_past_other_releases() -> TestResult {
    let bench = Bench::new()?;
    let mut controller = Controller::new();
    // Delivery two days from now still allows only one day to publish.
    let friday = bench.guard("friday", Some(hours(48)))?;
    let other = submit(&bench.cms, bench.actor, "other")?;
    assert!(bench.pass_at(&mut controller, 0, hours(23))?.is_empty());
    assert_eq!(
        bench.pass_at(&mut controller, 0, hours(25))?[0].reason,
        SettleReason::NotPublished
    );
    // The expired gate no longer stops anyone else.
    bench.cms.publish(other.draft, other.digest, bench.actor)?;

    // The first candidate is stale now. A new submission gets a new digest.
    let resubmit = || -> TestResult<Candidate> {
        let draft = bench.cms.draft(friday.draft)?;
        Ok(bench.cms.submit_draft(draft.id, draft.edit_version)?)
    };
    let monday = resubmit()?;
    assert_ne!(monday.digest, friday.digest);
    let refused = bench
        .cms
        .publish(monday.draft, monday.digest, bench.actor)
        .unwrap_err();
    assert_eq!(refused.code, ErrorCode::Conflict);
    assert!(refused.message.contains("drop_guard"), "{refused:?}");

    let staff = Actor {
        account: bench.actor,
        agent: None,
        staff: true,
    };
    let dropped: Publish = serde_json::from_value(json!({
        "draft_id": monday.draft, "candidate": monday.digest, "drop_guard": true
    }))?;
    bench.store.read(|tx| {
        let plan = dropped.preview(tx, &bench.cms, staff)?;
        assert!(!plan.impact.warnings.is_empty());
        Ok(())
    })?;

    // A new gate protects the new submission.
    let plan = Rollout {
        generation: bench.generation()? + 1,
        ..plan()
    };
    bench
        .hub
        .schedule_guarded(plan, monday.digest, bench.actor)?;
    bench
        .cms
        .publish(monday.draft, monday.digest, bench.actor)?;
    assert!(bench.hub.rollout()?.is_some());
    assert_eq!(bench.state()?["expired"], json!([]));
    Ok(())
}

#[tokio::test]
async fn discarding_a_draft_ends_its_expired_guard() -> TestResult {
    let bench = Bench::new()?;
    let next = bench.guard("friday", None)?;
    bench.pass_at(&mut Controller::new(), 0, hours(25))?;
    assert_eq!(bench.state()?["expired"], json!([next.draft]));
    // An archive has no guards, so it must not carry this draft.
    let refused = bench.cms.export_history().err().unwrap();
    assert_eq!(refused.code, ErrorCode::Conflict);
    assert!(refused.message.contains(&next.draft.to_string()));
    let version = bench.cms.draft(next.draft)?.edit_version;
    let discard: DiscardDraft =
        serde_json::from_value(json!({"draft_id": next.draft, "expected": version}))?;
    let staff = Actor {
        account: bench.actor,
        agent: None,
        staff: true,
    };
    bench.store.write(|tx| {
        discard.preview(tx, &bench.cms, staff)?.commit_audited(
            tx,
            &bench.cms,
            "kraken.draft.discard",
            Attribution::account(bench.actor),
        )?;
        Ok(())
    })?;
    assert_eq!(bench.state()?["expired"], json!([]));
    bench.cms.export_history()?;
    Ok(())
}

#[tokio::test]
async fn a_gate_without_a_date_counts_from_the_first_pass() -> TestResult {
    let bench = Bench::new()?;
    let mut controller = Controller::new();
    let next = bench.guard("second", None)?;
    bench.edit_gate(|row| {
        let recovery = row["rollout"]["recovery"].as_object_mut().unwrap();
        assert!(recovery.remove("authorized_at").is_some());
    })?;
    assert!(bench.state()?["completes_at"].is_null());
    assert!(bench.pass(&mut controller, 0)?.is_empty());
    assert!(bench.state()?["completes_at"].is_string());
    assert!(bench.pass(&mut controller, 1)?.is_empty());
    let gate = bench.hub.rollout()?.unwrap();
    assert_eq!(gate.recovery.unwrap().candidate, next.digest);
    assert_eq!(
        bench.pass_at(&mut controller, 1, hours(25))?[0].reason,
        SettleReason::NotPublished
    );
    Ok(())
}

#[tokio::test]
async fn an_old_gate_ends_although_its_candidate_was_collected() -> TestResult {
    const CANDIDATES: Table<(NetworkId, BlobId), serde_json::Value> =
        Table::new("kraken.candidates", 1);
    for collected in [false, true] {
        let bench = Bench::new()?;
        let next = bench.guard("second", None)?;
        // Gates from an earlier version do not name their draft.
        bench.edit_gate(|row| {
            let recovery = row["rollout"]["recovery"].as_object_mut().unwrap();
            assert!(recovery.remove("draft").is_some());
        })?;
        if collected {
            let key = (bench.network, next.digest);
            bench.store.write(|tx| {
                assert!(tx.get(CANDIDATES, &key)?.is_some());
                tx.delete(CANDIDATES, &key, None)?;
                Ok(())
            })?;
        }
        let ended = bench.pass_at(&mut Controller::new(), 0, hours(25))?;
        assert_eq!(ended[0].reason, SettleReason::NotPublished);
        let expired = if collected {
            json!([])
        } else {
            json!([next.draft])
        };
        assert_eq!(bench.state()?["expired"], expired);
        bench.publish("third")?;
    }
    Ok(())
}

#[tokio::test]
async fn a_manual_replacement_keeps_a_halted_trial_withdrawn() -> TestResult {
    let bench = Bench::new()?;
    bench.hub.schedule(Rollout {
        reject_at: NonZeroU32::MIN,
        ..plan()
    })?;
    bench.publish("failed")?;
    let failed = bench.cms.active_release("dev")?.unwrap().release;
    let (mut probe, _) = connect(&bench.hub, grant("probe").group("canary")).await?;
    probe.receive(rejection("probe")).await?;
    let trial = |id| bench.store.read(|tx| Ok(bench.cms.release_trial(tx, id)?));
    assert_eq!(trial(failed)?, ReleaseTrial::Withdrawn);
    bench.publish("replacement")?;
    let replacement = bench.cms.active_release("dev")?.unwrap().release;
    bench.hub.finish_rollout(2)?;
    assert_eq!(trial(failed)?, ReleaseTrial::Withdrawn);
    assert_eq!(trial(replacement)?, ReleaseTrial::Available);
    let audit = bench.cms.release_audit(replacement)?;
    assert!(audit.replaced_halted && !audit.guard_recovery);
    Ok(())
}

#[tokio::test]
async fn a_mistyped_start_can_be_cancelled_after_the_publication() -> TestResult {
    let bench = Bench::new()?;
    let baseline = bench.cms.active_release("dev")?.unwrap();
    let error = bench.guard("far", Some(hours(31 * 24))).err().unwrap();
    assert!(error.to_string().contains("30 days"), "{error}");

    // An older version stored the year 2062.
    let next = bench.guard("event", Some(hours(24)))?;
    let far: Timestamp = "2062-12-24T18:00:00Z".parse()?;
    bench.edit_gate(|row| row["rollout"]["plan"]["start_at"] = json!(far))?;
    let release = bench.cms.publish(next.draft, next.digest, bench.actor)?;
    let (_canary, view) = connect(&bench.hub, grant("canary").group("canary")).await?;
    assert_eq!(view.release, Some(baseline.release));
    assert!(bench.publish("blocked").is_err());

    let finish: FinishRollout = serde_json::from_value(json!({
        "environment": "dev", "generation": release.generation, "effect": "withdraw"
    }))?;
    // Without the intent a release before its start stays.
    assert!(bench.hub.finish_rollout(release.generation).is_err());
    // Another person cancels than the one who scheduled.
    let canceller = AccountId::generate();
    let staff = Actor {
        account: canceller,
        agent: None,
        staff: true,
    };
    let state = bench.store.write(|tx| {
        let prepared = finish.preview(tx, &bench.cms, staff)?;
        assert!(prepared.impact.warnings[0].contains("withdraws"));
        Ok(json!(prepared.commit_audited(
            tx,
            &bench.cms,
            "kraken.rollout.finish",
            Attribution::account(canceller),
        )?))
    })?;
    let head = bench.cms.active_release("dev")?.unwrap();
    assert_eq!(head.digest, baseline.digest);
    let audit = bench.cms.release_audit(head.release)?;
    assert_eq!(audit.publisher, canceller);
    assert!(audit.guard_recovery);
    assert_eq!(audit.automatic_rejections, None);
    assert_eq!(state["completed"]["reason"], "cancelled");
    assert_eq!(state["completed"]["restored"], json!(head.release));
    assert_eq!(state["generation"], release.generation + 1);
    let trial = |id| bench.store.read(|tx| Ok(bench.cms.release_trial(tx, id)?));
    assert_eq!(trial(release.release)?, ReleaseTrial::Withdrawn);

    // Nothing blocks a restore or another publication any more.
    let restore = bench.cms.rollback(baseline.release, bench.actor)?;
    let candidate = bench.cms.submit_draft(restore.id, restore.edit_version)?;
    bench
        .cms
        .publish(restore.id, candidate.digest, bench.actor)?;
    assert_eq!(trial(head.release)?, ReleaseTrial::Available);
    bench.publish("next")
}
