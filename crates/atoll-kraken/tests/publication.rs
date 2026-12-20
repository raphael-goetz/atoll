//! Exercise the full publication transaction and durable replay against redb.

use std::{sync::Barrier, thread, time::Duration};

use atoll_kraken::{Candidate, DraftEdit, DraftStatus, Kraken, ReleaseAudit, Schema};
use atoll_store::{Event, EventStream, ReadTransaction, Storage, Store, Table};
use atoll_types::{AccountId, ErrorCode, NetworkId, ReleaseId};
use serde_json::json;
use tokio::time::timeout;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn submit(cms: &Kraken, name: &str, author: AccountId) -> TestResult<Candidate> {
    let entry = cms.create(format!("hub:{name}").parse()?, "card", 1, json!(name))?;
    let draft = cms.create_draft("dev", name, author)?;
    let draft = cms.save_draft(
        draft.id,
        draft.edit_version,
        &[DraftEdit::Pin(entry.reference())],
    )?;
    Ok(cms.submit_draft(draft.id, draft.edit_version)?)
}

// Close the last writer and drain the log to EOF so assertions about absent
// or duplicate events do not depend on sleeps or a quiet period.
async fn publications(store: Store) -> TestResult<Vec<Event>> {
    let mut stream = store.subscribe_from(0);
    drop(store);
    let mut published = Vec::new();
    while let Some(event) = timeout(Duration::from_secs(10), stream.recv()).await?? {
        if event.topic == "kraken.release.published" {
            published.push(event);
        }
    }
    Ok(published)
}

#[tokio::test]
async fn one_winner_per_generation_and_one_durable_event_even_on_retry() -> TestResult {
    let dir = tempfile::tempdir()?;
    let network = NetworkId::generate();
    let cms = Kraken::new(Store::open(dir.path())?, network);
    cms.register_schema(Schema::new("card", 1, json!({"type":"string"})))?;
    let author = AccountId::generate();
    let publisher = AccountId::generate();
    let first = submit(&cms, "first", author)?;
    let second = submit(&cms, "second", author)?;
    assert_eq!(first.manifest.generation, 1);
    assert_eq!(second.manifest.generation, 1);

    // Both candidates have already been built from generation zero. The loser
    // must submit a new candidate even though the drafts touch disjoint IDs.
    let start = Barrier::new(2);
    let results = thread::scope(|scope| {
        let workers = [&first, &second].map(|candidate| {
            let start = &start;
            let cms = &cms;
            scope.spawn(move || {
                start.wait();
                cms.publish(candidate.draft, candidate.digest, publisher)
            })
        });
        workers.map(|worker| worker.join().unwrap())
    });
    let (winner, loser, release, error) = match results {
        [Ok(release), Err(error)] => (first, second, release, error),
        [Err(error), Ok(release)] => (second, first, release, error),
        _ => panic!("expected exactly one committed publication"),
    };
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(release, winner.manifest);
    drop(cms);

    let store = Store::open(dir.path())?;
    let cms = Kraken::new(store.clone(), network);
    assert_eq!(
        cms.publish(winner.draft, winner.digest, publisher)?,
        release
    );
    assert_eq!(cms.active_release("dev")?.as_ref(), Some(&release));
    assert_eq!(cms.environment("dev")?.generation, 1);
    let history = cms.release_history("dev", 10, None)?;
    assert_eq!(history.items.as_slice(), std::slice::from_ref(&release));
    assert_eq!(history.next_cursor, None);
    assert_eq!(
        cms.release(loser.manifest.release).unwrap_err().code,
        ErrorCode::NotFound
    );
    assert_eq!(
        cms.release_audit(loser.manifest.release).unwrap_err().code,
        ErrorCode::NotFound
    );
    let audit = cms.release_audit(release.release)?;
    assert_eq!(audit.network, network);
    assert_eq!(audit.release, release.release);
    assert_eq!(audit.environment, "dev");
    assert_eq!(audit.generation, 1);
    assert_eq!(audit.author, author);
    assert_eq!(audit.publisher, publisher);
    assert_eq!(audit.draft, winner.draft);
    assert_eq!(audit.candidate, winner.digest);
    drop(cms);

    let events = publications(store).await?;
    assert_eq!(events.len(), 1);
    let payload = &events[0].payload;
    assert_eq!(payload["network"], json!(network));
    assert_eq!(payload["environment"], "dev");
    assert_eq!(payload["generation"], 1);
    assert_eq!(payload["release"], json!(release.release));
    assert_eq!(payload["digest"], json!(release.digest));
    Ok(())
}

#[tokio::test]
async fn failing_final_audit_insert_rolls_back_release_head_and_outbox() -> TestResult {
    let dir = tempfile::tempdir()?;
    let network = NetworkId::generate();
    let store = Store::open(dir.path())?;
    let cms = Kraken::new(store.clone(), network);
    cms.register_schema(Schema::new("card", 1, json!({"type":"string"})))?;
    let author = AccountId::generate();
    let candidate = submit(&cms, "card", author)?;
    let release = candidate.manifest.release;
    let before = cms.environment("dev")?;

    // A newer table schema rejects the last insert after the release, head,
    // draft receipt and delivery event have all been staged.
    let incompatible: Table<(NetworkId, ReleaseId), ReleaseAudit> =
        Table::new("kraken.release_audit", 2);
    store.migrate(incompatible, &[])?;
    let error = cms
        .publish(candidate.draft, candidate.digest, author)
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Internal);
    drop(cms);
    drop(store);

    let store = Store::open(dir.path())?;
    let cms = Kraken::new(store.clone(), network);
    assert_eq!(cms.environment("dev")?, before);
    assert_eq!(cms.draft(candidate.draft)?.status, DraftStatus::Approved);
    assert_eq!(cms.active_release("dev")?, None);
    assert!(cms.release_history("dev", 10, None)?.items.is_empty());
    assert_eq!(cms.release(release).unwrap_err().code, ErrorCode::NotFound);
    assert!(
        store
            .read(|tx| tx.get(incompatible, &(network, release)))?
            .is_none()
    );
    drop(cms);
    assert!(publications(store).await?.is_empty());
    Ok(())
}
