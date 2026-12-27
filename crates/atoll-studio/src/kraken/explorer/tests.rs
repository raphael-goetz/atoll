use super::*;
use catalog::{Edge, Pin};

fn entry(id: &str, key: &str, draft: &str) -> Entry {
    Entry {
        pin: Pin {
            id: id.into(),
            key: key.into(),
            revision: 1,
            schema: "atoll.item".into(),
            schema_version: 1,
            dependencies: vec![],
            tombstone: false,
            digest: "abc".into(),
        },
        author: "author".into(),
        origin: draft.into(),
        status: if draft.is_empty() {
            "Published"
        } else {
            "In review"
        },
        draft: draft.into(),
        name: "Buttons".into(),
        delegated: false,
    }
}

fn catalog() -> Catalog {
    let mut pending = entry("a", "hub:torch", "draft");
    pending.pin.dependencies.push(Edge { id: "icon".into() });
    Catalog {
        versions: [
            "atoll.item",
            "atoll.block",
            "atoll.font",
            "atoll.message",
            "game.quest",
        ]
        .into_iter()
        .map(|name| (name.into(), BTreeSet::from([1, 2])))
        .collect(),
        entries: vec![
            pending,
            entry("a", "hub:torch", ""),
            entry("b", "hub:axe", ""),
        ],
        keys: BTreeMap::from([("icon".into(), "hub:badge".into())]),
        ..Catalog::default()
    }
}

#[test]
fn items_keep_their_place_even_when_they_have_no_artwork() {
    assert!(uses_cards("atoll.item"));
    assert!(uses_cards("atoll.mob"));
    assert!(uses_cards("atoll.font"));
    assert!(!uses_cards("atoll.sound"));
    assert!(!uses_cards("game.quest"));
    assert!(dioxus::ssr::render_element(thumbnail("éclair", None)).contains('É'));
}

#[test]
fn counts_are_things_not_revisions_and_closed_kinds_remain_reachable() {
    let data = catalog();
    let kinds = data.kinds();
    let selected = first_kind(&kinds, "", "atoll.block").unwrap();
    assert_eq!(selected.schema, "atoll.item");
    assert_eq!(selected.count, 2);
    assert_eq!(selected.version, 2);
    assert_eq!(first_kind(&kinds, "atoll.block", "").unwrap().count, 0);
    let links = sections(&kinds, "atoll.message");
    let texts = links
        .iter()
        .filter(|(_, name, _)| name == "Fonts and texts")
        .collect::<Vec<_>>();
    assert_eq!(texts.len(), 1);
    assert_eq!(texts[0].0.schema, "atoll.message");
    assert!(texts[0].2);
    assert_eq!(publish_label(1), "Publish 1 change");
    assert_eq!(publish_label(12), "Publish 12 changes");
}

#[test]
fn search_combines_display_name_dependency_lifecycle_and_authorship_within_kind() {
    let data = catalog();
    let mut f = Filters {
        search: "BADGE".into(),
        author: "author".into(),
        status: "In review".into(),
        ..Default::default()
    };
    let faces = Faces::from([(
        "a:draft".into(),
        Rc::new(Face {
            name: "Silver light".into(),
            picture: None,
        }),
    )]);
    assert_eq!(data.visible("atoll.item", &f, &faces).len(), 1);
    f.search = "siLVer".into();
    assert_eq!(data.visible("atoll.item", &f, &faces)[0].1, "Silver light");
    f.author = "someone else".into();
    assert!(data.visible("atoll.item", &f, &faces).is_empty());
    f.author.clear();
    f.status = "Published".into();
    assert!(data.visible("atoll.item", &f, &faces).is_empty());
    f.search = "torch".into();
    assert!(data.visible("atoll.item", &f, &faces)[0].0.draft.is_empty());
    f.clear();
    assert!(data.visible("atoll.block", &f, &faces).is_empty());
    assert_eq!(data.visible("atoll.item", &f, &faces)[0].1, "Axe");
    f.changed = true;
    let mut changes = data.visible("atoll.item", &f, &faces);
    catalog::recent_first(&mut changes, &BTreeMap::new());
    assert_eq!(changes.len(), 2);
    assert_eq!(changes[0].1, "Silver light");
    assert_eq!(changes[0].0.detail(&data), "Changed, not published");
}

#[test]
fn a_later_edit_to_an_older_draft_sorts_first() {
    let older = entry("a", "hub:wand", "first");
    let newer = entry("b", "hub:axe", "second");
    let mut rows = vec![(&newer, "Axe".into()), (&older, "Wand".into())];
    let edits = BTreeMap::from([("first".into(), 9), ("second".into(), 6)]);
    catalog::recent_first(&mut rows, &edits);
    assert_eq!(rows[0].1, "Wand");
    catalog::recent_first(&mut rows, &BTreeMap::new());
    assert_eq!(rows[0].1, "Axe");
}

#[test]
fn identical_items_name_the_game_and_the_kit_that_uses_each_one() {
    let mut data = Catalog::default();
    for (id, team) in [("haunt", "ghost"), ("manor", "escape")] {
        let item = entry(id, &format!("games:{id}/item/arrow"), "");
        let mut kit = entry(&format!("kit-{id}"), &format!("games:{id}/kit/{team}"), "");
        kit.pin.schema = "atoll.kit".into();
        kit.pin.dependencies.push(Edge { id: id.into() });
        let mut game = entry(&format!("game-{id}"), &format!("games:{id}/game"), "");
        game.pin.schema = "atoll.game".into();
        game.pin.dependencies.push(Edge { id: id.into() });
        data.entries.extend([item, kit, game]);
    }
    data.locate(&[
        json!({"key":"haunt","name":"Ghost House with bots"}),
        json!({"key":"manor","name":"Ghost House"}),
    ]);
    assert_eq!(
        data.entries[0].detail(&data),
        "Ghost kit of Ghost House with bots"
    );
    assert_eq!(data.entries[3].detail(&data), "Escape kit of Ghost House");
    let filters = Filters {
        search: "WITH BOTS".into(),
        ..Filters::default()
    };
    let result = data.visible("atoll.item", &filters, &Faces::new());
    assert_eq!(result.len(), 1);
    assert_eq!(result[0].0.pin.id, "haunt");
}

#[test]
fn retirements_and_delegated_work_open_for_review_only() {
    let mut row = entry("a", "hub:torch", "draft");
    assert!(matches!(row.edit(), View::Entry { .. }));
    row.delegated = true;
    assert!(matches!(row.edit(), View::Review { .. }));
    row.delegated = false;
    row.pin.tombstone = true;
    assert!(matches!(row.edit(), View::Review { .. }));
}
