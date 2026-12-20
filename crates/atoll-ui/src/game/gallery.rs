//! Static examples with an original set of twenty-pixel island supplies.

use super::{
    Hotbar, InventoryGrid, ItemSlot, ItemStack, ItemTooltip, cards::CardsGallery,
    chat::ChatGallery, hud::HudGallery,
};
use crate::{Badge, Card, Kbd, Rarity, Tag, TagTone};
use dioxus::prelude::*;

#[derive(Clone, Copy)]
enum Supply {
    Sabre,
    Pearl,
    Bottle,
    Key,
    Fruit,
    Coral,
    Chart,
    Crystal,
    Lantern,
}

impl Supply {
    fn item(self, count: u8) -> ItemStack {
        use Supply::*;
        let (name, rarity, layers): (_, _, &[(&str, &str)]) = match self {
            Sabre => (
                "Tidebreaker",
                Rarity::Legendary,
                &[
                    (
                        "103963",
                        "M3 9h3v1h2V8h2V6h2V4h2V2h4v5h-2v2h-2v2h-2v2h-2v3H8v-2H6v2H4v2H1v-3h2v-2h2v-2H3z",
                    ),
                    ("2eb9ce", "M7 10h2V8h2V6h2V4h2V3h2v3h-2v2h-2v2h-2v2H8z"),
                    ("b5ffff", "M7 10h2V8h2V6h2V4h2V3h2v1h-1v1h-2v2h-2v2h-2v2H7z"),
                    ("e77c2f", "M4 9h2v1h2v2h2v1h1v3H8v-2H6v-2H4zM1 15h3v3H1z"),
                    (
                        "ffdf67",
                        "M3 8h3v2H4v1H3zM6 10h2v2H6zM9 13h2v2H9zM1 15h2v2H1z",
                    ),
                    (
                        "ffffff",
                        "M13 2h1v3h-1zM12 3h3v1h-3zM16 9h1v3h-1zM15 10h3v1h-3z",
                    ),
                ],
            ),
            Pearl => (
                "Moon pearl",
                Rarity::Epic,
                &[
                    ("48378b", "M6 3h8v2h2v2h2v7h-2v2h-2v2H6v-2H4v-2H2V7h2V5h2z"),
                    ("9971ef", "M6 3h8v2h2v2h1v5h-2v3H6v-2H4v-2H3V7h1V5h2z"),
                    ("d8adff", "M6 3h7v2h2v5h-2v2H6v-2H4V6h2z"),
                    ("fff3ff", "M7 4h4v2H8v2H5V6h2zM5 10h2v2H5zM13 13h2v1h-2z"),
                ],
            ),
            Bottle => (
                "Sea mist",
                Rarity::Rare,
                &[
                    ("aef9ff", "M6 4h8v2h-1v3h2v2h2v5h-2v2H5v-2H3v-5h2V9h2V6H6z"),
                    ("2783cc", "M8 6h4v4h2v1h2v4h-2v2H6v-2H4v-4h2v-1h2z"),
                    ("51e1ff", "M5 12h5v-1h4v3h-2v2H6v-1H5z"),
                    ("b56b4a", "M7 1h6v4H7z"),
                    ("ffc67a", "M7 1h5v2H7z"),
                    ("ffffff", "M6 11h2v3H6zM10 14h1v1h-1zM8 6h2v3H8z"),
                ],
            ),
            Key => (
                "Vault key",
                Rarity::Legendary,
                &[
                    (
                        "a15130",
                        "M12 2h5v2h2v6h-2v2h-5v-1h-2v2H8v3H6v2H2v-4h2v-2h2v-2h2V8h2V4h2z",
                    ),
                    (
                        "ef9e2d",
                        "M11 2h5v2h2v5h-2v2h-4V9h-2v2H8v2H6v2H4v2H2v-3h2v-2h2v-2h2V8h2V4h1z",
                    ),
                    (
                        "ffe693",
                        "M12 2h4v1h-4v2h-2V4h1V3h1zM2 14h2v-2h2v-2h2V8h2v1H9v2H7v2H5v2H2z",
                    ),
                    ("38304c", "M13 5h3v3h-3z"),
                ],
            ),
            Fruit => (
                "Sunberry",
                Rarity::Common,
                &[
                    ("aa3553", "M5 7h10v2h2v5h-2v2h-2v2H6v-2H4v-2H3V9h2z"),
                    ("fc573f", "M5 7h9v2h2v4h-3v3H6v-2H4V9h1z"),
                    ("ffa84e", "M6 8h6v2h1v2h-3v2H6v-1H4v-3h2z"),
                    ("ffe795", "M6 9h3v2H6z"),
                    ("2b8a59", "M4 3h4v2h3V3h5v3h-3v2H8V6H5z"),
                    ("b2ee61", "M3 2h4v2H3zM12 3h4v1h-4zM9 5h2v2H9z"),
                ],
            ),
            Coral => (
                "Fire coral",
                Rarity::Uncommon,
                &[
                    ("bc345b", "M8 18v-5H5v-2H2V5h3v4h3V2h3v9h3V7h3v6h-2v2h-4v3z"),
                    (
                        "fc596e",
                        "M8 17v-6H5V9h3V2h2v10h4V7h2v5h-2v2h-4v3zM2 5h2v5H2z",
                    ),
                    (
                        "ffaf99",
                        "M8 1h3v3H8zM2 4h3v3H2zM14 6h3v3h-3zM10 10h2v2h-2z",
                    ),
                ],
            ),
            Chart => (
                "Channel chart",
                Rarity::Common,
                &[
                    ("9b5631", "M2 3h4V2h7v2h5v14h-5v-2H7v1H2z"),
                    ("ffd088", "M3 4h4V3h5v2h5v11h-4v-2H7v1H3z"),
                    ("fff1ae", "M3 4h3v11H3zM12 5h3v10h-2v-1h-1z"),
                    ("278c92", "M3 9h3V7h3v2H7v2H3zM9 12h2v2H9z"),
                    (
                        "ce4c40",
                        "M11 6h2v2h1V6h2v2h-2v1h2v2h-2V9h-1v2h-2V9h2V8h-2z",
                    ),
                ],
            ),
            Crystal => (
                "Storm shard",
                Rarity::Mythic,
                &[
                    ("0a686f", "M8 1h4v3h2v3h2v7h-2v2h-2v2H8v-2H6v-2H4V7h2V4h2z"),
                    ("17c5a6", "M8 2h3v2h2v3h2v5h-2v2h-2v2H8v-2H6v-2H5V8h1V6h2z"),
                    ("87fabe", "M8 2h2v10H8v2H6V7h2zM12 5h1v3h-1z"),
                    ("eeffed", "M8 2h2v3H8zM6 6h2v4H6zM13 10h2v2h-2z"),
                ],
            ),
            Lantern => (
                "Harbor light",
                Rarity::Rare,
                &[
                    ("674884", "M7 1h6v5h2v2h2v8h-2v2H5v-2H3V8h2V6h2z"),
                    ("ba7b57", "M7 1h6v2H7zM5 5h10v2H5zM4 8h12v8H4zM6 17h8v1H6z"),
                    ("ffad3d", "M5 8h10v7H5z"),
                    ("ffe886", "M6 8h6v7H6zM13 9h1v4h-1z"),
                    ("fffedf", "M8 10h2v4H8z"),
                    ("423550", "M8 3h4v2H8zM4 11h12v1H4zM11 8h1v7h-1z"),
                ],
            ),
        };
        let mut svg = String::from(
            "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 20 20' shape-rendering='crispEdges'>",
        );
        for (color, path) in layers {
            svg.push_str(&format!("<path fill='#{color}' d='{path}'/>"));
        }
        svg.push_str("</svg>");
        let encoded = svg
            .replace('#', "%23")
            .replace('<', "%3C")
            .replace('>', "%3E")
            .replace(' ', "%20")
            .replace('\'', "%27");
        let mut item = ItemStack::new(name, format!("data:image/svg+xml,{encoded}"));
        item.rarity = rarity;
        item.count = count;
        match self {
            Sabre => {
                item.durability = Some(78);
                item.enchanted = true;
                item.lore = vec![
                    "<italic>Forged below the <aqua>tideline</aqua>.</italic>".into(),
                    "§7The blade hums at high tide.".into(),
                ];
                item.attributes = vec!["§a+8 attack damage".into(), "§b+2 reach in water".into()];
            }
            Lantern => item.durability = Some(35),
            Crystal => item.enchanted = true,
            _ => {}
        }
        item
    }
}

#[component]
fn Loadout() -> Element {
    use Supply::*;
    let mut selected = use_signal(|| 0);
    let mut supplies = use_signal(|| {
        vec![
            Some(Chart.item(1)),
            Some(Coral.item(16)),
            Some(Crystal.item(8)),
            None,
            Some(Bottle.item(3)),
            Some(Bottle.item(3)),
            None,
            Some(Pearl.item(12)),
            Some(Key.item(1)),
            Some(Fruit.item(32)),
            None,
            Some(Lantern.item(1)),
            None,
            None,
            Some(Chart.item(1)),
            Some(Coral.item(64)),
            Some(Pearl.item(4)),
            None,
            None,
            Some(Bottle.item(6)),
            Some(Fruit.item(8)),
            Some(Key.item(1)),
            None,
            None,
            Some(Crystal.item(2)),
            None,
            None,
        ]
    });
    let belt = [
        Some(Sabre.item(1)),
        Some(Lantern.item(1)),
        Some(Bottle.item(3)),
        Some(Chart.item(1)),
        None,
        Some(Pearl.item(16)),
        Some(Fruit.item(12)),
        None,
        Some(Key.item(1)),
    ];
    rsx! {
        h3 { "Inventory and hotbar" }
        div { class: "ui-game-kit",
            Card { title: "Pearl diver’s kit",
                action: rsx! { Tag { label: "Loadout", tone: TagTone::Blue } },
                InventoryGrid { id: "game-kit", label: "Supplies", slots: supplies(),
                    on_change: move |next| supplies.set(next) }
                Hotbar { id: "game-belt", slots: belt.to_vec(), selected: selected(),
                    on_select: move |index| selected.set(index) }
            }
            div { class: "ui-stack",
                h4 { "Item tooltip" }
                if let Some(item) = &belt[selected()] {
                    ItemTooltip { id: "game-example-tip", item: item.clone() }
                } else {
                    p { "Empty hotbar slot" }
                }
                div { class: "ui-row", Kbd { label: "Enter" } "Pick up or drop" }
                div { class: "ui-row", Kbd { label: "Esc" } "Cancel a move" }
                div { class: "ui-row", Kbd { label: "1–9" } "Select a hotbar slot" }
            }
        }
    }
}

/// Original supplies, game text, HUD layers and catalog entries in both
/// themes of the static gallery.
#[component]
pub fn GameGallery() -> Element {
    use Supply::*;
    rsx! {
        Loadout {}
        h4 { "Slot states" }
        div { class: "ui-row ui-game-states",
            for (name, state, item) in [
                ("Default", "", Some(Coral.item(12))), ("Hover", "ui-force-hover", Some(Fruit.item(4))),
                ("Focus", "ui-force-focus", Some(Pearl.item(8))), ("Pressed", "ui-force-active", Some(Chart.item(1))),
                ("Selected", "", Some(Sabre.item(1))), ("Disabled", "", Some(Key.item(1))), ("Empty", "", None),
                ("Loading", "", None),
                ("Missing", "", Some(ItemStack::new("Sprite unavailable", ""))),
            ] {
                div { class: "ui-game-state {state}",
                    if name == "Loading" {
                        div { class: "ui-game-loading", role: "status", aria_busy: "true",
                            crate::Skeleton {} span { class: "ui-sr-only", "Loading item" }
                        }
                    } else {
                        ItemSlot { id: "game-state-{name}", item, selected: name == "Selected",
                            disabled: name == "Disabled", on_press: |_| {} }
                    }
                    span { class: "ui-caption", "{name}" }
                }
            }
        }
        h4 { "Item rarity" }
        div { class: "ui-game-tiers",
            for supply in [Chart, Coral, Bottle, Pearl, Key, Crystal] {
                {
                    let item = supply.item(1);
                    let rarity = item.rarity;
                    rsx! {
                        div { class: "ui-row",
                            ItemSlot { id: "game-tier-{rarity:?}", item, on_press: |_| {} }
                            Badge { label: "{rarity:?}", rarity }
                        }
                    }
                }
            }
        }
        div { class: "ui-game-kit",
            div { class: "ui-stack",
                h4 { "Locked loadout" }
                Hotbar { id: "game-locked", label: "Published hotbar", selected: 2, disabled: true,
                    slots: vec![Some(Chart.item(1)), Some(Bottle.item(4)), Some(Key.item(1))], on_select: |_| {} }
                p { "Create a draft to edit the published kit." }
            }
            InventoryGrid { id: "game-empty", label: "Empty inventory", slots: vec![], on_change: |_| {} }
        }
        ChatGallery {}
        HudGallery {}
        CardsGallery {}
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[test]
fn game_samples_keep_art_local_and_show_the_interaction_states() {
    let html = crate::game::render((), |_| rsx! { GameGallery {} });
    for token in [
        "ui-force-hover",
        "ui-force-focus",
        "ui-force-active",
        "game-state-Disabled",
        "game-state-Missing",
        "Loading item",
        "Empty inventory",
        "Published hotbar",
        "ui-hud-preview",
        "ui-chat-palette",
        "ui-player-head",
        "ui-server-card",
        "ui-pack-card",
        "ui-model-card",
    ] {
        assert!(html.contains(token), "missing {token}");
    }
    let images = html.matches("<img ").count();
    assert!(images > 9);
    assert_eq!(html.matches("src=\"data:image/svg+xml,").count(), images);
    assert_eq!(html.matches("--slot-columns:9").count(), 3);
    assert!(CSS.contains("margin-inline:calc(-1 * var(--ui-gutter)); max-inline-size:none"));
    assert!(CSS.contains(".ui-game-kit > .ui-card { padding-inline:var(--stroke-hairline) }"));
}

pub(super) const CSS: &str = r#"
.ui-game-kit { display:grid; grid-template-columns:minmax(0,600px) minmax(0,1fr);
  align-items:center; gap:var(--space-8) }
.ui-game-states,.ui-game-tiers { gap:var(--space-6) }
.ui-game-state { display:grid; justify-items:center; gap:var(--space-2) }
.ui-game-loading { display:grid; place-items:center; padding:var(--space-2); background:var(--canvas-band);
  border:var(--stroke-strong) solid var(--border); inline-size:max(56px,3.5rem); aspect-ratio:1 }
.ui-game-loading .ui-skeleton { inline-size:100%; block-size:100% }
.ui-game-tiers { display:flex; flex-wrap:wrap }
@media (width < 1080px) {
  .ui-game-kit { grid-template-columns:minmax(0,1fr); gap:var(--space-5) }
}
@media (width < 768px) {
  .ui-game-kit .ui-card { padding:var(--space-3) }
}
@media (width < 390px) {
  /* Give the loadout the full phone width. Keep its title on the text grid. */
  .gallery .ui-game-kit > .ui-card,.gallery .ui-game-kit > .ui-stack > .ui-slot-group {
    margin-inline:calc(-1 * var(--ui-gutter)); max-inline-size:none
  }
  .gallery .ui-game-kit > .ui-card { padding-inline:var(--stroke-hairline) }
  .gallery .ui-game-kit .ui-card-head { padding-inline:var(--space-4) }
}
"#;
