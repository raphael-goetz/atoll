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
    // Two drafts, one release audit and four committed mutations.
    assert_eq!(store.write(|tx| erase(tx, reviewer))?, 7);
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
    let cutoff = cms.mutation_history(1, None)?.items[0].at;
    assert!(store.read(|tx| export(tx, publisher, cutoff))?.is_empty());
    // Creation, submission, comment and publication plus draft and release.
    assert_eq!(store.read(|tx| preview(tx, cutoff))?, 6);
    assert_eq!(cms.release_audit(release.release)?.publisher, publisher);
    assert_eq!(store.write(|tx| retain(tx, cutoff))?, 6);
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

#[test]
fn old_archive_replays_erasure_and_expiry_before_serving_delegated_work() -> TestResult {
    use atoll_kraken::{
        DraftId,
        history::Attribution,
        operations::{self, Actor, Change},
    };
    use atoll_types::TokenId;
    use serde_json::json;

    let dir = tempfile::tempdir()?;
    let network = NetworkId::generate();
    let store = Store::open(dir.path())?;
    let cms = Kraken::new(store.clone(), network);
    let account = AccountId::generate();
    let token = TokenId::generate();
    let actor = Actor {
        account,
        agent: Some(token),
        staff: false,
    };
    let mut who = Attribution::account(account);
    who.delegation = Some(token);
    let create: operations::CreateDraft = serde_json::from_value(json!({
        "name":"Proposal", "environment":"dev", "brief":{"source":"private-brief"}
    }))?;
    let receipt = store.write(|tx| {
        Ok(create.preview(tx, &cms, actor)?.commit_audited(
            tx,
            &cms,
            "kraken.draft.create",
            who.clone(),
        )?)
    })?;
    let id: DraftId = serde_json::from_value(json!(receipt)["draft_id"].clone())?;
    let candidate = cms.submit_draft(id, 0)?;
    let comment: operations::Comment = serde_json::from_value(json!({
        "draft_id":id, "candidate":candidate.digest, "text":"private-discussion"
    }))?;
    store.write(|tx| {
        comment
            .preview(tx, &cms, actor)?
            .commit_audited(tx, &cms, "kraken.review.comment", who)?;
        Ok(())
    })?;
    let reviewer = AccountId::generate();
    cms.review(id, candidate.digest, reviewer, Approve)?;
    let backup = cms.export_history()?;
    let cutoff = Timestamp::now();
    for marker in [
        &account.to_string(),
        &token.to_string(),
        "private-brief",
        "private-discussion",
    ] {
        assert!(serde_json::to_string(&backup)?.contains(marker));
    }

    store.write(|tx| erase(tx, account))?;
    assert_eq!(cms.draft(id)?.status, DraftStatus::Discarded);
    assert!(cms.publish(id, candidate.digest, reviewer).is_err());
    assert!(store.read(|tx| discover(tx, reviewer))?);
    let recovery = tempfile::tempdir()?;
    let target = Store::open(recovery.path())?;
    let restored = Kraken::new(target.clone(), network);
    restored.import_history_with_privacy(&backup, &[account].into(), cutoff)?;
    assert!(!target.read(|tx| discover(tx, reviewer))?);
    for domain in [&cms, &restored] {
        let draft = domain.draft(id)?;
        assert_eq!(draft.status, DraftStatus::Discarded);
        assert!(draft.agent.is_none() && draft.candidate.is_none());
        let archive = domain.export_history()?;
        archive.verify(network)?;
        let text = serde_json::to_string(&archive)?;
        for marker in [
            &account.to_string(),
            &token.to_string(),
            "private-brief",
            "private-discussion",
        ] {
            assert!(!text.contains(marker));
        }
    }
    backup.verify(network)?;
    Ok(())
}

#[test]
fn collecting_an_already_expired_release_retires_its_remaining_author() -> TestResult {
    use atoll_kraken::retention::RetentionPolicy;
    let dir = tempfile::tempdir()?;
    let network = NetworkId::generate();
    let store = Store::open(dir.path())?;
    let cms = Kraken::new(store.clone(), network);
    let author = AccountId::generate();
    let next = AccountId::generate();
    let publish = |account| -> atoll_kraken::Result<_> {
        let draft = cms.create_draft("dev", "draft", account)?;
        let candidate = cms.submit_draft(draft.id, 0)?;
        cms.publish(draft.id, candidate.digest, account)
    };
    let old = publish(author)?;
    let current = publish(next)?;
    let policy = RetentionPolicy {
        keep_releases: 1,
        keep_revisions: 1,
        pinned: Default::default(),
    };
    let plan = cms.plan_retention(&policy)?;
    assert_eq!(plan.releases, [old.release]);
    let cutoff = Timestamp::now();
    store.write(|tx| retain(tx, cutoff))?;
    assert!(store.read(|tx| discover(tx, author))?);
    assert_eq!(store.read(|tx| preview(tx, cutoff))?, 0);
    cms.apply_retention(&policy, plan.digest)?;
    assert_eq!(store.read(|tx| preview(tx, cutoff))?, 1);
    assert_eq!(store.write(|tx| retain(tx, cutoff))?, 1);
    assert!(!store.read(|tx| discover(tx, author))?);
    assert!(store.read(|tx| discover(tx, next))?);
    assert_eq!(cms.release_audit(old.release)?.generation, 1);
    assert_eq!(cms.release(current.release)?, current);
    let archive = cms.export_history()?;
    archive.verify(network)?;
    assert!(!serde_json::to_string(&archive)?.contains(&author.to_string()));
    Ok(())
}

#[test]
fn erasure_during_an_unlocked_build_cannot_restore_the_author() -> TestResult {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let cms = Kraken::new(store.clone(), NetworkId::generate());
    let author = AccountId::generate();
    let draft = cms.create_draft("dev", "draft", author)?;
    let attempt = cms.submit_with(draft.id, 0, |_| {
        store.write(|tx| erase(tx, author))?;
        Ok(atoll_kraken::BuildOutput::default())
    });
    assert_eq!(attempt.unwrap_err().code, ErrorCode::Conflict);
    assert_eq!(cms.draft(draft.id)?.status, DraftStatus::Discarded);
    assert!(!store.read(|tx| discover(tx, author))?);
    Ok(())
}
