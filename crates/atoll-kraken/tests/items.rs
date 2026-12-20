//! Item authoring, graph validation and immutable compiler inputs.

use std::collections::BTreeMap;

use atoll_content::{Definition, SCHEMA_VERSION};
use atoll_kraken::{
    BuildOutput, DraftEdit, Kraken, Schema,
    builtin::ITEM,
    history::Attribution,
    operations::{Actor, AddEntry, Change},
};
use atoll_store::{Storage, Store};
use atoll_types::{AccountId, ContentId, ErrorCode, NetworkId};
use serde_json::{Value, json};

type TestResult = Result<(), Box<dyn std::error::Error>>;
const MODEL: &str = "port:coin.json";

fn coin() -> Value {
    json!({
        "display_name": [{"text":"Coin"}],
        "material": "minecraft:paper",
        "model": {"path": MODEL, "hash": "1".repeat(64)},
        "components": {"max_stack_size": 16},
    })
}

#[test]
fn schema_and_domain_errors_point_into_the_item_payload() -> TestResult {
    let dir = tempfile::tempdir()?;
    let cms = Kraken::new(Store::open(dir.path())?, NetworkId::generate());
    cms.register_items()?;
    cms.register_items()?;
    let saved = cms.create("port:coin".parse()?, ITEM, SCHEMA_VERSION, coin())?;
    for (path, value) in [
        ("/components/max_stack_size", json!(100)),
        ("/material", json!("minecraft:air")),
        ("/model/hash", json!("bad")),
    ] {
        let mut bad = coin();
        *bad.pointer_mut(path).unwrap() = value;
        let error = cms.update(saved.id, 1, SCHEMA_VERSION, bad).unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput);
        assert_eq!(error.details["path"], path);
        assert_eq!(error.details["id"], json!(saved.id));
    }
    let error = cms.rename(saved.id, 1, "port:...".parse()?).unwrap_err();
    assert_eq!(error.details["path"], "/key");
    assert_eq!(cms.get(saved.id, None)?, Some(saved));
    Ok(())
}

#[test]
fn references_are_checked_by_schema_and_occurrence() -> TestResult {
    let dir = tempfile::tempdir()?;
    let cms = Kraken::new(Store::open(dir.path())?, NetworkId::generate());
    cms.register_items()?;
    cms.register_schema(Schema::new("other", 1, json!(true)))?;
    let other = cms.create("port:other".parse()?, "other", 1, json!(null))?;
    let key = "port:coin".parse::<atoll_kraken::ContentKey>()?;
    for target in [ContentId::generate(), other.id] {
        let mut bad = coin();
        bad["components"]["use_remainder"] = json!(target);
        let error = cms
            .create(key.clone(), ITEM, SCHEMA_VERSION, bad)
            .unwrap_err();
        assert_eq!(error.details["path"], "/components/use_remainder");
    }
    let mut bad = coin();
    bad["display_name"][0]["font"] = json!(other.id);
    let error = cms.create(key, ITEM, SCHEMA_VERSION, bad).unwrap_err();
    assert_eq!(error.details["path"], "/display_name/0/font");
    Ok(())
}

#[test]
fn draft_add_freezes_the_proposal_and_its_remainder_through_rollback() -> TestResult {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let cms = Kraken::new(store.clone(), NetworkId::generate());
    cms.register_items()?;
    let leaf = cms.create("port:coin".parse()?, ITEM, SCHEMA_VERSION, coin())?;
    let author = AccountId::generate();
    let draft = cms.create_draft("dev", "Coin pouch", author)?;
    let mut payload = coin();
    payload["components"]["use_remainder"] = json!(leaf.id);
    let add: AddEntry = serde_json::from_value(json!({
        "draft_id": draft.id, "expected": draft.edit_version,
        "key": "port:pouch", "schema": ITEM, "version": SCHEMA_VERSION, "payload": payload
    }))?;
    let actor = Actor {
        account: author,
        agent: None,
        staff: true,
    };
    let receipt = store.write(|tx| {
        Ok(add.preview(tx, &cms, actor)?.commit_audited(
            tx,
            &cms,
            "kraken.draft.add",
            Attribution::account(author),
        )?)
    })?;
    let receipt = serde_json::to_value(receipt)?;
    let id: ContentId = serde_json::from_value(receipt["entry_id"].clone())?;
    assert!(cms.get(id, None)?.is_none());
    let assets = BTreeMap::from([(MODEL.parse()?, "1".repeat(64).parse()?)]);
    let expected = cms.draft(draft.id)?.edit_version;
    let candidate = cms.submit_with(draft.id, expected, |graph| {
        let content = cms.item_content(graph, assets.clone())?;
        // A combined block build must see the same proposed loot items even
        // before any of their authoring heads have been materialized.
        assert_eq!(cms.block_content(graph, assets.clone())?, content);
        assert_eq!(content.entries.len(), 2);
        assert_eq!(content.entry(id).unwrap().key.as_str(), "port:pouch");
        assert_eq!(graph[&leaf.id].reference(), leaf.reference());
        Ok(BuildOutput::default())
    })?;
    let live = cms.publish(draft.id, candidate.digest, author)?;
    assert!(cms.item_content(&live.content, BTreeMap::new()).is_err());
    let snapshot = cms.item_content(&live.content, assets.clone())?;
    let mut replacement = coin();
    replacement["display_name"][0]["text"] = json!("Ticket");
    cms.update(leaf.id, 1, SCHEMA_VERSION, replacement)?;
    cms.rename(leaf.id, 2, "port:ticket".parse()?)?;
    assert_eq!(cms.item_content(&live.content, assets.clone())?, snapshot);

    let tombstone = cms.delete(id, 1)?;
    let draft = cms.create_draft("dev", "Retire pouch", author)?;
    let draft = cms.save_draft(
        draft.id,
        draft.edit_version,
        &[DraftEdit::Pin(tombstone.reference())],
    )?;
    let remove = cms.submit_draft(draft.id, draft.edit_version)?;
    let retired = cms.publish(draft.id, remove.digest, author)?;
    assert!(
        cms.item_content(&retired.content, assets.clone())?
            .entry(id)
            .is_none()
    );
    let draft = cms.rollback(live.release, author)?;
    let rollback = cms.submit_draft(draft.id, draft.edit_version)?;
    let restored = cms.publish(draft.id, rollback.digest, author)?;
    let content = cms.item_content(&restored.content, assets)?;
    assert_eq!(content, snapshot);
    let Definition::Item(item) = &content.entry(id).unwrap().definition else {
        panic!("expected item");
    };
    assert_eq!(item.components.use_remainder, Some(leaf.id));
    Ok(())
}
