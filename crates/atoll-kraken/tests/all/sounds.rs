//! Authored sounds and their placements, from the draft to the pack inputs.

use std::collections::BTreeMap;

use atoll_content::{Definition, SCHEMA_VERSION, Sound};
use atoll_kraken::{
    BuildOutput, DraftEdit, Kraken, Schema,
    builtin::{BindingCatalog, SOUND, SOUND_EMITTER, SOUND_EMITTER_VERSION},
};
use atoll_store::Store;
use atoll_types::{AccountId, ContentId, ErrorCode, NetworkId};
use schemars::schema_for;
use serde_json::{Value, json};

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn waves() -> Value {
    json!({"subtitle":"harbor.waves","variants":[{"volume":0.5,"source":{"kind":"file",
        "stream":true,"attenuation_distance":32,
        "asset":{"path":"harbor:sounds/waves.ogg","hash":"a".repeat(64)}}}]})
}

fn pier(sound: ContentId) -> Value {
    json!({"sound":sound,"place":{"kind":"map","map":"harbor"},"channel":"ambient","chance":0.5,
        "area":{"kind":"point","position":[8.5,64,8.5],"radius":24}})
}

#[test]
fn drafts_report_the_field_and_link_the_emitter_to_its_sound() -> TestResult {
    let dir = tempfile::tempdir()?;
    let cms = Kraken::new(Store::open(dir.path())?, NetworkId::generate());
    cms.register_sounds()?;
    cms.register_sounds()?;
    let sound = cms.create("harbor:waves".parse()?, SOUND, SCHEMA_VERSION, waves())?;
    let mut wrong = waves();
    wrong["variants"][0]["source"]["asset"]["path"] = json!("harbor:sounds/waves.mp3");
    let error = cms
        .update(sound.id, sound.revision, SCHEMA_VERSION, wrong)
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(error.details["path"], "/variants/0/source/asset/path");

    let placed = cms.create(
        "harbor:pier".parse()?,
        SOUND_EMITTER,
        SOUND_EMITTER_VERSION,
        pier(sound.id),
    )?;
    assert_eq!(placed.dependencies.len(), 1);
    let edge = &placed.dependencies[0];
    assert_eq!(
        (edge.id, edge.schema.as_str(), edge.path.as_str()),
        (sound.id, SOUND, "/sound")
    );
    // A placed sound names its place, with the map names of match templates.
    let mut nowhere = pier(sound.id);
    nowhere
        .as_object_mut()
        .ok_or("not an object")?
        .remove("place");
    assert!(
        cms.update(placed.id, placed.revision, SOUND_EMITTER_VERSION, nowhere)
            .is_err()
    );
    let mut empty = pier(sound.id);
    empty["area"] = json!({"kind":"region","min":[0,0,0],"max":[16,0,16]});
    let error = cms
        .update(placed.id, placed.revision, SOUND_EMITTER_VERSION, empty)
        .unwrap_err();
    assert_eq!(error.details["path"], "/area/max/1");
    // An emitter cannot point at another emitter.
    let error = cms
        .create(
            "harbor:other".parse()?,
            SOUND_EMITTER,
            SOUND_EMITTER_VERSION,
            pier(placed.id),
        )
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    Ok(())
}

// Before the sound schema was built in, the documentation told networks to
// register it themselves, without a label.
#[test]
fn a_sound_schema_registered_by_hand_is_kept_unless_its_rules_differ() -> TestResult {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let cms = Kraken::new(store.clone(), NetworkId::generate());
    let by_hand = Schema::new(SOUND, SCHEMA_VERSION, schema_for!(Sound).into());
    cms.register_schema(by_hand.clone())?;
    cms.register_sounds()?;
    cms.register_builtins(&BindingCatalog::default())?;
    assert_eq!(cms.schema(SOUND, SCHEMA_VERSION)?, Some(by_hand));
    assert!(cms.schema(SOUND_EMITTER, SOUND_EMITTER_VERSION)?.is_some());
    cms.create("harbor:waves".parse()?, SOUND, SCHEMA_VERSION, waves())?;

    let other = Kraken::new(store, NetworkId::generate());
    other.register_schema(Schema::new(SOUND, SCHEMA_VERSION, json!({"type":"object"})))?;
    let error = other.register_sounds().unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(error.details["schema"], SOUND);
    assert!(error.message.contains(SOUND), "{}", error.message);
    // Nothing of the set was installed.
    assert!(
        other
            .schema(SOUND_EMITTER, SOUND_EMITTER_VERSION)?
            .is_none()
    );
    Ok(())
}

#[test]
fn a_release_of_sounds_alone_supplies_the_pack_compiler() -> TestResult {
    let dir = tempfile::tempdir()?;
    let cms = Kraken::new(Store::open(dir.path())?, NetworkId::generate());
    cms.register_sounds()?;
    let sound = cms.create("harbor:waves".parse()?, SOUND, SCHEMA_VERSION, waves())?;
    let placed = cms.create(
        "harbor:pier".parse()?,
        SOUND_EMITTER,
        SOUND_EMITTER_VERSION,
        pier(sound.id),
    )?;
    let author = AccountId::generate();
    let draft = cms.create_draft("dev", "Harbor sounds", author)?;
    let draft = cms.save_draft(
        draft.id,
        draft.edit_version,
        &[DraftEdit::Pin(placed.reference())],
    )?;
    let assets = BTreeMap::from([("harbor:sounds/waves.ogg".parse()?, "a".repeat(64).parse()?)]);
    let candidate = cms.submit_with(draft.id, draft.edit_version, |graph| {
        assert!(cms.hud_content(graph, BTreeMap::new()).is_err());
        cms.hud_content(graph, assets.clone())?;
        Ok(BuildOutput::default())
    })?;
    let live = cms.publish(draft.id, candidate.digest, author)?;
    let set = cms.hud_content(&live.content, assets)?;
    assert_eq!(set.entries.len(), 2);
    let entry = set.entry(sound.id).ok_or("missing sound")?;
    // The key is the event name in the pack.
    assert_eq!(entry.key.as_str(), "harbor:waves");
    assert!(matches!(entry.definition, Definition::Sound(_)));
    let entry = set.entry(placed.id).ok_or("missing emitter")?;
    assert!(
        matches!(&entry.definition, Definition::SoundEmitter(e) if e.sound.content_id() == Some(sound.id))
    );
    Ok(())
}

#[test]
fn placed_sounds_upgrade_without_changing_a_frozen_schema_or_recording() -> TestResult {
    let dir = tempfile::tempdir()?;
    let cms = Kraken::new(Store::open(dir.path())?, NetworkId::generate());
    let original = Schema::new(SOUND_EMITTER, SCHEMA_VERSION, json!({"type":"object"}));
    cms.register_schema(original.clone())?;
    cms.register_sounds()?;
    assert_eq!(cms.schema(SOUND_EMITTER, SCHEMA_VERSION)?, Some(original));
    let sound = cms.create("harbor:waves".parse()?, SOUND, SCHEMA_VERSION, waves())?;
    let before = cms.create(
        "harbor:pier".parse()?,
        SOUND_EMITTER,
        SCHEMA_VERSION,
        pier(sound.id),
    )?;
    let after = cms.update(
        before.id,
        before.revision,
        SOUND_EMITTER_VERSION,
        pier(sound.id),
    )?;
    assert_eq!(before.dependencies, after.dependencies);
    let mut storm = pier(sound.id);
    storm["sound"] =
        json!({"event":"minecraft:entity.lightning_bolt.thunder","duration_ticks":160});
    storm["interval_ticks"] = json!(1400);
    storm["max_interval_ticks"] = json!(2800);
    storm["delay_first"] = json!(true);
    let placed = cms.create(
        "harbor:storm".parse()?,
        SOUND_EMITTER,
        SOUND_EMITTER_VERSION,
        storm,
    )?;
    assert!(placed.dependencies.is_empty());
    let author = AccountId::generate();
    let draft = cms.create_draft("dev", "Storm", author)?;
    let draft = cms.save_draft(
        draft.id,
        draft.edit_version,
        &[DraftEdit::Pin(placed.reference())],
    )?;
    let candidate = cms.submit_draft(draft.id, draft.edit_version)?;
    let live = cms.publish(draft.id, candidate.digest, author)?;
    let set = cms.hud_content(&live.content, BTreeMap::new())?;
    assert_eq!(set.entries.len(), 1);
    assert!(set.entry(placed.id).is_some());
    Ok(())
}
