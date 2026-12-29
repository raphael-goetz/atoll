//! Forward-only restore behavior and transactional mutation evidence.

use atoll_kraken::{
    BuildOutput, ContentRevision, DraftEdit, Kraken, ReleaseKind, ReleaseManifest, Schema,
    history::{Attribution, MutationAudit, Outcome, Reason, Subject},
};
use atoll_store::{ReadTransaction, Storage, Store, Table, WriteTransaction};
use atoll_types::{AccountId, ErrorCode, NetworkId, OperationId, TokenId};
use serde_json::json;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn publish(
    cms: &Kraken,
    author: AccountId,
    entries: &[&ContentRevision],
    build: BuildOutput,
) -> TestResult<ReleaseManifest> {
    let item = cms.create_draft("dev", "Cards", author)?;
    let edits = entries
        .iter()
        .map(|row| DraftEdit::Pin(row.reference()))
        .collect::<Vec<_>>();
    let item = cms.save_draft(item.id, 0, &edits)?;
    let proposal = cms.submit_with(item.id, item.edit_version, |_| Ok(build))?;
    Ok(cms.publish(item.id, proposal.digest, author)?)
}

#[test]
fn restores_exact_entries_then_whole_snapshot_without_builds_or_progress_writes() -> TestResult {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let n = NetworkId::generate();
    let cms = Kraken::new(store.clone(), n);
    let author = AccountId::generate();
    const PROGRESS: Table<NetworkId, u64> = Table::new("test.progress", 1);
    let version = store.write(|tx| tx.put(PROGRESS, &n, &17, Some(0)))?;
    cms.register_schema(Schema::new("card", 1, json!({"type":"string"})))?;
    let a = cms.create("hub:a".parse()?, "card", 1, json!("first"))?;
    let b = cms.create("hub:b".parse()?, "card", 1, json!("second"))?;
    let old = publish(&cms, author, &[&a, &b], BuildOutput::default())?;
    let newer = cms.update(a.id, 1, 1, json!("replacement"))?;
    let renamed = cms.rename(b.id, 1, "hub:new".parse()?)?;
    let current = publish(&cms, author, &[&newer, &renamed], BuildOutput::default())?;

    let item = cms.restore_entries(old.release, &[a.id].into(), author)?;
    assert!(
        cms.save_draft(item.id, 0, &[DraftEdit::Remove(b.id)])
            .is_err()
    );
    let proposal = cms.submit_with(item.id, 0, |_| panic!("restore invoked a builder"))?;
    let mixed = cms.publish(item.id, proposal.digest, author)?;
    assert_eq!(mixed.parent, Some(current.release));
    assert_eq!(mixed.generation, 3);
    assert_eq!(mixed.content[&a.id], old.content[&a.id]);
    assert_eq!(mixed.content[&b.id], current.content[&b.id]);
    assert_eq!(cms.get(a.id, None)?, Some(newer));
    assert_eq!(cms.get(b.id, None)?, Some(renamed));
    assert_eq!(
        cms.draft(item.id)?
            .changes
            .keys()
            .copied()
            .collect::<Vec<_>>(),
        [a.id]
    );
    assert_eq!(
        cms.release_audit(mixed.release)?.kind,
        ReleaseKind::Rollback(old.release)
    );

    let full = cms.rollback(old.release, author)?;
    let proposal = cms.submit_with(full.id, 0, |_| panic!("restore invoked a builder"))?;
    let restored = cms.publish(full.id, proposal.digest, author)?;
    assert_eq!(restored.digest, old.digest);
    assert_eq!(restored.generation, 4);
    assert_eq!(restored.parent, Some(mixed.release));
    assert_eq!(cms.publish(full.id, proposal.digest, author)?, restored);
    assert_eq!(
        cms.release_history("dev", 10, None)?.items,
        [restored, mixed, current, old]
    );
    let progress = store.read(|tx| tx.get(PROGRESS, &n))?.unwrap();
    assert_eq!((progress.value, progress.version), (17, version));
    let records = cms.mutation_history(100, None)?;
    assert_eq!(
        records
            .items
            .iter()
            .filter(|r| r.reason == Reason::Restore)
            .count(),
        2
    );
    assert_eq!(records.items[0].actor, Subject::Account(author));
    assert_eq!(records.items[0].outcome, Outcome::Accepted);
    assert_ne!(records.items[0].before, records.items[0].after);
    Ok(())
}

#[test]
fn incompatible_schema_and_mixed_build_fail_before_publication() -> TestResult {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let cms = Kraken::new(store.clone(), NetworkId::generate());
    let actor = AccountId::generate();
    cms.register_schema(Schema::new("card", 1, json!({"type":"string"})))?;
    let a = cms.create("hub:a".parse()?, "card", 1, json!("first"))?;
    let b = cms.create("hub:b".parse()?, "card", 1, json!("second"))?;
    let mut build = BuildOutput::default();
    build
        .artifacts
        .insert("pack".into(), store.blobs().put(b"first pack")?);
    let old = publish(&cms, actor, &[&a, &b], build)?;
    let a2 = cms.update(a.id, 1, 1, json!("replacement"))?;
    let b2 = cms.rename(b.id, 1, "hub:renamed".parse()?)?;
    publish(&cms, actor, &[&a2, &b2], BuildOutput::default())?;
    let error = cms
        .restore_entries(old.release, &[a.id].into(), actor)
        .unwrap_err();
    assert!(error.message.contains("build"));
    let mut v2 = Schema::new("card", 2, json!({"type":"object"}));
    v2.migrations.insert(1, "to-object".into());
    cms.register_schema(v2)?;
    let upgraded = cms.update(a.id, 2, 2, json!({"title":"replacement"}))?;
    let head = publish(&cms, actor, &[&upgraded], BuildOutput::default())?;
    let draft = cms.rollback(old.release, actor)?;
    let error = cms.submit_draft(draft.id, 0).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(error.details["id"], json!(a.id));
    assert_eq!(error.details["path"], "/schema_version");
    assert_eq!(error.details["retained"], 1);
    assert_eq!(error.details["current"], 2);
    assert_eq!(cms.active_release("dev")?, Some(head));
    assert!(cms.draft(draft.id)?.candidate.is_none());
    Ok(())
}

#[test]
fn a_historical_pin_cannot_reverse_a_deployed_schema_migration() -> TestResult {
    let dir = tempfile::tempdir()?;
    let cms = Kraken::new(Store::open(dir.path())?, NetworkId::generate());
    let actor = AccountId::generate();
    cms.register_schema(Schema::new("card", 1, json!({"type":"string"})))?;
    let old = cms.create("hub:a".parse()?, "card", 1, json!("first"))?;
    let mut next = Schema::new("card", 2, json!({"type":"object"}));
    next.migrations.insert(1, "to-object".into());
    cms.register_schema(next)?;
    let new = cms.update(old.id, 1, 2, json!({"title":"first"}))?;
    let head = publish(&cms, actor, &[&new], BuildOutput::default())?;

    let draft = cms.create_draft("dev", "Pins", actor)?;
    let edit = cms.save_draft(draft.id, 0, &[DraftEdit::Pin(old.reference())])?;
    let error = cms
        .submit_with(edit.id, edit.edit_version, |_| panic!("built a downgrade"))
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(error.details["path"], "/schema_version");
    assert_eq!(error.details["retained"], 1);
    assert_eq!(error.details["current"], 2);
    assert!(cms.draft(draft.id)?.candidate.is_none());
    assert_eq!(cms.active_release("dev")?, Some(head));
    Ok(())
}

#[test]
fn promotion_cannot_reverse_a_deployed_schema_migration() -> TestResult {
    let dir = tempfile::tempdir()?;
    let cms = Kraken::new(Store::open(dir.path())?, NetworkId::generate());
    let actor = AccountId::generate();
    cms.register_schema(Schema::new("card", 1, json!({"type":"string"})))?;
    let card = cms.create("hub:card".parse()?, "card", 1, json!("first"))?;
    let original = publish(&cms, actor, &[&card], BuildOutput::default())?;
    let promote = |source| -> TestResult<ReleaseManifest> {
        let draft = cms.promote(source, "staging", actor)?;
        let candidate = cms.submit_draft(draft.id, draft.edit_version)?;
        Ok(cms.publish(draft.id, candidate.digest, actor)?)
    };
    promote(original.release)?;

    let mut next = Schema::new("card", 2, json!({"type":"object"}));
    next.migrations.insert(1, "to-object".into());
    cms.register_schema(next)?;
    let migrated = cms.update(card.id, 1, 2, json!({"title":"first"}))?;
    let current = publish(&cms, actor, &[&migrated], BuildOutput::default())?;
    let live = promote(current.release)?;
    let draft = cms.promote(original.release, "staging", actor)?;
    let error = cms.submit_draft(draft.id, draft.edit_version).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(error.details["id"], json!(card.id));
    assert_eq!(error.details["path"], "/schema_version");
    assert!(cms.draft(draft.id)?.candidate.is_none());
    assert_eq!(cms.active_release("staging")?, Some(live));
    Ok(())
}

#[test]
fn audit_has_no_payloads_and_a_failed_append_aborts_the_entire_change() -> TestResult {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let network = NetworkId::generate();
    let actor = AccountId::generate();
    let mut who = Attribution::account(actor);
    who.delegation = Some(TokenId::generate());
    who.correlation = Some(OperationId::generate());
    let cms = Kraken::new(store.clone(), network).with_attribution(who.clone());
    cms.register_schema(Schema::new("card", 1, json!({"type":"string"})))?;
    let content = cms.create("hub:sample".parse()?, "card", 1, json!("never in audit"))?;
    cms.update(content.id, 1, 1, json!("new value"))?;
    assert!(cms.delete(content.id, 1).is_err());
    let page = cms.mutation_history(1, None)?;
    let event = &page.items[0];
    assert_eq!(event.sequence, 3);
    assert_eq!(event.actor, Subject::Account(actor));
    assert_eq!(event.network, network);
    assert_eq!(event.delegation, who.delegation);
    assert_eq!(Some(event.correlation), who.correlation);
    let rest = cms.mutation_history(10, page.next_cursor.as_ref())?;
    assert_eq!(rest.items.len(), 2);
    assert_eq!(event.before, rest.items[0].after);
    assert!(!serde_json::to_string(&rest.items)?.contains("never in audit"));
    let other = Kraken::new(store.clone(), NetworkId::generate());
    assert!(
        other
            .mutation_history(10, page.next_cursor.as_ref())
            .is_err()
    );

    // Force a duplicate audit key after the domain writes have been staged.
    const LOG: Table<(NetworkId, u64), MutationAudit> = Table::new("kraken.mutations", 1);
    store.write(|tx| tx.put(LOG, &(network, 4), event, Some(0)))?;
    let tail = store.read(ReadTransaction::outbox_tail)?;
    assert!(cms.delete(content.id, 2).is_err());
    assert_eq!(store.read(ReadTransaction::outbox_tail)?, tail);
    assert!(!cms.get(content.id, None)?.unwrap().tombstone);
    assert_eq!(cms.mutation_history(1, None)?.items, page.items);
    Ok(())
}
