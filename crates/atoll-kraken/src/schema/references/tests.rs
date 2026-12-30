use atoll_store::{Storage, Store};
use atoll_types::{AccountId, NetworkId};

use super::*;
use crate::{
    DraftEdit, Kraken, ListFilter,
    distribution::{ConsumerKind, Grant},
    history::Attribution,
    operations::{Actor, Change, PatchDraft, Query, Search, Tombstone},
};

type TestResult<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

fn route() -> Schema {
    let mut schema = Schema::new(
        "route",
        1,
        json!({
            "type":"object", "required":["steps"],
            "properties":{"steps":{"type":"array","items":{"$ref":"#/$defs/step"}}},
            "$defs":{"step":{
                "type":"object", "required":["id","map"],
                "properties":{"id":{"type":"string"}, "map":{"type":"string"}, "place":{"type":"string"}}
            }}
        }),
    );
    schema
        .references
        .insert("/steps/*/map".into(), "map".into());
    schema
        .references
        .insert("/steps/*/place".into(), "place".into());
    schema
}

fn network(dir: &tempfile::TempDir) -> TestResult<Kraken> {
    let cms = Kraken::new(Store::open(dir.path())?, NetworkId::generate());
    cms.register_schema(route())?;
    for family in ["map", "place"] {
        cms.register_schema(Schema::new(family, 1, json!({"type":"object"})))?;
    }
    Ok(cms)
}

#[test]
fn nested_lists_expand_exact_escaped_paths_in_row_order() -> TestResult {
    let id = ContentId::generate();
    let mut schema = Schema::new("course", 1, json!({"type":"object"}));
    schema
        .references
        .insert("/a~1b/*/c~0d/*/maps".into(), "map".into());
    let payload = json!({"a/b":[{"c~d":[{},{"maps":[id,id]}]}, {}, {"c~d":[{"maps":[id]}]}]});
    let expanded = schema.validate(id, &payload)?;
    let paths = expanded
        .iter()
        .map(|edge| edge.path.as_str())
        .collect::<Vec<_>>();
    assert_eq!(
        paths,
        [
            "/a~1b/0/c~0d/1/maps/0",
            "/a~1b/0/c~0d/1/maps/1",
            "/a~1b/2/c~0d/0/maps/0"
        ]
    );
    for edge in &expanded {
        assert_eq!(payload.pointer(&edge.path), Some(&json!(edge.id)));
        assert_eq!(edge.schema, "map");
    }
    schema.references = BTreeMap::from([("/a~1b/*/c~0d/*/maps/*".into(), "map".into())]);
    assert_eq!(schema.validate(id, &payload)?, expanded);
    let bad = schema.validate(id, &json!({"a/b":{"*":{}}})).unwrap_err();
    assert_eq!(bad.details["path"], "/a~1b");
    Ok(())
}

#[test]
fn a_large_list_of_malformed_ids_keeps_diagnostics_bounded() {
    let mut schema = Schema::new("course", 1, json!({"type":"array"}));
    schema.references.insert("/*".into(), "map".into());
    let payload = json!(vec!["bad"; 300]);
    let failure = schema
        .validate(ContentId::generate(), &payload)
        .unwrap_err();
    assert_eq!(failure.field_paths().len(), 256);
    assert!(failure.message.contains("44 more"));
    assert!(failure.message.len() <= 64 * 1024);
}

#[test]
fn mandatory_fields_are_named_and_a_reference_can_itself_be_called_id() -> TestResult {
    let id = ContentId::generate();
    let target = ContentId::generate();
    let mut schema = route();
    schema
        .references
        .insert("/steps/*/id".into(), "place".into());
    schema.json_schema["$defs"]["step"]["if"] = json!({"required":["finish"]});
    schema.json_schema["$defs"]["step"]["then"] = json!({"required":["place"]});
    let rows = json!({"steps":[{"id":target, "map":target},{"id":target, "map":target}]});
    assert_eq!(schema.validate(id, &rows)?.len(), 4);
    let bad = json!({"steps":[{"id":target},{"id":target, "map":target, "finish":true}]});
    let error = schema.validate(id, &bad).unwrap_err();
    assert_eq!(error.details["keyword"], "reference");
    assert!(error.message.contains("Step 1, the map"));
    assert!(error.message.contains("Step 2, the place"));
    Ok(())
}

#[test]
fn one_save_names_malformed_missing_and_wrong_family_fields_without_target_details() -> TestResult {
    let dir = tempfile::tempdir()?;
    let cms = network(&dir)?;
    let place = cms.create("private:point".parse()?, "place", 1, json!({}))?;
    let payload = json!({"steps":[
        {"id":"a","map":"bad"},
        {"id":"b","map": ContentId::generate()},
        {"id":"c","map":place.id}
    ]});
    let error = cms
        .create("demo:trip".parse()?, "route", 1, payload)
        .unwrap_err();
    assert_eq!(
        error.details["field_paths"],
        json!(["/steps/0/map", "/steps/1/map", "/steps/2/map"])
    );
    for n in 1..=3 {
        assert!(
            error.message.contains(&format!("Step {n}, the map")),
            "{error}"
        );
    }
    assert!(!error.message.contains(place.key.as_str()));
    assert!(!error.message.contains(&place.id.to_string()));
    let map = cms.create("demo:map".parse()?, "map", 1, json!({}))?;
    let repeated = json!({"steps":[{"id":"a","map":map.id}, {"id":"a","map":map.id}]});
    let error = cms
        .create("demo:trip".parse()?, "route", 1, repeated)
        .unwrap_err();
    assert_eq!(error.details["path"], "/steps/1/id");
    assert!(error.details.get("field_paths").is_none());
    assert!(cms.get_by_key(&"demo:trip".parse()?, None)?.is_none());
    Ok(())
}

#[test]
fn reordered_rows_pin_renames_and_hide_unauthorized_paths_in_search_and_delivery() -> TestResult {
    let dir = tempfile::tempdir()?;
    let cms = network(&dir)?;
    let map = cms.create("demo:map".parse()?, "map", 1, json!({}))?;
    let place = cms.create("private:point".parse()?, "place", 1, json!({}))?;
    let a = json!({"id":"a","map":map.id});
    let b = json!({"id":"b","map":map.id,"place":place.id});
    let trip = cms.create("demo:trip".parse()?, "route", 1, json!({"steps":[a,b]}))?;
    let moved = cms.update(trip.id, 1, 1, json!({"steps":[b,a]}))?;
    assert_eq!(trip.dependencies[2].path, "/steps/1/place");
    assert_eq!(moved.dependencies[2].path, "/steps/0/place");
    let renamed = cms.rename(place.id, 1, "private:new".parse()?)?;
    assert_eq!(
        cms.list(&ListFilter::References(map.id), 10, None)?
            .items
            .len(),
        1
    );
    let author = AccountId::generate();
    let draft = cms.create_draft("dev", "Route", author)?;
    let draft = cms.save_draft(draft.id, 0, &[DraftEdit::Pin(moved.reference())])?;
    let pending = cms.submit_draft(draft.id, draft.edit_version)?;
    let live = cms.publish(draft.id, pending.digest, author)?;
    assert_eq!(live.content[&place.id].reference(), renamed.reference());
    let mut incomplete = live.clone();
    incomplete
        .content
        .get_mut(&trip.id)
        .unwrap()
        .dependencies
        .pop();
    let error = cms.verify(&incomplete).unwrap_err();
    assert_eq!(error.details["path"], "/steps/0/place");

    let query: Search = serde_json::from_value(json!({"references":place.id,"schema":"route"}))?;
    let count = |grant| {
        cms.store
            .read(|tx| Ok(query.query(tx, &cms, grant)?.items.len()))
    };
    assert_eq!(count(None)?, 1);
    let restricted = Grant::new("editor", ConsumerKind::Studio, "dev")
        .allow_schema("route")
        .allow_schema("map");
    assert_eq!(count(Some(&restricted))?, 0);
    let hidden = restricted.pinned(&cms, &restricted.hello(), live.release)?;
    assert!(!hidden.entries.contains_key(&place.id));
    assert!(!hidden.entries.contains_key(&trip.id));
    let full = restricted.clone().allow_schema("place");
    assert_eq!(count(Some(&full))?, 1);

    let remove = cms.create_draft("dev", "Remove map", author)?;
    let remove = cms.save_draft(remove.id, 0, &[DraftEdit::Remove(map.id)])?;
    let failure = cms
        .submit_draft(remove.id, remove.edit_version)
        .unwrap_err();
    assert_eq!(
        failure.details["field_paths"],
        json!(["/steps/0/map", "/steps/1/map"])
    );
    assert_eq!(cms.active_release("dev")?, Some(live));
    let restored_dir = tempfile::tempdir()?;
    let restored = Kraken::new(Store::open(restored_dir.path())?, cms.network);
    restored.import_history(&cms.export_history()?)?;
    assert_eq!(
        restored.delete(map.id, 1).unwrap_err().code,
        ErrorCode::Conflict
    );
    Ok(())
}

#[test]
fn retirement_checks_the_overlay_and_rechecks_new_dependents_in_the_writer() -> TestResult {
    let dir = tempfile::tempdir()?;
    let cms = network(&dir)?;
    let map = cms.create("demo:map".parse()?, "map", 1, json!({}))?;
    let route = json!({"steps":[{"id":"a","map":map.id}]});
    let trip = cms.create("demo:trip".parse()?, "route", 1, route.clone())?;
    let author = AccountId::generate();
    let actor = Actor {
        account: author,
        agent: None,
        staff: true,
    };
    let draft = cms.create_draft("dev", "Unlink map", author)?;
    let retire = |expected: u64| -> TestResult<()> {
        let change: Tombstone =
            serde_json::from_value(json!({"draft_id":draft.id,"expected":expected,"id":map.id}))?;
        cms.store.write(|tx| {
            change.preview(tx, &cms, actor)?.commit_audited(
                tx,
                &cms,
                "kraken.draft.tombstone",
                Attribution::account(author),
            )?;
            Ok(())
        })?;
        Ok(())
    };
    assert!(retire(0).is_err());
    assert_eq!(cms.draft(draft.id)?.edit_version, 0);
    let edit: PatchDraft =
        serde_json::from_value(json!({"draft_id":draft.id,"expected":0,"id":trip.id,
        "edits":[{"path":"/steps","value":[]}]}))?;
    cms.store.write(|tx| {
        edit.preview(tx, &cms, actor)?.commit_audited(
            tx,
            &cms,
            "kraken.draft.patch",
            Attribution::account(author),
        )?;
        Ok(())
    })?;
    retire(1)?;
    let pending = cms.submit_draft(draft.id, 2)?;
    let other = cms.create("demo:other".parse()?, "route", 1, route)?;
    let blocked = cms.publish(draft.id, pending.digest, author).unwrap_err();
    assert_eq!(blocked.details["id"], json!(other.id));
    assert_eq!(cms.get(map.id, None)?, Some(map.clone()));
    assert!(cms.active_release("dev")?.is_none());
    cms.delete(other.id, 1)?;
    let live = cms.publish(draft.id, pending.digest, author)?;
    assert!(!live.content.contains_key(&map.id));
    assert!(cms.get(map.id, None)?.unwrap().tombstone);
    Ok(())
}
