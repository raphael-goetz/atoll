//! Exercise the same stack contract for authoring, pre-write checks and storage.
#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;

use atoll_content::{
    ConsumeAnimation, ContentId, ContentSet, Definition, DiagnosticCode, Item, ItemRegistry,
    ItemStack, ItemView, Key, Rarity, RestoredItem, StackError,
};
use serde_json::{Value, json};

fn id(n: usize) -> ContentId {
    format!("cnt_{n:026}").parse().unwrap()
}

fn fixture() -> ContentSet {
    let model = json!({"path":"port:models/token.json","hash":"a".repeat(64)});
    serde_json::from_value(json!({
        "assets":{"port:models/token.json":model["hash"]},
        "entries":[
            {"id":id(2),"key":"port:token","schema_version":1,"definition":{"kind":"item","data":{
                "display_name":[{"text":"Token","font":id(3),"bold":true}],
                "lore":[[{"translate":"port.token","color":"#11AA44"}]],
                "translations":{
                    "de":{"display_name":[{"text":"Marke"}],"lore":[[{"text":"Hafen"}]]},
                    "de-AT":{"display_name":[{"text":"Wertmarke"}]}
                },
                "model":model,"material":"minecraft:paper","tags":["port:currency"],
                "fallback":{"material":"minecraft:gold_nugget","label":"Harbor token"},
                "components":{
                    "max_stack_size":8, "rarity":"epic", "enchantment_glint_override":true,
                    "custom_model_data":{"floats":[0.75],"strings":["token"],"colors":[128],"flags":[true]},
                    "food":{"nutrition":2,"saturation":0.4},
                    "use_remainder":id(1)
                }
            }}},
            {"id":id(1),"key":"port:ticket","schema_version":1,"definition":{"kind":"item","data":{
                "display_name":[{"text":"Ticket"}], "model":model, "material":"minecraft:paper"
            }}},
            {"id":id(3),"key":"port:icons","schema_version":1,"definition":{"kind":"font","data":{
                "glyphs":{"gap":{"kind":"space","advance":3}}
            }}}
        ]
    })).unwrap()
}

fn token(set: &mut ContentSet) -> &mut Item {
    let Definition::Item(item) = &mut set.entries[0].definition else {
        unreachable!()
    };
    item
}

fn selectors() -> BTreeMap<ContentId, Key> {
    BTreeMap::from([
        (id(1), "port:ticket".parse().unwrap()),
        (id(2), "port:original".parse().unwrap()),
    ])
}

fn compile(set: &ContentSet) -> ItemRegistry {
    ItemRegistry::compile(set, &selectors()).unwrap()
}

#[test]
fn permissions_are_optional_and_reject_wildcards_or_empty_segments() {
    let mut set = fixture();
    let item = token(&mut set);
    assert!(json!(item).get("permission").is_none());
    item.permission = Some("port:item.claim_2".into());
    assert!(item.analyze().1.is_empty());
    let too_long = format!("a:{}", "b".repeat(127));
    for node in [
        "port",
        "Port:use",
        "port:*",
        "port:item..claim",
        "port:use.",
        ":use",
        &too_long,
    ] {
        item.permission = Some(node.into());
        assert!(
            item.analyze()
                .1
                .iter()
                .any(|issue| issue.path == "/permission")
        );
    }
}

#[test]
fn validate_drafts_with_relative_pointers_and_resolve_only_frozen_dependencies() {
    let mut set = fixture();
    let item = token(&mut set);
    let (refs, diagnostics) = item.analyze();
    assert!(diagnostics.is_empty());
    assert_eq!(refs.references.len(), 2);
    assert!(refs.assets.contains(item.model.as_ref().unwrap()));
    item.tags.push(item.tags[0].clone());
    item.material = "minecraft:unknown".parse().unwrap();
    item.translations
        .insert("de_AT".into(), item.translations["de"].clone());
    item.translations.get_mut("de").unwrap().lore[0][0].text = Some("§b".into());
    item.fallback.as_mut().unwrap().label = " ".into();
    item.fallback.as_mut().unwrap().material = "minecraft:air".parse().unwrap();
    item.components
        .custom_model_data
        .as_mut()
        .unwrap()
        .floats
        .push(f32::NAN);
    let (_, problems) = item.analyze();
    for field in [
        "/material",
        "/tags/1",
        "/translations/de_AT",
        "/translations/de/lore/0/0/text",
        "/fallback/material",
        "/fallback/label",
        "/components/custom_model_data/floats/1",
    ] {
        assert!(
            problems.iter().any(|problem| problem.path == field),
            "{field}"
        );
    }
    assert!(ItemRegistry::compile(&set, &selectors()).is_err());
    let mut set = fixture();
    set.entries.remove(1);
    let err = ItemRegistry::compile(&set, &selectors()).unwrap_err();
    assert_eq!(err.code, DiagnosticCode::UnresolvedReference);
    assert!(err.path.ends_with("/components/use_remainder"));
    let set = fixture();
    for selector in [None, Some("port:ticket"), Some("minecraft:paper")] {
        let mut bad = selectors();
        bad.remove(&id(2));
        if let Some(key) = selector {
            bad.insert(id(2), key.parse().unwrap());
        }
        assert_eq!(
            ItemRegistry::compile(&set, &bad).unwrap_err().code,
            DiagnosticCode::CarrierConflict
        );
    }
}

#[test]
fn tooltips_use_exact_language_then_packaged_text_and_the_retained_selector() {
    let registry = compile(&fixture());
    let en = registry.stack(id(2), 8, "en-US").unwrap();
    assert_eq!(
        en.display_name.extra[0].font.as_ref().unwrap().as_str(),
        "port:icons"
    );
    assert_eq!(en.lore[0].extra[0].translate.as_deref(), Some("port.token"));
    assert_eq!(en.item_model.as_ref().unwrap().as_str(), "port:original");
    assert_eq!(en.patch.rarity, Some(Rarity::Epic));
    assert_eq!(en.patch.enchantment_glint_override, Some(true));
    assert_eq!(
        en.patch.consumable.as_ref().unwrap().animation,
        ConsumeAnimation::Eat
    );
    let de = registry.preview(id(2), "DE_de").unwrap();
    assert_eq!(de.display_name.extra[0].text.as_deref(), Some("Marke"));
    assert_eq!(de.lore[0].extra[0].text.as_deref(), Some("Hafen"));
    assert!(registry.preview(id(2), "de-AT").unwrap().lore.is_empty());
    assert_eq!(
        registry.preview(id(2), "!?"),
        Err(StackError::InvalidLocale)
    );
    assert_eq!(registry.view(&en, true), ItemView::Packed(&en));
    let ItemView::Vanilla(fallback, 8) = registry.view(&en, false) else {
        panic!()
    };
    assert_eq!(fallback.label, "Harbor token");
    let ticket = registry.stack(id(1), 1, "en").unwrap();
    assert_eq!(ticket.material, en.material);
    assert_ne!(ticket.item_model, en.item_model);
    assert_eq!(registry.view(&ticket, false), ItemView::Hidden);
}

#[test]
fn effective_stack_limit_comes_from_the_material_or_damage_rule() {
    for (base, durability, limit) in [
        ("paper", None, 64),
        ("ender_pearl", None, 16),
        ("iron_sword", None, 1),
        ("paper", Some(32), 1),
    ] {
        let mut set = fixture();
        let item = token(&mut set);
        assert_eq!(item.stack_limit(), 8);
        item.components.max_stack_size = None;
        item.components.durability = durability;
        item.material = format!("minecraft:{base}").parse().unwrap();
        assert_eq!(item.stack_limit(), limit);
        let items = compile(&set);
        let stack = items.stack(id(2), limit, "en").unwrap();
        assert_eq!(stack.patch.max_stack_size, Some(limit));
        assert_eq!(items.stack(id(2), limit + 1, "en"), Err(StackError::Count));
        if limit == 1 {
            token(&mut set).components.max_stack_size = Some(2);
            assert!(
                set.validate()
                    .iter()
                    .any(|e| e.path.ends_with("/components/max_stack_size"))
            );
        }
    }
}

#[test]
fn reject_tampering_across_the_complete_stack_and_fail_closed_when_decoding() {
    let items = compile(&fixture());
    let stack = items.stack(id(2), 8, "en").unwrap();
    let input = json!(stack);
    assert_eq!(
        input["custom_data"],
        json!({"atoll:id":id(2), "atoll:schema_version":1})
    );
    assert_eq!(items.validate(&stack, "en").unwrap(), stack);
    for (path, value, reason) in [
        ("/custom_data/atoll:id", json!(id(8)), StackError::UnknownId),
        ("/custom_data/atoll:id", json!(id(1)), StackError::Model),
        (
            "/custom_data/atoll:schema_version",
            json!(2),
            StackError::Schema,
        ),
        ("/count", json!(9), StackError::Count),
        ("/count", json!(0), StackError::Count),
        ("/material", json!("minecraft:book"), StackError::Material),
        ("/item_model", json!("port:ticket"), StackError::Model),
        ("/patch/max_stack_size", json!(99), StackError::Components),
        ("/patch/unbreakable", json!(true), StackError::Components),
        ("/patch/food/nutrition", json!(9), StackError::Components),
        (
            "/patch/custom_model_data/flags/0",
            json!(false),
            StackError::Components,
        ),
        ("/patch/use_remainder", json!(id(2)), StackError::Components),
        (
            "/display_name/extra/0/bold",
            json!(false),
            StackError::Tooltip,
        ),
        (
            "/lore/0/extra/0/translate",
            json!("other"),
            StackError::Tooltip,
        ),
    ] {
        let mut bad = input.clone();
        *bad.pointer_mut(path).unwrap() = value;
        let incoming = serde_json::from_value(bad).unwrap();
        assert_eq!(items.validate(&incoming, "en"), Err(reason), "{path}");
    }
    for path in [
        "",
        "/patch",
        "/custom_data",
        "/display_name/extra/0",
        "/patch/food",
    ] {
        let mut unknown = input.clone();
        unknown.pointer_mut(path).unwrap()["extra_data"] = Value::Bool(true);
        assert!(serde_json::from_value::<ItemStack>(unknown).is_err());
    }
}

#[test]
fn reload_rename_retire_and_restore_without_trusting_stale_or_forged_data() {
    let mut set = fixture();
    let first = compile(&set);
    let stack = first.stack(id(2), 3, "en").unwrap();
    let bytes = serde_json::to_vec(&stack).unwrap();
    let saved: ItemStack = serde_json::from_slice(&bytes).unwrap();
    set.entries[0].key = "port:medal".parse().unwrap();
    token(&mut set).display_name[0].text = Some("Medal".into());
    let renamed = compile(&set);
    assert_eq!(renamed.validate(&saved, "en"), Err(StackError::Tooltip));
    let RestoredItem::Active(refreshed) = renamed.restore(&saved, &first, "en", "en").unwrap()
    else {
        panic!()
    };
    assert_eq!(
        refreshed.display_name.extra[0].text.as_deref(),
        Some("Medal")
    );
    assert_eq!(refreshed.custom_data, saved.custom_data);
    assert_eq!(refreshed.item_model, saved.item_model);
    assert_eq!(renamed.get(id(2)).unwrap().key.as_str(), "port:medal");
    let removed = set.entries.remove(0);
    set.retired.insert(removed.id);
    let retired = compile(&set);
    assert!(retired.get(id(2)).is_none());
    assert_eq!(retired.validate(&saved, "en"), Err(StackError::UnknownId));
    let RestoredItem::Inert(inert) = retired.restore(&saved, &first, "en", "de").unwrap() else {
        panic!()
    };
    assert_eq!(serde_json::to_vec(&inert).unwrap(), bytes);
    let mut forged = saved.clone();
    forged.patch.unbreakable = true;
    assert_eq!(
        retired.restore(&forged, &first, "en", "en"),
        Err(StackError::Components)
    );
    set.retired.clear();
    set.entries.push(removed);
    let restored = compile(&set);
    assert_eq!(
        restored.restore(&inert, &first, "en", "de").unwrap(),
        RestoredItem::Active(restored.stack(id(2), 3, "de").unwrap())
    );
    assert_eq!(
        first.restore(&inert, &first, "en", "en").unwrap(),
        RestoredItem::Active(stack)
    );
    let mut future = inert;
    future.custom_data.schema_version += 1;
    assert_eq!(
        restored.restore(&future, &first, "en", "en").unwrap(),
        RestoredItem::Inert(future)
    );
}

#[test]
fn lowering_a_limit_preserves_previously_valid_saves_but_rejects_forgeries() {
    let mut set = fixture();
    let source = compile(&set);
    let mut saved = source.stack(id(2), 8, "en").unwrap();
    token(&mut set).components.max_stack_size = Some(2);
    let current = compile(&set);
    assert_eq!(
        current.restore(&saved, &source, "en", "en").unwrap(),
        RestoredItem::Inert(saved.clone())
    );
    saved.count += 1;
    assert_eq!(
        current.restore(&saved, &source, "en", "en"),
        Err(StackError::Count)
    );
}

#[test]
fn an_item_without_a_model_uses_its_material_and_keeps_its_identity() {
    let mut set = fixture();
    token(&mut set).model = None;
    token(&mut set).fallback = None;
    let payload = serde_json::to_value(&*token(&mut set)).unwrap();
    assert!(payload.get("model").is_none(), "{payload}");
    let errors: Vec<_> = set
        .validate()
        .into_iter()
        .filter(|d| d.severity == atoll_content::Severity::Error)
        .collect();
    assert!(errors.is_empty(), "{errors:?}");
    // No selector is needed for it; the other item keeps its own.
    let mut table = selectors();
    table.remove(&id(2));
    let registry = ItemRegistry::compile(&set, &table).unwrap();
    assert_eq!(registry.get(id(2)).unwrap().item_model, None);
    let stack = registry.stack(id(2), 1, "en").unwrap();
    assert_eq!(stack.item_model, None);
    assert_eq!(stack.material.to_string(), "minecraft:paper");
    assert_eq!(stack.custom_data.id, id(2));
    let encoded = serde_json::to_value(&stack).unwrap();
    assert!(encoded.get("item_model").is_none());
    let decoded: ItemStack = serde_json::from_value(encoded).unwrap();
    assert_eq!(registry.validate(&decoded, "en").unwrap(), stack);
    // It needs nothing from the pack, so it shows even before the pack loads.
    assert!(matches!(registry.view(&stack, false), ItemView::Packed(_)));
    // An item with a model still needs its allocation.
    let ticket = registry.stack(id(1), 1, "en").unwrap();
    assert_eq!(ticket.item_model.unwrap().to_string(), "port:ticket");
    assert!(ItemRegistry::compile(&fixture(), &table).is_err());
}
