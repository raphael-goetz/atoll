//! Exercise versioned edits, generation changes and isolation through the public API.

use std::{sync::Barrier, thread};

use atoll_kraken::{
    BuildOutput, Draft,
    DraftEdit::{self, Pin, Remove, Revert},
    DraftStatus, EnvironmentSettings, Kraken, ReleaseManifest,
    ReviewDecision::Approve,
    Schema,
};
use atoll_store::Store;
use atoll_types::{AccountId, ErrorCode, NetworkId};
use serde_json::json;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn fixture(dir: &tempfile::TempDir) -> TestResult<Kraken> {
    let cms = Kraken::new(Store::open(dir.path())?, NetworkId::generate());
    let mut schema = Schema::new("card", 1, json!({"type":"object"}));
    schema.references.insert("/link".into(), "card".into());
    cms.register_schema(schema)?;
    Ok(cms)
}

fn stage(cms: &Kraken, target: &str, edits: &[DraftEdit]) -> TestResult<Draft> {
    let draft = cms.create_draft(target, "cards", AccountId::generate())?;
    Ok(cms.save_draft(draft.id, draft.edit_version, edits)?)
}

fn deploy(cms: &Kraken, draft: &Draft) -> TestResult<ReleaseManifest> {
    let candidate = cms.submit_draft(draft.id, draft.edit_version)?;
    Ok(cms.publish(draft.id, candidate.digest, draft.author)?)
}

#[test]
fn separate_networks_cannot_reuse_drafts_pins_manifests_or_cursors() -> TestResult {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let cms = Kraken::new(store.clone(), NetworkId::generate());
    let other = Kraken::new(store, NetworkId::generate());
    let names = cms
        .environments()?
        .into_iter()
        .map(|env| {
            assert_eq!((env.generation, env.active), (0, None));
            env.name
        })
        .collect::<Vec<_>>();
    assert_eq!(names, ["dev", "production", "staging"]);
    cms.create_environment("qa", EnvironmentSettings::default())?;
    assert!(
        cms.create_environment("qa", EnvironmentSettings::default())
            .is_err()
    );
    assert_eq!(
        other.environment("qa").unwrap_err().code,
        ErrorCode::NotFound
    );
    cms.register_schema(Schema::new("card", 1, json!(true)))?;
    let a = cms.create("hub:a".parse()?, "card", 1, json!("first"))?;
    let draft = stage(&cms, "dev", &[Pin(a.reference())])?;
    assert_eq!(draft.status, DraftStatus::Editing);
    assert_eq!(draft.base, None);
    assert!(cms.active_release("dev")?.is_none());
    let first = deploy(&cms, &draft)?;
    let id = first.release;
    assert_eq!(cms.draft(draft.id)?.status, DraftStatus::Published(id));
    assert!(
        cms.save_draft(draft.id, draft.edit_version, &[Remove(a.id)])
            .is_err()
    );
    assert!(cms.submit_draft(draft.id, draft.edit_version).is_err());
    let second = stage(&cms, "dev", &[Remove(a.id)])?;
    assert_eq!(second.base, Some(id));
    let candidate = cms.submit_draft(second.id, second.edit_version)?;
    assert!(candidate.manifest.content.is_empty());
    assert_eq!(cms.active_release("dev")?, Some(first));
    cms.publish(second.id, candidate.digest, second.author)?;
    assert!(cms.active_release("production")?.is_none());
    assert!(other.active_release("dev")?.is_none());
    let cursor = cms.release_history("dev", 1, None)?.next_cursor.unwrap();
    assert!(other.release_history("dev", 1, Some(&cursor)).is_err());
    assert!(cms.release_history("staging", 1, Some(&cursor)).is_err());
    assert!(other.draft(draft.id).is_err());
    assert!(other.candidate(candidate.digest).is_err());
    assert!(other.promote(id, "staging", draft.author).is_err());
    assert!(other.release(id).is_err());
    assert!(stage(&other, "dev", &[Pin(a.reference())]).is_err());
    Ok(())
}

#[test]
fn racing_saves_report_values_at_the_stale_version_without_losing_the_winner() -> TestResult {
    let dir = tempfile::tempdir()?;
    let cms = fixture(&dir)?;
    let a = cms.create("hub:a".parse()?, "card", 1, json!({"label":1}))?;
    let draft = stage(&cms, "dev", &[Pin(a.reference())])?;
    let b = cms.update(a.id, 1, 1, json!({"label":2}))?;
    let c = cms.update(a.id, 2, 1, json!({"label":3}))?;
    let start = Barrier::new(2);
    let saves = thread::scope(|scope| {
        let writers = [b.reference(), c.reference()].map(|pin| {
            let cms = &cms;
            let start = &start;
            scope.spawn(move || {
                start.wait();
                cms.save_draft(draft.id, draft.edit_version, &[Pin(pin)])
            })
        });
        writers.map(|writer| writer.join().unwrap())
    });
    let (saved, error) = match saves {
        [Ok(saved), Err(error)] | [Err(error), Ok(saved)] => (saved, error),
        _ => panic!("expected exactly one draft edit"),
    };
    assert_eq!(saved.edit_version, 2);
    assert_eq!(error.code, ErrorCode::Conflict);
    let winner = saved.changes[&a.id].unwrap().revision;
    assert_eq!(
        error.details["conflicts"][0]["fields"],
        json!([{
            "path":"/payload/label", "base":1, "current":winner, "proposed":5-winner
        }])
    );
    let deleted = cms.save_draft(draft.id, 1, &[Remove(a.id)]).unwrap_err();
    assert_eq!(
        deleted.details["conflicts"][0]["fields"][0]["missing"],
        json!(["proposed"])
    );
    assert_eq!(cms.draft(draft.id)?, saved);
    Ok(())
}

#[test]
fn a_new_generation_rebases_disjoint_changes_and_requires_fresh_approval() -> TestResult {
    let dir = tempfile::tempdir()?;
    let cms = fixture(&dir)?;
    let reviewer = AccountId::generate();
    let a = cms.create("hub:a".parse()?, "card", 1, json!({}))?;
    let b = cms.create("hub:b".parse()?, "card", 1, json!({}))?;
    let left = stage(&cms, "production", &[Pin(a.reference())])?;
    let right = stage(&cms, "production", &[Pin(b.reference())])?;
    let first = cms.submit_draft(left.id, left.edit_version)?;
    let old = cms.submit_draft(right.id, right.edit_version)?;
    for candidate in [&first, &old] {
        cms.review(candidate.draft, candidate.digest, reviewer, Approve)?;
    }
    let live = cms.publish(left.id, first.digest, left.author)?;
    let error = cms.publish(right.id, old.digest, right.author).unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(error.details, json!({"expected":0, "actual":1}));
    let new = cms.submit_draft(right.id, right.edit_version)?;
    assert_eq!(new.manifest.parent, Some(live.release));
    assert_eq!(new.manifest.content.len(), 2);
    assert_ne!(new.digest, old.digest);
    assert_eq!(cms.draft(right.id)?.status, DraftStatus::InReview);
    assert!(cms.publish(right.id, new.digest, right.author).is_err());
    cms.review(right.id, new.digest, reviewer, Approve)?;
    let live = cms.publish(right.id, new.digest, right.author)?;
    assert_eq!(live.generation, 2);
    assert_eq!(live.content[&a.id].reference(), a.reference());
    assert_eq!(live.content[&b.id].reference(), b.reference());
    Ok(())
}

#[test]
fn every_conflicting_item_needs_an_explicit_resolution_at_the_observed_head() -> TestResult {
    let dir = tempfile::tempdir()?;
    let cms = fixture(&dir)?;
    let a = cms.create("hub:a".parse()?, "card", 1, json!({}))?;
    let b = cms.create("hub:b".parse()?, "card", 1, json!({}))?;
    let initial = stage(&cms, "dev", &[Pin(a.reference()), Pin(b.reference())])?;
    deploy(&cms, &initial)?;
    let current_a = cms.update(a.id, 1, 1, json!({"n":2}))?;
    let current_b = cms.update(b.id, 1, 1, json!({"n":2}))?;
    let next = cms.update(a.id, 2, 1, json!({"n":3}))?;
    let winner = stage(
        &cms,
        "dev",
        &[Pin(current_a.reference()), Pin(current_b.reference())],
    )?;
    let loser = stage(&cms, "dev", &[Remove(b.id), Pin(next.reference())])?;
    let stale = cms.submit_draft(loser.id, loser.edit_version)?;
    let head = deploy(&cms, &winner)?;
    let error = cms
        .publish(loser.id, stale.digest, loser.author)
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);
    let again = cms.submit_draft(loser.id, loser.edit_version).unwrap_err();
    assert_eq!(error, again);
    let mut conflicts = error.details["conflicts"].as_array().unwrap().clone();
    conflicts.sort_by_key(|item| item["proposed"].is_null());
    assert_eq!(
        conflicts,
        [
            json!({"id": a.id, "base": a.reference(), "current": current_a.reference(), "proposed": next.reference()}),
            json!({"id": b.id, "base": b.reference(), "current": current_b.reference(), "proposed": null})
        ]
    );
    let merged = cms.update(a.id, 3, 1, json!({"n":4}))?;
    let choices = [Pin(merged.reference()), Revert(b.id)];
    assert!(cms.rebase_draft(loser.id, 1, 1, &choices).is_err());
    assert!(cms.rebase_draft(loser.id, 1, 2, &choices[..1]).is_err());
    assert_eq!(cms.active_release("dev")?, Some(head.clone()));
    let updated = cms.rebase_draft(loser.id, 1, 2, &choices)?;
    assert_eq!(updated.base, Some(head.release));
    assert_eq!(updated.edit_version, 2);
    let final_release = deploy(&cms, &updated)?;
    assert_eq!(final_release.content[&a.id].reference(), merged.reference());
    assert_eq!(
        final_release.content[&b.id].reference(),
        current_b.reference()
    );
    Ok(())
}

#[test]
fn concurrent_removal_cannot_be_undone_by_an_implicit_dependency() -> TestResult {
    let dir = tempfile::tempdir()?;
    let cms = fixture(&dir)?;
    let leaf = cms.create("hub:leaf".parse()?, "card", 1, json!({}))?;
    deploy(&cms, &stage(&cms, "dev", &[Pin(leaf.reference())])?)?;
    let link = cms.create("hub:link".parse()?, "card", 1, json!({"link":leaf.id}))?;
    let branch = stage(&cms, "dev", &[Pin(link.reference())])?;
    let removal = stage(&cms, "dev", &[Remove(leaf.id)])?;
    let live = deploy(&cms, &removal)?;
    let error = cms
        .submit_draft(branch.id, branch.edit_version)
        .unwrap_err();
    assert_eq!(
        error.details,
        json!({"id":link.id, "path":"/link", "keyword":"reference"})
    );
    assert_eq!(cms.active_release("dev")?, Some(live));
    Ok(())
}

#[test]
fn edit_during_build_cannot_install_the_obsolete_candidate() -> TestResult {
    let dir = tempfile::tempdir()?;
    let cms = fixture(&dir)?;
    let entry = cms.create("hub:a".parse()?, "card", 1, json!({}))?;
    let draft = stage(&cms, "dev", &[Pin(entry.reference())])?;
    let result = cms.submit_with(draft.id, draft.edit_version, |_| {
        cms.save_draft(draft.id, draft.edit_version, &[Remove(entry.id)])?;
        Ok(BuildOutput::default())
    });
    assert_eq!(result.unwrap_err().code, ErrorCode::Conflict);
    let latest = cms.draft(draft.id)?;
    assert_eq!(latest.edit_version, 2);
    assert!(latest.candidate.is_none());
    assert!(cms.active_release("dev")?.is_none());
    Ok(())
}
