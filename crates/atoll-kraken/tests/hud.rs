//! Frozen font revisions and typed HUD references in authored content.

use std::collections::BTreeMap;

use atoll_content::SCHEMA_VERSION;
use atoll_kraken::{
    BuildOutput, DraftEdit, Kraken,
    builtin::{FONT, HUD},
};
use atoll_store::Store;
use atoll_types::{AccountId, ContentId, ErrorCode, NetworkId};
use serde_json::{Value, json};

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn font() -> Value {
    json!({"glyphs":{"coin":{
        "kind":"bitmap", "ascent":7, "height":8,
        "source":{"path":"demo:coin.png","hash":"a".repeat(64)}
    }}})
}

fn hud(id: ContentId) -> Value {
    json!({"surface":"action_bar","width":100,"elements":[
        {"anchor":"center","x":0,"parts":[
            {"kind":"icon","glyph":{"font":id,"glyph":"coin"}},
            {"kind":"text","packaged":"Coins","translations":{"de":"Münzen"}}
        ]}
    ]})
}

#[test]
fn drafts_check_font_metrics_and_nested_font_references_at_their_source() -> TestResult {
    let dir = tempfile::tempdir()?;
    let cms = Kraken::new(Store::open(dir.path())?, NetworkId::generate());
    cms.register_huds()?;
    cms.register_huds()?;
    let icons = cms.create("demo:icons".parse()?, FONT, SCHEMA_VERSION, font())?;
    let mut bad = font();
    bad["glyphs"]["coin"]["ascent"] = json!(9);
    let error = cms
        .update(icons.id, icons.revision, SCHEMA_VERSION, bad)
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(error.details["path"], "/glyphs/coin/ascent");
    let panel = cms.create("demo:panel".parse()?, HUD, SCHEMA_VERSION, hud(icons.id))?;
    assert_eq!(panel.dependencies.len(), 1);
    let edge = &panel.dependencies[0];
    assert_eq!(edge.id, icons.id);
    assert_eq!(edge.schema, FONT);
    assert_eq!(edge.path, "/elements/0/parts/0/glyph/font");
    let mut invalid = hud(icons.id);
    invalid["elements"][0]["parts"][1]["translations"]["de"] = json!("Münzen <amount:int>");
    let error = cms
        .update(panel.id, panel.revision, SCHEMA_VERSION, invalid)
        .unwrap_err();
    assert_eq!(error.details["path"], "/elements/0/parts/1/translations/de");
    assert_eq!(cms.get(panel.id, None)?.as_ref(), Some(&panel));
    for wrong in [ContentId::generate(), panel.id] {
        let error = cms
            .create("demo:other".parse()?, HUD, SCHEMA_VERSION, hud(wrong))
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput);
        assert_eq!(error.details["path"], edge.path);
    }
    Ok(())
}

#[test]
fn publication_uses_the_pinned_glyph_name_and_bitmap_digest() -> TestResult {
    let dir = tempfile::tempdir()?;
    let cms = Kraken::new(Store::open(dir.path())?, NetworkId::generate());
    cms.register_huds()?;
    let icons = cms.create("demo:icons".parse()?, FONT, SCHEMA_VERSION, font())?;
    let panel = cms.create("demo:panel".parse()?, HUD, SCHEMA_VERSION, hud(icons.id))?;
    let author = AccountId::generate();
    let draft = cms.create_draft("dev", "Coin counter", author)?;
    let draft = cms.save_draft(
        draft.id,
        draft.edit_version,
        &[DraftEdit::Pin(panel.reference())],
    )?;
    let assets = BTreeMap::from([("demo:coin.png".parse()?, "a".repeat(64).parse()?)]);
    let candidate = cms.submit_with(draft.id, draft.edit_version, |graph| {
        assert!(cms.hud_content(graph, BTreeMap::new()).is_err());
        let content = cms.hud_content(graph, assets.clone())?;
        assert_eq!(content.entries.len(), 2);
        assert_eq!(graph[&icons.id].reference(), icons.reference());
        Ok(BuildOutput::default())
    })?;
    let live = cms.publish(draft.id, candidate.digest, author)?;
    let frozen = cms.hud_content(&live.content, assets.clone())?;
    let changed = cms.update(
        icons.id,
        icons.revision,
        SCHEMA_VERSION,
        json!({
            "glyphs":{"back":{"kind":"space","advance":-8}}
        }),
    )?;
    assert_eq!(cms.hud_content(&live.content, assets.clone())?, frozen);
    let draft = cms.create_draft("dev", "Remove coin", author)?;
    let draft = cms.save_draft(
        draft.id,
        draft.edit_version,
        &[DraftEdit::Pin(changed.reference())],
    )?;
    let error = cms
        .submit_with(draft.id, draft.edit_version, |graph| {
            cms.hud_content(graph, assets)?;
            Ok(BuildOutput::default())
        })
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert!(
        error.details["path"]
            .as_str()
            .is_some_and(|path| path.ends_with("/elements/0/parts/0/glyph/glyph"))
    );
    Ok(())
}
