//! Public query contract for the embedded Kraken store.

use atoll_kraken::{Kraken, ListFilter, Schema};
use atoll_store::Store;
use atoll_types::{Cursor, ErrorCode, NetworkId};
use serde_json::json;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[test]
fn exact_keys_and_pages_stay_in_their_network_and_filter() -> TestResult {
    let data = tempfile::tempdir()?;
    let store = Store::open(data.path())?;
    let local = Kraken::new(store.clone(), NetworkId::generate());
    let other = Kraken::new(store, NetworkId::generate());
    for cms in [&local, &other] {
        cms.register_schema(Schema::new("menu", 1, json!({})))?;
    }
    local.register_schema(Schema::new("message", 1, json!({})))?;
    let a = local.create("hub:main".parse()?, "menu", 1, json!({}))?;
    let b = local.create("hub:main/extra".parse()?, "menu", 1, json!({}))?;
    let c = local.create("hubs:main".parse()?, "menu", 1, json!({}))?;
    let d = local.create("hub:title".parse()?, "message", 1, json!({}))?;
    let foreign = other.create(a.key.clone(), "menu", 1, json!({}))?;
    assert_eq!(other.get_by_key(&a.key, None)?.unwrap().id, foreign.id);
    assert!(other.get(a.id, Some(1))?.is_none());
    assert!(local.get(foreign.id, None)?.is_none());
    assert!(local.get_by_key(&"hub:mai".parse()?, None)?.is_none());

    let schema = ListFilter::Schema("menu".into());
    let namespace = ListFilter::Namespace("hub".into());
    let page = local.list(&schema, 2, None)?;
    let ids = page.items.iter().map(|row| row.id).collect::<Vec<_>>();
    assert_eq!(ids, [a.id, b.id]);
    let cursor = page.next_cursor.unwrap();
    let tail = local.list(&schema, 2, Some(&cursor))?;
    assert_eq!(tail.items.len(), 1);
    assert_eq!(tail.items[0].id, c.id);
    assert!(tail.next_cursor.is_none());
    for invalid in [
        local.list(&namespace, 2, Some(&cursor)),
        other.list(&schema, 2, Some(&cursor)),
        local.list(&schema, 2, Some(&Cursor::new("malformed"))),
        local.list(&schema, 0, None),
        local.list(&schema, 101, None),
    ] {
        assert_eq!(invalid.unwrap_err().code, ErrorCode::InvalidInput);
    }
    let mut ids = Vec::new();
    let mut cursor = None;
    for _ in 0..3 {
        let page = local.list(&namespace, 1, cursor.as_ref())?;
        assert_eq!(page.items.len(), 1);
        ids.push(page.items[0].id);
        cursor = page.next_cursor;
    }
    assert_eq!(ids, [a.id, b.id, d.id]);
    assert!(cursor.is_none());
    Ok(())
}

#[test]
fn moving_and_retiring_members_keeps_both_indexes_consistent() -> TestResult {
    let data = tempfile::tempdir()?;
    let cms = Kraken::new(Store::open(data.path())?, NetworkId::generate());
    cms.register_schema(Schema::new("menu", 1, json!({})))?;
    let a = cms.create("hub:a".parse()?, "menu", 1, json!({}))?;
    let b = cms.create("hub:b".parse()?, "menu", 1, json!({}))?;
    let c = cms.create("hub:c".parse()?, "menu", 1, json!({}))?;
    let hub = ListFilter::Namespace("hub".into());
    let game = ListFilter::Namespace("game".into());
    let menus = ListFilter::Schema("menu".into());
    let ids = |filter| {
        cms.list(filter, 100, None)
            .unwrap()
            .items
            .into_iter()
            .map(|row| row.id)
            .collect::<Vec<_>>()
    };
    let cursor = cms.list(&hub, 1, None)?.next_cursor.unwrap();
    let conflict = cms.rename(b.id, 1, a.key.clone()).unwrap_err();
    assert_eq!(conflict.code, ErrorCode::Conflict);
    assert_eq!(cms.list(&hub, 1, Some(&cursor))?.items[0].id, b.id);
    let moved = cms.rename(b.id, 1, "game:b".parse()?)?;
    assert!(cms.get_by_key(&b.key, None)?.is_none());
    assert_eq!(cms.get_by_key(&moved.key, Some(1))?.unwrap().key, b.key);
    let stale = cms.list(&hub, 1, Some(&cursor)).unwrap_err();
    assert_eq!(stale.code, ErrorCode::InvalidInput);
    assert_eq!(ids(&hub), [a.id, c.id]);
    assert_eq!(ids(&game), [b.id]);
    assert_eq!(ids(&menus), [a.id, b.id, c.id]);

    cms.delete(a.id, 1)?;
    cms.delete(c.id, 1)?;
    assert!(ids(&hub).is_empty());
    assert_eq!(ids(&menus), [b.id]);
    let replacement = cms.create(b.key, "menu", 1, json!({}))?;
    assert_eq!(ids(&hub), [replacement.id]);
    assert_eq!(ids(&menus), [b.id, replacement.id]);
    Ok(())
}

#[test]
fn history_resumes_at_the_next_older_revision_even_after_a_new_write() -> TestResult {
    let data = tempfile::tempdir()?;
    let cms = Kraken::new(Store::open(data.path())?, NetworkId::generate());
    cms.register_schema(Schema::new("menu", 1, json!({})))?;
    let a = cms.create("hub:a".parse()?, "menu", 1, json!(1))?;
    let b = cms.create("hub:b".parse()?, "menu", 1, json!(1))?;
    cms.update(a.id, 1, 1, json!(2))?;
    cms.update(a.id, 2, 1, json!(3))?;
    let page = cms.history(a.id, 2, None)?;
    let revisions = page
        .items
        .iter()
        .map(|row| row.revision)
        .collect::<Vec<_>>();
    assert_eq!(revisions, [3, 2]);
    let cursor = page.next_cursor.unwrap();
    let wrong_item = cms.history(b.id, 2, Some(&cursor)).unwrap_err();
    assert_eq!(wrong_item.code, ErrorCode::InvalidInput);
    cms.delete(a.id, 3)?;
    let tail = cms.history(a.id, 2, Some(&cursor))?;
    assert_eq!(tail.items.len(), 1);
    assert_eq!(tail.items[0].revision, 1);
    assert!(tail.next_cursor.is_none());
    assert!(cms.history(a.id, 1, None)?.items[0].tombstone);
    assert_eq!(cms.get(a.id, Some(2))?.unwrap().payload, json!(2));
    assert!(cms.get(a.id, Some(5))?.is_none());
    Ok(())
}
