use serde_json::{Value as Json, json};

use super::*;
use crate::{
    Schema,
    builtin::{
        BindingCatalog, GAME, INTERACTION_VERSION, NETWORK_SETTINGS, NPC_VERSION, Scope, Value,
        validation::{self, Target},
    },
};

const GUIDE: &str = include_str!("../../../../../docs/development/kraken-interactions.md");

fn example(guide: &str, number: usize) -> Json {
    let source = guide
        .split("```json")
        .nth(number)
        .unwrap()
        .split("```")
        .next()
        .unwrap();
    serde_json::from_str(source).unwrap()
}

fn schema(catalog: &BindingCatalog, id: &str) -> Schema {
    catalog
        .schemas()
        .into_iter()
        .find(|schema| schema.id == id)
        .unwrap()
}

fn local(
    schema: &Schema,
    payload: &Json,
    allows: &dyn Fn(&str) -> bool,
) -> Result<Vec<Dependency>, String> {
    schema
        .validate_shape(payload)
        .map_err(|error| error.details["path"].as_str().unwrap().to_owned())?;
    validation::local(schema, payload, allows).map_err(|problem| problem.path)
}

#[test]
fn documented_pages_and_conversation_check_every_binding_and_reference() {
    let catalog = BindingCatalog::default();
    let menu = schema(&catalog, MENU);
    let npc = schema(&catalog, NPC);
    let pages = example(GUIDE, 1);
    let guide = example(GUIDE, 2);
    let check = |permission: &str| permission == "cms.write";
    let edges = local(&menu, &pages, &check).unwrap();
    assert_eq!(
        edges
            .iter()
            .map(|edge| edge.schema.as_str())
            .collect::<Vec<_>>(),
        [ITEM, NETWORK_SETTINGS, ITEM, GAME]
    );
    assert_eq!(edges[1].path, "/pages/0/slots/0/action/network");
    assert_eq!(edges[3].path, "/pages/1/slots/0/action/game");
    let links = local(&npc, &guide, &check).unwrap();
    assert_eq!(links[0].schema, MENU);
    assert_eq!(links[0].path, "/dialogue/0/choices/0/action/menu");
    assert_eq!(
        local(&menu, &pages, &|_| false).unwrap_err(),
        "/pages/0/slots/0/action/route"
    );
    assert_eq!(
        local(&npc, &guide, &|_| false).unwrap_err(),
        "/dialogue/0/choices/0/action/menu"
    );
}

#[test]
fn a_menu_shows_its_own_pages_or_the_list_of_a_part() {
    let schema = schema(&BindingCatalog::default(), MENU);
    let pages = example(GUIDE, 1)["pages"].clone();
    let locales = json!({"network_default":"en","required":[]});
    let check = |menu: Json| local(&schema, &menu, &|_| true).map(|edges| edges.len());
    let list = json!("trail.quest_list");
    assert_eq!(check(json!({"locales":locales,"list":list})), Ok(0));
    for (menu, path) in [
        (json!({"locales":locales}), "/pages"),
        (
            json!({"locales":locales,"list":list,"pages":pages}),
            "/pages",
        ),
        (json!({"locales":locales,"list":"quests"}), "/list"),
        (json!({"locales":locales,"list":"trail."}), "/list"),
        (
            json!({"locales":locales,"list":"trail quest.list"}),
            "/list",
        ),
    ] {
        assert_eq!(check(menu.clone()), Err(path.into()), "{menu}");
    }
}

#[test]
fn interactions_bind_a_reviewed_entry_and_a_permitted_action() {
    let mut catalog = BindingCatalog::default();
    let entry = ContentId::generate();
    catalog
        .actions_mut()
        .register_interaction(entry, "join", "events.write")
        .unwrap();
    let schema = schema(&catalog, MENU);
    let mut menu = example(GUIDE, 1);
    menu["pages"].as_array_mut().unwrap().truncate(1);
    menu["pages"][0]["slots"][0]["action"] = json!({
        "kind":"interact","family":"events.session","entry":entry,"action":"join"
    });
    let allows = |right: &str| right == "events.write";
    let edges = local(&schema, &menu, &allows).unwrap();
    assert_eq!(
        edges.last().unwrap(),
        &Dependency {
            id: entry,
            path: "/pages/0/slots/0/action/entry".into(),
            schema: "events.session".into()
        }
    );
    assert!(local(&schema, &menu, &|_| false).is_err());
    for (field, invalid) in [
        ("action", json!("leave")),
        ("entry", json!(ContentId::generate())),
        ("family", json!("invalid/type")),
        ("place", json!(ContentId::generate())),
        ("player", json!("caller")),
    ] {
        let mut changed = menu.clone();
        changed["pages"][0]["slots"][0]["action"][field] = invalid;
        assert!(local(&schema, &changed, &allows).is_err());
    }
}

#[test]
fn rejects_bad_slots_unknown_actions_unapproved_operations_and_inline_clicks() {
    let schema = schema(&BindingCatalog::default(), MENU);
    for (field, value, path) in [
        ("/pages/0/slots/0/index", json!(9), "/pages/0/slots/0/index"),
        (
            "/pages/1/slots/0/action",
            json!({"kind":"console","command":"example"}),
            "/pages/1/slots/0/action/kind",
        ),
        (
            "/pages/1/slots/0/action",
            json!({"kind":"run_operation","operation":"raw command","parameters":{}}),
            "/pages/1/slots/0/action/operation",
        ),
        (
            "/pages/1/slots/0/action",
            json!({"kind":"run_operation","operation":"system.info","parameters":{"text":"say hi"}}),
            "/pages/1/slots/0/action/parameters/text",
        ),
        (
            "/pages/1/slots/0/action",
            json!({"kind":"give_kit","kit":"cnt_01J00000000000000000000003","command":"example"}),
            "/pages/1/slots/0/action/command",
        ),
        (
            "/pages/0/title/translations/en",
            json!("<bold><click:help>Hi</click></bold>"),
            "/pages/0/title/translations/en",
        ),
        (
            "/pages/1/slots/0/label/packaged",
            json!("<unregistered>"),
            "/pages/1/slots/0/label/packaged",
        ),
    ] {
        let mut pages = example(GUIDE, 1);
        *pages.pointer_mut(field).unwrap() = value;
        assert_eq!(local(&schema, &pages, &|_| true).unwrap_err(), path);
    }
    let mut pages = example(GUIDE, 1);
    let slots = pages["pages"][0]["slots"].as_array_mut().unwrap();
    slots.push(slots[0].clone());
    assert_eq!(
        local(&schema, &pages, &|_| true).unwrap_err(),
        "/pages/0/slots/1/index"
    );
}

#[test]
fn a_reply_can_return_to_the_opening_but_cannot_loop_inside_a_branch() {
    let schema = schema(&BindingCatalog::default(), NPC);
    let mut guide = example(GUIDE, 2);
    let back = json!({"translations":{"en":"Back"}, "packaged":"Back"});
    guide["dialogue"][1]["choices"] = json!([{"label":back,"next":"welcome"}]);
    local(&schema, &guide, &|_| true).unwrap();
    let npc: Npc = serde_json::from_value(guide.clone()).unwrap();
    assert_eq!(npc.next(1, 0), Some(0));

    guide["dialogue"][1]["choices"][0]["next"] = json!("help");
    assert_eq!(
        local(&schema, &guide, &|_| true).unwrap_err(),
        "/dialogue/1/choices/0/next"
    );
}

#[test]
fn rejects_invalid_skins_broken_dialogue_and_unauthorized_direct_actions() {
    let schema = schema(&BindingCatalog::default(), NPC);
    for (path, value) in [
        ("/skin/path", json!("hub:guide.jpg")),
        ("/dialogue/0/choices/1/next", json!("welcome")),
        ("/dialogue/0/choices/1/next", json!("absent")),
        ("/dialogue/1/id", json!("welcome")),
        ("/dialogue/0/choices/0/action", Json::Null),
        ("/dialogue/1/text/packaged", json!("<player:int>")),
    ] {
        let mut guide = example(GUIDE, 2);
        *guide.pointer_mut(path).unwrap() = value;
        assert_eq!(local(&schema, &guide, &|_| true).unwrap_err(), path);
    }
    let mut guide = example(GUIDE, 2);
    guide["on_click"] = json!({"kind":"give_reward","reward":"cnt_01J00000000000000000000004"});
    assert_eq!(
        local(&schema, &guide, &|p| p == "cms.write").unwrap_err(),
        "/on_click/reward"
    );
    guide["dialogue"][0]["choices"]
        .as_array_mut()
        .unwrap()
        .pop();
    assert_eq!(
        local(&schema, &guide, &|_| true).unwrap_err(),
        "/dialogue/1/id"
    );
}

#[test]
fn operation_domains_and_exact_target_policy_survive_serialization() {
    let mut catalog = BindingCatalog::default();
    let actions = catalog.actions_mut();
    let id = "cnt_01J00000000000000000000010".parse().unwrap();
    let other = "cnt_01J00000000000000000000011".parse().unwrap();
    let open = Action::OpenMenu { menu: id };
    actions
        .set_permission(DestinationKind::OpenMenu, "cms.write")
        .unwrap();
    actions.authorize(&open, &|p| p == "cms.write").unwrap();
    actions.register_menu(id, "menu.special").unwrap();
    assert!(actions.register_menu(id, "cms.write").is_err());
    assert!(
        actions
            .register_route(id, "../invalid", "cms.write")
            .is_err()
    );
    assert!(actions.register_kit(id, "*").is_err());
    actions.register_event(id, "retry", "game.retry").unwrap();
    actions.register_route(id, "duel", "route.duel").unwrap();
    actions.register_reward(id, "reward.give").unwrap();
    actions.register_kit(id, "kit.give").unwrap();
    assert!(
        actions
            .register_operation("raw command", "system.read", BTreeMap::new())
            .is_err()
    );
    assert!(
        actions
            .register_operation(
                "test.invalid",
                "system.read",
                BTreeMap::from([("seconds".into(), Parameter::Integer { min: 5, max: 1 })])
            )
            .is_err()
    );
    actions
        .register_operation(
            "test.join",
            "queue.enter",
            BTreeMap::from([
                ("size".into(), Parameter::Integer { min: 1, max: 4 }),
                ("solo".into(), Parameter::Boolean),
                (
                    "mode".into(),
                    Parameter::Choice {
                        options: BTreeSet::from(["duel".into(), "parkour".into()]),
                    },
                ),
            ]),
        )
        .unwrap();
    let schema = schema(&catalog, MENU);
    let restored: ActionCatalog =
        serde_json::from_value(schema.json_schema["x-atoll-actions"].clone()).unwrap();
    assert_eq!(&restored, catalog.actions());
    assert!(restored.authorize(&open, &|p| p == "cms.write").is_err());
    assert!(
        restored
            .authorize(&Action::OpenMenu { menu: other }, &|_| true)
            .is_err()
    );
    for (action, permission) in [
        (open, "menu.special"),
        (Action::GiveKit { kit: id }, "kit.give"),
        (Action::GiveReward { reward: id }, "reward.give"),
        (
            Action::Transfer {
                network: id,
                route: "duel".into(),
            },
            "route.duel",
        ),
        (
            Action::EmitEvent {
                game: id,
                event: "retry".into(),
            },
            "game.retry",
        ),
    ] {
        restored.authorize(&action, &|p| p == permission).unwrap();
        assert!(restored.authorize(&action, &|_| false).is_err());
    }
    let mut menu = example(GUIDE, 1);
    menu["pages"].as_array_mut().unwrap().truncate(1);
    let invoke = json!({"kind":"run_operation","operation":"test.join","parameters":{"size":2,"solo":false,"mode":"duel"}});
    menu["pages"][0]["slots"][0]["action"] = invoke.clone();
    assert_eq!(
        local(&schema, &menu, &|p| p == "queue.enter")
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        local(&schema, &menu, &|_| false).unwrap_err(),
        "/pages/0/slots/0/action/operation"
    );
    for (field, value, pointer) in [
        ("size", json!(5), "size"),
        ("solo", json!("false"), "solo"),
        ("mode", json!("unlisted"), "mode"),
        ("mode", json!("x".repeat(8192)), "mode"),
        ("unexpected~/", json!(true), "unexpected~0~1"),
    ] {
        let mut invalid = invoke.clone();
        invalid["parameters"][field] = value;
        menu["pages"][0]["slots"][0]["action"] = invalid;
        assert_eq!(
            local(&schema, &menu, &|_| true).unwrap_err(),
            format!("/pages/0/slots/0/action/parameters/{pointer}")
        );
    }
    let missing = Action::RunOperation {
        operation: "test.join".into(),
        parameters: BTreeMap::from([
            ("size".into(), Value::Int(2)),
            ("solo".into(), Value::Bool(false)),
        ]),
    };
    assert_eq!(
        restored.authorize(&missing, &|_| true).unwrap_err().path,
        "/parameters/mode"
    );
}

#[test]
fn route_and_event_must_exist_in_the_exact_target_revision() {
    let menu = example(GUIDE, 1);
    let schema = schema(&BindingCatalog::default(), MENU);
    let network = "cnt_01J00000000000000000000008".parse().unwrap();
    let game = "cnt_01J00000000000000000000009".parse().unwrap();
    let target = |schema: &str, payload| Target {
        schema: schema.into(),
        schema_version: 1,
        revision: 1,
        payload,
    };
    let mut targets = Targets::from([
        (
            network,
            target(
                NETWORK_SETTINGS,
                example(
                    include_str!("../../../../../docs/development/kraken-network.md"),
                    1,
                ),
            ),
        ),
        (
            game,
            target(
                GAME,
                example(
                    include_str!("../../../../../docs/development/kraken-games.md"),
                    1,
                ),
            ),
        ),
    ]);
    let check = |targets: &Targets| validation::check(&schema, &menu, targets, &|_| true);
    assert_eq!(check(&targets).unwrap_err().path, "/pages/0/slots/0/item");
    for page in menu["pages"].as_array().unwrap() {
        let id = serde_json::from_value(page["slots"][0]["item"].clone()).unwrap();
        let icon = json!({
            "display_name": [{"text": "Ticket"}],
            "material": "minecraft:paper",
            "model": {"path": "hub:ticket.json", "hash": "1".repeat(64)}
        });
        targets.insert(id, target(ITEM, icon));
    }
    check(&targets).unwrap();
    targets.get_mut(&game).unwrap().schema = NPC.into();
    assert_eq!(
        check(&targets).unwrap_err().path,
        "/pages/1/slots/0/action/game"
    );
    targets.get_mut(&game).unwrap().schema = GAME.into();
    targets.get_mut(&game).unwrap().payload["events"] = json!([]);
    assert_eq!(
        check(&targets).unwrap_err().path,
        "/pages/1/slots/0/action/event"
    );
    targets.get_mut(&network).unwrap().payload["routes"] = json!({});
    assert_eq!(
        check(&targets).unwrap_err().path,
        "/pages/0/slots/0/action/route"
    );
}

#[test]
#[cfg(not(target_arch = "wasm32"))]
fn menu_authors_cannot_name_an_unknown_operation() -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let cms = crate::Kraken::new(
        atoll_store::Store::open(dir.path())?,
        atoll_types::NetworkId::generate(),
    )
    .with_binding_permissions(["cms.write"])
    .with_operations(["group.scale".to_owned()]);
    let menu = schema(&BindingCatalog::default(), MENU);
    let mut payload = example(GUIDE, 1);
    let action = |name: &str| json!({"kind":"run_operation","operation":name,"parameters":{}});
    payload["pages"][1]["slots"][0]["action"] = action("group.scale");
    cms.check_entry(&menu, &payload)?;
    payload["pages"][1]["slots"][0]["action"] = action("unknown.change");
    let error = cms.check_entry(&menu, &payload).unwrap_err();
    assert_eq!(error.details["path"], "/pages/1/slots/0/action/operation");
    Ok(())
}

#[test]
#[cfg(not(target_arch = "wasm32"))]
fn reopened_catalog_guards_the_draft_then_publishes_the_authorized_interaction()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::{
        Kraken,
        history::Attribution,
        operations::{Actor, AddEntry, Change, Query, Submission},
    };
    use atoll_store::{Storage, Store};
    use atoll_types::{AccountId, NetworkId};

    let dir = tempfile::tempdir()?;
    let network = NetworkId::generate();
    {
        let cms = Kraken::new(Store::open(dir.path())?, network);
        let mut catalog = BindingCatalog::default();
        catalog
            .actions_mut()
            .register_operation("system.info", "system.read", BTreeMap::new())?;
        cms.register_builtins(&catalog)?;
    }

    let store = Store::open(dir.path())?;
    let cms = Kraken::new(store.clone(), network);
    let account = AccountId::generate();
    let actor = Actor {
        account,
        agent: None,
        staff: true,
    };
    let draft = cms.create_draft("dev", "Information desk", account)?;
    let mut payload = example(GUIDE, 2);
    payload["dialogue"][0]["choices"][0]["action"] =
        json!({"kind":"run_operation","operation":"system.info","parameters":{}});
    let add: AddEntry = serde_json::from_value(json!({
        "draft_id": draft.id, "expected": draft.edit_version,
        "key": "hub:desk", "schema": NPC, "version": NPC_VERSION, "payload": payload
    }))?;
    let denied = store.read(|tx| Ok(add.preview(tx, &cms, actor).err().unwrap()))?;
    assert_eq!(
        denied.details["path"],
        "/dialogue/0/choices/0/action/operation"
    );
    assert_eq!(cms.draft(draft.id)?.edit_version, draft.edit_version);

    let author = cms.clone().with_binding_permissions(["system.read"]);
    let receipt = store.write(|tx| {
        Ok(add.preview(tx, &author, actor)?.commit_audited(
            tx,
            &author,
            "kraken.draft.add",
            Attribution::account(account),
        )?)
    })?;
    let id: ContentId = serde_json::from_value(json!(receipt)["entry_id"].clone())?;
    assert!(cms.get(id, None)?.is_none());
    let version = author.draft(draft.id)?.edit_version;
    let validate: Submission = serde_json::from_value(json!({
        "draft_id": draft.id, "expected": version
    }))?;
    let error = store.read(|tx| Ok(validate.query(tx, &cms, None).err().unwrap()))?;
    assert_eq!(
        error.details["path"],
        "/dialogue/0/choices/0/action/operation"
    );
    store.read(|tx| Ok(validate.query(tx, &author, None)?))?;
    let revoked = cms.submit_draft(draft.id, version).unwrap_err();
    assert_eq!(
        revoked.details["path"],
        "/dialogue/0/choices/0/action/operation"
    );
    assert!(cms.draft(draft.id)?.candidate.is_none());
    let candidate = author.submit_draft(draft.id, version)?;
    // Reviewers only need read authority for an already authorized snapshot.
    store.read(|tx| Ok(validate.query(tx, &cms, None)?))?;
    let live = author.publish(draft.id, candidate.digest, account)?;
    assert_eq!(live.content[&id].schema, NPC);
    assert_eq!(
        cms.get(id, Some(live.content[&id].revision))?
            .unwrap()
            .payload,
        payload
    );
    Ok(())
}

#[test]
#[cfg(not(target_arch = "wasm32"))]
fn inherited_interactions_recheck_changed_action_targets_but_not_icons()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::{
        DraftEdit, Kraken, RevisionRef,
        builtin::REWARD,
        operations::{Query, Submission},
    };
    use atoll_store::{Storage, Store};
    use atoll_types::{AccountId, NetworkId};

    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let cms = Kraken::new(store.clone(), NetworkId::generate());
    let mut catalog = BindingCatalog::default();
    catalog
        .actions_mut()
        .set_permission(DestinationKind::OpenMenu, "content.read")?;
    catalog
        .actions_mut()
        .set_permission(DestinationKind::GiveReward, "cms.write")?;
    cms.register_builtins(&catalog)?;
    let writer = cms.clone().with_binding_permissions(["cms.write"]);
    let author = cms
        .clone()
        .with_binding_permissions(["cms.write", "content.read"]);
    let icon = cms.create(
        "hub:ticket".parse()?,
        ITEM,
        1,
        json!({
            "display_name": [{"text": "Ticket"}], "material": "minecraft:paper",
            "model": {"path": "hub:ticket.json", "hash": "1".repeat(64)}
        }),
    )?;
    let reward = cms.create(
        "hub:bonus".parse()?,
        REWARD,
        1,
        json!({
            "grants": [{"kind": "currency", "currency": "hub:coins", "amount": 1}]
        }),
    )?;
    let mut menu = example(GUIDE, 1);
    menu["pages"].as_array_mut().unwrap().truncate(1);
    menu["pages"][0]["slots"][0]["item"] = json!(icon.id);
    menu["pages"][0]["slots"][0]["action"] = json!({"kind":"give_reward","reward":reward.id});
    let menu = writer.create("hub:daily".parse()?, MENU, INTERACTION_VERSION, menu)?;
    let mut npc = example(GUIDE, 2);
    npc["dialogue"][0]["choices"][0]["action"]["menu"] = json!(menu.id);
    let npc = author.create("hub:guide".parse()?, NPC, NPC_VERSION, npc)?;
    let account = AccountId::generate();
    let pin = |reference: RevisionRef| -> crate::Result<_> {
        let draft = cms.create_draft("dev", "Daily bonus", account)?;
        cms.save_draft(draft.id, draft.edit_version, &[DraftEdit::Pin(reference)])
    };
    let initial = pin(npc.reference())?;
    let verify: Submission = serde_json::from_value(json!({
        "draft_id":initial.id, "expected":initial.edit_version
    }))?;
    let denied = store.read(|tx| Ok(verify.query(tx, &cms, None).err().unwrap()))?;
    // The query proves content.read on the NPC. It cannot infer cms.write
    // on the transitively selected menu from content.read or staff status.
    assert_eq!(denied.details["id"], json!(menu.id));
    assert_eq!(denied.details["path"], "/pages/0/slots/0/action/reward");
    store.read(|tx| Ok(verify.query(tx, &writer, None)?))?;
    let candidate = author.submit_draft(initial.id, initial.edit_version)?;
    let live = author.publish(initial.id, candidate.digest, account)?;

    let mut updated = icon.payload.clone();
    updated["display_name"][0]["text"] = json!("New ticket");
    let icon = cms.update(icon.id, 1, 1, updated)?;
    let draft = pin(icon.reference())?;
    cms.submit_draft(draft.id, draft.edit_version)?;

    let mut updated = reward.payload.clone();
    updated["grants"][0]["amount"] = json!(100);
    let reward = cms.update(reward.id, 1, 1, updated)?;
    let draft = pin(reward.reference())?;
    let denied = cms.submit_draft(draft.id, draft.edit_version).unwrap_err();
    assert_eq!(denied.details["id"], json!(menu.id));
    assert_eq!(denied.details["path"], "/pages/0/slots/0/action/reward");
    writer.submit_draft(draft.id, draft.edit_version)?;

    let mut updated = menu.payload.clone();
    updated["pages"][0]["slots"][0]["index"] = json!(5);
    let menu = writer.update(menu.id, 1, INTERACTION_VERSION, updated)?;
    let draft = pin(menu.reference())?;
    let denied = writer
        .submit_draft(draft.id, draft.edit_version)
        .unwrap_err();
    assert_eq!(denied.details["id"], json!(npc.id));
    assert_eq!(denied.details["path"], "/dialogue/0/choices/0/action/menu");
    assert_eq!(cms.active_release("dev")?, Some(live));
    author.submit_draft(draft.id, draft.edit_version)?;
    Ok(())
}

#[test]
fn pages_render_in_the_viewer_locale_with_bound_values() {
    let menu: Menu = serde_json::from_value(serde_json::json!({
        "locales": {"network_default": "en", "required": [], "fallbacks": {}},
        "pages": [
            {"title": {"translations": {"de": "Laden"}, "packaged": "Shop"}, "rows": 1,
             "slots": [{"index": 0, "item": "cnt_00000000000000000000000001",
                "label": {"translations": {"de": "Gold <price>"}, "packaged": "Gold <price>"}}]},
            {"title": {"translations": {}, "packaged": "Page 2"}, "rows": 2,
             "slots": [{"index": 9, "item": "cnt_00000000000000000000000001",
                "label": {"translations": {}, "packaged": "Silver"}}]}
        ]
    }))
    .unwrap();
    let values = atoll_content::rich_text::Values::from([(
        "price".into(),
        atoll_content::rich_text::Value::Text("5".into()),
    )]);
    let first = menu.render_page(0, "de_at", &values).unwrap();
    assert_eq!(first.title.plain, "Laden");
    assert_eq!(first.slots[0].label.plain, "Gold 5");
    let english = menu.render_page(0, "en", &values).unwrap();
    assert_eq!(english.title.plain, "Shop");
    let second = menu.render_page(1, "en", &values).unwrap();
    assert_eq!((second.rows, second.slots[0].index), (2, 9));
    assert!(menu.render_page(2, "en", &values).is_err());
}

#[test]
fn items_that_open_a_menu_are_distinct_typed_references() {
    let schema = schema(&BindingCatalog::default(), MENU);
    let item = json!("cnt_01J00000000000000000000042");
    let mut menu = example(GUIDE, 1);
    let without = local(&schema, &menu, &|_| true).unwrap();
    menu["opened_by"] = json!([item]);
    let edges = local(&schema, &menu, &|_| true).unwrap();
    assert_eq!(edges.len(), without.len() + 1);
    let edge = edges.iter().find(|e| e.path == "/opened_by/0").unwrap();
    assert_eq!((edge.schema.as_str(), json!(edge.id)), (ITEM, item.clone()));
    menu["opened_by"] = json!([item, item]);
    assert!(local(&schema, &menu, &|_| true).is_err());
}

#[test]
fn placed_figures_stay_within_their_limits() {
    let catalog = BindingCatalog::default();
    let (npc, hologram) = (schema(&catalog, NPC), schema(&catalog, HOLOGRAM));
    let all = |_: &str| true;
    let place = |name: &str| json!({"place": {"kind": "map", "map": name}, "position": [0, 64, 0], "yaw": -90});
    let mut board = example(GUIDE, 3);
    board["placements"][0]["yaw"] = json!(-180);
    local(&hologram, &board, &all).unwrap();
    for (path, value, refused) in [
        ("/lines", json!([]), "/lines"),
        (
            "/lines",
            json!(vec![board["lines"][0].clone(); 17]),
            "/lines",
        ),
        (
            "/lines/0/packaged",
            json!("x".repeat(257)),
            "/lines/0/packaged",
        ),
        ("/line_width", json!(15), "/line_width"),
        ("/view_range", json!(129), "/view_range"),
        ("/placements", json!(vec![place("duel"); 17]), "/placements"),
        (
            "/placements/0/position/1",
            json!(3.1e7),
            "/placements/0/position",
        ),
        ("/placements/0/yaw", json!(181), "/placements/0/yaw"),
    ] {
        let mut board = board.clone();
        *board.pointer_mut(path).unwrap() = value;
        let error = local(&hologram, &board, &all).unwrap_err();
        assert!(error.starts_with(refused), "{path}: {error}");
    }
    let mut unnamed = board.clone();
    unnamed["placements"][0]["place"] = json!({"kind": "map", "map": "Not A Name"});
    assert!(local(&hologram, &unnamed, &all).is_err());

    // Only what stands somewhere has a limit on the length of a talk.
    let mut guide = example(GUIDE, 2);
    let line = guide["dialogue"][1]["text"].clone();
    let talk = |depth: usize| -> Vec<Json> {
        (1..=depth)
            .map(|n| {
                let next = json!([{"label": line, "next": format!("n{}", n + 1)}]);
                let choices = if n == depth { json!([]) } else { next };
                json!({"id": format!("n{n}"), "text": line, "choices": choices})
            })
            .collect()
    };
    guide["placements"] = json!([place("duel")]);
    guide["dialogue"] = json!(talk(16));
    local(&npc, &guide, &all).unwrap();
    guide["dialogue"] = json!(talk(17));
    assert!(local(&npc, &guide, &all).is_err());
    guide["placements"] = json!([]);
    local(&npc, &guide, &all).unwrap();
}

#[test]
fn a_place_holds_a_bounded_number_of_figures() {
    let figure = |schema: &str, count: usize| Target {
        schema: schema.into(),
        payload: json!({"placements": vec![
            json!({"place": {"kind": "map", "map": "duel"}, "position": [0, 0, 0]}); count
        ]}),
        schema_version: 1,
        revision: 1,
    };
    let mut targets: validation::Targets = (0..8)
        .map(|n| {
            (
                ContentId::generate(),
                figure(if n < 4 { NPC } else { HOLOGRAM }, 16),
            )
        })
        .collect();
    assert!(check_places(&targets).is_ok());
    targets.insert(ContentId::generate(), figure(HOLOGRAM, 1));
    let (_, problem) = check_places(&targets).unwrap_err();
    assert!(problem.path.ends_with("/place"), "{}", problem.path);
}

#[test]
#[cfg(not(target_arch = "wasm32"))]
fn a_release_holds_a_bounded_number_of_figures() -> Result<(), Box<dyn std::error::Error>> {
    use crate::{DraftEdit, Kraken};
    use atoll_store::Store;
    use atoll_types::{AccountId, NetworkId};

    let dir = tempfile::tempdir()?;
    let cms = Kraken::new(Store::open(dir.path())?, NetworkId::generate());
    cms.register_builtins(&BindingCatalog::default())?;
    // Each on a map of its own, so no single place is too full.
    let board = |n: usize, places: usize| -> crate::Result<DraftEdit> {
        let mut board = example(GUIDE, 3);
        board.as_object_mut().unwrap().remove("on_click");
        board["placements"] = json!(vec![
            json!({"place": {"kind": "map", "map": format!("arena-{n}")}, "position": [0, 64, 0]});
            places
        ]);
        let key = format!("hub:board_{n}").parse().unwrap();
        let entry = cms.create(key, HOLOGRAM, crate::builtin::HOLOGRAM_VERSION, board)?;
        Ok(DraftEdit::Pin(entry.reference()))
    };
    let edits = (0..64)
        .map(|n| board(n, 16))
        .collect::<crate::Result<Vec<_>>>()?;
    let draft = cms.create_draft("dev", "Boards", AccountId::generate())?;
    let draft = cms.save_draft(draft.id, draft.edit_version, &edits)?;
    cms.submit_draft(draft.id, draft.edit_version)?;

    let draft = cms.draft(draft.id)?;
    let draft = cms.save_draft(draft.id, draft.edit_version, &[board(64, 1)?])?;
    let refused = cms.submit_draft(draft.id, draft.edit_version).unwrap_err();
    let path = refused.details["path"].as_str().unwrap_or_default();
    assert!(path.starts_with("/placements/"), "{refused:?}");
    assert!(refused.message.contains("1024"), "{}", refused.message);
    Ok(())
}

#[test]
#[cfg(not(target_arch = "wasm32"))]
fn an_entry_of_a_version_that_is_not_installed_names_the_installed_ones()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::{
        Kraken,
        operations::{Actor, AddEntry, Change},
    };
    use atoll_store::{Storage, Store};
    use atoll_types::{AccountId, ErrorCode, NetworkId};

    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let cms = Kraken::new(store.clone(), NetworkId::generate());
    cms.register_builtins(&BindingCatalog::default())?;
    let actor = Actor {
        account: AccountId::generate(),
        agent: None,
        staff: true,
    };
    let draft = cms.create_draft("dev", "Guide", actor.account)?;
    for (schema, version, expected) in [
        (
            NPC,
            2,
            "Version 2 of the content type atoll.npc is not installed in this network. Installed: 4",
        ),
        (
            "hub.quest",
            1,
            "The content type hub.quest is not installed in this network. kraken.schema.list shows the installed types",
        ),
    ] {
        let add: AddEntry = serde_json::from_value(json!({
            "draft_id": draft.id, "expected": 0, "key": "hub:guide",
            "schema": schema, "version": version, "payload": example(GUIDE, 2)
        }))?;
        let refused = store.read(|tx| Ok(add.preview(tx, &cms, actor).err().unwrap()))?;
        assert_eq!(refused.code, ErrorCode::NotFound);
        assert_eq!(refused.message, expected);
    }
    Ok(())
}

#[test]
#[cfg(not(target_arch = "wasm32"))]
fn npcs_join_the_pack_from_version_three_and_turn_only_by_request()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::{Kraken, ListFilter, builtin::in_pack};
    use atoll_store::Store;
    use atoll_types::NetworkId;

    let dir = tempfile::tempdir()?;
    let cms = Kraken::new(Store::open(dir.path())?, NetworkId::generate());
    let catalog = BindingCatalog::default();
    let mut payload = example(GUIDE, 2);
    for field in ["placements", "view_range", "slim", "hidden", "skin"] {
        payload.as_object_mut().unwrap().remove(field);
    }
    // Only the closing words, which need no right to open a menu.
    payload["dialogue"].as_array_mut().unwrap().remove(0);
    let npc: Npc = serde_json::from_value(payload.clone())?;
    assert!(npc.placements.is_empty());
    assert!(!npc.follow_viewer);
    let mut tracking = payload.clone();
    tracking["follow_viewer"] = json!(true);
    schema(&catalog, NPC).validate_shape(&tracking)?;
    assert!(serde_json::from_value::<Npc>(tracking)?.follow_viewer);

    for version in 1..=NPC_VERSION {
        let mut schema = schema(&catalog, NPC);
        schema.version = version;
        schema.migrations.retain(|from, _| *from < version);
        cms.register_schema(schema)?;
        let key = format!("hub:guide_{version}").parse()?;
        cms.create(key, NPC, version, payload.clone())?;
        assert_eq!(in_pack(NPC, version), version >= 3);
    }
    let rows = cms.list(&ListFilter::Schema(NPC.into()), 10, None)?.items;
    let graph = rows.into_iter().map(|row| (row.id, row)).collect();
    let content = cms.hud_content(&graph, BTreeMap::new())?;
    let mut versions: Vec<_> = content
        .entries
        .iter()
        .map(|entry| graph[&entry.id].schema_version)
        .collect();
    versions.sort_unstable();
    assert_eq!(versions, [3, 4]);
    Ok(())
}

#[test]
fn the_schemas_say_who_an_approval_covers() {
    let catalog = BindingCatalog::default();
    for (id, covered) in [
        (MENU, "open the menu"),
        (NPC, "click the NPC or choose the reply in its dialogue"),
        (HOLOGRAM, "click the hologram"),
    ] {
        let schema = schema(&catalog, id).json_schema;
        let actions = schema["$defs"]["Action"]["oneOf"].as_array().unwrap();
        let text = actions
            .iter()
            .find(|action| action["properties"]["kind"]["const"] == "run_operation")
            .and_then(|action| action["description"].as_str())
            .unwrap();
        let expected = format!("every player who can {covered}.");
        assert!(text.ends_with(&expected), "{id}: {text}");
    }
}

#[test]
fn the_whole_text_of_a_figure_has_a_size_limit() {
    let catalog = BindingCatalog::default();
    let (hologram, npc) = (schema(&catalog, HOLOGRAM), schema(&catalog, NPC));
    let all = |_: &str| true;
    let text = |markup: &str| json!({"translations": {"en": "Hi", "de": markup}, "packaged": "Hi"});
    let sign = |lines: Vec<Json>| {
        let mut sign = example(GUIDE, 3);
        sign["lines"] = json!(lines);
        sign
    };
    // Takes no room on the screen, so no other limit counts it.
    let hidden = format!("{}x", "<hover:x></hover>".repeat(481));
    let error = local(&hologram, &sign(vec![text(&hidden)]), &all).unwrap_err();
    assert_eq!(error, "/lines");
    let mut guide = example(GUIDE, 2);
    guide["name"] = text(&hidden);
    assert_eq!(local(&npc, &guide, &all).unwrap_err(), "/name");
    // Without a place it is never sent. Earlier versions had no limit.
    guide["placements"] = json!([]);
    local(&npc, &guide, &all).unwrap();
    // Each line alone is small enough, all of them are not.
    let part = text(&format!("{}x", "<hover:x></hover>".repeat(20)));
    local(&hologram, &sign(vec![part.clone(); 2]), &all).unwrap();
    assert!(local(&hologram, &sign(vec![part; 16]), &all).is_err());

    let gradient = text("<gradient:gold:red>Willkommen auf dem Server</gradient>");
    let lines = vec![gradient, text("Hallo <player>"), text("Klicke zum Spielen")];
    local(&hologram, &sign(lines), &all).unwrap();
}

#[test]
fn a_value_that_makes_a_text_too_long_is_refused_when_it_is_rendered() {
    let types = [("motd".to_owned(), crate::builtin::Kind::Text)].into();
    let mut board = example(GUIDE, 3);
    let line = json!({"translations": {}, "packaged": "<motd>"});
    board["locales"]["required"] = json!([]);
    board["lines"] = json!(vec![line; 16]);
    let board: Hologram = serde_json::from_value(board).unwrap();
    let caption = board.caption(&types).unwrap();
    let shown = |length: usize| {
        let values = [("motd".to_owned(), Value::Text("x".repeat(length)))].into();
        caption.render("en", &values)
    };
    assert!(shown(20).unwrap().to_string().len() <= MAX_CAPTION_BYTES);
    assert_eq!(shown(250).unwrap_err().path, "/lines");
}

#[test]
fn captions_and_dialogue_nodes_use_the_viewers_language() {
    let catalog = BindingCatalog::default();
    let board: Hologram = serde_json::from_value(example(GUIDE, 3)).unwrap();
    let values = [("player".to_owned(), Value::Text("Ada".into()))].into();
    let caption = board.caption(catalog.types(Scope::Viewer)).unwrap();
    let shown = |locale: &str| caption.render(locale, &values).unwrap().to_string();
    assert_ne!(shown("en"), shown("de-AT"));
    assert_eq!(caption.extent(board.line_width).1, board.lines.len());

    let guide: Npc = serde_json::from_value(example(GUIDE, 2)).unwrap();
    let node = guide.render_node(0, "en", &values).unwrap();
    assert!(node.text.to_string().contains("Ada"));
    assert_eq!(node.choices.len(), 2);
    assert_eq!((guide.next(0, 0), guide.next(0, 1)), (None, Some(1)));
    assert!(guide.render_node(2, "en", &values).is_err());
}

#[test]
fn a_destination_sign_pins_its_route_and_translates_the_empty_line() {
    let catalog = BindingCatalog::default();
    let schema = schema(&catalog, HOLOGRAM);
    let network = ContentId::generate();
    let text = |en: &str, de: &str| json!({"translations":{"en":en,"de":de},"packaged":en});
    let mut sign = json!({
        "locales": {"network_default":"en","required":["en","de"]},
        "lines": [text("Courtyard", "Vorhof"), text("Inside: <destination_online:int>", "Drinnen: <destination_online:int>")],
        "destination": {"network":network, "route":"play", "empty":text("Nobody here yet", "Noch niemand da")}
    });
    let mut targets = Targets::from([(
        network,
        Target {
            schema: NETWORK_SETTINGS.into(),
            schema_version: 1,
            revision: 1,
            payload: json!({"routes":{"play":atoll_types::GroupId::generate()}}),
        },
    )]);
    let allowed = |grant: &str| grant == "cms.write";
    let edges = validation::check(&schema, &sign, &targets, &allowed).unwrap();
    assert_eq!(edges.len(), 1);
    assert_eq!(edges[0].path, "/destination/network");
    assert_eq!(edges[0].id, network);
    assert_eq!(
        local(&schema, &sign, &|_| false).unwrap_err(),
        "/destination/route"
    );
    targets.get_mut(&network).unwrap().payload["routes"] = json!({});
    assert_eq!(
        validation::check(&schema, &sign, &targets, &allowed)
            .unwrap_err()
            .path,
        "/destination/route"
    );

    let board: Hologram = serde_json::from_value(sign.clone()).unwrap();
    let caption = board.caption(catalog.types(Scope::Viewer)).unwrap();
    let render = |count| {
        let values = [(DESTINATION_ONLINE.into(), count)].into();
        caption.render("de-AT", &values).unwrap().to_string()
    };
    let empty = render(Value::Int(0));
    assert!(empty.contains("Vorhof") && empty.contains("Noch niemand da"));
    assert!(!empty.contains("Drinnen"));
    let busy = render(Value::Int(37));
    assert!(busy.contains("Drinnen") && busy.contains("37"));
    let stale = render(Value::Unknown(crate::builtin::Kind::Int));
    assert!(stale.contains("Drinnen") && stale.contains('–'));
    assert!(caption.uses().contains(DESTINATION_ONLINE));

    sign["destination"]["empty"]["packaged"] = json!("<click:help>Help</click>");
    assert_eq!(
        local(&schema, &sign, &allowed).unwrap_err(),
        "/destination/empty/packaged"
    );
    sign.as_object_mut().unwrap().remove("destination");
    assert!(
        local(&schema, &sign, &allowed)
            .unwrap_err()
            .starts_with("/lines/1")
    );
}
