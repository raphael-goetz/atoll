//! Review decisions bind to one frozen submission and its destination policy.

use atoll_kraken::{
    Candidate, DraftEdit, DraftStatus, EnvironmentSettings, Kraken,
    ReviewDecision::{Approve, Comment, RequestChanges},
    ReviewPolicy, Schema,
};
use atoll_store::Store;
use atoll_types::{AccountId, ErrorCode, NetworkId};
use serde_json::json;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn submit(cms: &Kraken, target: &str, author: AccountId) -> TestResult<Candidate> {
    cms.register_schema(Schema::new("card", 1, json!({"type":"string"})))?;
    let card = cms.create("hub:card".parse()?, "card", 1, json!("Welcome"))?;
    let draft = cms.create_draft(target, "Greeting", author)?;
    let saved = cms.save_draft(
        draft.id,
        draft.edit_version,
        &[DraftEdit::Pin(card.reference())],
    )?;
    Ok(cms.submit_draft(saved.id, saved.edit_version)?)
}

#[test]
fn a_host_with_a_check_does_not_approve_a_submission_that_nobody_checked() -> TestResult {
    let dir = tempfile::tempdir()?;
    let earlier = Kraken::new(Store::open(dir.path())?, NetworkId::generate());
    let host = earlier.clone().with_release_check(|_| Ok(None));
    let old = submit(&earlier, "production", AccountId::generate())?;
    let reviewer = AccountId::generate();
    let vote = |decision| host.review(old.draft, old.digest, reviewer, decision);
    let refused = vote(Approve).unwrap_err();
    assert_eq!(refused.code, ErrorCode::Conflict);
    assert!(refused.message.contains("before the upgrade"), "{refused}");
    assert_eq!(host.draft(old.draft)?.status, DraftStatus::InReview);
    vote(Comment("Submit it again".into()))?;

    let version = host.draft(old.draft)?.edit_version;
    let new = host.submit_draft(old.draft, version)?;
    let approved = host.review(new.draft, new.digest, reviewer, Approve)?;
    assert_eq!(approved.status, DraftStatus::Approved);
    Ok(())
}

#[test]
fn edits_preserve_discussion_but_require_fresh_decisions() -> TestResult {
    let dir = tempfile::tempdir()?;
    let cms = Kraken::new(Store::open(dir.path())?, NetworkId::generate());
    let author = AccountId::generate();
    let reviewer = AccountId::generate();
    let other = AccountId::generate();
    let first = submit(&cms, "production", author)?;
    let id = first.draft;
    let vote = |who, decision| cms.review(id, first.digest, who, decision);
    assert_eq!(vote(reviewer, Approve)?.status, DraftStatus::Approved);
    vote(other, RequestChanges("Check the wording".into()))?;
    let blocked = vote(other, Comment("Check the title too".into()))?;
    assert_eq!(blocked.status, DraftStatus::ChangesRequested);
    assert_eq!(
        cms.publish(id, first.digest, author).unwrap_err().code,
        ErrorCode::Conflict
    );
    assert_eq!(
        cms.submit_draft(id, first.edit_version).unwrap_err().code,
        ErrorCode::Conflict
    );
    let approved = vote(other, Approve)?;
    assert_eq!(approved.status, DraftStatus::Approved);

    let title = cms.create("hub:title".parse()?, "card", 1, json!("Lobby"))?;
    let edited = cms.save_draft(id, first.edit_version, &[DraftEdit::Pin(title.reference())])?;
    assert_eq!(edited.status, DraftStatus::Editing);
    assert_eq!(edited.candidate, None);
    assert_eq!(edited.reviews, approved.reviews);
    assert_eq!(edited.reviews.len(), 4);
    assert!(edited.reviews.iter().all(|r| r.candidate == first.digest));
    let second = cms.submit_draft(id, edited.edit_version)?;
    assert_ne!(second.digest, first.digest);
    assert_eq!(cms.draft(id)?.status, DraftStatus::InReview);
    for decision in [
        Approve,
        Comment("Late".into()),
        RequestChanges("Late".into()),
    ] {
        assert_eq!(
            vote(reviewer, decision).unwrap_err().code,
            ErrorCode::Conflict
        );
    }
    for digest in [first.digest, second.digest] {
        assert_eq!(
            cms.publish(id, digest, author).unwrap_err().code,
            ErrorCode::Conflict
        );
    }
    cms.review(id, second.digest, reviewer, Approve)?;
    let release = cms.publish(id, second.digest, author)?;
    assert_eq!(
        cms.release_audit(release.release)?.approvers,
        [reviewer].into()
    );
    assert_eq!(cms.candidate(first.digest)?, first);
    Ok(())
}

#[test]
fn production_promotion_requires_independence_from_both_authors() -> TestResult {
    let dir = tempfile::tempdir()?;
    let cms = Kraken::new(Store::open(dir.path())?, NetworkId::generate());
    let author = AccountId::generate();
    let proposer = AccountId::generate();
    let reviewer = AccountId::generate();
    let source = submit(&cms, "dev", author)?;
    let dev = cms.publish(source.draft, source.digest, author)?;
    let promotion = cms.promote(dev.release, "production", proposer)?;
    let target = cms.submit_draft(promotion.id, promotion.edit_version)?;
    assert_ne!(source.digest, target.digest);
    for account in [author, proposer] {
        assert_eq!(
            cms.review(promotion.id, target.digest, account, Approve)
                .unwrap_err()
                .code,
            ErrorCode::Forbidden
        );
    }
    // A transfer is locked to its retained source. A stale change request
    // cannot leave it unreviewable after the destination policy changes.
    cms.review(
        promotion.id,
        target.digest,
        reviewer,
        RequestChanges("Recheck the destination".into()),
    )?;
    assert!(
        cms.submit_draft(promotion.id, promotion.edit_version)
            .is_err()
    );
    let env = cms.environment("production")?;
    let mut settings = env.settings;
    settings.capabilities.insert("displays".into());
    cms.configure_environment("production", env.settings_version, settings)?;
    let new_target = cms.submit_draft(promotion.id, promotion.edit_version)?;
    assert_ne!(target.digest, new_target.digest);
    assert_eq!(target.manifest.digest, new_target.manifest.digest);
    assert_eq!(
        cms.publish(promotion.id, new_target.digest, proposer)
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    );
    assert_eq!(cms.active_release("production")?, None);
    cms.review(promotion.id, new_target.digest, reviewer, Approve)?;
    let deployed = cms.publish(promotion.id, new_target.digest, proposer)?;
    assert_eq!(deployed.digest, dev.digest);
    assert_eq!(deployed.content, dev.content);
    let audit = cms.release_audit(deployed.release)?;
    assert_eq!(audit.author, proposer);
    assert_eq!(audit.content_author, author);
    assert_eq!(audit.approvers, [reviewer].into());
    Ok(())
}

#[test]
fn custom_threshold_counts_distinct_accounts_and_settings_invalidate_approval() -> TestResult {
    let dir = tempfile::tempdir()?;
    let cms = Kraken::new(Store::open(dir.path())?, NetworkId::generate());
    let author = AccountId::generate();
    let reviewer = AccountId::generate();
    let settings = EnvironmentSettings {
        review: ReviewPolicy {
            required_approvals: 2,
            exclude_author: false,
        },
        ..EnvironmentSettings::default()
    };
    let env = cms.create_environment("preview", settings)?;
    let first = submit(&cms, "preview", author)?;
    let id = first.draft;
    for _ in 0..2 {
        assert_eq!(
            cms.review(id, first.digest, author, Approve)?.status,
            DraftStatus::InReview
        );
    }
    assert_eq!(
        cms.publish(id, first.digest, author).unwrap_err().code,
        ErrorCode::Conflict
    );
    assert_eq!(
        cms.review(id, first.digest, reviewer, Approve)?.status,
        DraftStatus::Approved
    );

    let mut settings = env.settings;
    settings.review = ReviewPolicy {
        required_approvals: 1,
        exclude_author: true,
    };
    let updated = cms.configure_environment("preview", env.settings_version, settings)?;
    assert_eq!(
        cms.publish(id, first.digest, author).unwrap_err().code,
        ErrorCode::Conflict
    );
    assert_eq!(
        cms.review(id, first.digest, reviewer, Approve)
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    );
    let second = cms.submit_draft(id, first.edit_version)?;
    assert_eq!(second.settings_version, updated.settings_version);
    assert_eq!(second.manifest.digest, first.manifest.digest);
    assert_ne!(second.digest, first.digest);
    assert_eq!(cms.draft(id)?.status, DraftStatus::InReview);
    assert_eq!(
        cms.review(id, second.digest, author, Approve)
            .unwrap_err()
            .code,
        ErrorCode::Forbidden
    );
    cms.review(id, second.digest, reviewer, Approve)?;
    cms.publish(id, second.digest, author)?;
    Ok(())
}
