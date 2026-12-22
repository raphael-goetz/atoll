//! Exercise guarded publication and recovery over real distribution sessions.
#![cfg(test)]

use std::{num::NonZeroU32, time::Duration};

use atoll_kraken::{
    Candidate, DraftEdit, Kraken, ReleaseKind, Schema,
    distribution::{
        Acknowledgement, ClientMessage, ConsumerKind, Grant, Hub, Phase, ResetReason, Rollout,
        ServerMessage, SettleReason, Snapshot, Subscription, settle_rollouts,
    },
    history::{Attribution, Reason, Subject},
    operations::{Actor, Change, GetRelease, GetRollout, Query, ScheduleRollout},
};
use atoll_store::{Storage, Store};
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
        request.preview(tx, &cms, staff)?;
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
async fn a_gate_that_nobody_decides_about_ends_and_never_blocks_the_next_release() -> TestResult {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let cms = Kraken::new(store.clone(), NetworkId::generate());
    cms.register_schema(Schema::new("message", 1, json!({"type":"string"})))?;
    let actor = AccountId::generate();
    let publish = |value: &str| -> TestResult {
        let next = submit(&cms, actor, value)?;
        cms.publish(next.draft, next.digest, actor)?;
        Ok(())
    };
    let after = |seconds: u64| Timestamp::now().checked_add(Duration::from_secs(seconds));
    let hub = Hub::new(cms.clone(), "dev", 8)?;
    publish("first")?;

    // Nobody has ever followed this environment.
    let next = submit(&cms, actor, "second")?;
    hub.schedule_guarded(plan(), next.digest, actor)?;
    cms.publish(next.draft, next.digest, actor)?;
    let blocked = submit(&cms, actor, "third")?;
    let error = cms
        .publish(blocked.draft, blocked.digest, actor)
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);
    assert!(settle_rollouts(&store, Timestamp::now())?.is_empty());
    let ended = settle_rollouts(&store, after(31).unwrap())?;
    assert_eq!(ended.len(), 1);
    assert_eq!(ended[0].1, "dev");
    assert_eq!(ended[0].2.reason, SettleReason::NoConsumer);
    assert_eq!(ended[0].2.generation, 2);
    assert!(hub.rollout()?.is_none());
    cms.publish(blocked.draft, blocked.digest, actor)?;

    // A consumer that stays silent gets a longer time, but not forever.
    let (_session, _) = connect(&hub, grant("canary").group("canary")).await?;
    let next = submit(&cms, actor, "fourth")?;
    let gate = |generation| Rollout {
        generation,
        ..plan()
    };
    hub.schedule_guarded(gate(4), next.digest, actor)?;
    cms.publish(next.draft, next.digest, actor)?;
    assert!(settle_rollouts(&store, after(31).unwrap())?.is_empty());
    let ended = settle_rollouts(&store, after(31 * 60).unwrap())?;
    assert_eq!(ended[0].2.reason, SettleReason::TimedOut);

    // An approved candidate that nobody publishes releases the environment.
    let next = submit(&cms, actor, "fifth")?;
    hub.schedule_guarded(gate(5), next.digest, actor)?;
    assert!(settle_rollouts(&store, after(31 * 60).unwrap())?.is_empty());
    let ended = settle_rollouts(&store, after(25 * 60 * 60).unwrap())?;
    assert_eq!(ended[0].2.reason, SettleReason::NotPublished);
    publish("sixth")?;
    let evidence = cms.mutation_history(100, None)?;
    let settled = evidence
        .items
        .iter()
        .filter(|row| row.action == "kraken.rollout.settle" && row.actor == Subject::System);
    assert_eq!(settled.count(), 3);
    Ok(())
}
