//! A scene pins its cast, recordings and fonts when the draft is submitted.

use std::collections::BTreeMap;

use atoll_content::{Definition, SCHEMA_VERSION};
use atoll_kraken::{
    DraftEdit, Kraken,
    builtin::{BindingCatalog, FONT, RIG, SCENE, SCENE_VERSION, SOUND},
};
use atoll_store::Store;
use atoll_types::{AccountId, ErrorCode, NetworkId};
use serde_json::json;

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
