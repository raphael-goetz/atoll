//! Roving focus and draft-only stack transfers.

use super::{ItemSlot, ItemStack};
use crate::{EmptyKind, EmptyState, focus_id};
use dioxus::html::input_data::MouseButton;
use dioxus::prelude::*;

type Slots = Vec<Option<ItemStack>>;
const HOTBAR: usize = 9;

/// Lifting never removes an item from the draft. Both input paths commit
/// exactly one swap, after checking that the source is still the same stack.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
enum Transfer {
    #[default]
    Idle,
    Holding(usize, ItemStack),
}

#[derive(Debug, PartialEq, Eq)]
enum Outcome {
    Empty,
    PickedUp,
    Cancelled,
    Moved,
    Swapped,
}

impl Transfer {
    fn cancel(&mut self) {
        *self = Self::Idle;
    }

    fn source(&self) -> Option<usize> {
        match self {
            Self::Idle => None,
            Self::Holding(at, _) => Some(*at),
        }
    }

    fn activate(&mut self, slots: &mut [Option<ItemStack>], at: usize) -> Outcome {
        let Some(target) = slots.get(at) else {
            self.cancel();
            return Outcome::Cancelled;
        };
        match std::mem::take(self) {
            Self::Idle => match target {
                Some(item) => {
                    *self = Self::Holding(at, item.clone());
                    Outcome::PickedUp
                }
                None => Outcome::Empty,
            },
            Self::Holding(from, item) => {
                if from == at || slots.get(from).and_then(Option::as_ref) != Some(&item) {
                    return Outcome::Cancelled;
                }
                let swap = target.is_some();
                slots.swap(from, at);
                if swap {
                    Outcome::Swapped
                } else {
                    Outcome::Moved
                }
            }
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Intent {
    Focus(usize),
    Activate(usize),
    Cancel,
}

fn intent(
    key: Key,
    mods: Modifiers,
    at: usize,
    len: usize,
    columns: usize,
    hotbar: bool,
) -> Option<Intent> {
    if at >= len || columns == 0 {
        return None;
    }
    if mods == Modifiers::CONTROL {
        return match key {
            Key::Home => Some(Intent::Focus(0)),
            Key::End => Some(Intent::Focus(len - 1)),
            _ => None,
        };
    }
    if !mods.is_empty() {
        return None;
    }
    let start = at - at % columns;
    let end = start.saturating_add(columns).min(len) - 1;
    let target = match key {
        Key::ArrowLeft => at.saturating_sub(1).max(start),
        Key::ArrowRight => (at + 1).min(end),
        Key::ArrowUp => at.checked_sub(columns).unwrap_or(at),
        Key::ArrowDown if at.saturating_add(columns) < len => at + columns,
        Key::ArrowDown => at,
        Key::PageUp => at % columns,
        Key::PageDown => at + ((len - 1 - at) / columns) * columns,
        Key::Home => start,
        Key::End => end,
        Key::Enter => return Some(Intent::Activate(at)),
        Key::Character(value) if value == " " => return Some(Intent::Activate(at)),
        Key::Character(value) if hotbar => {
            let digit = value.parse::<usize>().ok()?;
            return (1..=HOTBAR)
                .contains(&digit)
                .then(|| Intent::Activate(digit - 1));
        }
        Key::Escape => return Some(Intent::Cancel),
        _ => return None,
    };
    Some(Intent::Focus(target))
}

#[derive(Clone, Copy)]
struct Press {
    pointer: i32,
    from: usize,
    start: (f64, f64),
    dragging: bool,
    target: Option<usize>,
}

fn scrolls(_id: &str) -> bool {
    #[cfg(target_arch = "wasm32")]
    if let Some(grid) = web_sys::window()
        .and_then(|window| window.document())
        .and_then(|doc| doc.get_element_by_id(_id))
    {
        return grid.scroll_width() > grid.client_width();
    }
    false
}

fn capture(_id: &str, _pointer: i32) -> bool {
    #[cfg(target_arch = "wasm32")]
    if let Some(element) = web_sys::window()
        .and_then(|window| window.document())
        .and_then(|doc| doc.get_element_by_id(_id))
    {
        return element.set_pointer_capture(_pointer).is_ok();
    }
    false
}

// A captured pointer continues to target its source. Hit-test in viewport
// coordinates so a release in a gap or over a different inventory cancels.
fn hit(_id: &str, _event: &PointerEvent) -> Option<usize> {
    #[cfg(target_arch = "wasm32")]
    {
        let point = _event.client_coordinates();
        let button = web_sys::window()?
            .document()?
            .element_from_point(point.x as f32, point.y as f32)?
            .closest("button.ui-item-slot")
            .ok()??;
        button
            .id()
            .strip_prefix(&format!("{_id}-slot-"))?
            .parse()
            .ok()
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        None
    }
}

/// A controlled grid of item stacks, in row-major order. Empty positions
/// are `None`. Arrows move focus. Click, Space or Enter picks up and drops.
/// Dragging uses the same move or swap. Escape cancels. Apply `on_change` to
/// the local draft and key the grid by the inventory being edited.
#[component]
pub fn InventoryGrid(
    id: String,
    label: String,
    slots: Vec<Option<ItemStack>>,
    #[props(default = 9)] columns: usize,
    #[props(default)] disabled: bool,
    on_change: EventHandler<Vec<Option<ItemStack>>>,
) -> Element {
    rsx! {
        SlotGrid { id, label, slots, columns: columns.max(1), disabled, mode: Mode::Edit(on_change) }
    }
}

/// A controlled, nine-position selection strip. `selected` is zero-based.
/// Missing slots are empty and extra slots are ignored. While focus is inside,
/// 1–9 select directly. Arrows browse, then Enter or Space selects.
#[component]
pub fn Hotbar(
    id: String,
    #[props(default = "Hotbar".to_owned())] label: String,
    mut slots: Vec<Option<ItemStack>>,
    selected: usize,
    #[props(default)] disabled: bool,
    on_select: EventHandler<usize>,
) -> Element {
    slots.resize(HOTBAR, None);
    rsx! {
        SlotGrid { id, label, slots, columns: HOTBAR, disabled,
            mode: Mode::Select(selected.min(HOTBAR - 1), on_select) }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Edit(EventHandler<Slots>),
    Select(usize, EventHandler<usize>),
}

#[component]
fn SlotGrid(
    id: String,
    label: String,
    slots: Slots,
    columns: usize,
    disabled: bool,
    mode: Mode,
) -> Element {
    let len = slots.len();
    let mut focus = use_signal(|| None::<usize>);
    let mut transfer = use_signal(Transfer::default);
    let mut press = use_signal(|| None::<Press>);
    let mut overflow = use_signal(|| true);
    let mut suppress_click = use_signal(|| false);
    let mut message = use_signal(String::new);
    let source = transfer.read().source();
    let drag = press().filter(|p| p.dragging);
    let hotbar = matches!(mode, Mode::Select(..));
    let selected = match mode {
        Mode::Edit(_) => source,
        Mode::Select(index, _) => Some(index),
    };
    let stop = focus().or(selected).unwrap_or(0).min(len.saturating_sub(1));

    let cancel = use_callback(move |()| {
        if press.peek().is_some() {
            press.set(None);
            suppress_click.set(true);
        }
        if transfer.peek().source().is_some() {
            transfer.write().cancel();
            message.set("Move cancelled.".into());
        }
    });
    use_effect(use_reactive((&disabled, &slots), move |_| cancel.call(())));
    crate::overlay::use_outside(&id, cancel);
    let measure = {
        let id = id.clone();
        use_callback(move |()| {
            let next = scrolls(&id);
            if next != *overflow.peek() {
                overflow.set(next);
            }
        })
    };
    use_effect(use_reactive((&len, &columns), move |_| measure.call(())));

    let activate = {
        let slots = slots.clone();
        let id = id.clone();
        use_callback(move |index: usize| {
            if disabled {
                return;
            }
            match mode {
                Mode::Select(_, select) => {
                    focus_id(&format!("{id}-slot-{index}"));
                    select.call(index);
                }
                Mode::Edit(change) => {
                    let mut next = slots.clone();
                    let from = transfer.peek().source().unwrap_or(index) + 1;
                    let result = transfer.write().activate(&mut next, index);
                    let to = index + 1;
                    message.set(match result {
                        Outcome::Empty => format!("Slot {to} is empty."),
                        Outcome::PickedUp => {
                            format!("Picked up slot {to}. Choose a destination or press Escape.")
                        }
                        Outcome::Cancelled => "Move cancelled.".into(),
                        Outcome::Moved => format!("Moved slot {from} to slot {to}."),
                        Outcome::Swapped => format!("Swapped slots {from} and {to}."),
                    });
                    if matches!(result, Outcome::Moved | Outcome::Swapped) {
                        focus_id(&format!("{id}-slot-{index}"));
                        change.call(next);
                    }
                }
            }
        })
    };
    let key_id = id.clone();
    let move_id = id.clone();
    let up_id = id.clone();
    let cancel_pointer = move |event: PointerEvent| {
        if press
            .peek()
            .is_some_and(|p| p.pointer == event.pointer_id())
        {
            cancel.call(());
        }
    };
    if slots.is_empty() {
        return rsx! {
            EmptyState { kind: EmptyKind::FirstUse, title: label, compact: true,
                guidance: "Add a row to place items." }
        };
    }
    // Use the longest row for every slot, including an incomplete final row.
    let tracks = columns.min(len);
    let sizing = vec![Attribute::new(
        "--slot-columns",
        tracks.to_string(),
        Some("style"),
        false,
    )];
    rsx! {
        div { class: "ui-slot-group",
            span { id: "{id}-help", class: "ui-sr-only",
                if hotbar {
                    "Select a slot with 1 to 9, or browse with arrows and press Enter or Space."
                } else {
                    "Arrows move between slots. Press Enter or Space to pick up, then again to move or swap. Escape cancels."
                }
            }
            div { id: "{id}", class: "ui-inventory", role: "grid", dir: "ltr",
                aria_label: label, aria_describedby: "{id}-help", aria_disabled: "{disabled}", aria_colcount: "{tracks}",
                "data-hotbar": "{hotbar}", "data-dragging": "{drag.is_some()}", "data-holding": "{source.is_some()}",
                "data-scrolls": "{overflow()}",
                onresize: move |_| measure.call(()),
                onkeydown: move |event| {
                    if disabled || event.is_composing() || !event.default_action_enabled() { return; }
                    suppress_click.set(false);
                    if event.key() == Key::Tab {
                        cancel.call(());
                        return;
                    }
                    let Some(action) = intent(event.key(), event.modifiers(), focus().unwrap_or(stop), len, columns, hotbar) else { return; };
                    match action {
                        Intent::Focus(to) => focus_id(&format!("{key_id}-slot-{to}")),
                        Intent::Activate(to) => {
                            if !event.is_auto_repeating() && press.peek().is_none() {
                                activate.call(to);
                            }
                        }
                        Intent::Cancel if transfer.peek().source().is_some() || press.peek().is_some() => cancel.call(()),
                        Intent::Cancel => return,
                    }
                    event.prevent_default();
                    event.stop_propagation();
                },
                onpointermove: move |event| {
                    let Some(mut action) = press() else { return; };
                    if action.pointer != event.pointer_id() { return; }
                    let point = event.client_coordinates();
                    let target = hit(&move_id, &event);
                    if action.dragging {
                        if action.target == target { return; }
                    } else {
                        if (action.start.0 - point.x).hypot(action.start.1 - point.y) < 5.0 { return; }
                        action.dragging = true;
                        activate.call(action.from);
                    }
                    action.target = target;
                    press.set(Some(action));
                },
                onpointerup: move |event| {
                    let Some(action) = press() else { return; };
                    if action.pointer != event.pointer_id() { return; }
                    press.set(None);
                    if action.dragging {
                        suppress_click.set(true);
                        if let Some(to) = hit(&up_id, &event) {
                            activate.call(to);
                        } else {
                            cancel.call(());
                        }
                    }
                },
                onlostpointercapture: cancel_pointer,
                onpointercancel: cancel_pointer,
                ..sizing,
                for (row, entries) in slots.chunks(columns).enumerate() {
                    div { class: "ui-slot-row", role: "row",
                        for (offset, item) in entries.iter().enumerate() {
                            {
                                let index = row * columns + offset;
                                let button = format!("{id}-slot-{index}");
                                let filled = item.is_some();
                                let is_selected = selected == Some(index);
                                rsx! {
                                    div { role: "gridcell", aria_selected: "{is_selected}",
                                        "data-target": "{drag.is_some_and(|p| p.target == Some(index))}",
                                        onfocusin: move |_| focus.set(Some(index)),
                                        onfocusout: move |_| if hotbar { focus.set(None); },
                                        onpointerdown: {
                                            let button = button.clone();
                                            let grid = id.clone();
                                            move |event| {
                                                if disabled || !event.is_primary() || event.trigger_button() != Some(MouseButton::Primary) { return; }
                                                // The tooltip is also a child of the cell. Let its text be selected.
                                                if hit(&grid, &event) != Some(index) { return; }
                                                suppress_click.set(false);
                                                // A swipe must scroll a narrow grid, never reorder it.
                                                // Native taps still pick up and drop through onclick.
                                                if event.pointer_type() == "touch" && overflow() { return; }
                                                focus_id(&button);
                                                if !hotbar && filled && transfer.peek().source().is_none()
                                                    && capture(&button, event.pointer_id()) {
                                                    let point = event.client_coordinates();
                                                    press.set(Some(Press {pointer:event.pointer_id(), from:index,
                                                        start:(point.x,point.y), dragging:false, target:None}));
                                                }
                                            }
                                        },
                                        ItemSlot { id: button.clone(), item: item.clone(), position: index + 1,
                                            selected: is_selected, disabled, tab_index: if !disabled && index == stop { 0 } else { -1 },
                                            hide_tooltip: source.is_some() || press().is_some(),
                                            on_press: move |_| if !suppress_click.replace(false) { activate.call(index); }
                                        }
                                        if hotbar { span { class: "ui-caption", aria_hidden: "true", "{index + 1}" } }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            span { role: "status", class: "ui-sr-only", aria_atomic: "true", "{message}" }
        }
    }
}

pub(super) const CSS: &str = r#"
.ui-slot-group { container:ui-slots / inline-size; min-inline-size:0; max-inline-size:100% }
.ui-inventory {
  /* Reserve the focus ring on both edges. At the 36px floor, close the
     gaps and share at most the two-pixel border between neighboring slots. */
  --slot-room:calc(100cqi - 2 * var(--space-1));
  --slot-gap:clamp(calc(-1 * var(--stroke-strong)),
    (var(--slot-room) - var(--slot-columns) * var(--size-md)) / max(1,var(--slot-columns) - 1),var(--space-1));
  --slot-fit:clamp(var(--size-md),
    (var(--slot-room) + var(--slot-gap)) / var(--slot-columns) - var(--slot-gap),max(56px,3.5rem));
  display:grid; gap:var(--space-1); padding:var(--space-1); grid-template-columns:max-content;
  inline-size:fit-content; max-inline-size:100%;
  /* Wider custom rows can still exceed the available pane at minimum size. */
  overflow-x:auto; position:relative; scroll-padding-inline:var(--space-1)
}
.ui-slot-row { display:flex }
.ui-slot-row > [role=gridcell] {
  display:grid; justify-items:center; gap:var(--space-1); flex:none; inline-size:var(--slot-fit)
}
.ui-slot-row > [role=gridcell] + [role=gridcell] { margin-inline-start:var(--slot-gap) }
.ui-slot-row .ui-item-slot {
  --slot-size:var(--slot-fit); min-inline-size:var(--size-md); min-block-size:var(--size-md)
}
.ui-slot-row [aria-selected=true] .ui-caption { color:var(--accent); text-decoration:underline }
.ui-inventory[data-hotbar=false][data-holding=false] .ui-item-slot[data-filled=true]:enabled { cursor:grab }
.ui-inventory[data-hotbar=false][data-holding=false][data-scrolls=false] .ui-item-slot[data-filled=true]:enabled { touch-action:none }
.ui-inventory[data-dragging=true] .ui-item-slot:enabled { cursor:grabbing }
.ui-inventory[data-dragging=true] [aria-selected=true] .ui-item-art { opacity:.55 }
.ui-slot-row [data-target=true] .ui-item-slot { border:var(--stroke-strong) dashed var(--success); background:var(--success-soft) }
.ui-slot-row .ui-item-slot:is(:hover,[aria-pressed=true]),.ui-slot-row [data-target=true] .ui-item-slot { z-index:1 }
.ui-slot-row .ui-item-slot:focus-visible { z-index:2 }
@media (width < 364px) {
  .ui-main > .ui-slot-group { margin-inline:calc(-1 * var(--ui-gutter)); max-inline-size:none }
}
"#;

#[cfg(test)]
mod tests {
    use super::*;
    use Intent::*;
    use Outcome::*;

    fn supplies() -> Slots {
        let mut a = ItemStack::new("Coral", "/coral.png");
        a.count = 16;
        a.durability = Some(25);
        a.enchanted = true;
        vec![Some(a), None, Some(ItemStack::new("Pearl", "/pearl.png"))]
    }

    #[test]
    fn moves_and_swaps_commit_whole_stacks_once() {
        let original = supplies();
        let mut slots = original.clone();
        let mut transfer = Transfer::Idle;
        assert_eq!(transfer.activate(&mut slots, 1), Empty);
        assert_eq!(transfer.activate(&mut slots, 0), PickedUp);
        assert_eq!(transfer.source(), Some(0));
        assert_eq!(slots, original);
        assert_eq!(transfer.activate(&mut slots, 1), Moved);
        assert_eq!(transfer.source(), None);
        assert_eq!(slots[0], None);
        assert_eq!(slots[1], original[0]);
        assert_eq!(transfer.activate(&mut slots, 1), PickedUp);
        assert_eq!(transfer.activate(&mut slots, 2), Swapped);
        assert_eq!(slots, [None, original[2].clone(), original[0].clone()]);
        assert_eq!(transfer.source(), None);
    }

    #[test]
    fn dropping_on_self_or_a_stale_or_missing_slot_cannot_overwrite_a_draft() {
        let mut slots = supplies();
        let mut transfer = Transfer::Idle;
        assert_eq!(transfer.activate(&mut slots, 0), PickedUp);
        transfer.cancel();
        assert_eq!(transfer.source(), None);
        assert_eq!(slots, supplies());
        for at in [0, usize::MAX] {
            assert_eq!(transfer.activate(&mut slots, 0), PickedUp);
            assert_eq!(transfer.activate(&mut slots, at), Cancelled);
            assert_eq!(slots, supplies());
            assert_eq!(transfer.source(), None);
        }
        assert_eq!(transfer.activate(&mut slots, 0), PickedUp);
        slots.swap(0, 2);
        let refreshed = slots.clone();
        assert_eq!(transfer.activate(&mut slots, 1), Cancelled);
        assert_eq!(slots, refreshed);
        assert_eq!(transfer.activate(&mut slots, 2), PickedUp);
        slots.truncate(1);
        assert_eq!(transfer.activate(&mut slots, 0), Cancelled);
        assert_eq!(slots, refreshed[..1]);
    }

    #[test]
    fn navigation_respects_edges_and_short_rows() {
        for (at, key, next) in [
            (0, Key::ArrowUp, 0),
            (8, Key::ArrowRight, 8),
            (9, Key::ArrowLeft, 9),
            (8, Key::ArrowDown, 17),
            (17, Key::ArrowDown, 17),
            (19, Key::ArrowUp, 10),
            (10, Key::Home, 9),
            (18, Key::End, 19),
            (19, Key::PageUp, 1),
            (2, Key::PageDown, 11),
        ] {
            assert_eq!(
                intent(key, Modifiers::empty(), at, 20, 9, false),
                Some(Focus(next))
            );
        }
        assert_eq!(
            intent(Key::Home, Modifiers::CONTROL, 10, 20, 9, false),
            Some(Focus(0))
        );
        assert_eq!(
            intent(Key::End, Modifiers::CONTROL, 10, 20, 9, false),
            Some(Focus(19))
        );
        assert_eq!(intent(Key::Tab, Modifiers::empty(), 0, 20, 9, false), None);
        assert_eq!(intent(Key::Home, Modifiers::empty(), 0, 0, 9, false), None);
    }

    #[test]
    fn only_a_hotbar_owns_unmodified_digits() {
        let key = |n: usize| Key::Character(n.to_string());
        for n in 1..=9 {
            assert_eq!(
                intent(key(n), Modifiers::empty(), 2, 9, 9, true),
                Some(Activate(n - 1))
            );
            assert_eq!(intent(key(n), Modifiers::CONTROL, 2, 9, 9, true), None);
            assert_eq!(intent(key(n), Modifiers::empty(), 2, 9, 9, false), None);
        }
        assert_eq!(intent(key(0), Modifiers::empty(), 2, 9, 9, true), None);
        for key in [Key::Enter, Key::Character(" ".into())] {
            assert_eq!(
                intent(key, Modifiers::empty(), 2, 9, 9, false),
                Some(Activate(2))
            );
        }
        assert_eq!(
            intent(Key::Escape, Modifiers::empty(), 2, 9, 9, false),
            Some(Cancel)
        );
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn grids_have_one_tab_stop_and_resolvable_tooltip_descriptions() {
        let html = crate::game::render((), |_| {
            rsx! {
                InventoryGrid { id: "supplies", label: "Supplies", slots: supplies(), columns: 2, on_change: |_| {} }
            }
        });
        assert!(html.contains("role=\"grid\"") && html.contains("aria-label=\"Supplies\""));
        assert!(html.contains("aria-colcount=\"2\"") && html.contains("--slot-columns:2"));
        assert_eq!(html.matches("role=\"row\"").count(), 2);
        assert_eq!(html.matches("role=\"gridcell\"").count(), 3);
        assert_eq!(html.matches("tabindex=\"0\"").count(), 1);
        assert_eq!(html.matches("tabindex=\"-1\"").count(), 2);
        assert_eq!(html.matches("role=\"tooltip\"").count(), 2);
        for id in [
            "supplies-help",
            "supplies-slot-0-tip",
            "supplies-slot-2-tip",
        ] {
            assert!(html.contains(&format!("aria-describedby=\"{id}\"")));
            assert!(html.contains(&format!("id=\"{id}\"")));
        }
        assert!(html.contains("Slot 1, Coral, count 16") && html.contains("Slot 2, Empty slot"));
        assert!(html.contains("25% durability") && html.contains("Enchanted"));
        assert!(!html.contains("supplies-slot-1-tip"));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn nine_slot_rows_share_the_phone_layout_and_scale_the_art() {
        let html = crate::game::render((), |_| {
            rsx! {
                InventoryGrid { id: "pack", label: "Backpack", slots: vec![None; 10], on_change: |_| {} }
                Hotbar { id: "belt", slots: vec![], selected: 0, on_select: |_| {} }
            }
        });
        for cue in [
            "class=\"ui-slot-group\"",
            "class=\"ui-inventory\"",
            "aria-colcount=\"9\"",
            "--slot-columns:9",
        ] {
            assert_eq!(html.matches(cue).count(), 2, "{cue}");
        }
        assert_eq!(html.matches("class=\"ui-slot-row\"").count(), 3);
        let sheet = crate::stylesheet();
        for cue in [
            "container:ui-slots / inline-size",
            "--size-md: 36px",
            "--slot-room:calc(100cqi - 2 * var(--space-1))",
            "--slot-gap:clamp(calc(-1 * var(--stroke-strong))",
            "--slot-fit:clamp(var(--size-md)",
            "margin-inline-start:var(--slot-gap)",
            "inline-size:min(40px,var(--slot-size) - var(--space-2))",
            "max-inline-size:min(100%,22rem,100vw - var(--space-4))",
        ] {
            assert!(sheet.contains(cue), "missing {cue}");
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn nine_column_default_and_exactly_nine_hotbar_positions() {
        let html = crate::game::render((), |_| {
            rsx! {
                InventoryGrid { id: "pack", label: "Backpack", slots: vec![None; 10], on_change: |_| {} }
            }
        });
        assert_eq!(html.matches("role=\"row\"").count(), 2);
        assert_eq!(html.matches("role=\"gridcell\"").count(), 10);
        for count in [0, 4, 9, 12] {
            let html = crate::game::render(count, |count| {
                rsx! {
                    Hotbar { id: "belt", slots: vec![None; count], selected: 7, on_select: |_| {} }
                }
            });
            assert_eq!(html.matches("role=\"gridcell\"").count(), 9);
            assert_eq!(html.matches("aria-selected=\"true\"").count(), 1);
            assert_eq!(html.matches("tabindex=\"0\"").count(), 1);
            let stop = html
                .split_once("id=\"belt-slot-7\"")
                .unwrap()
                .1
                .split_once('>')
                .unwrap()
                .0;
            assert!(stop.contains("tabindex=\"0\"") && stop.contains("aria-pressed=\"true\""));
        }
    }
}
