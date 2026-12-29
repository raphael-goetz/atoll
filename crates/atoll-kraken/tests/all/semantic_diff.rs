//! Stable field-level release history, draft snapshots and continuation boundaries.

use atoll_kraken::{
    BuildOutput, Compatibility, DraftEdit, Kraken, Schema,
    distribution::{ConsumerKind, Grant},
    operations::{DiffKind, DiffTarget, DiffValue, Query, SemanticDiff, SemanticDiffSummary},
};
use atoll_store::{Storage, Store};
use atoll_types::{AccountId, ErrorCode, NetworkId};
use serde_json::json;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[test]
fn compares_values_schemas_assets_and_both_dependency_graphs_in_stable_pages() -> TestResult {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let cms = Kraken::new(store.clone(), NetworkId::generate());
    let author = AccountId::generate();
    for (version, activation) in [(1, "live"), (2, "next_match")] {
        let mut schema = Schema::new(
            "menu",
            version,
            json!({"type":"object", "x-atoll-activation": activation}),
        );
        if version == 2 {
            schema.migrations.insert(1, "translate".into());
            schema.json_schema["required"] = json!(["translations"]);
        }
        schema.references.insert("/next".into(), "menu".into());
        cms.register_schema(schema)?;
    }
    let leaf = cms.create(
        "hub:leaf".parse()?,
        "menu",
        1,
        json!({
            "translations": {"a~/b": "before"}, "lines":[1, null], "long": "x".repeat(2048)
        }),
    )?;
    let link = json!({"next": leaf.id});
    let branch = cms.create("hub:branch".parse()?, "menu", 1, link.clone())?;
    let root = cms.create("hub:root".parse()?, "menu", 1, json!({"next":branch.id}))?;
    let side = cms.create("hub:side".parse()?, "menu", 1, link)?;

    let publish = |pins: [DraftEdit; 2], label: &str| -> Result<_, Box<dyn std::error::Error>> {
        let draft = cms.create_draft("dev", label, author)?;
        let edit = cms.save_draft(draft.id, 0, &pins)?;
        let pack = store.blobs().put(label.as_bytes())?;
        let candidate = cms.submit_with(edit.id, edit.edit_version, |_| {
            Ok(BuildOutput {
                artifacts: [("pack/main".to_string(), pack)].into(),
                compatibility: Compatibility {
                    compiler: label.into(),
                    allocation: Some(pack),
                    ..Compatibility::default()
                },
            })
        })?;
        Ok(cms.publish(edit.id, candidate.digest, author)?)
    };
    let a = publish(
        [
            DraftEdit::Pin(root.reference()),
            DraftEdit::Pin(side.reference()),
        ],
        "first",
    )?;
    cms.update(
        leaf.id,
        1,
        2,
        json!({"translations":{"a~/b":"after"}, "lines":[1]}),
    )?;
    let renamed = cms.rename(leaf.id, 2, "hub:new".parse()?)?;
    let unlinked = cms.update(side.id, 1, 1, json!({}))?;
    let b = publish(
        [
            DraftEdit::Pin(renamed.reference()),
            DraftEdit::Pin(unlinked.reference()),
        ],
        "second",
    )?;
    let mut request = SemanticDiff {
        from: a.release,
        to: DiffTarget::Release(b.release),
        limit: Some(32),
        cursor: None,
    };
    let full = cms.semantic_diff(&request)?;
    assert!(full.next_cursor.is_none());
    assert_eq!(full.summary.total, full.items.len());
    assert_eq!(full.summary.changed, 2);
    assert_eq!(full.summary.counts[&DiffKind::Dependent], 3);
    assert_eq!(full.summary.counts[&DiffKind::Asset], 2);
    let row = |kind, path: &str| {
        full.items
            .iter()
            .find(|r| r.kind == kind && r.path == path)
            .unwrap()
    };
    assert_eq!(
        row(DiffKind::Key, "/key").after,
        Some(DiffValue::Value(json!("hub:new")))
    );
    let translation = row(DiffKind::Field, "/payload/translations/a~0~1b");
    assert_eq!(translation.before, Some(DiffValue::Value(json!("before"))));
    assert_eq!(translation.after, Some(DiffValue::Value(json!("after"))));
    let removed = row(DiffKind::Field, "/payload/lines/1");
    assert_eq!(removed.before, Some(DiffValue::Value(json!(null))));
    assert_eq!(removed.after, None);
    assert!(matches!(
        row(DiffKind::Field, "/payload/long").before,
        Some(DiffValue::Digest { bytes: 2050, .. })
    ));
    assert_eq!(
        row(DiffKind::Schema, "/schema/json_schema/required/0").after,
        Some(DiffValue::Value(json!("translations")))
    );
    assert_eq!(
        row(DiffKind::Activation, "/activation").after,
        Some(DiffValue::Value(json!("next_match")))
    );
    assert_eq!(
        row(DiffKind::Activation, "/compatibility/compiler").before,
        Some(DiffValue::Value(json!("first")))
    );
    assert_eq!(row(DiffKind::Dependency, "/payload/next").after, None);
    assert!(full.items.iter().any(|r| r.kind == DiffKind::Dependent
        && r.id == Some(root.id)
        && r.after == Some(DiffValue::Value(json!(branch.id)))));
    assert!(full.items.iter().any(|r| r.kind == DiffKind::Dependent
        && r.id == Some(side.id)
        && r.before == Some(DiffValue::Value(json!(leaf.id)))
        && r.after.is_none()));
    assert_eq!(
        row(DiffKind::Asset, "/artifacts/pack~1main").after,
        Some(DiffValue::Value(json!(b.artifacts["pack/main"])))
    );

    cms.update(leaf.id, 3, 2, json!({"translations":{}}))?;
    assert_eq!(cms.semantic_diff(&request)?, full);
    request.limit = Some(2);
    let mut items = Vec::new();
    loop {
        let page = cms.semantic_diff(&request)?;
        assert_eq!(page.summary, full.summary);
        assert!(page.items.len() <= 2);
        items.extend(page.items);
        request.cursor = page.next_cursor;
        if request.cursor.is_none() {
            break;
        }
    }
    assert_eq!(items, full.items);
    request.to = DiffTarget::Release(a.release);
    assert_eq!(cms.semantic_diff(&request)?.summary.total, 0);
    Ok(())
}

#[test]
fn drafts_pin_saved_edits_then_switch_to_the_frozen_build_and_reject_stale_cursors() -> TestResult {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let cms = Kraken::new(store.clone(), NetworkId::generate());
    let author = AccountId::generate();
    cms.register_schema(Schema::new("card", 1, json!({})))?;
    let original = cms.create("hub:card".parse()?, "card", 1, json!("first"))?;
    let draft = cms.create_draft("dev", "Original", author)?;
    let edit = cms.save_draft(draft.id, 0, &[DraftEdit::Pin(original.reference())])?;
    let first = cms.submit_draft(edit.id, edit.edit_version)?;
    let base = cms.publish(edit.id, first.digest, author)?;

    let second = cms.update(original.id, 1, 1, json!("second"))?;
    let draft = cms.create_draft("dev", "Edit", author)?;
    let edit = cms.save_draft(draft.id, 0, &[DraftEdit::Pin(second.reference())])?;
    let mut query: SemanticDiff = serde_json::from_value(json!({
        "from": base.release, "to": {"draft":edit.id}, "limit":1
    }))?;
    let first = cms.semantic_diff(&query)?;
    assert!(first.summary.build_pending);
    query.cursor = first.next_cursor;
    let third = cms.update(original.id, 2, 1, json!("third"))?;
    assert_eq!(
        cms.semantic_diff(&query)?.items[0].after,
        Some(DiffValue::Value(json!("second")))
    );
    let edit = cms.save_draft(
        edit.id,
        edit.edit_version,
        &[DraftEdit::Pin(third.reference())],
    )?;
    assert_eq!(
        cms.semantic_diff(&query).unwrap_err().code,
        ErrorCode::Conflict
    );
    query.cursor = None;
    let pack = store.blobs().put(b"pack")?;
    let frozen = cms.submit_with(edit.id, edit.edit_version, |_| {
        Ok(BuildOutput {
            artifacts: [("pack".into(), pack)].into(),
            ..BuildOutput::default()
        })
    })?;
    query.limit = Some(32);
    let approved = cms.semantic_diff(&query)?;
    assert!(!approved.summary.build_pending);
    assert_eq!(approved.summary.counts[&DiffKind::Asset], 1);
    let release = cms.publish(edit.id, frozen.digest, author)?;
    assert_eq!(cms.semantic_diff(&query)?, approved);
    query.to = DiffTarget::Release(release.release);
    assert_eq!(cms.semantic_diff(&query)?, approved);

    let grant = Grant::new("preview", ConsumerKind::Studio, "dev").allow_schema("card");
    store.read(|tx| {
        let summary = SemanticDiffSummary {
            from: query.from,
            to: query.to,
        };
        assert_eq!(summary.query(tx, &cms, None)?, approved.summary);
        assert_eq!(
            summary.query(tx, &cms, Some(&grant)).unwrap_err().code,
            ErrorCode::Forbidden
        );
        assert_eq!(
            query.query(tx, &cms, Some(&grant)).unwrap_err().code,
            ErrorCode::Forbidden
        );
        Ok(())
    })?;
    let other = Kraken::new(store, NetworkId::generate());
    assert_eq!(
        other.semantic_diff(&query).unwrap_err().code,
        ErrorCode::NotFound
    );
    query.limit = Some(33);
    assert_eq!(
        cms.semantic_diff(&query).unwrap_err().code,
        ErrorCode::InvalidInput
    );
    Ok(())
}

#[test]
fn editable_drafts_keep_their_own_base_and_report_added_and_removed_ids() -> TestResult {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let cms = Kraken::new(store.clone(), NetworkId::generate());
    let author = AccountId::generate();
    cms.register_schema(Schema::new(
        "card",
        1,
        json!({"x-atoll-activation":"custom_boundary"}),
    ))?;
    let old = cms.create("hub:old".parse()?, "card", 1, json!(null))?;
    let keep = cms.create("hub:keep".parse()?, "card", 1, json!(1))?;
    let new = cms.create("hub:new".parse()?, "card", 1, json!({"label":"new"}))?;
    let draft = cms.create_draft("dev", "Original", author)?;
    let edit = cms.save_draft(
        draft.id,
        0,
        &[
            DraftEdit::Pin(old.reference()),
            DraftEdit::Pin(keep.reference()),
        ],
    )?;
    let candidate = cms.submit_draft(edit.id, edit.edit_version)?;
    let base = cms.publish(edit.id, candidate.digest, author)?;

    let draft = cms.create_draft("dev", "Replace", author)?;
    let saved = cms.save_draft(
        draft.id,
        0,
        &[DraftEdit::Remove(old.id), DraftEdit::Pin(new.reference())],
    )?;
    let query = SemanticDiff {
        from: base.release,
        to: DiffTarget::Draft(draft.id),
        limit: Some(32),
        cursor: None,
    };
    let before = cms.semantic_diff(&query)?;
    assert_eq!(before.summary.added, 1);
    assert_eq!(before.summary.removed, 1);
    assert_eq!(before.summary.changed, 0);
    assert!(before.items.iter().any(|r| r.id == Some(old.id)
        && r.kind == DiffKind::Field
        && r.before == Some(DiffValue::Value(json!(null)))
        && r.after.is_none()));
    assert!(before.items.iter().any(|r| r.id == Some(new.id)
        && r.kind == DiffKind::Activation
        && r.after == Some(DiffValue::Value(json!("custom_boundary")))));

    let updated = cms.update(keep.id, 1, 1, json!(2))?;
    let other = cms.create_draft("dev", "Independent", author)?;
    let edit = cms.save_draft(other.id, 0, &[DraftEdit::Pin(updated.reference())])?;
    let candidate = cms.submit_draft(edit.id, edit.edit_version)?;
    let head = cms.publish(edit.id, candidate.digest, author)?;
    assert_eq!(cms.semantic_diff(&query)?, before);
    let pack_base = || store.read(|tx| Ok(cms.pack_snapshot(tx, query.to)?.base));
    assert_eq!(pack_base()?, Some(base.release));
    let frozen = cms.submit_draft(saved.id, saved.edit_version)?;
    assert_eq!(pack_base()?, Some(head.release));
    cms.publish(saved.id, frozen.digest, author)?;
    assert_eq!(pack_base()?, Some(head.release));
    Ok(())
}
