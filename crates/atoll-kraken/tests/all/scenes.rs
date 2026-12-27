//! A scene pins its cast, recordings and fonts when the draft is submitted.

use std::collections::BTreeMap;

use atoll_content::{Definition, SCHEMA_VERSION};
use atoll_kraken::{
    DraftEdit, Kraken, Schema,
    builtin::{BindingCatalog, FONT, RIG, SCENE, SCENE_VERSION, SOUND},
};
use atoll_store::Store;
use atoll_types::{AccountId, ErrorCode, NetworkId};
use serde_json::json;

#[test]
fn a_manual_scene_can_be_published_again_after_adding_starts()
-> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let cms = Kraken::new(Store::open(dir.path())?, NetworkId::generate());
    let original = Schema::new(SCENE, SCHEMA_VERSION, json!({"type":"object"}));
    cms.register_schema(original.clone())?;
    let mut scene = json!({
        "duration_ticks":40, "cancellation":"skippable",
        "tracks":[{"kind":"text","cues":[{"tick":0,"value":[{"text":"Hello"}]}]}]
    });
    let before = cms.create("port:hello".parse()?, SCENE, SCHEMA_VERSION, scene.clone())?;
    cms.register_builtins(&BindingCatalog::default())?;
    assert_eq!(cms.schema(SCENE, SCHEMA_VERSION)?, Some(original));
    scene["starts"] = json!({"enter":"gate"});
    let after = cms.update(before.id, before.revision, SCENE_VERSION, scene)?;
    assert_eq!(after.id, before.id);
    assert_eq!(after.schema_version, SCENE_VERSION);
    let author = AccountId::generate();
    let draft = cms.create_draft("dev", "Gate", author)?;
    let draft = cms.save_draft(
        draft.id,
        draft.edit_version,
        &[DraftEdit::Pin(after.reference())],
    )?;
    let candidate = cms.submit_draft(draft.id, draft.edit_version)?;
    let release = cms.publish(draft.id, candidate.digest, author)?;
    let set = cms.hud_content(&release.content, BTreeMap::new())?;
    let entry = set.entry(before.id).ok_or("missing upgraded scene")?;
    assert!(matches!(&entry.definition, Definition::Scene(scene)
        if scene.starts.as_ref().and_then(|s| s.enter.as_deref()) == Some("gate")));
    Ok(())
}

#[test]
fn automatic_scene_limit_counts_inherited_pins_but_not_manual_scenes()
-> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let cms = Kraken::new(Store::open(dir.path())?, NetworkId::generate());
    cms.register_builtins(&BindingCatalog::default())?;
    let author = AccountId::generate();
    let add = |index: usize, automatic: bool| -> Result<DraftEdit, Box<dyn std::error::Error>> {
        let mut scene = json!({
            "duration_ticks":40, "cancellation":"skippable",
            "tracks":[{"kind":"text","cues":[{"tick":0,"value":[{"text":"Hello"}]}]}]
        });
        if automatic {
            scene["starts"] = json!({"arrival":"always"});
        }
        let row = cms.create(
            format!("port:scene_{index}").parse()?,
            SCENE,
            SCENE_VERSION,
            scene,
        )?;
        Ok(DraftEdit::Pin(row.reference()))
    };
    let draft = cms.create_draft("dev", "First release", author)?;
    let mut edits = vec![add(0, false)?];
    for i in 1..=32 {
        edits.push(add(i, true)?);
    }
    let draft = cms.save_draft(draft.id, draft.edit_version, &edits)?;
    let candidate = cms.submit_draft(draft.id, draft.edit_version)?;
    cms.publish(draft.id, candidate.digest, author)?;

    let next = cms.create_draft("dev", "One more", author)?;
    let next = cms.save_draft(next.id, next.edit_version, &[add(33, true)?])?;
    let error = cms.submit_draft(next.id, next.edit_version).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(error.details["path"], "/starts");
    assert!(error.message.contains("32 automatic scenes"));
    Ok(())
}

#[test]
fn timeline_checks_and_freezes_the_resources_of_each_track()
-> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let cms = Kraken::new(Store::open(dir.path())?, NetworkId::generate());
    cms.register_builtins(&BindingCatalog::default())?;
    let create = |key: &str, schema: &str, payload| {
        let version = if schema == SCENE {
            SCENE_VERSION
        } else {
            SCHEMA_VERSION
        };
        cms.create(key.parse().unwrap(), schema, version, payload)
    };
    let hash = "a".repeat(64);
    let model = "port:guide.bbmodel";
    let sound = "port:bell.ogg";
    let rig = create(
        "port:guide",
        RIG,
        json!({"model":{"path":model,"hash":hash}}),
    )?;
    let bell = create(
        "port:bell",
        SOUND,
        json!({
            "variants":[{"source":{"kind":"file","asset":{"path":sound,"hash":hash}}}]
        }),
    )?;
    let font = create(
        "port:font",
        FONT,
        json!({
            "glyphs":{"space":{"kind":"space","advance":4}}
        }),
    )?;
    let scene = json!({
        "duration_ticks":40, "cancellation":"skippable", "starts":{"arrival":"once"}, "tracks":[
            {"kind":"actor","actor":{"kind":"rig","id":rig.id},
                "cues":[{"tick":0,"value":"wave"}]},
            {"kind":"sound","cues":[{"tick":10,"value":bell.id}]},
            {"kind":"text","cues":[{"tick":20,"value":[{"text":" ","font":font.id}]}]}
        ]
    });
    let mut invalid = scene.clone();
    invalid["tracks"][1]["cues"][0]["tick"] = json!(41);
    let error = create("port:late", SCENE, invalid).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(error.details["path"], "/tracks/1/cues/0/tick");
    let mut wrong = scene.clone();
    wrong["tracks"][0]["actor"]["id"] = json!(bell.id);
    let error = create("port:wrong", SCENE, wrong).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(error.details["path"], "/tracks/0/actor/id");
    let arrival = create("port:arrival", SCENE, scene)?;
    assert_eq!(arrival.dependencies.len(), 3);

    let author = AccountId::generate();
    let draft = cms.create_draft("dev", "Arrival", author)?;
    let draft = cms.save_draft(
        draft.id,
        draft.edit_version,
        &[DraftEdit::Pin(arrival.reference())],
    )?;
    let candidate = cms.submit_draft(draft.id, draft.edit_version)?;
    let live = cms.publish(draft.id, candidate.digest, author)?;
    let assets = BTreeMap::from([
        (model.parse()?, hash.parse()?),
        (sound.parse()?, hash.parse()?),
    ]);
    let set = cms.hud_content(&live.content, assets)?;
    assert_eq!(set.entries.len(), 4);
    let entry = set.entry(arrival.id).ok_or("missing released scene")?;
    assert_eq!(entry.key.as_str(), "port:arrival");
    assert!(
        matches!(&entry.definition, Definition::Scene(scene) if scene.tracks.len() == 3 && scene.starts.is_some())
    );
    Ok(())
}
