use super::*;
use atoll_store::Store;

type TestResult = std::result::Result<(), Box<dyn std::error::Error>>;

#[test]
fn opening_a_complete_batch_creates_no_edit_or_duplicate_revision() -> TestResult {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let cms = Kraken::new(store.clone(), NetworkId::generate());
    let author = AccountId::generate();
    let open = |id, actor| {
        store.write(|tx| {
            let batch = DraftBatch::load(tx, &cms, id)?;
            Ok(batch.save_or_open(tx, &cms, Attribution::account(actor), BTreeMap::new())?)
        })
    };
    let draft = open(None, author)?;
    assert!(draft.changes.is_empty());
    assert_eq!(draft.edit_version, 0);
    assert_eq!(open(Some(draft.id), author)?, draft);
    assert!(open(Some(draft.id), AccountId::generate()).is_err());
    assert_eq!(cms.mutation_history(10, None)?.items.len(), 1);
    Ok(())
}

#[test]
fn a_first_install_preview_checks_the_key_and_respects_installed_route_permissions() -> TestResult {
    use crate::builtin::{BindingCatalog, DestinationKind, HOLOGRAM, HOLOGRAM_VERSION};

    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let cms = Kraken::new(store.clone(), NetworkId::generate());
    let id = ContentId::generate();
    let key: ContentKey = "lobby:gate".parse()?;
    let taken: ContentKey = "lobby:occupied".parse()?;
    cms.register_schema(Schema::new("notice", 1, json!({"type": "string"})))?;
    cms.create(taken.clone(), "notice", 1, json!("Existing"))?;
    let sign = json!({
        "locales": {"network_default":"en","required":[]},
        "lines": [{"translations":{}, "packaged":"Inside: <destination_online:int>"}],
        "destination": {"network":ContentId::generate(), "route":"play",
            "empty":{"translations":{}, "packaged":"Empty"}}
    });
    let preview = |editor: &Kraken, key: ContentKey| {
        store
            .read(|tx| {
                let batch = DraftBatch::load(tx, editor, None)?;
                Ok(batch.preview_builtin(
                    tx,
                    editor,
                    id,
                    key,
                    (HOLOGRAM, HOLOGRAM_VERSION),
                    &sign,
                )?)
            })
            .map_err(ApiError::from)
    };
    let first = preview(&cms, key.clone())?;
    assert_eq!(preview(&cms, taken).unwrap_err().code, ErrorCode::Conflict);
    assert!(cms.get_by_key(&key, None)?.is_none());
    let mut catalog = BindingCatalog::default();
    catalog
        .actions_mut()
        .set_permission(DestinationKind::Transfer, "routes.edit")?;
    cms.register_builtins(&catalog)?;
    assert!(preview(&cms, key.clone()).is_err());
    let editor = cms.with_binding_permissions(["routes.edit"]);
    assert_eq!(preview(&editor, key)?, first);
    Ok(())
}

#[test]
fn linked_entries_are_checked_together_and_stay_provisional() -> TestResult {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let cms = Kraken::new(store.clone(), NetworkId::generate());
    let mut schema = Schema::new("notice", 1, json!({"type": "object"}));
    schema.references.insert("/next".into(), "notice".into());
    cms.register_schema(schema.clone())?;
    let author = AccountId::generate();
    let first = ContentId::generate();
    let last = ContentId::generate();
    let key: ContentKey = "hub:first".parse()?;
    let end = "hub:last".parse()?;
    let link = json!({"next": last});
    let (a, b) = store.read(|tx| {
        let batch = DraftBatch::load(tx, &cms, None)?;
        let forged = Schema::new("notice", 1, json!({}));
        assert!(
            batch
                .propose(tx, first, key.clone(), &forged, &link)
                .is_err()
        );
        let a = batch.propose(tx, first, key.clone(), &schema, &link)?;
        let b = batch.propose(tx, last, end, &schema, &json!({}))?;
        assert!(batch.check(tx, &a, batch.pending()).is_err());
        Ok((a, b))
    })?;
    let stage = |rows| {
        store.write(|tx| {
            let batch = DraftBatch::load(tx, &cms, None)?;
            Ok(batch.save(tx, &cms, Attribution::account(author), rows)?)
        })
    };
    let mut rows = BTreeMap::from([(first, (a.clone(), link))]);
    assert!(stage(rows.clone()).is_err());
    rows.insert(last, (b.clone(), json!({})));
    let mut colliding = rows.clone();
    colliding.get_mut(&last).unwrap().0.key = key.clone();
    assert!(stage(colliding).is_err());
    assert!(cms.retained_blobs()?.is_empty());
    let draft = stage(rows)?;
    assert_eq!(draft.edit_version, 1);
    assert_eq!(draft.changes.len(), 2);
    assert!(cms.get_by_key(&key, None)?.is_none());
    assert_eq!(cms.environment("dev")?.generation, 0);
    let audit = cms.mutation_history(1, None)?;
    assert_eq!(audit.items[0].actor, Subject::Account(author));
    let candidate = cms.submit_draft(draft.id, 1)?;
    assert_eq!(
        candidate.manifest.content,
        BTreeMap::from([(first, a), (last, b)])
    );
    assert!(cms.get(first, None)?.is_none());
    Ok(())
}

#[test]
fn writer_checks_network_owner_delegation_snapshot_and_payload() -> TestResult {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let cms = Kraken::new(store.clone(), NetworkId::generate());
    let other = Kraken::new(store.clone(), NetworkId::generate());
    let schema = Schema::new("notice", 1, json!({"type": "string"}));
    cms.register_schema(schema.clone())?;
    let author = AccountId::generate();
    let draft = cms.create_draft("dev", "Inbox", author)?;
    let production = cms.create_draft("production", "Live", author)?;
    let id = ContentId::generate();
    let key = "hub:first".parse()?;
    let load = || store.read(|tx| Ok(DraftBatch::load(tx, &cms, Some(draft.id))?));
    let stale = load()?;
    let row = store.read(|tx| {
        assert!(DraftBatch::load(tx, &other, Some(draft.id)).is_err());
        assert!(DraftBatch::load(tx, &cms, Some(production.id)).is_err());
        Ok(stale.propose(tx, id, key, &schema, &json!("one"))?)
    })?;
    let save = |batch: DraftBatch, who, value| {
        let changes = BTreeMap::from([(id, (row.clone(), json!(value)))]);
        store
            .write(|tx| Ok(batch.save(tx, &cms, who, changes)?))
            .map_err(ApiError::from)
    };
    let who = Attribution::account(author);
    let mut delegated = who.clone();
    delegated.delegation = Some(TokenId::generate());
    for wrong in [delegated, Attribution::account(AccountId::generate())] {
        assert_eq!(
            save(load()?, wrong, "one").unwrap_err().code,
            ErrorCode::Forbidden
        );
    }
    assert_eq!(
        save(load()?, who.clone(), "other").unwrap_err().code,
        ErrorCode::Conflict
    );
    assert_eq!(cms.draft(draft.id)?, draft);
    let saved = save(load()?, who.clone(), "one")?;
    assert_eq!(
        save(stale, who.clone(), "one").unwrap_err().code,
        ErrorCode::Conflict
    );
    assert_eq!(save(load()?, who.clone(), "one")?, saved);
    cms.submit_draft(saved.id, saved.edit_version)?;
    assert_eq!(
        save(load()?, who, "one").unwrap_err().code,
        ErrorCode::Conflict
    );
    Ok(())
}
