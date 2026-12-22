//! Distribution over the committed release log, independent of socket framing.

use std::{num::NonZeroU32, time::Duration};

use atoll_kraken::{
    DraftEdit, Kraken, ReleaseManifest, Schema,
    distribution::{
        Acknowledgement, ClientMessage, ConsumerKind, Grant, Hub, Phase, ResetReason, Rollout,
        ServerMessage, Snapshot, Subscription,
    },
};
use atoll_store::Store;
use atoll_types::{AccountId, ApiError, ErrorCode, NetworkId, Timestamp};
use serde_json::json;
use tokio::time::timeout;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

fn setup() -> TestResult<(tempfile::TempDir, Kraken)> {
    let dir = tempfile::tempdir()?;
    let cms = Kraken::new(Store::open(dir.path())?, NetworkId::generate());
    for name in ["message", "score"] {
        cms.register_schema(Schema::new(name, 1, json!({"type": "integer"})))?;
    }
    Ok((dir, cms))
}

fn publish(cms: &Kraken, n: u64, schema: &str) -> TestResult<ReleaseManifest> {
    let item = cms.create(format!("hub:entry/{n}").parse()?, schema, 1, json!(n))?;
    let author = AccountId::generate();
    let draft = cms.create_draft("dev", "distribute", author)?;
    let draft = cms.save_draft(
        draft.id,
        draft.edit_version,
        &[DraftEdit::Pin(item.reference())],
    )?;
    let candidate = cms.submit_draft(draft.id, draft.edit_version)?;
    Ok(cms.publish(draft.id, candidate.digest, author)?)
}

async fn connect(hub: &Hub, grant: Grant) -> TestResult<Subscription> {
    let hello = grant.hello();
    Ok(hub.subscribe(grant, hello).await?)
}

async fn snapshot(sub: &mut Subscription) -> TestResult<Snapshot> {
    let ServerMessage::Snapshot(snapshot) = timeout(Duration::from_secs(5), sub.next()).await??
    else {
        return Err("expected snapshot".into());
    };
    snapshot.verify()?;
    Ok(snapshot)
}

async fn advance(sub: &mut Subscription, before: &Snapshot) -> TestResult<Snapshot> {
    let ServerMessage::Change(change) = timeout(Duration::from_secs(5), sub.next()).await?? else {
        return Err("expected ordered change".into());
    };
    Ok(change.apply(before)?)
}

#[tokio::test]
async fn concurrent_subscriptions_reconstruct_the_authorized_release_log() -> TestResult {
    let (_dir, cms) = setup()?;
    let hub = Hub::new(cms.clone(), "dev", 8)?;
    publish(&cms, 1, "message")?;
    let proxy = Grant::new("edge", ConsumerKind::Proxy, "dev").allow_schema("message");
    let server = |name| {
        Grant::new(name, ConsumerKind::Server, "dev")
            .allow_schema("message")
            .allow_schema("score")
    };
    let publisher = cms.clone();
    let (a, b, c, writer) = tokio::join!(
        connect(&hub, proxy),
        connect(&hub, server("one")),
        connect(&hub, server("two")),
        tokio::task::spawn_blocking(move || publish(&publisher, 2, "message")),
    );
    writer??;
    // Do not poll the new connections until several more commits have landed.
    publish(&cms, 3, "score")?;
    publish(&cms, 4, "message")?;
    let mut log = cms.release_history("dev", 8, None)?.items;
    log.reverse();
    for (index, mut sub) in [a?, b?, c?].into_iter().enumerate() {
        let mut state = snapshot(&mut sub).await?;
        assert!((1..=2).contains(&state.cursor.generation));
        for release in &log[state.cursor.generation as usize - 1..] {
            if state.cursor.generation != release.generation {
                let ServerMessage::Change(delta) =
                    timeout(Duration::from_secs(5), sub.next()).await??
                else {
                    return Err("expected consecutive generation".into());
                };
                if index == 0 && release.generation == 3 {
                    assert!(delta.upsert.is_empty() && delta.removed.is_empty());
                    assert!(delta.artifacts.is_none() && delta.compatibility.is_none());
                    assert!(!serde_json::to_string(&delta)?.contains("score"));
                }
                state = delta.apply(&state)?;
            }
            assert_eq!(state.release, Some(release.release));
            assert_eq!(state.cursor.generation, release.generation);
            let visible = release
                .content
                .values()
                .filter(|row| index != 0 || row.schema == "message");
            assert_eq!(visible.clone().count(), state.entries.len());
            for row in visible {
                assert_eq!(state.entries[&row.id].digest, row.digest);
                assert_eq!(state.entries[&row.id].reference(), row.reference());
            }
        }
    }
    Ok(())
}

#[tokio::test]
async fn a_stalled_subscriber_resets_without_delaying_a_peer() -> TestResult {
    let (_dir, cms) = setup()?;
    let hub = Hub::new(cms.clone(), "dev", 2)?;
    let grant = |name| Grant::new(name, ConsumerKind::Server, "dev").allow_schema("message");
    let mut slow = connect(&hub, grant("slow")).await?;
    let mut fast = connect(&hub, grant("fast")).await?;
    assert_eq!(snapshot(&mut slow).await?.cursor.generation, 0);
    let mut state = snapshot(&mut fast).await?;
    for n in 1..=5 {
        let head = publish(&cms, n, "message")?;
        state = advance(&mut fast, &state).await?;
        assert_eq!(state.release, Some(head.release));
    }
    assert_eq!(
        slow.next().await?,
        ServerMessage::Reset(ResetReason::SlowConsumer)
    );
    let recovered = snapshot(&mut slow).await?;
    assert_eq!(recovered.entries, state.entries);
    assert_eq!(recovered.release, state.release);
    publish(&cms, 6, "message")?;
    assert_eq!(advance(&mut slow, &recovered).await?.cursor.generation, 6);
    Ok(())
}

#[tokio::test]
async fn scheduled_canary_halts_on_distinct_rejections_and_never_replays_past_failure() -> TestResult
{
    let (_dir, cms) = setup()?;
    let hub = Hub::new(cms.clone(), "dev", 8)?;
    let baseline = publish(&cms, 1, "message")?;
    let grant = |name| Grant::new(name, ConsumerKind::Server, "dev").allow_schema("message");
    let canary = |name| grant(name).group("canary");
    let mut untouched = connect(&hub, grant("regular")).await?;
    let mut first = connect(&hub, canary("alpha")).await?;
    let state = snapshot(&mut first).await?;
    let regular = snapshot(&mut untouched).await?;
    let start_at = Timestamp::now()
        .checked_add(Duration::from_millis(150))
        .unwrap();
    hub.schedule(Rollout {
        generation: 2,
        groups: ["canary".to_owned()].into(),
        start_at: Some(start_at),
        reject_at: NonZeroU32::new(2).unwrap(),
    })?;
    publish(&cms, 2, "score")?;
    assert_eq!(advance(&mut first, &state).await?.cursor.generation, 2);
    assert!(Timestamp::now() >= start_at);
    let rejection = |consumer| {
        ClientMessage::Ack(Acknowledgement::new(
            consumer,
            2,
            Phase::Rejected(ApiError::new(
                ErrorCode::InvalidInput,
                "unsupported score schema",
            )),
        ))
    };
    first.receive(rejection("alpha")).await?;
    first.receive(rejection("alpha")).await?;
    assert!(!hub.rollout()?.unwrap().halted());
    let mut second = connect(&hub, canary("beta")).await?;
    assert_eq!(snapshot(&mut second).await?.cursor.generation, 2);
    second.receive(rejection("beta")).await?;
    let hub = Hub::new(cms.clone(), "dev", 8)?;
    assert!(hub.rollout()?.unwrap().halted());
    assert!(hub.finish_rollout(2).is_err());
    let mut late = connect(&hub, canary("late")).await?;
    assert_eq!(snapshot(&mut late).await?.release, Some(baseline.release));
    assert_eq!(
        hub.status("regular")?.unwrap().desired,
        regular.cursor.generation
    );
    assert!(
        timeout(Duration::from_millis(50), untouched.next())
            .await
            .is_err()
    );
    let author = AccountId::generate();
    let recovery = cms.rollback(baseline.release, author)?;
    let candidate = cms.submit_draft(recovery.id, recovery.edit_version)?;
    let restored = cms.publish(recovery.id, candidate.digest, author)?;
    hub.finish_rollout(2)?;
    assert_eq!(
        untouched.next().await?,
        ServerMessage::Reset(ResetReason::Compacted)
    );
    let state = snapshot(&mut untouched).await?;
    assert_eq!(state.release, Some(restored.release));
    assert_eq!(state.entries, regular.entries);
    Ok(())
}
