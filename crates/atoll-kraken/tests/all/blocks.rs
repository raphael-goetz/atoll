//! Block schemas, typed loot and sound references, and frozen release inputs.

use std::collections::BTreeMap;

use atoll_content::{Definition, SCHEMA_VERSION, Sound};
use atoll_kraken::{
    DraftEdit, Kraken, Schema,
    builtin::{BLOCK, ITEM},
};
use atoll_store::Store;
use atoll_types::{AccountId, ContentId, ErrorCode, NetworkId};
use schemars::schema_for;
use serde_json::{Value, json};

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn model() -> Value {
    json!({"path":"demo:tile.json","hash":"1".repeat(64)})
}

fn tile() -> Value {
    json!({
        "carrier":"slab", "collision":{"custom":{"min":[0,0,0],"max":[16,8,16]}},
        "model":model(), "hardness":1.5, "light":4, "fallback":"minecraft:stone_slab",
        "tool":{"tag":"minecraft:pickaxes","required_for_drops":true}
    })
}

#[test]
fn malformed_drafts_do_not_change_the_head() -> TestResult {
    let dir = tempfile::tempdir()?;
    let cms = Kraken::new(Store::open(dir.path())?, NetworkId::generate());
    cms.register_blocks()?;
    cms.register_blocks()?;
    let row = cms.create("demo:tile".parse()?, BLOCK, SCHEMA_VERSION, tile())?;
    for (field, invalid, path) in [
        ("collision", json!("full"), "/collision"),
        ("fallback", json!("minecraft:stone"), "/fallback"),
        ("orientation", json!("facing"), "/properties/facing"),
        ("rotation", json!({"x":45}), "/rotation/x"),
        ("sounds", json!({"hit":row.id}), "/sounds/hit"),
        (
            "drops",
            json!([{"item":ContentId::generate(),"min":1,"max":2,"chance":1}]),
            "/drops/0/item",
        ),
    ] {
        let mut bad = tile();
        bad[field] = invalid;
        let error = cms.update(row.id, 1, SCHEMA_VERSION, bad).unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput);
        assert_eq!(error.details["path"], path);
    }
    let error = cms.rename(row.id, 1, "demo:...".parse()?).unwrap_err();
    assert_eq!(error.details["path"], "/key");
    assert_eq!(cms.get(row.id, None)?, Some(row));
    Ok(())
}

#[test]
fn frozen_block_resolves_loot_and_sound_by_id_across_renames() -> TestResult {
    let dir = tempfile::tempdir()?;
    let cms = Kraken::new(Store::open(dir.path())?, NetworkId::generate());
    cms.register_blocks()?;
    cms.register_items()?;
    cms.register_schema(Schema::new(
        "atoll.sound",
        SCHEMA_VERSION,
        schema_for!(Sound).into(),
    ))?;
    let shard = cms.create(
        "demo:shard".parse()?,
        ITEM,
        SCHEMA_VERSION,
        json!({
            "model":model(),"display_name":[{"text":"Shard"}],"material":"minecraft:paper"
        }),
    )?;
    let sound = cms.create("demo:crack".parse()?, "atoll.sound", SCHEMA_VERSION, json!({
        "variants":[{"source":{"kind":"file","asset":{"path":"demo:crack.ogg","hash":"2".repeat(64)}}}]
    }))?;
    let mut payload = tile();
    payload["drops"] = json!([{"item":shard.id,"min":1,"max":2,"chance":0.5}]);
    payload["sounds"] = json!({"break_sound":sound.id,"hit":sound.id});
    let row = cms.create("demo:tile".parse()?, BLOCK, SCHEMA_VERSION, payload)?;
    assert_eq!(row.dependencies.len(), 3);
    let renamed = cms.rename(row.id, 1, "demo:paving".parse()?)?;
    let author = AccountId::generate();
    let draft = cms.create_draft("dev", "Paving", author)?;
    let draft = cms.save_draft(
        draft.id,
        draft.edit_version,
        &[DraftEdit::Pin(renamed.reference())],
    )?;
    let candidate = cms.submit_draft(draft.id, draft.edit_version)?;
    let live = cms.publish(draft.id, candidate.digest, author)?;
    let assets = BTreeMap::from([
        ("demo:tile.json".parse()?, "1".repeat(64).parse()?),
        ("demo:crack.ogg".parse()?, "2".repeat(64).parse()?),
    ]);
    assert!(cms.block_content(&live.content, BTreeMap::new()).is_err());
    let set = cms.block_content(&live.content, assets.clone())?;
    assert_eq!(set.entries.len(), 3);
    let entry = set.entry(row.id).unwrap();
    assert_eq!(entry.key.as_str(), "demo:paving");
    let Definition::Block(block) = &entry.definition else {
        panic!("expected a block")
    };
    assert_eq!(block.drops[0].item, shard.id);
    assert_eq!(block.sounds.hit, Some(sound.id));
    assert_eq!(block.sounds.break_sound, Some(sound.id));
    assert_eq!(
        cms.item_content(&live.content, assets.clone())?
            .entries
            .len(),
        1
    );
    cms.rename(shard.id, 1, "demo:chip".parse()?)?;
    cms.delete(renamed.id, 2)?;
    assert_eq!(cms.block_content(&live.content, assets)?, set);
    Ok(())
}
