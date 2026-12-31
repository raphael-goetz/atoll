//! Translate a committed Kraken publication into changes of pinned entries.
//! Both manifests are immutable. Never diff against today's environment head,
//! including when the publication itself was a rollback.

use atoll_control::settlement::{Pins, Trigger};
use atoll_kraken::{Kraken, RevisionMetadata};
use atoll_store::{BlobId, Error, Event, Result, Store};
use atoll_types::{ApiError, ErrorCode, NetworkId, ReleaseId};
use serde::Deserialize;
use serde_json::json;

use crate::up::seed::ENVIRONMENT;

pub(super) const TOPIC: &str = "kraken.release.published";

// Bound the expanded in-memory batch independently of the size of the
// existing environment. Reject the entire batch before dispatching any row.
const MAX_CHANGES: usize = 4096;

#[derive(Deserialize)]
struct Publication {
    network: NetworkId,
    release: ReleaseId,
    environment: String,
    generation: u64,
    digest: BlobId,
}

pub(super) fn deliveries(
    store: &Store,
    network: NetworkId,
    event: &Event,
) -> Result<Vec<(Trigger, Pins)>> {
    if event.topic != TOPIC {
        return Ok(Vec::new());
    }
    let notice: Publication = serde_json::from_value(event.payload.clone())?;
    if notice.network != network || notice.environment != ENVIRONMENT {
        return Ok(Vec::new());
    }
    let cms = Kraken::new(store.clone(), network);
    let publication = cms.release(notice.release)?;
    let audit = cms.release_audit(notice.release)?;
    if publication.release != notice.release
        || publication.environment != ENVIRONMENT
        || publication.generation != notice.generation
        || publication.digest != notice.digest
        || audit.network != network
        || audit.release != notice.release
        || audit.environment != ENVIRONMENT
        || audit.generation != notice.generation
    {
        return Err(Error::Corrupt(
            "Kraken publication does not match its audit",
        ));
    }
    let occurred_at = u64::try_from(audit.at.into_jiff().as_millisecond())
        .map_err(|_| Error::Corrupt("Invalid publication time"))?;

    // A collected parent is a gap. Treating it as an empty release would
    // manufacture fresh release events for every unchanged entry.
    let previous = publication.parent.map(|id| cms.release(id)).transpose()?;
    let consecutive = match &previous {
        Some(parent) => {
            Some(parent.release) == publication.parent
                && parent.environment == ENVIRONMENT
                && parent.generation.checked_add(1) == Some(publication.generation)
        }
        None => publication.generation == 1,
    };
    if !consecutive {
        return Err(Error::Corrupt("Invalid Kraken publication history"));
    }

    let mut changes = Vec::new();
    let mut push = |kind: &str, owner: ReleaseId, row: &RevisionMetadata| -> Result<()> {
        if changes.len() == MAX_CHANGES {
            return Err(ApiError::new(
                ErrorCode::RateLimited,
                "A release can deliver at most 4096 entry changes at once",
            )
            .into());
        }
        let trigger = Trigger {
            id: format!("entry/{}/{}", publication.release, row.id),
            kind: kind.to_owned(),
            version: 1,
            source: "atoll.kraken".into(),
            occurred_at,
            proof: None,
            body: json!({
                "entry": row.id,
                "kind": row.schema,
                "schema": row.schema_version,
                "revision": row.revision.to_string(),
                "release": publication.release,
            }),
        };
        let pins = Pins {
            release: owner,
            root: row.reference(),
            family: row.schema.clone(),
        };
        changes.push((trigger, pins));
        Ok(())
    };

    for (id, row) in &publication.content {
        let old = previous.as_ref().and_then(|parent| parent.content.get(id));
        if old.is_none_or(|old| old.revision != row.revision) {
            push("atoll.entry.released", publication.release, row)?;
        }
    }
    if let Some(parent) = &previous {
        for (id, row) in &parent.content {
            if !publication.content.contains_key(id) {
                // The event names the publication that retired this entry.
                // Its last usable graph belongs to the previous release.
                push("atoll.entry.retired", parent.release, row)?;
            }
        }
    }
    Ok(changes)
}

#[cfg(test)]
mod tests {
    use atoll_kraken::{Draft, DraftEdit, Schema};
    use atoll_store::{EventStream, ReadTransaction, Storage};
    use atoll_types::AccountId;

    use super::*;

    #[tokio::test]
    async fn replay_uses_publication_time_and_the_last_live_pin_for_retirement() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let network = NetworkId::generate();
        let cms = Kraken::new(store.clone(), network);
        let author = AccountId::generate();
        cms.register_schema(Schema::new("card", 1, json!({"type":"string"})))
            .unwrap();
        let card = cms
            .create("hub:card".parse().unwrap(), "card", 1, json!("first"))
            .unwrap();
        let other = cms
            .create("hub:other".parse().unwrap(), "card", 1, json!("unchanged"))
            .unwrap();
        let publish = |draft: Draft| {
            let candidate = cms.submit_draft(draft.id, draft.edit_version).unwrap();
            cms.publish(draft.id, candidate.digest, author).unwrap()
        };
        let change = |edits: &[DraftEdit]| {
            let draft = cms.create_draft(ENVIRONMENT, "Cards", author).unwrap();
            publish(cms.save_draft(draft.id, draft.edit_version, edits).unwrap())
        };
        let first = change(&[
            DraftEdit::Pin(card.reference()),
            DraftEdit::Pin(other.reference()),
        ]);
        let updated = cms
            .update(card.id, card.revision, 1, json!("second"))
            .unwrap();
        let second = change(&[DraftEdit::Pin(updated.reference())]);
        let retired = change(&[DraftEdit::Remove(card.id)]);
        let restored = publish(cms.rollback(first.release, author).unwrap());
        publish(cms.promote(restored.release, "staging", author).unwrap());

        let tail = store.read(ReadTransaction::outbox_tail).unwrap();
        let mut stream = store.subscribe_from(0);
        let mut events = Vec::new();
        for _ in 0..tail {
            let event = stream.recv().await.unwrap().unwrap();
            if event.topic == TOPIC {
                events.push(event);
            } else {
                assert!(deliveries(&store, network, &event).unwrap().is_empty());
            }
        }
        assert_eq!(events.len(), 5);
        let project = |i: usize| deliveries(&store, network, &events[i]).unwrap();
        let initial = project(0);
        assert_eq!(initial.len(), 2);
        assert_ne!(initial[0].0.id, initial[1].0.id);
        let changed = project(1);
        assert_eq!(changed.len(), 1);
        assert_eq!(changed[0].1.root, updated.reference());
        assert_eq!(changed[0].1.release, second.release);
        let removed = project(2);
        assert_eq!(removed, project(2));
        assert_eq!(removed.len(), 1);
        let (trigger, pins) = &removed[0];
        assert_eq!(trigger.kind, "atoll.entry.retired");
        assert_eq!(
            trigger.body,
            json!({
                "entry":card.id,"kind":"card","schema":1,
                "revision":updated.revision.to_string(),"release":retired.release
            })
        );
        let audit = cms.release_audit(retired.release).unwrap();
        assert_eq!(
            trigger.occurred_at,
            u64::try_from(audit.at.into_jiff().as_millisecond()).unwrap()
        );
        assert_eq!(pins, &changed[0].1);
        let back = project(3);
        assert_eq!(back.len(), 1);
        assert_eq!(back[0].0.kind, "atoll.entry.released");
        assert_eq!(back[0].1.root, card.reference());
        assert_eq!(back[0].1.release, restored.release);
        assert!(initial.iter().all(|(event, _)| event.id != back[0].0.id));
        assert!(project(4).is_empty());
        assert!(
            deliveries(&store, NetworkId::generate(), &events[0])
                .unwrap()
                .is_empty()
        );
        let mut forged = events[0].clone();
        forged.payload["generation"] = json!(second.generation);
        assert!(deliveries(&store, network, &forged).is_err());
    }
}
