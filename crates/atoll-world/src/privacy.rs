//! Map access, review pins and release attribution. Revision blobs and
//! gameplay evidence contain no reviewer fields and never need rewriting.

use atoll_store::{BlobId, ReadTransaction, Record, WriteTransaction, WriteTx};
use atoll_types::{ApiError, ErrorCode, Timestamp};
use serde_json::{Value, json};

use crate::{
    MapAccess, MapId, MapRelease, MapReleaseId, ReleaseIndex, ReviewThread,
    access::POLICIES,
    release::{INDEX, RELEASES},
    review::THREADS,
};

/// All map tables containing an authenticated subject.
pub const TABLES: &[&str] = &[POLICIES.name, THREADS.name, INDEX.name, RELEASES.name];

/// Exclusive lower bounds for the two kinds of map history.
#[derive(Clone, Copy)]
pub struct Cutoffs {
    /// Time of the comment or resolution.
    pub notes: Timestamp,
    /// Time of publication, or submission for a rejected candidate.
    pub audit: Timestamp,
}

impl Cutoffs {
    fn expired(&self, millis: u64) -> bool {
        i128::from(millis) <= i128::from(self.audit.into_jiff().as_millisecond())
    }
}

/// A policy with no remaining administrator would lock out the map. Transfer
/// administration before approving the erasure. Never remove the restriction.
pub fn erasable(tx: &impl ReadTransaction, actors: &[String]) -> Result<(), ApiError> {
    let mut blocked = false;
    tx.visit(POLICIES, |_, row| {
        if let Some(acl) = row.value {
            blocked |= actors.iter().any(|id| acl.administers(id))
                && !acl
                    .world
                    .keys()
                    .any(|id| !actors.contains(id) && acl.administers(id));
        }
        Ok(())
    })?;
    if blocked {
        return Err(ApiError::new(
            ErrorCode::Conflict,
            "Assign another administrator for the map and every protected region before erasing this account",
        ));
    }
    Ok(())
}

/// Include expired attributions awaiting their sweep. Do not copy prose into
/// the archive, even for an author's own notes: they can quote other people.
pub fn discover(tx: &impl ReadTransaction, actors: &[String]) -> Result<bool, ApiError> {
    Ok(!activity(tx, actors, None)?.is_empty())
}

/// Only the subject's activity. No scope, map, coordinates, ACL lists,
/// comments, other votes or evidence objects cross this boundary.
pub fn export(
    tx: &impl ReadTransaction,
    actors: &[String],
    cutoffs: Cutoffs,
) -> Result<Vec<Value>, ApiError> {
    activity(tx, actors, Some(cutoffs))
}

fn activity(
    tx: &impl ReadTransaction,
    actors: &[String],
    cutoffs: Option<Cutoffs>,
) -> Result<Vec<Value>, ApiError> {
    let mut rows = Vec::new();
    tx.visit(POLICIES, |_, row| {
        if let Some(acl) = row.value {
            for grants in std::iter::once(&acl.world).chain(acl.regions.values()) {
                for actor in actors {
                    if let Some(actions) = grants.get(actor) {
                        rows.push(json!({"activity":"access","actions":actions}));
                    }
                }
            }
        }
        Ok(())
    })?;
    let visible = |at| cutoffs.is_none_or(|c| at > c.notes);
    tx.visit(THREADS, |_, row| {
        for thread in row.value {
            for note in thread.notes {
                if actors.contains(&note.author) && visible(note.at) {
                    rows.push(json!({"activity":"comment","at":note.at}));
                }
            }
            if let Some((actor, at)) = thread.resolved
                && actors.contains(&actor)
                && visible(at)
            {
                rows.push(json!({"activity":"resolve","at":at}));
            }
        }
        Ok(())
    })?;
    tx.visit(INDEX, |_, row| {
        for candidate in row.value.candidates.values() {
            // Published votes are counted once, from the release itself.
            if candidate.published.is_none() {
                if candidate
                    .changes_requested_by
                    .as_ref()
                    .is_some_and(|id| actors.contains(id))
                    && cutoffs.is_none_or(|c| {
                        !c.expired(candidate.key.candidate.into_ulid().timestamp_ms())
                    })
                {
                    rows.push(json!({"activity":"request_changes"}));
                }
                for vote in &candidate.approvals {
                    if actors.contains(&vote.reviewer) {
                        rows.push(json!({"activity":"approve"}));
                    }
                }
            }
        }
        Ok(())
    })?;
    tx.visit(RELEASES, |_, row| {
        if cutoffs.is_none_or(|c| !c.expired(row.value.id.into_ulid().timestamp_ms())) {
            for vote in row.value.approvals {
                if actors.contains(&vote.reviewer) {
                    rows.push(json!({"activity":"published_approval"}));
                }
            }
        }
        Ok(())
    })?;
    Ok(rows)
}

#[derive(Clone, Copy)]
enum Selection<'a> {
    Erase(&'a [String]),
    Expire(Cutoffs),
}

impl Selection<'_> {
    fn note(self, actor: &String, at: Timestamp) -> bool {
        match self {
            Self::Erase(ids) => ids.contains(actor),
            Self::Expire(c) => at <= c.notes,
        }
    }

    fn vote(self, actor: &String, closed: Option<u64>) -> bool {
        !actor.is_empty()
            && match self {
                Self::Erase(ids) => ids.contains(actor),
                Self::Expire(c) => closed.is_some_and(|ms| c.expired(ms)),
            }
    }
}

type Updates<K, V> = Vec<(K, Record<V>)>;

#[derive(Default)]
struct Changes {
    policies: Updates<(String, MapId), Option<MapAccess>>,
    threads: Updates<(String, MapId, BlobId), Vec<ReviewThread>>,
    indexes: Updates<(String, MapId), ReleaseIndex>,
    releases: Updates<(String, MapId, MapReleaseId), MapRelease>,
}

impl Changes {
    fn len(&self) -> usize {
        self.policies.len() + self.threads.len() + self.indexes.len() + self.releases.len()
    }

    fn apply(self, tx: &mut WriteTx) -> Result<usize, ApiError> {
        let count = self.len();
        for (key, row) in self.policies {
            tx.put(POLICIES, &key, &row.value, Some(row.version))?;
        }
        for (key, row) in self.threads {
            tx.put(THREADS, &key, &row.value, Some(row.version))?;
        }
        for (key, row) in self.indexes {
            tx.put(INDEX, &key, &row.value, Some(row.version))?;
        }
        for (key, row) in self.releases {
            tx.put(RELEASES, &key, &row.value, Some(row.version))?;
        }
        Ok(count)
    }
}

fn changes(tx: &impl ReadTransaction, selection: Selection<'_>) -> Result<Changes, ApiError> {
    let mut changes = Changes::default();
    if let Selection::Erase(ids) = selection {
        erasable(tx, ids)?;
        tx.visit(POLICIES, |key, mut row| {
            let mut changed = false;
            if let Some(acl) = &mut row.value {
                for grants in std::iter::once(&mut acl.world).chain(acl.regions.values_mut()) {
                    for id in ids {
                        changed |= grants.remove(id).is_some();
                    }
                }
            }
            if changed {
                changes.policies.push((key, row));
            }
            Ok(())
        })?;
    }
    tx.visit(THREADS, |key, mut row| {
        let mut changed = false;
        for thread in &mut row.value {
            let before = thread.notes.len();
            thread.notes.retain(|n| !selection.note(&n.author, n.at));
            changed |= before != thread.notes.len();
            if let Some((actor, at)) = &mut thread.resolved
                && !actor.is_empty()
                && selection.note(actor, *at)
            {
                // A resolved thread must never reopen through erasure.
                actor.clear();
                changed = true;
            }
        }
        if changed {
            // Keep only the high-water mark to prevent reuse of a pin ID.
            let last = row.value.last().map(|t| t.id);
            row.value
                .retain(|t| !t.notes.is_empty() || Some(t.id) == last);
            if let Some(pin) = row.value.last_mut().filter(|t| t.notes.is_empty()) {
                pin.dimension.clear();
                pin.position = [0; 3];
                pin.resolved = None;
            }
            changes.threads.push((key, row));
        }
        Ok(())
    })?;
    tx.visit(INDEX, |key, mut row| {
        let mut changed = false;
        for candidate in row.value.candidates.values_mut() {
            let published = candidate.published.map(|id| id.into_ulid().timestamp_ms());
            let before = candidate.approvals.len();
            candidate.approvals.retain_mut(|vote| {
                if selection.vote(&vote.reviewer, published) {
                    if published.is_none() {
                        return false;
                    }
                    vote.reviewer.clear();
                    changed = true;
                }
                true
            });
            changed |= before != candidate.approvals.len();
            if let Some(actor) = &mut candidate.changes_requested_by
                && selection.vote(
                    actor,
                    Some(candidate.key.candidate.into_ulid().timestamp_ms()),
                )
            {
                // Presence blocks this submission even after attribution goes.
                actor.clear();
                changed = true;
            }
        }
        if changed {
            changes.indexes.push((key, row));
        }
        Ok(())
    })?;
    tx.visit(RELEASES, |key, mut row| {
        let published = row.value.id.into_ulid().timestamp_ms();
        let mut changed = false;
        for vote in &mut row.value.approvals {
            if selection.vote(&vote.reviewer, Some(published)) {
                vote.reviewer.clear();
                changed = true;
            }
        }
        if changed {
            changes.releases.push((key, row));
        }
        Ok(())
    })?;
    Ok(changes)
}

/// Withdraw live grants and unpublished approvals. Preserve publication
/// evidence and closed decisions without a link back to the reviewer.
pub fn erase(tx: &mut WriteTx, actors: &[String]) -> Result<(), ApiError> {
    changes(tx, Selection::Erase(actors))?.apply(tx)?;
    Ok(())
}

/// Count the rows that the same retention sweep would change.
pub fn expired(tx: &impl ReadTransaction, cutoffs: Cutoffs) -> Result<usize, ApiError> {
    Ok(changes(tx, Selection::Expire(cutoffs))?.len())
}

/// Remove expired review notes and anonymize old closed decisions.
pub fn retain(tx: &mut WriteTx, cutoffs: Cutoffs) -> Result<usize, ApiError> {
    changes(tx, Selection::Expire(cutoffs))?.apply(tx)
}

#[cfg(test)]
mod tests {
    use std::{collections::BTreeMap, time::Duration};

    use atoll_store::{Storage, Store};

    use super::*;
    use crate::{
        Approval, Candidate, CandidateId, CandidateKey, MapAction, ReleaseProfile, ReviewNote,
        ValidationEvidence, ValidationProfile,
    };

    fn policy() -> MapAccess {
        let grants = BTreeMap::from([
            (
                "subject".to_owned(),
                [MapAction::Admin, MapAction::Review].into(),
            ),
            ("other".to_owned(), [MapAction::Admin].into()),
        ]);
        MapAccess {
            world: grants.clone(),
            regions: BTreeMap::from([("spawn".into(), grants)]),
        }
    }

    #[test]
    fn erasure_cannot_orphan_a_map_or_relax_a_region() -> atoll_store::Result<()> {
        let temp = tempfile::tempdir()?;
        let store = Store::open(temp.path())?;
        let key = ("scope".to_owned(), MapId::generate());
        let actors = ["subject".to_owned()];
        let mut acl = policy();
        acl.regions.get_mut("spawn").unwrap().remove("other");
        store.write(|tx| {
            tx.put(POLICIES, &key, &Some(acl.clone()), None)?;
            Ok(())
        })?;
        let refusal = store
            .write(|tx| {
                erase(tx, &actors)?;
                Ok(())
            })
            .unwrap_err();
        assert_eq!(ApiError::from(refusal).code, ErrorCode::Conflict);
        store.write(|tx| {
            assert_eq!(tx.get(POLICIES, &key)?.unwrap().value, Some(acl));
            tx.put(POLICIES, &key, &Some(policy()), None)?;
            erase(tx, &actors)?;
            let remaining = tx.get(POLICIES, &key)?.unwrap().value.unwrap();
            assert!(remaining.administers("other"));
            assert!(!remaining.world.contains_key("subject"));
            assert!(!remaining.regions["spawn"].contains_key("subject"));
            assert!(!discover(tx, &actors)?);
            Ok(())
        })
    }

    #[test]
    fn hide_expired_notes_before_sweep_and_preserve_pin_identity() -> atoll_store::Result<()> {
        let temp = tempfile::tempdir()?;
        let store = Store::open(temp.path())?;
        let cutoff = Timestamp::now();
        let recent = cutoff.checked_add(Duration::from_secs(1)).unwrap();
        let limits = Cutoffs {
            notes: cutoff,
            audit: cutoff,
        };
        let key = (
            "scope".to_owned(),
            MapId::generate(),
            BlobId::digest(b"revision"),
        );
        let actors = ["subject".to_owned()];
        let note = |author: &str, at| ReviewNote {
            author: author.into(),
            at,
            text: format!("private {author}"),
        };
        let thread = |id, notes| ReviewThread {
            id,
            notes,
            dimension: "world".into(),
            position: [1, 2, 3],
            resolved: None,
        };
        let mut mixed = thread(2, vec![note("subject", recent), note("other", recent)]);
        mixed.resolved = Some(("subject".into(), recent));
        store.write(|tx| {
            let threads = vec![
                thread(1, vec![note("subject", cutoff)]),
                mixed,
                thread(3, vec![note("subject", recent)]),
            ];
            tx.put(THREADS, &key, &threads, None)?;
            let rows = export(tx, &actors, limits)?;
            assert_eq!(rows.len(), 3);
            for hidden in ["subject", "other", "private", "world", "position"] {
                assert!(!json!(rows).to_string().contains(hidden));
            }
            assert_eq!(expired(tx, limits)?, 1);
            assert_eq!(retain(tx, limits)?, 1);
            assert_eq!(retain(tx, limits)?, 0);
            erase(tx, &actors)?;
            assert!(!discover(tx, &actors)?);
            let threads = tx.get(THREADS, &key)?.unwrap().value;
            assert_eq!(threads.len(), 2);
            assert_eq!(threads[0].id, 2);
            assert_eq!(threads[0].notes.len(), 1);
            assert_eq!(threads[0].notes[0].author, "other");
            assert_eq!(threads[0].resolved, Some((String::new(), recent)));
            assert_eq!(threads[1].id, 3);
            assert!(threads[1].notes.is_empty());
            assert!(threads[1].dimension.is_empty());
            assert_eq!(threads[1].position, [0; 3]);
            Ok(())
        })
    }

    #[test]
    fn votes_expire_only_after_closure_and_erasure_keeps_blocks_and_evidence()
    -> atoll_store::Result<()> {
        let temp = tempfile::tempdir()?;
        let store = Store::open(temp.path())?;
        let digest = BlobId::digest(b"evidence");
        let map = MapId::generate();
        let key = CandidateKey {
            map,
            candidate: CandidateId::generate(),
            revision: digest,
        };
        let evidence = ValidationEvidence {
            key,
            digest,
            profile: digest,
            size_bytes: 123,
        };
        let votes = ["subject", "other"]
            .map(|actor| Approval {
                key,
                reviewer: actor.into(),
                evidence: digest,
            })
            .to_vec();
        let release = MapRelease {
            id: MapReleaseId::generate(),
            candidate: key,
            approvals: votes.clone(),
            evidence: evidence.clone(),
            profile: ReleaseProfile {
                digest,
                profile: ValidationProfile::vanilla(digest),
            },
            worlds: BTreeMap::new(),
        };
        let mut index = ReleaseIndex::default();
        for branch in ["open", "rejected", "published"] {
            let blocked = branch == "rejected";
            index.candidates.insert(
                branch.into(),
                Candidate {
                    key,
                    branch: branch.into(),
                    evidence: Some(evidence.clone()),
                    approvals: if blocked { Vec::new() } else { votes.clone() },
                    changes_requested_by: blocked.then(|| "subject".into()),
                    published: (branch == "published").then_some(release.id),
                },
            );
        }
        let subject = ["subject".to_owned()];
        let index_key = ("scope".to_owned(), map);
        let release_key = ("scope".to_owned(), map, release.id);
        let future = Timestamp::now()
            .checked_add(Duration::from_secs(2))
            .unwrap();
        let limits = Cutoffs {
            notes: future,
            audit: future,
        };
        store.write(|tx| {
            tx.put(INDEX, &index_key, &index, None)?;
            tx.put(RELEASES, &release_key, &release, None)?;
            assert_eq!(
                export(tx, &subject, limits)?,
                [json!({"activity":"approve"})]
            );
            assert_eq!(expired(tx, limits)?, 2);
            erase(tx, &subject)?;
            let index = tx.get(INDEX, &index_key)?.unwrap().value;
            assert_eq!(index.candidates["open"].approvals, votes[1..]);
            assert_eq!(
                index.candidates["rejected"].changes_requested_by.as_deref(),
                Some("")
            );
            let published = tx.get(RELEASES, &release_key)?.unwrap().value;
            assert_eq!(published.evidence, evidence);
            assert_eq!(published.approvals, index.candidates["published"].approvals);
            assert_eq!(published.approvals[0].reviewer, "");
            assert_eq!(published.approvals[1].reviewer, "other");
            assert!(!discover(tx, &subject)?);
            assert_eq!(retain(tx, limits)?, 2);
            assert_eq!(retain(tx, limits)?, 0);
            assert!(
                discover(tx, &["other".into()])?,
                "an active vote must remain"
            );
            Ok(())
        })
    }
}
