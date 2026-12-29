//! Build, verification and retention across publication and snapshot reuse.

use std::{collections::BTreeMap, fs, time::Duration};

use atoll_kraken::{
    BuildOutput, Compatibility, ContentRevision, Draft, DraftEdit, EnvironmentSettings, Kraken,
    ReleaseDiff, ReleaseKind, RevisionChange, RevisionRef, Schema,
};
use atoll_store::{BlobId, Storage, Store};
use atoll_types::{AccountId, ApiError, ErrorCode, NetworkId};
use serde_json::json;
use tempfile::TempDir;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn fixture(dir: &TempDir) -> TestResult<(Store, Kraken, AccountId, ContentRevision)> {
    let store = Store::open(dir.path())?;
    let cms = Kraken::new(store.clone(), NetworkId::generate());
    let mut schema = Schema::new("menu", 1, json!({"type":"object"}));
    schema.references.insert("/next".into(), "menu".into());
    cms.register_schema(schema)?;
    let menu = cms.create("hub:menu".parse()?, "menu", 1, json!({"label":"first"}))?;
    Ok((store, cms, AccountId::generate(), menu))
}

fn edit(cms: &Kraken, author: AccountId, pin: RevisionRef) -> atoll_kraken::Result<Draft> {
    let draft = cms.create_draft("dev", "update menu", author)?;
    cms.save_draft(draft.id, draft.edit_version, &[DraftEdit::Pin(pin)])
}

fn build(pack: BlobId, allocation: Option<BlobId>) -> BuildOutput {
    BuildOutput {
        artifacts: BTreeMap::from([("pack".into(), pack)]),
        compatibility: Compatibility {
            compiler: "menu-v1".into(),
            allocation,
            ..Compatibility::default()
        },
    }
}

fn damage(dir: &TempDir, digest: BlobId) -> std::io::Result<()> {
    let hex = digest.to_string();
    let path = dir.path().join("blobs").join(&hex[..2]).join(&hex[2..]);
    fs::write(path, b"damaged")
}

#[test]
fn a_host_that_checks_releases_takes_no_build_of_a_caller() -> TestResult {
    let dir = tempfile::tempdir()?;
    let (store, cms, author, menu) = fixture(&dir)?;
    let host = cms.with_release_check(|_| Ok(None));
    let draft = edit(&host, author, menu.reference())?;
    let pack = store.blobs().put(b"pack")?;
    let refused = host.submit_with(draft.id, draft.edit_version, |_| Ok(build(pack, None)));
    assert_eq!(refused.unwrap_err().code, ErrorCode::InvalidInput);
    assert!(host.draft(draft.id)?.candidate.is_none());
    let candidate = host.submit_draft(draft.id, draft.edit_version)?;
    host.publish(candidate.draft, candidate.digest, author)?;
    Ok(())
}

#[test]
fn failed_build_and_unverified_blobs_leave_the_prior_release_active() -> TestResult {
    let dir = tempfile::tempdir()?;
    let (store, cms, author, first) = fixture(&dir)?;
    let initial = edit(&cms, author, first.reference())?;
    let candidate = cms.submit_draft(initial.id, initial.edit_version)?;
    let live = cms.publish(candidate.draft, candidate.digest, author)?;

    let second = cms.update(first.id, 1, 1, json!({"label":"second"}))?;
    let draft = edit(&cms, author, second.reference())?;
    let failure = ApiError::new(ErrorCode::InvalidInput, "build failed");
    let result = cms.submit_with(draft.id, draft.edit_version, |_| Err(failure.clone()));
    assert_eq!(result.unwrap_err(), failure);
    assert!(cms.draft(draft.id)?.candidate.is_none());

    let pack = store.blobs().put(b"pack")?;
    let absent = BlobId::digest(b"absent");
    for output in [build(absent, None), build(pack, Some(absent))] {
        let draft = edit(&cms, author, second.reference())?;
        assert!(
            cms.submit_with(draft.id, draft.edit_version, |_| Ok(output))
                .is_err()
        );
        assert!(cms.draft(draft.id)?.candidate.is_none());
    }
    let draft = edit(&cms, author, second.reference())?;
    damage(&dir, pack)?;
    assert!(
        cms.submit_with(draft.id, draft.edit_version, |_| Ok(build(pack, None)))
            .is_err()
    );
    assert!(cms.draft(draft.id)?.candidate.is_none());
    assert_eq!(cms.active_release("dev")?, Some(live.clone()));
    assert_eq!(cms.release_history("dev", 10, None)?.items, vec![live]);
    Ok(())
}

#[test]
fn publication_rechecks_staged_bytes_after_submission() -> TestResult {
    let dir = tempfile::tempdir()?;
    let (store, cms, author, menu) = fixture(&dir)?;
    let draft = edit(&cms, author, menu.reference())?;
    let pack = store.blobs().put(b"pack")?;
    let candidate = cms.submit_with(draft.id, draft.edit_version, |_| Ok(build(pack, None)))?;
    damage(&dir, pack)?;
    assert!(
        cms.publish(candidate.draft, candidate.digest, author)
            .is_err()
    );
    assert_eq!(cms.environment("dev")?.generation, 0);
    assert!(cms.active_release("dev")?.is_none());
    assert_eq!(
        cms.release(candidate.manifest.release).unwrap_err().code,
        ErrorCode::NotFound
    );
    assert_eq!(
        cms.release_audit(candidate.manifest.release)
            .unwrap_err()
            .code,
        ErrorCode::NotFound
    );

    assert_eq!(store.blobs().put(b"pack")?, pack);
    let live = cms.publish(candidate.draft, candidate.digest, author)?;
    assert_eq!(live.generation, 1);
    assert_eq!(live.artifacts["pack"], pack);
    Ok(())
}

#[test]
fn promotion_reuses_the_complete_verified_snapshot_after_newer_saves_and_gc() -> TestResult {
    let dir = tempfile::tempdir()?;
    let (store, cms, author, leaf) = fixture(&dir)?;
    let root = cms.create("hub:root".parse()?, "menu", 1, json!({"next":leaf.id}))?;
    let draft = edit(&cms, author, root.reference())?;
    let candidate = cms.submit_with(draft.id, draft.edit_version, |content| {
        assert_eq!(content.len(), 2);
        assert_eq!(content[&root.id].reference(), root.reference());
        assert_eq!(content[&leaf.id].reference(), leaf.reference());
        let pack = store
            .blobs()
            .put(b"compiled")
            .map_err(atoll_store::Error::from)?;
        let allocation = store
            .blobs()
            .put(b"allocation")
            .map_err(atoll_store::Error::from)?;
        Ok(build(pack, Some(allocation)))
    })?;
    let pack = BlobId::digest(b"compiled");
    let allocation = BlobId::digest(b"allocation");
    let roots = cms.retained_blobs()?;
    assert!(roots.contains(&pack) && roots.contains(&allocation));
    store.blobs().put(b"unused")?;
    assert_eq!(store.blobs().gc(&roots, Duration::ZERO)?, 1);
    let source = cms.publish(candidate.draft, candidate.digest, author)?;
    assert_eq!(source.artifacts["pack"], pack);
    assert_eq!(source.compatibility.allocation, Some(allocation));

    cms.update(leaf.id, 1, 1, json!({"label":"changed"}))?;
    cms.rename(root.id, 1, "hub:renamed".parse()?)?;
    let retained = cms.retained_blobs()?;
    assert_eq!(store.blobs().gc(&retained, Duration::ZERO)?, 0);
    assert_eq!(store.blobs().get(pack)?, b"compiled");
    assert_eq!(store.blobs().get(allocation)?, b"allocation");

    let promotion = cms.promote(source.release, "staging", author)?;
    let copy = cms.submit_draft(promotion.id, promotion.edit_version)?;
    assert_ne!(copy.digest, candidate.digest);
    let promoted = cms.publish(copy.draft, copy.digest, author)?;
    assert_ne!(promoted.release, source.release);
    assert_eq!(promoted.environment, "staging");
    assert_eq!(promoted.digest, source.digest);
    assert_eq!(promoted.content, source.content);
    assert_eq!(promoted.artifacts, source.artifacts);
    assert_eq!(promoted.compatibility, source.compatibility);
    assert_eq!(cms.active_release("dev")?, Some(source));
    Ok(())
}

#[test]
fn incompatible_promotion_and_rollback_cannot_advance_a_head() -> TestResult {
    let dir = tempfile::tempdir()?;
    let (_, cms, author, first) = fixture(&dir)?;
    let mut settings = EnvironmentSettings::default();
    settings.capabilities.insert("displays".into());
    let dev =
        cms.configure_environment("dev", cms.environment("dev")?.settings_version, settings)?;
    let draft = edit(&cms, author, first.reference())?;
    let candidate = cms.submit_with(draft.id, draft.edit_version, |_| {
        let mut output = BuildOutput::default();
        output
            .compatibility
            .required_capabilities
            .insert("displays".into());
        Ok(output)
    })?;
    let source = cms.publish(candidate.draft, candidate.digest, author)?;
    let promotion = cms.promote(source.release, "staging", author)?;
    assert_eq!(
        cms.submit_draft(promotion.id, promotion.edit_version)
            .unwrap_err()
            .code,
        ErrorCode::InvalidInput
    );
    assert!(cms.active_release("staging")?.is_none());

    let second = cms.update(first.id, 1, 1, json!({"label":"second"}))?;
    let edit = edit(&cms, author, second.reference())?;
    // Dropping capability requirements also requires an explicit build.
    assert_eq!(
        cms.submit_draft(edit.id, edit.edit_version)
            .unwrap_err()
            .code,
        ErrorCode::InvalidInput
    );
    let candidate = cms.submit_with(edit.id, edit.edit_version, |_| Ok(BuildOutput::default()))?;
    let newer = cms.publish(candidate.draft, candidate.digest, author)?;
    cms.configure_environment("dev", dev.settings_version, EnvironmentSettings::default())?;
    let rollback = cms.rollback(source.release, author)?;
    assert_eq!(
        cms.submit_draft(rollback.id, rollback.edit_version)
            .unwrap_err()
            .code,
        ErrorCode::InvalidInput
    );
    assert_eq!(cms.active_release("dev")?, Some(newer));
    Ok(())
}

#[test]
fn rollback_restores_pins_and_artifacts_while_history_preserves_the_diff() -> TestResult {
    let dir = tempfile::tempdir()?;
    let (store, cms, author, menu) = fixture(&dir)?;
    let old = cms.create("hub:old".parse()?, "menu", 1, json!({}))?;
    let draft = edit(&cms, author, menu.reference())?;
    let draft = cms.save_draft(
        draft.id,
        draft.edit_version,
        &[DraftEdit::Pin(old.reference())],
    )?;
    let original_pack = store.blobs().put(b"first pack")?;
    let candidate = cms.submit_with(draft.id, draft.edit_version, |_| {
        Ok(build(original_pack, None))
    })?;
    let first = cms.publish(candidate.draft, candidate.digest, author)?;

    let renamed = cms.rename(menu.id, menu.revision, "hub:renamed".parse()?)?;
    let tombstone = cms.delete(old.id, old.revision)?;
    let added = cms.create("hub:new".parse()?, "menu", 1, json!({}))?;
    let draft = edit(&cms, author, added.reference())?;
    let draft = cms.save_draft(
        draft.id,
        draft.edit_version,
        &[
            DraftEdit::Pin(renamed.reference()),
            DraftEdit::Pin(tombstone.reference()),
        ],
    )?;
    let new_pack = store.blobs().put(b"second pack")?;
    let candidate = cms.submit_with(draft.id, draft.edit_version, |_| Ok(build(new_pack, None)))?;
    let second = cms.publish(candidate.draft, candidate.digest, author)?;
    assert_eq!(second.parent, Some(first.release));
    assert_eq!(
        cms.diff(first.release, second.release)?,
        ReleaseDiff {
            added: vec![added.reference()],
            changed: vec![RevisionChange {
                before: menu.reference(),
                after: renamed.reference()
            }],
            removed: vec![old.reference()],
        }
    );

    let rollback = cms.rollback(first.release, author)?;
    let candidate = cms.submit_draft(rollback.id, rollback.edit_version)?;
    let restored = cms.publish(candidate.draft, candidate.digest, author)?;
    assert_ne!(restored.release, first.release);
    assert_eq!(restored.parent, Some(second.release));
    assert_eq!(restored.generation, 3);
    assert_eq!(restored.content, first.content);
    assert_eq!(restored.artifacts["pack"], original_pack);
    assert_eq!(restored.digest, first.digest);
    assert_eq!(
        cms.release_audit(restored.release)?.kind,
        ReleaseKind::Rollback(first.release)
    );
    assert_eq!(
        cms.diff(first.release, restored.release)?,
        ReleaseDiff::default()
    );
    let page = cms.release_history("dev", 2, None)?;
    assert_eq!(page.items, vec![restored, second]);
    assert!(page.next_cursor.is_some());
    let last = cms.release_history("dev", 2, page.next_cursor.as_ref())?;
    assert_eq!(last.items, vec![first]);
    assert!(last.next_cursor.is_none());
    Ok(())
}
