//! A guarded rollout must honor its recovery decision after attribution expires.
#![cfg(test)]

use std::{num::NonZeroU32, time::Duration};

use atoll_kraken::{
    Candidate, DraftEdit, Kraken, ReleaseKind, ReleaseManifest, Schema,
    distribution::{
        Acknowledgement, ClientMessage, ConsumerKind, Grant, Hub, Phase, Rollout, ServerMessage,
    },
    privacy::{discover, erase, export, preview, retain},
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

fn guarded(
    cms: &Kraken,
    author: AccountId,
    publisher: AccountId,
    authorizer: AccountId,
) -> TestResult<(Hub, ReleaseManifest, ReleaseManifest)> {
    cms.register_schema(Schema::new("message", 1, json!({"type":"string"})))?;
    let first = submit(cms, author, "baseline")?;
    let baseline = cms.publish(first.draft, first.digest, publisher)?;
    let next = submit(cms, author, "private-content")?;
    let hub = Hub::new(cms.clone(), "dev", 8)?;
    hub.schedule_guarded(
        Rollout {
            generation: 2,
            groups: ["private-wave".to_owned()].into(),
            start_at: None,
            reject_at: NonZeroU32::MIN,
        },
        next.digest,
        authorizer,
    )?;
    let canary = cms.publish(next.draft, next.digest, publisher)?;
    Ok((hub, baseline, canary))
}

#[tokio::test]
async fn rejection_after_erasure_cannot_restore_the_authorizer() -> TestResult {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let network = NetworkId::generate();
    let cms = Kraken::new(store.clone(), network);
    let author = AccountId::generate();
    let publisher = AccountId::generate();
    let authorizer = AccountId::generate();
    let (hub, baseline, canary) = guarded(&cms, author, publisher, authorizer)?;
    let grant = Grant::new("probe", ConsumerKind::Server, "dev")
        .allow_schema("message")
        .group("private-wave");
    let hello = grant.hello();
    let mut sub = hub.subscribe(grant, hello).await?;
    let ServerMessage::Snapshot(view) = timeout(Duration::from_secs(5), sub.next()).await?? else {
        return Err("expected canary snapshot".into());
    };
    assert_eq!(view.release, Some(canary.release));

    let cutoff: Timestamp = "2000-01-01T00:00:00Z".parse()?;
    assert!(store.read(|tx| discover(tx, authorizer))?);
    let roles = serde_json::to_string(&store.read(|tx| export(tx, authorizer, cutoff))?)?;
    assert!(roles.contains("\"rollout_authorizer\""));
    for marker in [
        "private-content",
        "private-wave",
        &author.to_string(),
        &publisher.to_string(),
        &authorizer.to_string(),
    ] {
        assert!(!roles.contains(marker));
    }

    // Keep the original subscription alive across erasure. Its rejection must
    // consult the current persisted guard, even though delivery predates it.
    assert!(store.write(|tx| erase(tx, authorizer))? > 0);
    assert_eq!(store.write(|tx| erase(tx, authorizer))?, 0);
    assert!(!store.read(|tx| discover(tx, authorizer))?);
    let replacement = hub.rollout()?.unwrap().recovery.unwrap().authorized_by;
    assert_ne!(replacement, authorizer);
    sub.receive(ClientMessage::Ack(Acknowledgement::new(
        "probe",
        2,
        Phase::Rejected(ApiError::new(ErrorCode::InvalidInput, "activation refused")),
    )))
    .await?;

    let restored = cms.active_release("dev")?.unwrap();
    assert_eq!(restored.generation, 3);
    assert_eq!(restored.parent, Some(canary.release));
    assert_eq!(restored.digest, baseline.digest);
    let recovery = hub.rollout()?.unwrap().recovery.unwrap();
    assert_eq!(recovery.restored, Some(restored.release));
    assert_eq!(recovery.authorized_by, replacement);
    let audit = cms.release_audit(restored.release)?;
    assert_eq!(audit.kind, ReleaseKind::Rollback(baseline.release));
    assert_eq!(audit.automatic_rejections, Some(1));
    assert_eq!(audit.publisher, replacement);
    assert_eq!(audit.author, replacement);
    assert_eq!(audit.content_author, author);
    assert_eq!(cms.release_audit(baseline.release)?.publisher, publisher);
    assert!(!store.read(|tx| discover(tx, authorizer))?);
    assert!(store.read(|tx| export(tx, authorizer, cutoff))?.is_empty());
    let archive = cms.export_history()?;
    archive.verify(network)?;
    assert!(!serde_json::to_string(&archive)?.contains(&authorizer.to_string()));
    Ok(())
}

#[test]
fn rollout_authorization_expires_at_the_inclusive_cutoff() -> TestResult {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let cms = Kraken::new(store.clone(), NetworkId::generate());
    let authorizer = AccountId::generate();
    let (hub, baseline, canary) = guarded(
        &cms,
        AccountId::generate(),
        AccountId::generate(),
        authorizer,
    )?;
    let original = hub.rollout()?.unwrap().recovery.unwrap();
    let at = original.authorized_at.unwrap();
    let before = at.checked_sub(Duration::from_secs(1)).unwrap();
    let roles = |cutoff| store.read(|tx| export(tx, authorizer, cutoff));
    assert!(serde_json::to_string(&roles(before)?)?.contains("\"rollout_authorizer\""));
    store.write(|tx| retain(tx, before))?;
    assert_eq!(hub.rollout()?.unwrap().recovery.unwrap(), original);
    assert!(!serde_json::to_string(&roles(at)?)?.contains("\"rollout_authorizer\""));
    let expected = store.read(|tx| preview(tx, at))?;
    assert!(expected > 0);
    assert_eq!(hub.rollout()?.unwrap().recovery.unwrap(), original);
    assert_eq!(store.write(|tx| retain(tx, at))?, expected);
    assert_eq!(store.write(|tx| retain(tx, at))?, 0);
    let retained = hub.rollout()?.unwrap().recovery.unwrap();
    assert_ne!(retained.authorized_by, authorizer);
    assert_eq!(retained.baseline, baseline.release);
    assert_eq!(retained.candidate, original.candidate);
    assert_eq!(cms.active_release("dev")?, Some(canary));
    // The schedule mutation can have a later timestamp than the guard.
    store.write(|tx| retain(tx, Timestamp::now()))?;
    assert!(!store.read(|tx| discover(tx, authorizer))?);
    Ok(())
}
