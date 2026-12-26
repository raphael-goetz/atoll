//! Revision comments live outside the immutable manifest and release graph.
use atoll_store::{BlobId, ReadTransaction, Table, WriteTransaction, WriteTx};
use atoll_types::Timestamp;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{MapAction, MapId, MapStore, Result, ReviewTarget, WorldError, access, invalid};

type Key = (String, MapId, BlobId);
pub(crate) const THREADS: Table<Key, Vec<ReviewThread>> = Table::new("world.review_threads", 1);

/// One note on a review pin.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct ReviewNote {
    /// Authenticated subject.
    pub author: String,
    /// Server time.
    pub at: Timestamp,
    /// Plain text.
    pub text: String,
}

/// A position and its conversation on a single revision.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct ReviewThread {
    /// Stable one-based index within the revision.
    pub id: u32,
    /// Namespaced dimension on that revision.
    pub dimension: String,
    /// Block X,Y,Z.
    pub position: [i32; 3],
    /// In commit order.
    pub notes: Vec<ReviewNote>,
    /// Subject and time of resolution.
    pub resolved: Option<(String, Timestamp)>,
}

/// One atomic review action on a revision.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum ReviewAction {
    /// Attach an initial comment.
    Start {
        /// Dimension on the selected revision.
        dimension: String,
        /// Block X,Y,Z.
        position: [i32; 3],
        /// Plain text.
        text: String,
    },
    /// Add to the discussion.
    Reply {
        /// Existing open thread.
        thread: u32,
        /// Plain text.
        text: String,
    },
    /// Close an open thread.
    Resolve {
        /// Existing open thread.
        thread: u32,
    },
}

/// Revision-bound review mutation.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReviewEdit {
    /// Map and revision observed in the viewer.
    pub target: ReviewTarget,
    /// Intent.
    pub change: ReviewAction,
}

fn key(scope: &str, target: &ReviewTarget) -> Key {
    (scope.to_owned(), target.map, target.revision)
}

impl MapStore {
    /// All threads for this exact revision, rechecking ACLs on every read.
    pub fn threads(
        &self,
        tx: &impl ReadTransaction,
        scope: &str,
        actor: &str,
        target: &ReviewTarget,
    ) -> Result<Vec<ReviewThread>> {
        self.authorize_target(tx, scope, actor, target)?;
        Ok(tx
            .get(THREADS, &key(scope, target))?
            .map(|v| {
                v.value
                    .into_iter()
                    .filter(|t| !t.notes.is_empty())
                    .collect()
            })
            .unwrap_or_default())
    }

    /// Check the reviewer separately so even a receipt replay requires access.
    pub fn authorize_review(
        &self,
        tx: &impl ReadTransaction,
        scope: &str,
        actor: &str,
        target: &ReviewTarget,
    ) -> Result<()> {
        self.authorize_target(tx, scope, actor, target)?;
        self.authorize_map(
            tx,
            scope,
            target.map,
            actor,
            MapAction::Review,
            target.revision,
        )
    }
}

impl ReviewEdit {
    fn prepare(
        &self,
        maps: &MapStore,
        tx: &impl ReadTransaction,
        scope: &str,
        actor: &str,
    ) -> Result<(u64, Vec<ReviewThread>, u32)> {
        maps.authorize_review(tx, scope, actor, &self.target)?;
        let (version, mut threads) = tx
            .get(THREADS, &key(scope, &self.target))?
            .map(|r| (r.version, r.value))
            .unwrap_or_default();
        let now = Timestamp::now();
        let note = |text: &str| {
            if text.trim().is_empty() || text.len() > 1024 || text.contains(char::is_control) {
                return Err(invalid("comment", "Write one line of up to 1024 bytes"));
            }
            if threads.iter().map(|t| t.notes.len()).sum::<usize>() >= 256 {
                return Err(invalid(
                    "comment",
                    "Review note limit reached for this revision",
                ));
            }
            Ok(ReviewNote {
                author: actor.to_owned(),
                at: now,
                text: text.trim().to_owned(),
            })
        };
        let id = match &self.change {
            ReviewAction::Start {
                dimension,
                position,
                text,
            } => {
                if !maps
                    .manifest(self.target.revision)?
                    .dimensions
                    .contains_key(dimension)
                {
                    return Err(invalid("dimension", "Unknown dimension"));
                }
                // Privacy pruning can leave gaps. Never redirect a reply or
                // resolution for an old pin to a different conversation.
                let id = threads
                    .last()
                    .map_or(0, |t| t.id)
                    .checked_add(1)
                    .ok_or(WorldError::Conflict)?;
                let first = note(text)?;
                threads.retain(|t| !t.notes.is_empty());
                threads.push(ReviewThread {
                    id,
                    dimension: dimension.clone(),
                    position: *position,
                    notes: vec![first],
                    resolved: None,
                });
                id
            }
            ReviewAction::Reply { thread, .. } | ReviewAction::Resolve { thread } => {
                let reply = match &self.change {
                    ReviewAction::Reply { text, .. } => Some(note(text)?),
                    _ => None,
                };
                let entry = threads
                    .iter_mut()
                    .find(|t| t.id == *thread && !t.notes.is_empty())
                    .ok_or(WorldError::NotFound)?;
                if entry.resolved.is_some() {
                    return Err(WorldError::Conflict);
                }
                if let Some(reply) = reply {
                    entry.notes.push(reply)
                } else {
                    entry.resolved = Some((actor.to_owned(), now))
                }
                *thread
            }
        };
        Ok((version, threads, id))
    }

    /// Validate and pin the conversation and ACL versions without any writes.
    pub fn observe(
        &self,
        maps: &MapStore,
        tx: &impl ReadTransaction,
        scope: &str,
        actor: &str,
    ) -> Result<(u64, u64)> {
        let (version, _, _) = self.prepare(maps, tx, scope, actor)?;
        Ok((version, access::policy_version(tx, scope, self.target.map)?))
    }

    /// Write under the operation's audit transaction and return the thread ID.
    pub fn commit(
        &self,
        maps: &MapStore,
        tx: &mut WriteTx,
        scope: &str,
        actor: &str,
    ) -> Result<u32> {
        let (version, threads, id) = self.prepare(maps, tx, scope, actor)?;
        tx.put(THREADS, &key(scope, &self.target), &threads, Some(version))?;
        Ok(id)
    }
}
