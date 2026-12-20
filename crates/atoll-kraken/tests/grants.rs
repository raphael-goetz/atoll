//! A subscription, reconnect and digest download share the same authorization scope.

use atoll_kraken::{
    BuildOutput, ContentRevision, DraftEdit, Kraken, Schema, canonical_json,
    distribution::{
        Acknowledgement, ClientMessage, ConsumerKind, EntryRule, Grant, Hello, Hub, Phase,
        ResetReason, ServerMessage, Snapshot, Subscription,
    },
};
use atoll_store::{BlobId, Storage, Store};
use atoll_types::{AccountId, ErrorCode, NetworkId};
use serde_json::json;
use tempfile::TempDir;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn denied<T>(result: atoll_kraken::Result<T>) {
    assert!(matches!(result, Err(error) if error.code == ErrorCode::Forbidden));
}

fn translator(locale: &str) -> Grant {
    Grant::new("editor", ConsumerKind::Studio, "dev")
        .capability("translate")
        .allow(EntryRule {
            schema: "message".into(),
            namespace: Some("hub".into()),
            fields: [format!("/locales/{locale}")].into(),
            requires: ["translate".into()].into(),
        })
        .allow(EntryRule {
            schema: "menu".into(),
            namespace: Some("hub".into()),
            ..EntryRule::default()
        })
        .allow_artifact("preview")
}

fn fixture() -> TestResult<(TempDir, Hub, ContentRevision)> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let cms = Kraken::new(store.clone(), NetworkId::generate());
    cms.register_schema(Schema::new("message", 1, json!({"type":"object"})))?;
    let greeting = cms.create(
        "hub:greeting".parse()?,
        "message",
        1,
        json!({"locales":{"de":"Hallo","en":"Hello"},"note":"internal"}),
    )?;
    let foreign = cms.create(
        "staff:greeting".parse()?,
        "message",
        1,
        greeting.payload.clone(),
    )?;
    let mut menu = Schema::new("menu", 1, json!({"type":"object"}));
    menu.references.insert("/link".into(), "menu".into());
    cms.register_schema(menu)?;
    let hidden = cms.create("staff:hidden".parse()?, "menu", 1, json!({}))?;
    let child = cms.create("hub:child".parse()?, "menu", 1, json!({"link": hidden.id}))?;
    let root = cms.create("hub:root".parse()?, "menu", 1, json!({"link": child.id}))?;
    let safe = cms.create("hub:safe".parse()?, "menu", 1, json!({}))?;

    let author = AccountId::generate();
    let draft = cms.create_draft("dev", "localized menus", author)?;
    let edits = [&greeting, &foreign, &root, &safe].map(|entry| DraftEdit::Pin(entry.reference()));
    let draft = cms.save_draft(draft.id, draft.edit_version, &edits)?;
    let mut output = BuildOutput::default();
    output
        .artifacts
        .insert("preview".into(), store.blobs().put(b"preview")?);
    output
        .artifacts
        .insert("private".into(), store.blobs().put(b"private")?);
    output.compatibility.allocation = Some(store.blobs().put(b"allocation")?);
    let candidate = cms.submit_with(draft.id, draft.edit_version, |_| Ok(output))?;
    cms.publish(candidate.draft, candidate.digest, author)?;
    Ok((dir, Hub::new(cms, "dev", 4)?, greeting))
}

async fn snapshot(subscription: &mut Subscription) -> TestResult<Snapshot> {
    let ServerMessage::Snapshot(snapshot) = subscription.next().await? else {
        return Err("expected a fresh snapshot".into());
    };
    snapshot.verify()?;
    Ok(snapshot)
}

#[tokio::test]
async fn peer_cannot_expand_or_impersonate_its_grant() -> TestResult {
    let dir = tempfile::tempdir()?;
    let cms = Kraken::new(Store::open(dir.path())?, NetworkId::generate());
    let hub = Hub::new(cms.clone(), "dev", 1)?;
    let grant = translator("de");
    let hello = grant.hello();
    for forged in [
        Hello {
            consumer: "another".into(),
            ..hello.clone()
        },
        Hello {
            kind: ConsumerKind::Server,
            ..hello.clone()
        },
        Hello {
            environment: "production".into(),
            ..hello.clone()
        },
        Hello {
            capabilities: ["publish".into()].into(),
            ..hello.clone()
        },
    ] {
        denied(hub.subscribe(grant.clone(), forged).await);
    }
    let wrong = Hub::new(cms, "production", 1)?;
    denied(wrong.subscribe(grant.clone(), hello.clone()).await);
    let obsolete = Hello {
        version: 0,
        ..hello.clone()
    };
    assert!(matches!(hub.subscribe(grant.clone(), obsolete).await,
        Err(error) if error.code == ErrorCode::InvalidInput));
    let mut subscription = hub.subscribe(grant, hello).await?;
    let generation = snapshot(&mut subscription).await?.cursor.generation;
    for (consumer, generation) in [("another", generation), ("editor", generation + 1)] {
        let ack = Acknowledgement::new(consumer, generation, Phase::Activated);
        denied(subscription.receive(ClientMessage::Ack(ack)).await);
    }
    assert!(hub.status("another")?.is_none());
    assert!(hub.status("editor")?.is_some_and(|s| s.active.is_none()));
    Ok(())
}

#[tokio::test]
async fn translator_sees_one_locale_no_inaccessible_links_and_only_authorized_bytes() -> TestResult
{
    let (_dir, hub, greeting) = fixture()?;
    let grant = translator("de");
    let hello = grant.hello();
    let mut sub = hub.subscribe(grant.clone(), hello.clone()).await?;
    let view = snapshot(&mut sub).await?;
    assert_eq!(view.entries.len(), 2);
    assert!(
        view.entries
            .values()
            .any(|entry| entry.key.as_str() == "hub:safe")
    );
    let projected = &view.entries[&greeting.id];
    assert_eq!(projected.payload, json!({"locales":{"de":"Hallo"}}));
    assert_eq!(
        projected.digest,
        BlobId::digest(&canonical_json(&projected.payload)?)
    );
    assert_ne!(projected.digest, greeting.digest);
    let cursor = view.cursor;
    let preview = BlobId::digest(b"preview");
    assert_eq!(view.artifact_ids().collect::<Vec<_>>(), vec![preview]);
    assert_eq!(hub.artifact(&grant, &hello, cursor, preview)?, b"preview");
    for digest in [
        greeting.digest,
        BlobId::digest(b"private"),
        BlobId::digest(b"allocation"),
    ] {
        denied(hub.artifact(&grant, &hello, cursor, digest));
        denied(sub.receive(ClientMessage::Fetch { cursor, digest }).await);
    }
    grant.revoke();
    denied(hub.artifact(&grant, &hello, cursor, preview));
    denied(sub.next().await);
    denied(hub.subscribe(grant, hello).await);
    Ok(())
}

#[tokio::test]
async fn scope_or_capability_change_invalidates_replay_and_prior_download_cursors() -> TestResult {
    let (_dir, hub, greeting) = fixture()?;
    let de = translator("de");
    let mut sub = hub.subscribe(de.clone(), de.hello()).await?;
    let old = snapshot(&mut sub).await?.cursor;
    let en = translator("en");
    let hello = Hello {
        cursor: Some(old),
        ..en.hello()
    };
    denied(hub.artifact(&en, &hello, old, BlobId::digest(b"preview")));
    let mut changed = hub.subscribe(en.clone(), hello).await?;
    assert_eq!(
        changed.next().await?,
        ServerMessage::Reset(ResetReason::ProjectionChanged)
    );
    let view = snapshot(&mut changed).await?;
    assert_eq!(view.cursor.generation, old.generation);
    assert_ne!(view.cursor.projection, old.projection);
    assert_eq!(
        view.entries[&greeting.id].payload,
        json!({"locales":{"en":"Hello"}})
    );
    let restricted = Hello {
        capabilities: Default::default(),
        cursor: Some(view.cursor),
        ..en.hello()
    };
    let mut changed = hub.subscribe(en, restricted).await?;
    assert_eq!(
        changed.next().await?,
        ServerMessage::Reset(ResetReason::ProjectionChanged)
    );
    let view = snapshot(&mut changed).await?;
    assert!(!view.entries.contains_key(&greeting.id));
    Ok(())
}
