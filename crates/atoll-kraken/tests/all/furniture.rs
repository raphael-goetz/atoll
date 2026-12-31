//! Furniture entries from the draft to the pack inputs.

use std::collections::BTreeMap;

use atoll_content::Definition;
use atoll_kraken::{
    BuildOutput, DraftEdit, Kraken, Schema,
    builtin::{
        BLOCK, BindingCatalog, FURNITURE, FURNITURE_VERSION, INTERACTION_VERSION, ITEM, KIT, MENU,
        VERSION,
    },
    operations::{Actor, Change, Publish, Submission},
};
use atoll_store::{Storage, Store};
use atoll_types::{AccountId, ContentId, ErrorCode, NetworkId};
use serde_json::{Value, json};

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn hash() -> String {
    "a".repeat(64)
}

fn ticket() -> Value {
    json!({"display_name": [{"text": "Bench"}], "material": "minecraft:paper"})
}

fn bench(item: ContentId) -> Value {
    json!({"item": item, "permission": "harbor:furniture.bench", "shape": {
        "model": {"path": "harbor:bench.json", "hash": hash()}, "rotation": "cardinal",
        "collision_boxes": [{"min": [-0.5, 0, -0.5], "max": [1.5, 0.5, 0.5]}],
        "interaction_boxes": [{"min": [-0.5, 0, -0.5], "max": [1.5, 1, 0.5]}]}})
}

fn network(dir: &tempfile::TempDir) -> Result<Kraken, Box<dyn std::error::Error>> {
    let cms = Kraken::new(Store::open(dir.path())?, NetworkId::generate())
        .with_binding_permissions(["cms.write"]);
    cms.register_builtins(&BindingCatalog::default())?;
    Ok(cms)
}

#[test]
fn drafts_report_the_field_that_a_server_could_not_place() -> TestResult {
    let dir = tempfile::tempdir()?;
    let cms = network(&dir)?;
    let item = cms.create("harbor:ticket".parse()?, ITEM, VERSION, ticket())?;
    let row = cms.create(
        "harbor:bench".parse()?,
        FURNITURE,
        FURNITURE_VERSION,
        bench(item.id),
    )?;
    let edge = &row.dependencies[0];
    assert_eq!(
        (row.dependencies.len(), edge.id, edge.path.as_str()),
        (1, item.id, "/item")
    );
    let refused = |path: &str, change: fn(&mut Value)| {
        let mut payload = bench(item.id);
        change(&mut payload);
        let error = cms
            .update(row.id, row.revision, FURNITURE_VERSION, payload)
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput);
        assert_eq!(error.details["path"], path);
    };
    refused("/permission", |p| p["permission"] = json!("bench"));
    refused("/shape/item", |p| p["shape"]["item"] = p["item"].clone());
    refused("/shape/permission", |p| {
        p["shape"]["permission"] = Value::Null
    });
    refused("/shape/display/scale", |p| {
        p["shape"]["display"] = json!({"scale": 2})
    });
    // Far parts would stand in chunks that nobody checks.
    refused("/shape/display/translation/2", |p| {
        p["shape"]["display"] = json!({"translation": [8, -8, 8.1]})
    });
    refused("/shape/seats/0/position/0", |p| {
        p["shape"]["seats"] = json!([{"position": [-9, 0, 0], "yaw": 0}])
    });
    refused("/shape/interaction_boxes/0/min/1", |p| {
        p["shape"]["interaction_boxes"][0]["min"][1] = json!(-8.5)
    });
    refused("/shape/collision_boxes/0/max/1", |p| {
        p["shape"]["collision_boxes"][0]["max"][1] = json!(0)
    });
    refused("/shape/collision_boxes", |p| {
        p["shape"]["collision_boxes"][0]["max"] = json!([7.5, 8, 1.5])
    });
    refused("/shape/interaction_boxes", |p| {
        p["shape"]["collision_boxes"] = json!([]);
        p["shape"]["interaction_boxes"] = json!([]);
    });
    refused("/on_use/place", |p| {
        p["on_use"] = json!({"kind": "interact", "family": "trail.quest", "action": "accept",
            "entry": p["item"].clone(), "place": p["item"].clone()})
    });
    Ok(())
}

/// Valid entries that players could not use as meant. Whoever submits and
/// whoever publishes reads it.
#[test]
fn a_review_names_furniture_that_can_hardly_be_placed() -> TestResult {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let cms =
        Kraken::new(store.clone(), NetworkId::generate()).with_binding_permissions(["cms.write"]);
    cms.register_builtins(&BindingCatalog::default())?;
    let [good, low, shared] = [("good", 0.), ("low", -0.1), ("shared", 0.)].map(|(name, floor)| {
        let item = cms.create(
            format!("harbor:{name}_item").parse()?,
            ITEM,
            VERSION,
            ticket(),
        )?;
        let mut payload = bench(item.id);
        payload["shape"]["collision_boxes"][0]["min"][1] = json!(floor);
        let key = format!("harbor:{name}").parse()?;
        let piece = cms.create(key, FURNITURE, FURNITURE_VERSION, payload)?;
        Ok::<_, Box<dyn std::error::Error>>((item, piece))
    });
    let (good, low, shared) = (good?, low?, shared?);
    let block = json!({"carrier": "note_block", "collision": "full", "hardness": 1.5,
        "model": {"path": "harbor:crate.json", "hash": hash()}, "item": shared.0.id});
    let block = cms.create("harbor:crate".parse()?, BLOCK, VERSION, block)?;
    let author = AccountId::generate();
    let staff = || Actor {
        account: author,
        agent: None,
        staff: true,
    };
    let draft = cms.create_draft("dev", "Harbor", author)?;
    let rows = [
        &good.0, &good.1, &low.0, &low.1, &shared.0, &shared.1, &block,
    ];
    let pins = rows.map(|row| DraftEdit::Pin(row.reference()));
    let draft = cms.save_draft(draft.id, draft.edit_version, &pins)?;
    let check = |warnings: &[String]| {
        let about = |key: &str| warnings.iter().filter(|text| text.starts_with(key)).count();
        assert_eq!(about("harbor:good:"), 0, "{warnings:?}");
        assert_eq!(about("harbor:low: a collision box"), 1, "{warnings:?}");
        assert_eq!(
            about("harbor:shared: its item also places the block harbor:crate"),
            1
        );
    };
    let submit: Submission =
        serde_json::from_value(json!({"draft_id": draft.id, "expected": draft.edit_version}))?;
    store.read(|tx| {
        check(&submit.preview(tx, &cms, staff())?.impact.warnings);
        Ok(())
    })?;
    let candidate = cms.submit_draft(draft.id, draft.edit_version)?;
    let publish: Publish =
        serde_json::from_value(json!({"draft_id": draft.id, "candidate": candidate.digest}))?;
    store.read(|tx| {
        check(&publish.preview(tx, &cms, staff())?.impact.warnings);
        Ok(())
    })?;
    Ok(())
}

/// A typing mistake in a word or a list has no other witness than the review.
#[test]
fn a_review_names_words_and_lists_that_no_part_knows() -> TestResult {
    use atoll_store::{
        BlobId, WriteTransaction,
        parts::{InstalledPart, InstalledSet, Offer, PlayerList, SETS},
    };

    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let network = NetworkId::generate();
    let cms = Kraken::new(store.clone(), network).with_binding_permissions(["cms.write"]);
    cms.register_builtins(&BindingCatalog::default())?;
    let quest = Schema::new("trail.quest", 1, json!({"type": "object"}));
    cms.register_schema(quest)?;
    let words = BTreeMap::from([("accept".to_owned(), "Accept a quest".to_owned())]);
    let list = PlayerList {
        title: "Quests".into(),
        entry: "trail.quest".into(),
        command: None,
        words: Default::default(),
    };
    let part = InstalledPart {
        version: "1.0.0".into(),
        enabled: true,
        release: BlobId::digest(b"release"),
        git: None,
        issuer: "installer".into(),
        grants: Default::default(),
        defines: Default::default(),
        listens: Default::default(),
        exports: Default::default(),
        requires: Default::default(),
        choices: Default::default(),
        recipes: Default::default(),
        offers: Offer {
            words: BTreeMap::from([("trail.quest".into(), words)]),
            lists: BTreeMap::from([("trail.quest_list".into(), list)]),
            figures: false,
        },
        muted: Default::default(),
    };
    store.write(|tx| {
        let set = InstalledSet {
            generation: 1,
            parts: BTreeMap::from([("trail.quests".into(), part)]),
        };
        tx.put(SETS, &network, &set, None)
    })?;

    let item = cms.create("trail:sign".parse()?, ITEM, VERSION, ticket())?;
    let quest = cms.create("trail:first".parse()?, "trail.quest", 1, json!({}))?;
    let locales = json!({"network_default": "en", "required": []});
    let click = |word: &str| {
        let action =
            json!({"kind": "interact", "family": "trail.quest", "entry": quest.id, "action": word});
        let label = |text: &str| json!({"translations": {}, "packaged": text});
        json!({"locales": locales, "pages": [{"title": label("Quests"), "rows": 1,
            "slots": [{"index": 0, "item": item.id, "label": label("Go"), "action": action}]}]})
    };
    let menu = |key: &str, payload: Value| -> Result<_, Box<dyn std::error::Error>> {
        Ok(cms.create(key.parse()?, MENU, INTERACTION_VERSION, payload)?)
    };
    let rows = [
        menu("trail:right", click("accept"))?,
        menu("trail:wrong", click("accpet"))?,
        menu(
            "trail:shown",
            json!({"locales": locales, "list": "trail.quest_list"}),
        )?,
        menu(
            "trail:lost",
            json!({"locales": locales, "list": "trail.list"}),
        )?,
    ];
    let author = AccountId::generate();
    let draft = cms.create_draft("dev", "Trail", author)?;
    let pins: Vec<_> = [&item, &quest]
        .into_iter()
        .chain(&rows)
        .map(|row| DraftEdit::Pin(row.reference()))
        .collect();
    let draft = cms.save_draft(draft.id, draft.edit_version, &pins)?;
    let submit: Submission =
        serde_json::from_value(json!({"draft_id": draft.id, "expected": draft.edit_version}))?;
    let actor = Actor {
        account: author,
        agent: None,
        staff: true,
    };
    let warnings = store.read(|tx| Ok(submit.preview(tx, &cms, actor)?.impact.warnings))?;
    let about = |key: &str| {
        let own = warnings.iter().filter(|text| text.starts_with(key));
        own.cloned().collect::<Vec<_>>()
    };
    assert!(about("trail:right").is_empty() && about("trail:shown").is_empty());
    let [wrong] = &about("trail:wrong")[..] else {
        panic!("{warnings:?}");
    };
    assert!(
        wrong.contains("accpet") && wrong.contains("trail.quest"),
        "{wrong}"
    );
    let [lost] = &about("trail:lost")[..] else {
        panic!("{warnings:?}");
    };
    assert!(lost.contains("trail.list"), "{lost}");
    Ok(())
}

// Studio registered a shape-only version 1 by hand before the type was built in.
#[test]
fn a_shape_schema_registered_by_hand_does_not_block_the_install() -> TestResult {
    let dir = tempfile::tempdir()?;
    let cms = Kraken::new(Store::open(dir.path())?, NetworkId::generate());
    let by_hand = Schema::new(FURNITURE, 1, json!({"type": "object"}));
    cms.register_schema(by_hand.clone())?;
    cms.register_builtins(&BindingCatalog::default())?;
    assert_eq!(cms.schema(FURNITURE, 1)?, Some(by_hand));
    assert!(cms.schema(FURNITURE, FURNITURE_VERSION)?.is_some());
    Ok(())
}

#[test]
fn the_pack_gets_the_shape_and_the_item_but_not_what_a_click_opens() -> TestResult {
    let dir = tempfile::tempdir()?;
    let cms = network(&dir)?;
    let text = |value: &str| json!({"translations": {}, "packaged": value});
    let item = cms.create("harbor:ticket".parse()?, ITEM, VERSION, ticket())?;
    let kit = cms.create(
        "harbor:starter".parse()?,
        KIT,
        VERSION,
        json!({"inventory_slots": 9, "entries": [{"id": "kitentry_01J00000000000000000000001",
            "slot": 0, "item": item.id, "quantity": 1}]}),
    )?;
    let menu = cms.create(
        "harbor:board".parse()?,
        MENU,
        INTERACTION_VERSION,
        json!({"locales": {"network_default": "en", "required": []}, "pages": [{
            "title": text("Board"), "rows": 1, "slots": [{"index": 0, "item": item.id,
            "label": text("Kit"), "action": {"kind": "give_kit", "kit": kit.id}}]}]}),
    )?;
    let mut payload = bench(item.id);
    payload["on_use"] = json!({"kind": "open_menu", "menu": menu.id});
    let row = cms.create(
        "harbor:bench".parse()?,
        FURNITURE,
        FURNITURE_VERSION,
        payload,
    )?;
    assert_eq!(row.dependencies[1].path, "/on_use/menu");

    let assets = BTreeMap::from([("harbor:bench.json".parse()?, hash().parse()?)]);
    let author = AccountId::generate();
    let draft = cms.create_draft("dev", "Bench", author)?;
    let draft = cms.save_draft(
        draft.id,
        draft.edit_version,
        &[DraftEdit::Pin(row.reference())],
    )?;
    let mut entries = Vec::new();
    cms.submit_with(draft.id, draft.edit_version, |graph| {
        let set = cms.hud_content(graph, assets.clone())?;
        entries.extend(set.entries);
        Ok(BuildOutput::default())
    })?;
    assert_eq!(entries.len(), 2, "{entries:?}");
    let packed = entries.iter().find(|entry| entry.id == row.id).unwrap();
    let shape = serde_json::to_value(&packed.definition)?;
    assert_eq!(shape["data"]["permission"], "harbor:furniture.bench");
    assert!(shape["data"].get("on_use").is_none());
    assert!(entries.iter().any(|entry| {
        entry.id == row.id
            && matches!(&entry.definition, Definition::Furniture(shape) if shape.item == Some(item.id))
    }));

    // An entry that Studio made before the type was built in stays in its
    // releases, and the pack leaves it out.
    cms.register_schema(Schema::new(FURNITURE, 1, json!({"type": "object"})))?;
    let shape = bench(item.id)["shape"].clone();
    let old = cms.create("harbor:crate".parse()?, FURNITURE, 1, shape)?;
    let draft = cms.create_draft("dev", "Old and new", author)?;
    let pins = [
        DraftEdit::Pin(row.reference()),
        DraftEdit::Pin(old.reference()),
    ];
    let draft = cms.save_draft(draft.id, draft.edit_version, &pins)?;
    let mut packed = Vec::new();
    cms.submit_with(draft.id, draft.edit_version, |graph| {
        assert!(graph.contains_key(&old.id));
        packed.extend(cms.hud_content(graph, assets.clone())?.entries);
        Ok(BuildOutput::default())
    })?;
    assert_eq!(packed.len(), 2);
    assert!(packed.iter().all(|entry| entry.id != old.id));

    // Two kinds of furniture cannot share the item that places them.
    let twin = cms.create(
        "harbor:stool".parse()?,
        FURNITURE,
        FURNITURE_VERSION,
        bench(item.id),
    )?;
    let draft = cms.create_draft("dev", "Twins", author)?;
    let pins = [
        DraftEdit::Pin(row.reference()),
        DraftEdit::Pin(twin.reference()),
    ];
    let draft = cms.save_draft(draft.id, draft.edit_version, &pins)?;
    let error = cms.submit_draft(draft.id, draft.edit_version).unwrap_err();
    assert_eq!(error.details["path"], "/item");
    Ok(())
}
