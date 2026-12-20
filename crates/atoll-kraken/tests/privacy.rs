//! Attribution is erasable without changing release bytes or weakening review.

use atoll_kraken::{
    DraftStatus, Kraken,
    ReviewDecision::{Approve, Comment, RequestChanges},
    privacy::{discover, erase, export, preview, retain},
};
use atoll_store::{Storage, Store};
use atoll_types::{AccountId, ErrorCode, NetworkId, Timestamp};

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[test]
fn exports_only_subject_roles_and_erases_attribution_across_networks() -> TestResult {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let cms = Kraken::new(store.clone(), NetworkId::generate());
    let another = Kraken::new(store.clone(), NetworkId::generate());
    let author = AccountId::generate();
    let reviewer = AccountId::generate();
    let draft = cms.create_draft("production", "private-title", author)?;
    let open = another.create_draft("dev", "other-title", reviewer)?;
    let candidate = cms.submit_draft(draft.id, 0)?;
    cms.review(
        draft.id,
        candidate.digest,
        author,
        Comment("other-discussion".into()),
    )?;
    cms.review(
        draft.id,
        candidate.digest,
        reviewer,
        Comment("private-discussion".into()),
    )?;
    cms.review(draft.id, candidate.digest, reviewer, Approve)?;
    let release = cms.publish(draft.id, candidate.digest, reviewer)?;
    let cutoff: Timestamp = "2000-01-01T00:00:00Z".parse()?;
    let roles = store.read(|tx| export(tx, reviewer, cutoff))?;
    let text = serde_json::to_string(&roles)?;
    for role in ["comment", "approve", "approver", "publisher", "author"] {
        assert!(text.contains(&format!("\"{role}\"")));
    }
    for marker in [
        "title",
        "discussion",
        &author.to_string(),
        &reviewer.to_string(),
    ] {
        assert!(!text.contains(marker));
    }
    assert!(store.read(|tx| discover(tx, reviewer))?);
    assert_eq!(store.write(|tx| erase(tx, reviewer))?, 3);
    assert_eq!(store.write(|tx| erase(tx, reviewer))?, 0);
    assert!(!store.read(|tx| discover(tx, reviewer))?);
    assert!(store.read(|tx| discover(tx, author))?);
    assert_eq!(another.draft(open.id)?.name, open.name);
    assert_eq!(cms.draft(draft.id)?.reviews.len(), 1);
    let audit = cms.release_audit(release.release)?;
    assert_eq!(audit.author, author);
    assert_ne!(audit.publisher, reviewer);
    assert_eq!(audit.approvers, [audit.publisher].into());
    assert_eq!(cms.release(release.release)?, release);
    assert_eq!(cms.candidate(candidate.digest)?, candidate);
    Ok(())
}

#[test]
fn retention_excludes_expired_history_before_and_after_enforcement() -> TestResult {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let cms = Kraken::new(store.clone(), NetworkId::generate());
    let author = AccountId::generate();
    let publisher = AccountId::generate();
    let draft = cms.create_draft("dev", "draft", author)?;
    let candidate = cms.submit_draft(draft.id, 0)?;
    cms.review(
        draft.id,
        candidate.digest,
        publisher,
        Comment("discussion".into()),
    )?;
    let release = cms.publish(draft.id, candidate.digest, publisher)?;
    let cutoff = cms.release_audit(release.release)?.at;
    assert!(store.read(|tx| export(tx, publisher, cutoff))?.is_empty());
    assert_eq!(store.read(|tx| preview(tx, cutoff))?, 2);
    assert_eq!(cms.release_audit(release.release)?.publisher, publisher);
    assert_eq!(store.write(|tx| retain(tx, cutoff))?, 2);
    assert_eq!(store.write(|tx| retain(tx, cutoff))?, 0);
    assert!(!store.read(|tx| discover(tx, publisher))?);
    assert!(cms.draft(draft.id)?.reviews.is_empty());
    assert_eq!(cms.release(release.release)?, release);

    // Publication attribution has expired. The original author is still
    // excluded from approving a promotion until that account is erased.
    let transfer = cms.promote(release.release, "production", publisher)?;
    let target = cms.submit_draft(transfer.id, 0)?;
    assert_eq!(
        cms.review(transfer.id, target.digest, author, Approve)
            .unwrap_err()
            .code,
        ErrorCode::Forbidden
    );
    store.write(|tx| erase(tx, author))?;
    assert!(!store.read(|tx| discover(tx, author))?);
    assert_ne!(
        cms.promote(release.release, "staging", publisher)?
            .content_author,
        author
    );
    Ok(())
}

#[test]
fn deleting_a_reviewer_withdraws_approval_but_preserves_a_block() -> TestResult {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let cms = Kraken::new(store.clone(), NetworkId::generate());
    let author = AccountId::generate();
    let reviewer = AccountId::generate();
    let objector = AccountId::generate();
    let draft = cms.create_draft("production", "draft", author)?;
    let candidate = cms.submit_draft(draft.id, 0)?;
    cms.review(draft.id, candidate.digest, reviewer, Approve)?;
    store.write(|tx| erase(tx, reviewer))?;
    assert_eq!(cms.draft(draft.id)?.status, DraftStatus::InReview);
    assert!(cms.publish(draft.id, candidate.digest, author).is_err());
    cms.review(draft.id, candidate.digest, AccountId::generate(), Approve)?;
    cms.review(
        draft.id,
        candidate.digest,
        objector,
        RequestChanges("private".into()),
    )?;
    store.write(|tx| retain(tx, Timestamp::now()))?;
    assert!(!serde_json::to_string(&cms.draft(draft.id)?)?.contains("private"));
    store.write(|tx| erase(tx, objector))?;
    assert!(!store.read(|tx| discover(tx, objector))?);
    assert_eq!(cms.draft(draft.id)?.status, DraftStatus::ChangesRequested);
    assert!(cms.publish(draft.id, candidate.digest, author).is_err());
    Ok(())
}
