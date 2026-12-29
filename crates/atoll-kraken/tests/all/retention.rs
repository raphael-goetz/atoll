//! Exercise collection and offline recovery against real transaction and blob stores.

use std::{collections::BTreeMap, time::Duration};

use atoll_kraken::{
    BuildOutput, Compatibility, ContentRevision, DraftEdit, Kraken, ListFilter, ReleaseManifest,
    Schema,
    distribution::{
        Acknowledgement, ClientMessage, ConsumerKind, Grant, Hub, Phase, ServerMessage,
    },
    retention::{HistoryArchive, RetentionPolicy},
};
use atoll_store::{BlobId, Storage, Store, Table, WriteTransaction};
use atoll_types::{AccountId, ErrorCode, NetworkId};
use serde_json::json;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn fixture(dir: &tempfile::TempDir) -> TestResult<(Store, NetworkId, Kraken, ContentRevision)> {
    let store = Store::open(dir.path())?;
    let network = NetworkId::generate();
    let cms = Kraken::new(store.clone(), network);
    cms.register_schema(Schema::new("card", 1, json!({"type":"string"})))?;
    let card = cms.create("hub:card".parse()?, "card", 1, json!("first"))?;
    Ok((store, network, cms, card))
}

fn publish(
    store: &Store,
    cms: &Kraken,
    row: &ContentRevision,
    bytes: &[u8],
) -> TestResult<ReleaseManifest> {
    let author = AccountId::generate();
    let draft = cms.create_draft("dev", "cards", author)?;
    let draft = cms.save_draft(draft.id, 0, &[DraftEdit::Pin(row.reference())])?;
    let pack = store.blobs().put(bytes)?;
    let allocation = store.blobs().put(b"shared allocation")?;
    let candidate = cms.submit_with(draft.id, draft.edit_version, |_| {
        Ok(BuildOutput {
            artifacts: BTreeMap::from([("pack".into(), pack)]),
            compatibility: Compatibility {
                allocation: Some(allocation),
                ..Default::default()
            },
        })
    })?;
    Ok(cms.publish(draft.id, candidate.digest, author)?)
}

fn policy() -> RetentionPolicy {
    RetentionPolicy {
        keep_releases: 1,
        keep_revisions: 1,
        pinned: Default::default(),
    }
}

#[tokio::test]
async fn collection_protects_active_and_retired_ids_and_skips_holes_in_both_histories() -> TestResult
{
    let dir = tempfile::tempdir()?;
    let (store, _, cms, card) = fixture(&dir)?;
    let first = publish(&store, &cms, &card, b"active")?;
    let hub = Hub::new(cms.clone(), "dev", 10)?;
    let grant = Grant::new("reader", ConsumerKind::Server, "dev")
        .allow_schema("card")
        .allow_artifact("pack")
        .allow_allocation();
    let mut sub = hub.subscribe(grant.clone(), grant.hello()).await?;
    let slow = Grant::new("slow", ConsumerKind::Server, "dev").allow_schema("card");
    let mut waiting = hub.subscribe(slow.clone(), slow.hello()).await?;
    assert!(matches!(waiting.next().await?, ServerMessage::Snapshot(_)));
    let ServerMessage::Snapshot(snapshot) = sub.next().await? else {
        return Err("missing initial snapshot".into());
    };
    sub.receive(ClientMessage::Ack(Acknowledgement::new(
        "reader",
        1,
        Phase::Activated,
    )))
    .await?;
    let second = cms.update(card.id, 1, 1, json!("second"))?;
    let expired = publish(&store, &cms, &second, b"obsolete")?;
    let latest = cms.update(card.id, 2, 1, json!("last authored value"))?;
    let tombstone = cms.delete(card.id, latest.revision)?;
    let active = publish(&store, &cms, &tombstone, b"current")?;
    let prior_cursor = cms.release_history("dev", 1, None)?.next_cursor;
    let inspect = cms.plan_retention(&policy())?;
    assert_eq!(inspect.releases, [expired.release]);
    assert_eq!(inspect.revisions, [second.reference(), latest.reference()]);
    assert!(inspect.blobs.contains(&expired.artifacts["pack"]));
    assert!(inspect.blobs.contains(&second.digest));
    assert_eq!(cms.release(expired.release)?, expired);
    let mut pinned = policy();
    pinned.pinned.insert(expired.release);
    assert!(cms.plan_retention(&pinned)?.releases.is_empty());
    assert_eq!(
        cms.apply_retention(&pinned, inspect.digest)
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    );
    assert_eq!(cms.apply_retention(&policy(), inspect.digest)?, inspect);
    // A snapshot can skip collected generations between two unacknowledged
    // assignments. The next collection must still protect both endpoints.
    let mut reconnected = hub.subscribe(slow.clone(), slow.hello()).await?;
    assert!(matches!(
        reconnected.next().await?,
        ServerMessage::Snapshot(_)
    ));
    assert!(cms.plan_retention(&policy())?.releases.is_empty());
    assert_eq!(
        cms.release(expired.release).unwrap_err().code,
        ErrorCode::NotFound
    );
    assert_eq!(cms.release_audit(expired.release)?.generation, 2);
    assert!(
        cms.rollback(expired.release, AccountId::generate())
            .is_err()
    );
    let roots = cms.retained_blobs()?;
    // The test owns this quiescent store. Physical GC in a shared store
    // must combine roots from every domain before reclaiming bytes.
    assert_eq!(store.blobs().gc(&roots, Duration::ZERO)?, 2);
    assert_eq!(
        hub.artifact(
            &grant,
            &grant.hello(),
            snapshot.cursor,
            first.artifacts["pack"]
        )?,
        b"active"
    );
    assert_eq!(
        store.blobs().get(first.compatibility.allocation.unwrap())?,
        b"shared allocation"
    );
    assert_eq!(cms.get(card.id, None)?, Some(tombstone.clone()));
    assert_eq!(cms.get(card.id, Some(1))?, Some(card.clone()));
    assert!(cms.get(card.id, Some(2))?.is_none());
    assert_eq!(
        cms.update(card.id, 4, 1, json!("reuse")).unwrap_err().code,
        ErrorCode::Conflict
    );
    assert_eq!(
        cms.create(card.key.clone(), "card", 1, json!("reuse"))
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    );
    let page = cms.history(card.id, 1, None)?;
    assert_eq!(page.items[0].reference(), tombstone.reference());
    let next = cms.history(card.id, 1, page.next_cursor.as_ref())?;
    assert_eq!(next.items[0].reference(), card.reference());
    assert!(next.next_cursor.is_none());
    let page = cms.release_history("dev", 1, None)?;
    assert_eq!(page.items, [active]);
    let older = cms.release_history("dev", 1, page.next_cursor.as_ref())?;
    assert_eq!(older.items.as_slice(), std::slice::from_ref(&first));
    assert!(older.next_cursor.is_none());
    assert_eq!(cms.release_history("dev", 1, prior_cursor.as_ref())?, older);

    let author = AccountId::generate();
    let request = cms.rollback(first.release, author)?;
    let proposal = cms.submit_draft(request.id, 0)?;
    let restored = cms.publish(request.id, proposal.digest, author)?;
    assert_eq!(restored.generation, 4);
    assert_eq!(restored.digest, first.digest);
    assert_eq!(cms.get(card.id, None)?, Some(tombstone));
    Ok(())
}

#[test]
fn collection_keeps_the_review_diff_until_a_rebased_draft_is_resubmitted() -> TestResult {
    use atoll_kraken::operations::{DraftDiff, Query};

    let dir = tempfile::tempdir()?;
    let (store, _, cms, card) = fixture(&dir)?;
    let other = cms.create("hub:other".parse()?, "card", 1, json!("other"))?;
    let draft = cms.create_draft("dev", "Review", AccountId::generate())?;
    let draft = cms.save_draft(draft.id, 0, &[DraftEdit::Pin(other.reference())])?;
    let parent = publish(&store, &cms, &card, b"old")?;
    let submit = || cms.submit_with(draft.id, draft.edit_version, |_| Ok(BuildOutput::default()));
    assert_eq!(submit()?.manifest.parent, Some(parent.release));
    let query: DraftDiff = serde_json::from_value(json!({"draft_id": draft.id}))?;
    let diff = || store.read(|tx| Ok(json!(query.query(tx, &cms, None)?.items)));
    let reviewed = diff()?;
    assert_eq!(reviewed[0]["id"], json!(other.id));

    let next = cms.update(card.id, 1, 1, json!("next"))?;
    publish(&store, &cms, &next, b"new")?;
    let plan = cms.plan_retention(&policy())?;
    cms.apply_retention(&policy(), plan.digest)?;
    assert_eq!(diff()?, reviewed);
    assert!(cms.retained_blobs()?.contains(&parent.artifacts["pack"]));

    submit()?;
    assert_eq!(cms.plan_retention(&policy())?.releases, [parent.release]);
    Ok(())
}

#[test]
fn a_racing_draft_invalidates_collection_and_protects_its_pins_and_build() -> TestResult {
    let dir = tempfile::tempdir()?;
    let (store, _, cms, card) = fixture(&dir)?;
    let first = publish(&store, &cms, &card, b"old")?;
    let second = cms.update(card.id, 1, 1, json!("second"))?;
    publish(&store, &cms, &second, b"new")?;
    let plan = cms.plan_retention(&policy())?;
    assert_eq!(plan.releases, [first.release]);
    let author = AccountId::generate();
    let draft = cms.rollback(first.release, author)?;
    assert_eq!(
        cms.apply_retention(&policy(), plan.digest)
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    );
    let candidate = cms.submit_draft(draft.id, 0)?;
    let preview = cms.plan_retention(&policy())?;
    assert!(preview.releases.is_empty());
    assert!(preview.revisions.is_empty());
    assert!(preview.candidates.is_empty());
    assert!(preview.blobs.is_empty());
    cms.apply_retention(&policy(), preview.digest)?;
    assert_eq!(
        cms.publish(draft.id, candidate.digest, author)?.digest,
        first.digest
    );
    Ok(())
}

#[test]
fn portable_archive_restores_pins_audits_draft_history_and_tombstones() -> TestResult {
    let dir = tempfile::tempdir()?;
    let (store, n, cms, card) = fixture(&dir)?;
    let first = publish(&store, &cms, &card, b"first pack")?;
    let second = cms.update(card.id, 1, 1, json!("second"))?;
    let obsolete = publish(&store, &cms, &second, b"obsolete")?;
    let renamed = cms.rename(card.id, 2, "hub:renamed".parse()?)?;
    let current = publish(&store, &cms, &renamed, b"second pack")?;
    let retired = cms.create("hub:retired".parse()?, "card", 1, json!("retired"))?;
    let tombstone = cms.delete(retired.id, 1)?;
    let mut policy = policy();
    policy.pinned.insert(first.release);
    let preview = cms.plan_retention(&policy)?;
    cms.apply_retention(&policy, preview.digest)?;
    let pending = cms.create_draft("staging", "pending cards", AccountId::generate())?;
    let pending = cms.save_draft(pending.id, 0, &[DraftEdit::Pin(card.reference())])?;
    let candidate = cms.submit_draft(pending.id, pending.edit_version)?;
    let original = cms.export_history()?;
    let wire = serde_json::to_vec(&original)?;
    let archive: HistoryArchive = serde_json::from_slice(&wire)?;
    assert_eq!(archive.digest, original.digest);
    archive.verify(n)?;
    let target_dir = tempfile::tempdir()?;
    let target = Store::open(target_dir.path())?;
    let other = Kraken::new(target.clone(), NetworkId::generate());
    assert!(other.import_history(&archive).is_err());
    let restored = Kraken::new(target.clone(), n);
    let mut tampered = serde_json::to_value(&archive)?;
    tampered["records"]["mutations"][0]["action"] = json!("kraken.unrelated");
    assert!(
        restored
            .import_history(&serde_json::from_value(tampered)?)
            .is_err()
    );
    let mut damaged = serde_json::to_value(&archive)?;
    damaged["blobs"][first.artifacts["pack"].to_string()] = json!("dGFtcGVyZWQ=");
    assert!(
        restored
            .import_history(&serde_json::from_value(damaged)?)
            .is_err()
    );
    assert!(restored.active_release("dev")?.is_none());
    restored.import_history(&archive)?;
    let reexported = restored.export_history()?;
    assert_eq!(reexported.digest, archive.digest);
    assert_ne!(reexported.checksum, archive.checksum);
    reexported.verify(n)?;
    assert_eq!(
        restored.import_history(&archive).unwrap_err().code,
        ErrorCode::Conflict
    );
    assert_eq!(restored.schema("card", 1)?, cms.schema("card", 1)?);
    assert_eq!(restored.environments()?, cms.environments()?);
    assert_eq!(restored.active_release("dev")?, Some(current.clone()));
    assert_eq!(restored.release(first.release)?, first);
    assert_eq!(
        restored.release_audit(obsolete.release)?,
        cms.release_audit(obsolete.release)?
    );
    assert!(restored.release(obsolete.release).is_err());
    assert_eq!(
        restored.release_history("dev", 10, None)?.items,
        [current, first]
    );
    assert_eq!(restored.retained_blobs()?, cms.retained_blobs()?);
    for id in restored.retained_blobs()? {
        assert_eq!(BlobId::digest(&target.blobs().get(id)?), id);
    }
    assert_eq!(restored.get_by_key(&renamed.key, None)?, Some(renamed));
    assert_eq!(restored.get_by_key(&retired.key, None)?, Some(tombstone));
    assert!(
        restored
            .create(retired.key.clone(), "card", 1, json!("reuse"))
            .is_err()
    );
    assert_eq!(
        restored
            .list(&ListFilter::Schema("card".into()), 10, None)?
            .items
            .len(),
        1
    );
    assert_eq!(restored.draft(pending.id)?, cms.draft(pending.id)?);
    assert_eq!(restored.candidate(candidate.digest)?, candidate);
    let audit = restored.mutation_history(100, None)?;
    assert_eq!(audit.items[0].action, "kraken.history.import");
    assert_eq!(audit.items[1..], cms.mutation_history(100, None)?.items);
    assert_eq!(
        restored
            .publish(pending.id, candidate.digest, pending.author)?
            .digest,
        candidate.manifest.digest
    );
    assert!(restored.plan_retention(&policy).is_ok());
    Ok(())
}

#[test]
fn incomplete_pre_inventory_state_cannot_release_any_address() -> TestResult {
    let dir = tempfile::tempdir()?;
    let (store, n, cms, card) = fixture(&dir)?;
    let roots = cms.retained_blobs()?;
    store.write(|tx| {
        tx.delete(
            Table::<NetworkId, u64>::new("kraken.inventory_count", 1),
            &n,
            None,
        )
    })?;
    assert!(cms.plan_retention(&policy()).is_err());
    assert!(cms.export_history().is_err());
    assert_eq!(cms.get(card.id, None)?, Some(card));
    assert_eq!(cms.retained_blobs()?, roots);
    Ok(())
}

#[test]
fn collection_during_an_external_build_requires_a_fresh_dependency_snapshot() -> TestResult {
    let dir = tempfile::tempdir()?;
    let (_, _, cms, card) = fixture(&dir)?;
    let mut menu = Schema::new("menu", 1, json!({"type":"object"}));
    menu.references.insert("/card".into(), "card".into());
    cms.register_schema(menu)?;
    let root = cms.create("hub:menu".parse()?, "menu", 1, json!({"card":card.id}))?;
    let draft = cms.create_draft("dev", "menu", AccountId::generate())?;
    let draft = cms.save_draft(draft.id, 0, &[DraftEdit::Pin(root.reference())])?;
    let result = cms.submit_with(draft.id, draft.edit_version, |graph| {
        assert_eq!(graph[&card.id].revision, 1);
        cms.update(card.id, 1, 1, json!("updated"))?;
        let plan = cms.plan_retention(&policy())?;
        assert_eq!(plan.revisions, [card.reference()]);
        cms.apply_retention(&policy(), plan.digest)?;
        Ok(BuildOutput::default())
    });
    assert_eq!(result.unwrap_err().code, ErrorCode::Conflict);
    assert!(cms.draft(draft.id)?.candidate.is_none());
    let fresh = cms.submit_draft(draft.id, draft.edit_version)?;
    assert_eq!(fresh.manifest.content[&card.id].revision, 2);
    Ok(())
}

#[test]
fn releasing_one_network_root_keeps_another_networks_identical_bytes() -> TestResult {
    let dir = tempfile::tempdir()?;
    let (store, _, first, card) = fixture(&dir)?;
    let other = Kraken::new(store.clone(), NetworkId::generate());
    other.register_schema(Schema::new("card", 1, json!({"type":"string"})))?;
    let shared = other.create("hub:shared".parse()?, "card", 1, card.payload.clone())?;
    assert_eq!(shared.digest, card.digest);
    first.update(card.id, 1, 1, json!("replacement"))?;
    let plan = first.plan_retention(&policy())?;
    assert_eq!(plan.blobs, [shared.digest]);
    first.apply_retention(&policy(), plan.digest)?;
    let mut roots = first.retained_blobs()?;
    assert!(!roots.contains(&shared.digest));
    roots.extend(other.retained_blobs()?);
    assert_eq!(store.blobs().gc(&roots, Duration::ZERO)?, 0);
    assert_eq!(other.get(shared.id, None)?, Some(shared));
    Ok(())
}
