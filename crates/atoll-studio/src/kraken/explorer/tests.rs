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

#[test]
fn menu_openers_are_live_figures_with_a_link_to_this_menu() {
    let mut pin = entry("guide", "hub:guide", "").pin;
    pin.dependencies.push(Edge {
        id: "games".into(),
        schema: "atoll.menu".into(),
    });
    for family in ["atoll.npc", "atoll.hologram"] {
        pin.schema = family.into();
        assert!(catalog::uses(&pin, "games", "atoll.menu"));
        assert!(!catalog::uses(&pin, "shop", "atoll.menu"));
        pin.tombstone = true;
        assert!(!catalog::uses(&pin, "games", "atoll.menu"));
        pin.tombstone = false;
    }
    pin.schema = "atoll.menu".into();
    assert!(!catalog::uses(&pin, "games", "atoll.menu"));
}

fn catalog() -> Catalog {
    let mut pending = entry("a", "hub:torch", "draft");
    pending.pin.dependencies.push(Edge {
        id: "icon".into(),
        schema: "atoll.font".into(),
    });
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
    assert_eq!(counts(&kinds), [2, 2, 0, 0, 0, 0]);
    assert!(
        kinds
            .iter()
            .any(|k| k.schema == "atoll.font" && k.count == 0)
    );
    assert_eq!(publish_label(1), "Publish 1 change");
    assert_eq!(publish_label(12), "Publish 12 changes");
}

#[test]
fn six_groups_cover_every_type_and_maps_only_join_search() {
    let mut f = Filters::default();
    let mut kinds = catalog().kinds();
    for schema in [
        "atoll.kit",
        "atoll.sound",
        "atoll.mob",
        "atoll.map",
        "atoll.npc",
        "atoll.sound_emitter",
        "atoll.hud",
    ] {
        kinds.push(Kind {
            schema: schema.to_owned(),
            count: 1,
            version: 1,
        });
    }
    assert_eq!(counts(&kinds), [8, 3, 2, 2, 1, 0]);
    assert!(!f.includes("atoll.map"));
    assert!(f.includes("game.quest"));
    f.group = 3;
    assert!(f.includes("atoll.scene") && f.includes("atoll.hologram"));
    assert!(!f.includes("atoll.item"));
    f.search = "manor".into();
    assert!(f.includes("atoll.map"));
    f.schema = "atoll.scene".into();
    assert!(!f.includes("atoll.map"));
    assert_eq!(group("game.quest"), Some(5));
}

#[test]
fn pictures_and_possible_names_need_a_payload_but_key_only_kinds_do_not() {
    let mut row = entry("a", "realm:test", "");
    for schema in [
        "atoll.item",
        "atoll.rig",
        "atoll.npc",
        "atoll.menu",
        "game.quest",
    ] {
        row.pin.schema = schema.to_owned();
        assert!(needs_body(&row));
    }
    for schema in [
        "atoll.kit",
        "atoll.sound",
        "atoll.scene",
        "atoll.network_settings",
    ] {
        row.pin.schema = schema.to_owned();
        assert!(!needs_body(&row));
    }
    row.pin.schema_version = 2;
    assert!(needs_body(&row));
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
        entry("a", "hub:torch", "draft").portrait(),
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
    for (id, team) in [("haunt", "ghost"), ("manor", "haunted")] {
        let item = entry(id, &format!("games:{id}/item/iron_sword"), "");
        let mut kit = entry(&format!("kit-{id}"), &format!("games:{id}/kit/{team}"), "");
        kit.pin.schema = "atoll.kit".into();
        kit.pin.dependencies.push(Edge {
            id: id.into(),
            schema: "atoll.item".into(),
        });
        let mut game = entry(&format!("game-{id}"), &format!("games:{id}/game"), "");
        game.pin.schema = "atoll.game".into();
        game.pin.dependencies.push(Edge {
            id: id.into(),
            schema: "atoll.item".into(),
        });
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
    assert_eq!(data.entries[3].detail(&data), "Haunted kit of Ghost House");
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

#[test]
fn only_unmodified_scaffold_stacks_disappear_into_their_kit() {
    let mut data = catalog();
    data.entries.clear();
    data.versions
        .insert("atoll.kit".into(), BTreeSet::from([1]));
    let mut kit = entry("kit", "games:manor/kit/ghost", "");
    kit.pin.schema = "atoll.kit".into();
    for (id, key) in [
        ("vanilla", "games:manor/item/amethyst_shard"),
        ("edited", "games:manor/item/iron_hoe"),
        ("authored", "workshop:amethyst_shard"),
    ] {
        let mut item = entry(id, key, "");
        item.pin.digest = crate::kraken::api::evidence_key(&mut json!({
            "display_name":[{"text":"Amethyst shard"}],"material":"minecraft:amethyst_shard"
        }));
        data.keys.insert(id.into(), key.into());
        data.entries.push(item);
        kit.pin.dependencies.push(Edge {
            id: id.into(),
            schema: "atoll.item".into(),
        });
    }
    kit.pin.dependencies.push(Edge {
        id: "wall".into(),
        schema: "atoll.block".into(),
    });
    assert_eq!(kit.kit_size().as_deref(), Some("3 things"));
    data.entries.push(kit);
    data.locate(&[]);
    assert_eq!(counts(&data.kinds())[1], 3);
    let faces = Faces::new();
    let items = data.visible("atoll.item", &Filters::default(), &faces);
    assert_eq!(items.len(), 2);
    assert!(items.iter().all(|(item, _)| item.pin.id != "vanilla"));
    let find = Filters {
        search: "amethyst shard".into(),
        ..Filters::default()
    };
    let found = data.visible("atoll.kit", &find, &faces);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].1, "Ghost kit");
    assert!(matches!(found[0].0.edit(), View::Entry{ref id,..} if id=="kit"));
}

#[test]
fn placements_lead_to_their_sound_and_builtin_events_share_the_sound_list() {
    let mut data = Catalog::default();
    for family in ["atoll.sound", "atoll.sound_emitter"] {
        data.versions.insert(family.into(), BTreeSet::from([1]));
    }
    let mut sound = entry("creak", "manor:sound/creak", "");
    sound.pin.schema = "atoll.sound".into();
    let mut source = entry("hut", "lobby:old_hut", "");
    source.pin.schema = "atoll.sound_emitter".into();
    source.pin.dependencies.push(Edge {
        id: "creak".into(),
        schema: "atoll.sound".into(),
    });
    let mut builtin = entry("wind", "lobby:wind", "");
    builtin.pin.schema = "atoll.sound_emitter".into();
    data.entries = vec![source, sound, builtin];
    data.locate(&[]);
    let kinds = data.kinds();
    assert_eq!(counts(&kinds)[2], 2);
    assert_eq!(
        kinds
            .iter()
            .find(|k| k.schema == "atoll.sound_emitter")
            .unwrap()
            .count,
        0
    );
    let faces = Faces::new();
    let sounds = data.visible("atoll.sound", &Filters::default(), &faces);
    assert_eq!(
        sounds
            .iter()
            .map(|(_, label)| label.as_str())
            .collect::<Vec<_>>(),
        ["Creak", "Wind"]
    );
    assert_eq!(sounds[0].0.detail(&data), "Published");
    assert_eq!(sounds[1].0.pin.schema, "atoll.sound_emitter");
    let found = data.visible(
        "atoll.sound",
        &Filters {
            search: "old hut".into(),
            ..Filters::default()
        },
        &faces,
    );
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].0.pin.id, "creak");
}

#[test]
fn the_game_filter_follows_shared_content_and_keeps_the_kit_without_repeating_the_game() {
    let mut data = Catalog::default();
    for family in ["atoll.item", "atoll.kit", "atoll.game"] {
        data.versions.insert(family.into(), BTreeSet::from([1]));
    }
    let edge = |id: &str, schema: &str| Edge {
        id: id.into(),
        schema: schema.into(),
    };
    for (id, kit_id) in [("manor", "haunted"), ("haunt", "ghost")] {
        let mut game = entry(id, &format!("games:{id}/game"), "");
        game.pin.schema = "atoll.game".into();
        game.pin.dependencies.push(edge(kit_id, "atoll.kit"));
        game.pin.dependencies.push(edge("key", "atoll.item"));
        let mut kit = entry(kit_id, &format!("games:{id}/kit/{kit_id}"), "");
        kit.pin.schema = "atoll.kit".into();
        let unique = format!("item-{id}");
        kit.pin.dependencies.push(edge(&unique, "atoll.item"));
        data.entries.extend([
            game,
            kit,
            entry(&unique, &format!("items:{kit_id}_blade"), ""),
        ]);
    }
    data.entries.push(entry("key", "items:brass_key", ""));
    data.entries.push(entry("staff", "items:staff", ""));
    data.locate(&[
        json!({"key":"manor","name":"Ghost House"}),
        json!({"key":"haunt","name":"Ghost House with bots"}),
        json!({"key":"other","name":"No content"}),
    ]);
    assert_eq!(data.games.len(), 2);
    assert_eq!(counts(&data.kinds_for("haunt"))[1], 3);
    // Rules that outlived their game open in the general editor.
    let mut gone = data.clone();
    gone.playable.clear();
    assert!(gone.entries.iter().all(|row| row.rules_of(&gone).is_none()));
    let faces = Faces::new();
    for (game, kit) in [("manor", "Haunted kit"), ("haunt", "Ghost kit")] {
        let filters = Filters {
            game: game.into(),
            ..Default::default()
        };
        let rows = data.visible("atoll.item", &filters, &faces);
        assert_eq!(rows.len(), 2);
        let shared = rows.iter().find(|row| row.1 == "Brass key").unwrap().0;
        assert_eq!(shared.detail(&data), "Ghost House and 1 more");
        assert_eq!(shared.detail_in(&data, game), None);
        let unique = rows.iter().find(|row| row.1.ends_with("blade")).unwrap().0;
        assert_eq!(unique.detail_in(&data, game).as_deref(), Some(kit));
        let rules = data.visible("atoll.game", &filters, &faces);
        assert_eq!(rules[0].1, data.games[game]);
        assert_eq!(rules[0].0.rules_of(&data), Some(game));
        assert_eq!(shared.rules_of(&data), None);
    }
}

#[test]
fn restored_entries_are_visible_even_when_their_provider_is_missing() {
    let mut data = catalog();
    data.versions.remove("game.quest");
    for (id, draft) in [("one", ""), ("two", "pending")] {
        let mut quest = entry(id, &format!("hub:{id}"), draft);
        quest.pin.schema = "game.quest".into();
        data.entries.push(quest);
    }
    let kinds = data.kinds();
    let target = first_kind(&kinds, "game.quest", "").unwrap();
    assert_eq!(target.schema, "game.quest");
    assert_eq!(target.count, 2);
    assert!(
        !data
            .creatable(&kinds)
            .iter()
            .any(|k| k.schema == target.schema)
    );
    assert_eq!(
        data.visible("game.quest", &Filters::default(), &Faces::new())
            .len(),
        2
    );
}

#[test]
fn a_file_only_draft_stays_reachable_without_any_entry_or_type() {
    let mut data = Catalog::default();
    assert!(data.review_label().is_none());
    data.has_open_drafts = true;
    assert!(data.kinds().is_empty());
    assert_eq!(data.review_label().as_deref(), Some("Review drafts"));
    data.pending = 2;
    assert_eq!(data.review_label().as_deref(), Some("Publish 2 changes"));
}
