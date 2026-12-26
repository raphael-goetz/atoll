//! Account attribution across the installation. The privacy service verifies
//! ownership and runs these hooks inside its own audited transactions.
//!
//! Scan owner tables across all networks, including drafts and audit records
//! unreachable from the live content index. [crate::retention] alone owns
//! manifests, revision and generation tombstones, inventory and blob roots.

use std::collections::BTreeSet;

use atoll_store::{BlobId, ReadTransaction, Result, WriteTransaction};
use atoll_types::{AccountId, ApiError, ErrorCode, NetworkId, ReleaseId, Timestamp};
use serde::Serialize;

use crate::{
    Draft, DraftId, DraftStatus, ReleaseAudit, Review, ReviewDecision,
    distribution::rollout::{POLICY, Scope},
    draft::DRAFTS,
    history::{LOG, MutationAudit, Subject},
    operations::BRIEFS,
    release::{AUDIT, environment},
    retention::COLLECTED,
};

/// All Kraken tables with staff attribution or dependent private text.
pub const TABLES: &[&str] = &[DRAFTS.name, BRIEFS.name, AUDIT.name, LOG.name, POLICY.name];

/// A subject's role on a draft or release. The allowlist deliberately has no
/// account IDs, draft titles, discussion text, environment names or content.
#[derive(Serialize)]
pub struct Attribution {
    #[serde(skip_serializing_if = "Option::is_none")]
    draft: Option<DraftId>,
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

fn on_mutation(row: &MutationAudit, account: AccountId) -> bool {
    row.actor == Subject::Account(account) || row.approvals.contains(&account)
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
    tx.visit(LOG, |_, row| {
        found |= on_mutation(&row.value, account);
        Ok(())
    })?;
    tx.visit(POLICY, |_, row| {
        if let Some(guard) = row.value.rollout.and_then(|gate| gate.recovery) {
            found |= guard.authorized_by == account;
        }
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
        if !matches!(draft.status, DraftStatus::Published(_))
            && (draft.status != DraftStatus::Discarded
                || draft.discarded_at.is_some_and(|at| at > cutoff))
        {
            for (id, role) in [
                (draft.author, "author"),
                (draft.content_author, "content_author"),
            ] {
                if id == account {
                    rows.push(Attribution {
                        draft: Some(draft.id),
                        role,
                        at: draft.discarded_at,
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
                    draft: Some(draft.id),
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
                        draft: Some(audit.draft),
                        release: Some(audit.release),
                        role,
                        at: Some(audit.at),
                    });
                }
            }
        }
        Ok(())
    })?;
    tx.visit(LOG, |_, row| {
        let audit = row.value;
        if audit.at > cutoff {
            for (matched, role) in [
                (audit.actor == Subject::Account(account), "mutation_actor"),
                (audit.approvals.contains(&account), "mutation_approver"),
            ] {
                if matched {
                    rows.push(Attribution {
                        draft: None,
                        release: None,
                        role,
                        at: Some(audit.at),
                    });
                }
            }
        }
        Ok(())
    })?;
    tx.visit(POLICY, |_, row| {
        if let Some(guard) = row.value.rollout.and_then(|gate| gate.recovery)
            && guard.authorized_by == account
            && guard.authorized_at.is_some_and(|at| at > cutoff)
        {
            rows.push(Attribution {
                draft: None,
                release: None,
                role: "rollout_authorizer",
                at: guard.authorized_at,
            });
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
    briefs: Vec<(NetworkId, DraftId)>,
    mutations: Vec<(NetworkId, u64)>,
    guards: Vec<Scope>,
}

impl Changes {
    fn len(&self) -> usize {
        self.drafts.len()
            + self.publications.len()
            + self.briefs.len()
            + self.mutations.len()
            + self.guards.len()
    }
}

fn current_candidate(draft: &Draft) -> Option<BlobId> {
    draft.candidate.filter(|_| {
        !matches!(
            draft.status,
            DraftStatus::Published(_) | DraftStatus::Discarded
        )
    })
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
                if audit.at > cutoff {
                    false
                } else if audit.publisher != expired_actor() {
                    changes.closed.insert((key.0, audit.draft));
                    true
                } else {
                    // A later Kraken collection may have just removed the last
                    // operational reason to keep the original author.
                    audit.content_author != expired_actor() && tx.get(COLLECTED, &key)?.is_some()
                }
            }
        };
        if matched {
            changes.publications.push(key);
        }
        Ok(())
    })?;
    tx.visit(DRAFTS, |key, mut row| {
        let draft = &mut row.value;
        let matched = match action {
            Action::Erase(account) => on_draft(draft, account),
            Action::Expire(cutoff) => {
                // Discarded drafts have no deployment timestamp. A legacy
                // undated discard has no basis for continued attribution.
                if draft.status == DraftStatus::Discarded
                    && draft.discarded_at.is_none_or(|at| at <= cutoff)
                    && draft.author != expired_actor()
                {
                    changes.closed.insert(key);
                }
                changes.closed.contains(&key) || prune_reviews(draft, cutoff)
            }
        };
        if matched {
            changes.drafts.push(key);
            if (changes.closed.contains(&key)
                || matches!(action, Action::Erase(id) if draft.author == id))
                && tx.get(BRIEFS, &key)?.is_some()
            {
                changes.briefs.push(key);
            }
        }
        Ok(())
    })?;
    tx.visit(LOG, |key, row| {
        let audit = row.value;
        let affected = match action {
            Action::Erase(account) => on_mutation(&audit, account),
            Action::Expire(cutoff) => {
                audit.at <= cutoff
                    && (matches!(audit.actor, Subject::Account(_))
                        || audit.delegation.is_some()
                        || !audit.approvals.is_empty())
            }
        };
        if affected {
            changes.mutations.push(key);
        }
        Ok(())
    })?;
    tx.visit(POLICY, |key, row| {
        if let Some(guard) = row.value.rollout.and_then(|gate| gate.recovery) {
            let affected = match action {
                Action::Erase(account) => guard.authorized_by == account,
                Action::Expire(cutoff) => {
                    guard.authorized_by != expired_actor()
                        && guard.authorized_at.is_none_or(|at| at <= cutoff)
                }
            };
            if affected {
                changes.guards.push(key);
            }
        }
        Ok(())
    })?;
    Ok(changes)
}

fn missing() -> ApiError {
    ApiError::new(ErrorCode::Internal, "Missing Kraken attribution")
}

// Preserve the ordered evidence and recovery decision. Only the identity
// columns change. A late rejection must never copy the old authorizer back.
fn redact_history(
    tx: &mut impl WriteTransaction,
    changes: &Changes,
    account: Option<AccountId>,
    replacement: AccountId,
) -> Result<()> {
    for key in &changes.briefs {
        tx.delete(BRIEFS, key, None)?;
    }
    for key in &changes.mutations {
        let mut row = tx.get(LOG, key)?.ok_or_else(missing)?;
        let audit = &mut row.value;
        if account.is_none_or(|id| audit.actor == Subject::Account(id)) {
            if matches!(audit.actor, Subject::Account(_)) {
                audit.actor = Subject::Redacted;
            }
            audit.delegation = None;
        }
        audit
            .approvals
            .retain(|id| account.is_some_and(|erased| erased != *id));
        tx.put(LOG, key, audit, Some(row.version))?;
    }
    for key in &changes.guards {
        let mut row = tx.get(POLICY, key)?.ok_or_else(missing)?;
        let guard = row
            .value
            .rollout
            .as_mut()
            .and_then(|gate| gate.recovery.as_mut())
            .ok_or_else(missing)?;
        guard.authorized_by = replacement;
        tx.put(POLICY, key, &row.value, Some(row.version))?;
    }
    Ok(())
}

/// Count affected rows without changing any record.
pub fn preview(tx: &impl ReadTransaction, cutoff: Timestamp) -> Result<usize> {
    Ok(changes(tx, Action::Expire(cutoff))?.len())
}

/// Apply the same selection as [preview]. Original authorship is needed
/// while a retained release can be promoted under an independent-review
/// policy. [erase] also severs that link when an account is removed.
pub fn retain(tx: &mut impl WriteTransaction, cutoff: Timestamp) -> Result<usize> {
    let changes = changes(tx, Action::Expire(cutoff))?;
    let count = changes.len();
    redact_history(tx, &changes, None, expired_actor())?;
    for key in changes.publications {
        let mut row = tx.get(AUDIT, &key)?.ok_or_else(missing)?;
        row.value.author = expired_actor();
        row.value.publisher = expired_actor();
        row.value.approvers.clear();
        if tx.get(COLLECTED, &key)?.is_some() {
            row.value.content_author = expired_actor();
        }
        tx.put(AUDIT, &key, &row.value, Some(row.version))?;
    }
    for key in changes.drafts {
        let mut row = tx.get(DRAFTS, &key)?.ok_or_else(missing)?;
        let draft = &mut row.value;
        if changes.closed.contains(&key) {
            draft.author = expired_actor();
            draft.agent = None;
            draft.content_author = expired_actor();
        }
        prune_reviews(draft, cutoff);
        tx.put(DRAFTS, &key, draft, Some(row.version))?;
        if draft.status == DraftStatus::Discarded {
            crate::distribution::rollout::forget(tx, key.0, draft)?;
        }
    }
    Ok(count)
}

fn discarded_on_erasure(draft: &Draft, account: AccountId) -> bool {
    draft.author == account
        && !matches!(
            draft.status,
            DraftStatus::Published(_) | DraftStatus::Discarded
        )
}

/// Bind approval to each unfinished draft and its revision across all networks.
pub fn discarded_drafts(
    tx: &impl ReadTransaction,
    account: AccountId,
) -> Result<Vec<(NetworkId, DraftId, u64)>> {
    let mut drafts = Vec::new();
    tx.visit(DRAFTS, |(network, id), row| {
        if discarded_on_erasure(&row.value, account) {
            drafts.push((network, id, row.version));
        }
        Ok(())
    })?;
    Ok(drafts)
}

/// Sever all attribution to the erased account in the caller's transaction.
/// A random, unassigned replacement keeps distinct actors distinct in the
/// publication record. No mapping back to the original identity is stored.
pub fn erase(tx: &mut impl WriteTransaction, account: AccountId) -> Result<usize> {
    let changes = changes(tx, Action::Erase(account))?;
    let count = changes.len();
    let replacement = AccountId::generate();
    redact_history(tx, &changes, Some(account), replacement)?;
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
            // Pending edits bind the original author and agent in the reviewed
            // digest. Clearing the credential must not relax the human gate.
            if discarded_on_erasure(draft, account) {
                draft.status = DraftStatus::Discarded;
                draft.discarded_at = Some(Timestamp::now());
                draft.candidate = None;
            }
            draft.author = replacement;
            draft.agent = None;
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
            if review.agent.is_none()
                && current == Some(review.candidate)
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
                    agent: None,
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
