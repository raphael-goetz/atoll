//! Atomic upgrades and pinned gameplay dependencies through the public API.

use atoll_kraken::{
    DraftEdit, Kraken, Schema,
    builtin::{
        BLOCK, BindingCatalog, FONT, FURNITURE, GAME, HOLOGRAM, HUD, ITEM, KIT, MAP, MENU, MESSAGE,
        MOB, MOTD, NETWORK_SETTINGS, NPC, NPC_VERSION, REWARD, RIG, SCENE, SERVER_LIST, SIDEBAR,
        SOUND, SOUND_EMITTER, TAB_LIST,
    },
};
use atoll_store::{ReadTransaction, Storage, Store};
use atoll_types::{AccountId, ErrorCode, NetworkId};
use serde_json::json;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[test]
fn upgrade_preserves_all_existing_definitions_and_rolls_back_a_late_conflict() -> TestResult {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let cms = Kraken::new(store.clone(), NetworkId::generate());
    let mut catalog = BindingCatalog::default();
    catalog.register_group(atoll_types::GroupId::generate())?;
    catalog
        .actions_mut()
        .register_operation("system.info", "system.read", Default::default())?;
    let expected = [
        MESSAGE,
        SIDEBAR,
        TAB_LIST,
        MOTD,
        SERVER_LIST,
        ITEM,
        BLOCK,
        FONT,
        HUD,
        RIG,
        MOB,
        SOUND,
        SOUND_EMITTER,
        SCENE,
        FURNITURE,
        GAME,
        MAP,
        KIT,
        REWARD,
        NETWORK_SETTINGS,
        MENU,
        NPC,
        HOLOGRAM,
    ];
    let schemas = catalog.schemas();
    assert_eq!(schemas.len(), expected.len());
    for schema in catalog.presentation_schemas() {
        cms.register_schema(schema)?;
    }
    cms.register_items()?;
    cms.register_blocks()?;
    cms.register_huds()?;
    let before = store.read(ReadTransaction::outbox_tail)?;
    cms.register_builtins(&catalog)?;
    cms.register_builtins(&catalog)?;
    assert_eq!(store.read(ReadTransaction::outbox_tail)?, before + 14);
    for id in expected {
        let schema = schemas.iter().find(|schema| schema.id == id).unwrap();
        assert_eq!(cms.schema(id, schema.version)?.as_ref(), Some(schema));
    }

    let other = Kraken::new(store.clone(), NetworkId::generate());
    for schema in catalog.presentation_schemas() {
        other.register_schema(schema)?;
    }
    let conflict = Schema::new(NPC, NPC_VERSION, json!({"type":"string"}));
    other.register_schema(conflict.clone())?;
    let before = store.read(ReadTransaction::outbox_tail)?;
    assert_eq!(
        other.register_builtins(&catalog).unwrap_err().code,
        ErrorCode::Conflict
    );
    assert_eq!(store.read(ReadTransaction::outbox_tail)?, before);
    assert_eq!(other.schema(NPC, NPC_VERSION)?, Some(conflict));
    for schema in catalog.presentation_schemas() {
        assert_eq!(other.schema(&schema.id, 1)?, Some(schema));
    }
    for id in expected[5..].iter().filter(|id| **id != NPC) {
        assert!(other.schema(id, 1)?.is_none() && other.schema(id, 2)?.is_none());
    }
    Ok(())
}

#[test]
fn inherited_kits_recheck_the_selected_item_revision_and_prevent_removal() -> TestResult {
    let dir = tempfile::tempdir()?;
    let cms = Kraken::new(Store::open(dir.path())?, NetworkId::generate());
    cms.register_builtins(&BindingCatalog::default())?;
    let item = cms.create(
        "arena:rations".parse()?,
        ITEM,
        1,
        json!({
            "display_name":[{"text":"Rations"}], "material":"minecraft:bread",
            "model":{"path":"arena:rations.json","hash":"1".repeat(64)}
        }),
    )?;
    let kit = cms.create(
        "arena:starter".parse()?,
        KIT,
        1,
        json!({
            "inventory_slots":9, "entries":[{
                "id":"kitentry_01J00000000000000000000001", "item":item.id,"slot":0,"quantity":4
            }]
        }),
    )?;
    let author = AccountId::generate();
    let propose = |edit| -> atoll_kraken::Result<_> {
        let draft = cms.create_draft("dev", "Starter", author)?;
        let draft = cms.save_draft(draft.id, draft.edit_version, &[edit])?;
        cms.submit_draft(draft.id, draft.edit_version)
    };
    let candidate = propose(DraftEdit::Pin(kit.reference()))?;
    let mut changed = item.payload.clone();
    changed["components"] = json!({"max_stack_size":2});
    let next = cms.update(item.id, 1, 1, changed)?;
    let live = cms.publish(candidate.draft, candidate.digest, author)?;
    assert_eq!(live.content[&item.id].reference(), item.reference());
    for (edit, path) in [
        (DraftEdit::Pin(next.reference()), "/entries/0/quantity"),
        (DraftEdit::Remove(item.id), "/entries/0/item"),
    ] {
        let error = propose(edit).unwrap_err();
        assert_eq!(error.details["path"], path);
        assert_eq!(error.details["id"], json!(kit.id));
        assert_eq!(cms.active_release("dev")?, Some(live.clone()));
    }
    Ok(())
}
