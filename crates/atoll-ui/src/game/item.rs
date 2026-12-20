//! A single item button and its non-interactive description.

use super::{ChatText, chat_plain_text};
use crate::{Glyph, Icon, Rarity, Side};
use dioxus::prelude::*;

// The overlay module keeps its placement hook private. Compile the same source
// here for rich tips so offsets, flipping and viewport clamping stay in sync.
#[cfg(target_arch = "wasm32")]
#[path = "../overlay/floating.rs"]
#[allow(unreachable_pub)]
mod floating;

#[cfg(target_arch = "wasm32")]
pub(super) fn use_slot_boundary(id: &str, cancel: EventHandler<()>) {
    floating::use_outside(id, cancel);
}

/// Display data for an occupied slot. Use `None` for an empty slot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ItemStack {
    /// Plain item name, also used in announcements.
    pub name: String,
    /// Trusted URL for a square image with a transparent background.
    pub sprite: String,
    /// Number of items. A single item needs no corner counter.
    pub count: u8,
    /// Remaining durability in percent, capped at 100.
    pub durability: Option<u8>,
    /// Show a glint and label the enchantment in the description.
    pub enchanted: bool,
    /// Named tier for the tooltip frame and title.
    pub rarity: Rarity,
    /// Chat-formatted description, one entry per line.
    pub lore: Vec<String>,
    /// Chat-formatted attribute lines in display order.
    pub attributes: Vec<String>,
}

impl ItemStack {
    /// A single common item with no effects.
    pub fn new(name: impl Into<String>, sprite: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            sprite: sprite.into(),
            count: 1,
            durability: None,
            enchanted: false,
            rarity: Rarity::Common,
            lore: Vec::new(),
            attributes: Vec::new(),
        }
    }

    fn details(&self) -> String {
        let mut details = format!("{:?}", self.rarity);
        if self.enchanted {
            details.push_str(" · Enchanted");
        }
        if let Some(value) = self.durability {
            details.push_str(&format!(" · {}% durability", value.min(100)));
        }
        details
    }

    fn description(&self) -> String {
        let mut description = self.details();
        for line in self.lore.iter().chain(&self.attributes) {
            description.push(' ');
            description.push_str(&chat_plain_text(line));
        }
        description
    }
}

/// A dark game tooltip. For a live slot, [`ItemSlot`] manages placement,
/// dismissal and the accessible description. This standalone form stays in flow.
#[component]
pub fn ItemTooltip(id: String, item: ItemStack) -> Element {
    let tier = format!("{:?}", item.rarity).to_ascii_lowercase();
    rsx! {
        div { id, role: "tooltip", class: "ui-item-tip", "data-theme": "dark", "data-rarity": tier,
            span { class: "ui-item-name ui-pixel-shadow", "{item.name}" }
            span { class: "ui-caption", "{item.details()}" }
            for line in item.lore {
                span { ChatText { text: line, integrated: true } }
            }
            if !item.attributes.is_empty() {
                div { class: "ui-item-attributes",
                    for line in item.attributes {
                        span { ChatText { text: line, integrated: true } }
                    }
                }
            }
        }
    }
}

#[component]
fn FloatingItem(id: String, item: ItemStack, side: Side, dismiss: EventHandler<()>) -> Element {
    #[cfg(target_arch = "wasm32")]
    let placement = {
        use wasm_bindgen::JsCast;
        let edge = match side {
            Side::Left => floating::Side::Left,
            Side::Right => floating::Side::Right,
            Side::Top => floating::Side::Top,
            Side::Bottom => floating::Side::Bottom,
        };
        let attrs = floating::use_position(&id, &format!("{id}-panel"), edge, None);
        floating::use_outside(&format!("{id}-root"), dismiss);
        // A hover hint can be open while the keyboard is elsewhere.
        crate::overlay::use_window_events(&["keydown"], move |event| {
            if let Some(key) = event.dyn_ref::<web_sys::KeyboardEvent>()
                && key.key() == "Escape"
                && !key.is_composing()
                && !key.default_prevented()
            {
                key.prevent_default();
                key.stop_propagation();
                dismiss.call(());
            }
        });
        attrs
    };
    #[cfg(not(target_arch = "wasm32"))]
    let placement = {
        let _ = (side, dismiss);
        Vec::<Attribute>::new()
    };
    rsx! {
        div { class: "ui-floating ui-item-panel", id: "{id}-panel", ..placement,
            ItemTooltip { id: "{id}-tip", item }
        }
    }
}

#[derive(Clone, Copy, Default)]
struct Interest {
    hover: bool,
    focus: bool,
    dismissed: bool,
}

fn use_hint(interest: Signal<Interest>, enabled: bool) -> bool {
    let Interest {
        hover,
        focus,
        dismissed,
    } = interest();
    let show = enabled && !dismissed && (hover || focus);
    #[cfg(not(target_arch = "wasm32"))]
    {
        show
    }
    #[cfg(target_arch = "wasm32")]
    {
        let mut visible = use_signal(|| false);
        let mut pending = use_signal(|| None::<dioxus::core::Task>);
        use_effect(use_reactive(
            (&show, &focus, &enabled, &dismissed),
            move |(show, focus, enabled, dismissed)| {
                if let Some(task) = pending.take() {
                    task.cancel();
                }
                if *visible.peek() == show {
                    return;
                }
                if !enabled || focus || dismissed {
                    visible.set(show);
                } else {
                    // Leave enough time to cross the small gap onto the panel.
                    pending.set(Some(spawn(async move {
                        gloo_timers::future::TimeoutFuture::new(if show { 300 } else { 150 }).await;
                        visible.set(show);
                        pending.set(None);
                    })));
                }
            },
        ));
        enabled && !dismissed && visible()
    }
}

#[component]
fn Sprite(source: String) -> Element {
    let mut failed = use_signal(|| false);
    if source.is_empty() || failed() {
        return rsx! { Icon { glyph: Glyph::Box, size: 24 } };
    }
    rsx! {
        img { class: "ui-pixelated", alt: "", draggable: "false",
            src: source, referrerpolicy: "no-referrer", onerror: move |_| failed.set(true) }
    }
}

/// A square item button. `id` must be stable and unique. `selected` is
/// controlled by the owner. Pass a negative `tab_index` only in a roving group.
#[component]
pub fn ItemSlot(
    id: String,
    item: Option<ItemStack>,
    #[props(default)] selected: bool,
    #[props(default)] disabled: bool,
    #[props(default = 0)] tab_index: i8,
    #[props(default = Side::Top)] side: Side,
    #[props(default)] hide_tooltip: bool,
    position: Option<usize>,
    on_press: EventHandler<()>,
) -> Element {
    let mut interest = use_signal(Interest::default);
    let show = use_hint(interest, item.is_some() && !hide_tooltip && !disabled);
    let mut label = item.as_ref().map_or_else(
        || "Empty slot".to_owned(),
        |item| format!("{}, count {}", item.name, item.count),
    );
    if let Some(number) = position {
        label = format!("Slot {number}, {label}");
    }
    rsx! {
        div { id: "{id}-root", class: "ui-item-root",
            onpointerenter: move |_| {
                let mut state = interest.write();
                state.hover = true;
                state.dismissed = false;
            },
            onpointerleave: move |_| interest.write().hover = false,
            onfocusin: move |_| {
                let mut state = interest.write();
                state.focus = true;
                state.dismissed = false;
            },
            onfocusout: move |_| interest.write().focus = false,
            button {
                id: "{id}", class: "ui-item-slot", r#type: "button", disabled, tabindex: "{tab_index}",
                aria_label: label, aria_pressed: "{selected}",
                aria_describedby: item.as_ref().map(|_| format!("{id}-tip")),
                "data-filled": "{item.is_some()}",
                onclick: move |_| if !disabled { on_press.call(()); },
                if let Some(stack) = &item {
                    span { class: "ui-item-art", aria_hidden: "true", "data-glint": "{stack.enchanted}",
                        for source in [&stack.sprite] {
                            Sprite { key: "{source}", source: source.clone() }
                        }
                    }
                    if let Some(percent) = stack.durability.map(|v| v.min(100)) {
                        span { class: "ui-item-durability", aria_hidden: "true",
                            span { width: "{percent}%" }
                        }
                    }
                    if stack.count != 1 {
                        span { class: "ui-item-count ui-pixel-shadow", aria_hidden: "true", "{stack.count}" }
                    }
                }
            }
            if let Some(stack) = &item {
                if show {
                    FloatingItem { id: id.clone(), item: stack.clone(), side, dismiss: move |_| interest.write().dismissed = true }
                } else {
                    span { role: "tooltip", hidden: true, id: "{id}-tip", "{stack.description()}" }
                }
            }
        }
    }
}

pub(super) const CSS: &str = r#"
.ui-item-root { display:inline-flex; vertical-align:middle; flex:none }
.ui-item-slot {
  --slot-size:max(56px,3.5rem); position:relative; display:grid; place-items:center;
  inline-size:var(--slot-size); block-size:var(--slot-size); user-select:none;
  color:var(--muted); background:var(--canvas-band); border:var(--stroke-strong) solid var(--edge);
  border-inline-end-color:var(--card-edge-hover); border-block-end-color:var(--card-edge-hover);
  scroll-margin-inline:var(--space-2)
}
.ui-item-slot > * { pointer-events:none }
.ui-item-slot:enabled:hover,.ui-force-hover .ui-item-slot:enabled { border-color:var(--text); background:var(--raised) }
.ui-force-focus .ui-item-slot { outline:var(--stroke-focus) solid var(--focus); outline-offset:var(--stroke-offset) }
.ui-item-slot[aria-pressed=true],.ui-item-slot:enabled:active,.ui-force-active .ui-item-slot:enabled {
  background:var(--selected); border-color:var(--accent)
}
.ui-item-slot[aria-pressed=true]::before {
  content:""; position:absolute; inset:0 auto auto 0; inline-size:var(--space-2); block-size:var(--space-2);
  background:var(--accent); clip-path:polygon(0 0,100% 0,100% 50%,50% 50%,50% 100%,0 100%)
}
.ui-item-slot:disabled { background:var(--canvas); border-color:var(--border) }
.ui-item-slot:disabled .ui-item-art { filter:grayscale(1); opacity:.55 }
.ui-item-art { display:grid; place-items:center; inline-size:40px; block-size:40px; position:relative }
.ui-item-art img { inline-size:100%; block-size:100%; object-fit:contain; image-rendering:pixelated }
.ui-item-slot:enabled .ui-item-art[data-glint=true]::after {
  content:""; position:absolute; inset:0;
  background:linear-gradient(120deg,transparent 36%,rgb(161 121 255 / .26) 44%,rgb(211 201 255 / .46) 48%,transparent 55%) 50% 0/250% 100%;
  animation:ui-item-glint 3s var(--ease-standard) infinite
}
@keyframes ui-item-glint { 0% { background-position:120% 0 } 70%,100% { background-position:-20% 0 } }
.ui-item-count { position:absolute; inset:auto var(--space-half) var(--space-half) auto;
  font:var(--type-label); letter-spacing:var(--tracking-label); line-height:1;
  background:rgb(0 0 0 / .8); color:var(--chat-white); padding-inline:var(--space-half) }
.ui-item-durability { position:absolute; inset:auto var(--space-1) var(--space-1);
  block-size:6px; background:var(--chat-black); border:1px solid var(--chat-black) }
.ui-item-durability > span { display:block; block-size:100%; background:var(--chat-green) }
.ui-item-slot:has(.ui-item-durability) .ui-item-count { inset-block-end:var(--space-3) }
.ui-floating.ui-item-panel { border:0; background:transparent; inline-size:max-content }
.ui-item-tip {
  --tier:var(--rarity-common); color:var(--text); background:rgb(10 6 22 / .95);
  border:var(--stroke-strong) solid var(--tier); display:grid; gap:var(--space-1);
  padding:var(--space-3) var(--space-4); overflow-wrap:anywhere; white-space:normal;
  inline-size:fit-content; max-inline-size:min(100%,22rem,100vw - var(--space-4));
  font:var(--type-label); letter-spacing:var(--tracking-label)
}
.ui-item-tip[data-rarity=uncommon] { --tier:var(--rarity-uncommon) }
.ui-item-tip[data-rarity=rare] { --tier:var(--rarity-rare) }
.ui-item-tip[data-rarity=epic] { --tier:var(--rarity-epic) }
.ui-item-tip[data-rarity=legendary] { --tier:var(--rarity-legendary) }
.ui-item-tip[data-rarity=mythic] { --tier:var(--rarity-mythic) }
.ui-item-name { color:var(--tier); font:var(--type-subhead); letter-spacing:var(--tracking-subhead) }
.ui-item-attributes { display:grid; margin-block-start:var(--space-1); color:var(--info) }
@media (prefers-reduced-motion: reduce) {
  .ui-item-slot:enabled .ui-item-art[data-glint=true]::after { animation:none; background-position:50% 0 }
}
@media (forced-colors: active) {
  .ui-item-durability > span,.ui-item-slot[aria-pressed=true]::before { background:Highlight }
  .ui-item-count { text-shadow:none }
}
"#;

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    #[test]
    fn item_pixels_durability_and_formatted_descriptions_stay_accessible() {
        let mut item = ItemStack::new("Moon <pearl>", "/pearl.png");
        item.count = 32;
        item.enchanted = true;
        item.durability = Some(120);
        item.rarity = Rarity::Epic;
        item.lore = vec!["<italic>From §bthe reef".into()];
        item.attributes = vec!["§a+4 luck".into()];
        let html = crate::game::render(item, |item| {
            rsx! {
                ItemSlot { id: "loot", item: item.clone(), selected: true, disabled: true, on_press: |_| {} }
                ItemTooltip { id: "loot-detail", item: item.clone() }
            }
        });
        for part in [
            "src=\"/pearl.png\"",
            "class=\"ui-pixelated\"",
            "ui-item-count ui-pixel-shadow",
            "data-glint=\"true\"",
            "aria-pressed=\"true\"",
            "disabled=true",
            "aria-describedby=\"loot-tip\"",
            "100% durability",
            "width:100%",
            "class=\"ui-item-tip\"",
            "data-rarity=\"epic\"",
            "ui-chat-italic",
            "ui-item-attributes",
            "var(--chat-aqua)",
            "var(--chat-green)",
            "+4 luck",
        ] {
            assert!(html.contains(part), "missing {part} from {html}");
        }
        assert!(!html.contains("<pearl>") && !html.contains('§'));
    }

    #[test]
    fn reduced_motion_keeps_a_static_glint_and_a_visible_focus_ring() {
        let sheet = crate::stylesheet();
        assert!(sheet.contains("animation:ui-item-glint"));
        let reduced = CSS
            .split_once("@media (prefers-reduced-motion: reduce)")
            .unwrap()
            .1;
        assert!(reduced.contains("[data-glint=true]::after { animation:none"));
        assert!(
            sheet.contains(".ui :focus-visible { outline: var(--stroke-focus) solid var(--focus)")
        );
    }
}
