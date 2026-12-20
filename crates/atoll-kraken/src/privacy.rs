//! Account attribution across the installation. The privacy service verifies
//! ownership and runs these hooks inside its own audited transactions.
//!
//! Release manifests, candidate digests and revision blobs contain no account
//! fields. Only drafts and the separate publication records need handling.

use std::collections::BTreeSet;

use atoll_store::{BlobId, ReadTransaction, Result, WriteTransaction, WriteTx};
use atoll_types::{AccountId, ApiError, ErrorCode, NetworkId, ReleaseId, Timestamp};
use serde::Serialize;

use crate::{
    Draft, DraftId, DraftStatus, ReleaseAudit, Review, ReviewDecision,
    draft::DRAFTS,
    release::{AUDIT, environment},
};

/// All Kraken tables containing staff identities.
pub const TABLES: &[&str] = &[DRAFTS.name, AUDIT.name];

/// A subject's role on a draft or release. The allowlist deliberately has no
/// account IDs, draft titles, discussion text, environment names or content.
#[derive(Serialize)]
pub struct Attribution {
    draft: DraftId,
    role: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    at: Option<Timestamp>,
    #[serde(skip_serializing_if = "Option::is_none")]
    release: Option<ReleaseId>,
}

fn on_draft(item: &Draft, account: AccountId) -> bool {
    item.author == account
        || item.content_author == account
        || item.reviews.iter().any(|r| r.reviewer == account)
}

fn on_release(item: &ReleaseAudit, account: AccountId) -> bool {
    item.author == account
        || item.content_author == account
        || item.publisher == account
        || item.approvers.contains(&account)
}

/// Discover references including expired records pending enforcement.
pub fn discover(tx: &impl ReadTransaction, account: AccountId) -> Result<bool> {
    let mut found = false;
    tx.visit(DRAFTS, |_, row| {
        found |= on_draft(&row.value, account);
        Ok(())
    })?;
    tx.visit(AUDIT, |_, row| {
        found |= on_release(&row.value, account);
        Ok(())
    })?;
    Ok(found)
}

/// Export only the matching roles, even when other people reviewed or
/// published the same work. Use the installation's audit cutoff.
pub fn export(
    tx: &impl ReadTransaction,
    account: AccountId,
    cutoff: Timestamp,
) -> Result<Vec<Attribution>> {
    let mut rows = Vec::new();
    tx.visit(DRAFTS, |_, row| {
        let draft = row.value;
        // Closed drafts are represented by their dated publication record.
        if !matches!(draft.status, DraftStatus::Published(_)) {
            for (id, role) in [
                (draft.author, "author"),
                (draft.content_author, "content_author"),
            ] {
                if id == account {
                    rows.push(Attribution {
                        draft: draft.id,
                        role,
                        at: None,
                        release: None,
                    });
                }
            }
        }
        for review in draft.reviews {
            if review.reviewer == account && review.at > cutoff {
                let role = match review.decision {
                    ReviewDecision::Comment(_) => "comment",
                    ReviewDecision::RequestChanges(_) => "request_changes",
                    ReviewDecision::Approve => "approve",
                };
                rows.push(Attribution {
                    draft: draft.id,
                    role,
                    at: Some(review.at),
                    release: None,
                });
            }
        }
        Ok(())
    })?;
    tx.visit(AUDIT, |_, row| {
        let audit = row.value;
        if audit.at > cutoff && audit.publisher != expired_actor() {
            for (matched, role) in [
                (audit.author == account, "author"),
                (audit.content_author == account, "content_author"),
                (audit.publisher == account, "publisher"),
                (audit.approvers.contains(&account), "approver"),
            ] {
                if matched {
                    rows.push(Attribution {
                        draft: audit.draft,
                        release: Some(audit.release),
                        role,
                        at: Some(audit.at),
                    });
                }
            }
        }
        Ok(())
    })?;
    Ok(rows)
}

// Reserved for expired actor fields. No account is created for this marker.
pub(crate) fn expired_actor() -> AccountId {
    AccountId::from_ulid(0_u128.into())
}

#[derive(Clone, Copy)]
enum Action {
    Erase(AccountId),
    Expire(Timestamp),
}

#[derive(Default)]
struct Changes {
    drafts: Vec<(NetworkId, DraftId)>,
    publications: Vec<(NetworkId, ReleaseId)>,
    closed: BTreeSet<(NetworkId, DraftId)>,
}

impl Changes {
    fn len(&self) -> usize {
        self.drafts.len() + self.publications.len()
    }
}

fn current_candidate(draft: &Draft) -> Option<BlobId> {
    draft
        .candidate
        .filter(|_| !matches!(draft.status, DraftStatus::Published(_)))
}

// Votes still gating an open candidate are operational. Expire discussion,
// including the text of a blocking decision, without lifting the block.
fn prune_reviews(draft: &mut Draft, cutoff: Timestamp) -> bool {
    let current = current_candidate(draft);
    let mut changed = false;
    draft.reviews.retain_mut(|review| {
        if review.at <= cutoff {
            if current != Some(review.candidate)
                || matches!(review.decision, ReviewDecision::Comment(_))
            {
                changed = true;
                return false;
            }
            if let ReviewDecision::RequestChanges(text) = &mut review.decision {
                changed |= !text.is_empty();
                text.clear();
            }
        }
        true
    });
    changed
}

fn changes(tx: &impl ReadTransaction, action: Action) -> Result<Changes> {
    // Keep only affected keys in memory. Load one full draft at a time.
    let mut changes = Changes::default();
    tx.visit(AUDIT, |key, row| {
        let audit = &row.value;
        let matched = match action {
            Action::Erase(account) => on_release(audit, account),
            Action::Expire(cutoff) => {
                if audit.at <= cutoff && audit.publisher != expired_actor() {
                    changes.closed.insert((key.0, audit.draft));
                    true
                } else {
                    false
                }
            }
        };
        if matched {
            changes.publications.push(key);
        }
        Ok(())
    })?;
    tx.visit(DRAFTS, |key, mut row| {
        let matched = match action {
            Action::Erase(account) => on_draft(&row.value, account),
            Action::Expire(cutoff) => {
                changes.closed.contains(&key) || prune_reviews(&mut row.value, cutoff)
            }
        };
        if matched {
            changes.drafts.push(key);
        }
        Ok(())
    })?;
    Ok(changes)
}

fn missing() -> ApiError {
    ApiError::new(ErrorCode::Internal, "Missing Kraken attribution")
}

/// Count affected rows without changing any record.
pub fn preview(tx: &impl ReadTransaction, cutoff: Timestamp) -> Result<usize> {
    Ok(changes(tx, Action::Expire(cutoff))?.len())
}

/// Apply the same selection as [preview]. Original authorship is needed
/// while a retained release can be promoted under an independent-review
/// policy. [erase] also severs that link when an account is removed.
pub fn retain(tx: &mut WriteTx, cutoff: Timestamp) -> Result<usize> {
    let changes = changes(tx, Action::Expire(cutoff))?;
    let count = changes.len();
    for key in changes.publications {
        let mut row = tx.get(AUDIT, &key)?.ok_or_else(missing)?;
        row.value.author = expired_actor();
        row.value.publisher = expired_actor();
        row.value.approvers.clear();
        tx.put(AUDIT, &key, &row.value, Some(row.version))?;
    }
    for key in changes.drafts {
        let mut row = tx.get(DRAFTS, &key)?.ok_or_else(missing)?;
        let draft = &mut row.value;
        if changes.closed.contains(&key) {
            draft.author = expired_actor();
            draft.content_author = expired_actor();
        }
        prune_reviews(draft, cutoff);
        tx.put(DRAFTS, &key, draft, Some(row.version))?;
    }
    Ok(count)
}

/// Sever all attribution to the erased account in the caller's transaction.
/// A random, unassigned replacement keeps distinct actors distinct in the
/// publication record. No mapping back to the original identity is stored.
pub fn erase(tx: &mut WriteTx, account: AccountId) -> Result<usize> {
    let changes = changes(tx, Action::Erase(account))?;
    let count = changes.len();
    let replacement = AccountId::generate();
    for key in changes.publications {
        let mut row = tx.get(AUDIT, &key)?.ok_or_else(missing)?;
        let audit = &mut row.value;
        for id in [
            &mut audit.author,
            &mut audit.content_author,
            &mut audit.publisher,
        ] {
            if *id == account {
                *id = replacement;
            }
        }
        if audit.approvers.remove(&account) {
            audit.approvers.insert(replacement);
        }
        tx.put(AUDIT, &key, audit, Some(row.version))?;
    }
    for key in changes.drafts {
        let mut row = tx.get(DRAFTS, &key)?.ok_or_else(missing)?;
        let draft = &mut row.value;
        if draft.author == account {
            draft.author = replacement;
        }
        if draft.content_author == account {
            draft.content_author = replacement;
        }
        // Withdraw the erased account's approval. Never let erasure of a
        // reviewer turn a blocked submission into an approved one.
        let current = current_candidate(draft);
        let mut vote = None;
        draft.reviews.retain(|review| {
            if review.reviewer != account {
                return true;
            }
            if current == Some(review.candidate)
                && !matches!(review.decision, ReviewDecision::Comment(_))
            {
                vote = Some((
                    review.candidate,
                    review.at,
                    matches!(review.decision, ReviewDecision::RequestChanges(_)),
                ));
            }
            false
        });
        if let Some((candidate, at, blocked)) = vote {
            if blocked {
                draft.reviews.push(Review {
                    reviewer: replacement,
                    candidate,
                    at,
                    decision: ReviewDecision::RequestChanges(String::new()),
                });
            }
            let policy = environment(tx, key.0, &draft.environment)?.settings.review;
            draft.status = draft.evaluate(policy);
        }
        tx.put(DRAFTS, &key, draft, Some(row.version))?;
    }
    Ok(count)
}
