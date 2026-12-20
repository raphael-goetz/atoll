//! Native controls and keyboard composites. Values belong to the caller. A highlight or a
//! search query belongs to the mounted control and is never submitted as a selection.

use crate::{Glyph, Icon};
use dioxus::prelude::*;

mod choices;
mod fields;
mod tabs;
mod tree;

pub use choices::*;
pub use fields::*;
pub use tabs::*;
pub use tree::*;

#[cfg(feature = "gallery")]
mod gallery;
#[cfg(feature = "gallery")]
pub use gallery::*;

/// Minimum control geometry. Labels can wrap and targets expand for touch.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ControlSize {
    /// Dense toolbars and table actions.
    Small,
    /// Default fields and actions.
    #[default]
    Medium,
    /// Touch and initial setup.
    Large,
}

impl ControlSize {
    fn token(self) -> &'static str {
        match self {
            Self::Small => "sm",
            Self::Medium => "md",
            Self::Large => "lg",
        }
    }
}

/// Visual intent of an action, independent of the current theme.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ButtonVariant {
    /// Alternative action.
    #[default]
    Neutral,
    /// Main next step for the current task.
    Primary,
    /// Low-emphasis action on a neutral surface.
    Quiet,
    /// Consequential action after review.
    Destructive,
}

impl ButtonVariant {
    fn token(self) -> &'static str {
        match self {
            Self::Neutral => "neutral",
            Self::Primary => "primary",
            Self::Quiet => "quiet",
            Self::Destructive => "destructive",
        }
    }
}

/// Native action, disclosure or toggle. Pass a verb such as “Saving” while pending.
/// Pending buttons retain focus and ignore further activation. For unavailable actions
/// pass `disabled` and use `described_by` to point to a visible explanation.
#[component]
pub fn Button(
    label: String,
    on_press: EventHandler<()>,
    #[props(default)] variant: ButtonVariant,
    #[props(default)] size: ControlSize,
    #[props(default)] disabled: bool,
    #[props(default)] icon_only: bool,
    #[props(default)] submit: bool,
    id: Option<String>,
    icon: Option<Glyph>,
    pending: Option<String>,
    pressed: Option<bool>,
    expanded: Option<bool>,
    controls: Option<String>,
    described_by: Option<String>,
) -> Element {
    let busy = pending.is_some();
    let square = icon_only && icon.is_some();
    let mut tooltip_dismissed = use_signal(|| false);
    let mut activated_width = use_signal(|| None::<String>);
    // A namespaced property uses CSSOM under a strict CSP. Omit the
    // attribute entirely until a pending button has a measured width.
    let mut sizing = Vec::new();
    if busy
        && !square
        && let Some(width) = activated_width()
    {
        sizing.push(Attribute::new("inline-size", width, Some("style"), false));
    }
    let name = pending.as_deref().unwrap_or(&label);
    let leading = if busy {
        Some(Glyph::Clock)
    } else if pressed == Some(true) {
        Some(Glyph::Check)
    } else {
        icon
    };
    rsx! {
        button {
            class: "ui-btn",
            id,
            r#type: if submit && !busy { "submit" } else { "button" },
            "data-size": size.token(),
            "data-variant": variant.token(),
            "data-square": square.then_some("true"),
            "data-tip-dismissed": (square && tooltip_dismissed()).then_some("true"),
            disabled,
            aria_label: square.then_some(name),
            aria_pressed: pressed.map(|v| v.to_string()),
            aria_expanded: expanded.map(|v| v.to_string()),
            aria_controls: controls,
            aria_busy: busy.then_some("true"),
            aria_disabled: busy.then_some("true"),
            aria_describedby: described_by,
            onclick: move |event| {
                if busy || disabled {
                    event.prevent_default();
                    event.stop_propagation();
                } else {
                    if !square {
                        activated_width.set(button_width(&event));
                    }
                    on_press.call(());
                }
            },
            onpointerenter: move |_| tooltip_dismissed.set(false),
            onfocus: move |_| tooltip_dismissed.set(false),
            onkeydown: move |event| {
                if square && expanded != Some(true) && !tooltip_dismissed() && owns_key(&event) && event.key() == Key::Escape {
                    event.stop_propagation();
                    event.prevent_default();
                    tooltip_dismissed.set(true);
                }
            },
            ..sizing,
            if let Some(glyph) = leading { Icon { glyph } }
            if !square {
                span { class: "ui-btn-text",
                    if busy {
                        span { class: "ui-btn-reserve", aria_hidden: "true", "{label}" }
                    }
                    span { "{name}" }
                }
                if expanded.is_some() { Icon { glyph: Glyph::ChevronDown } }
            }
        }
    }
}

// Measure before the owner can change the label or replace an icon. The CSS
// max-inline-size still allows the button to shrink when the viewport changes.
fn button_width(_event: &MouseEvent) -> Option<String> {
    #[cfg(target_arch = "wasm32")]
    {
        use dioxus::web::WebEventExt;
        use wasm_bindgen::JsCast;
        let target = _event
            .try_as_web_event()?
            .target()?
            .dyn_into::<web_sys::Element>()
            .ok()?;
        let button = target.closest("button").ok()??;
        let width = button.get_bounding_client_rect().width();
        Some(format!("{width}px"))
    }
    #[cfg(not(target_arch = "wasm32"))]
    None
}

/// A controlled two-state filter. The selected mark and the pressed state change together.
#[component]
pub fn Toggle(
    label: String,
    pressed: bool,
    on_toggle: EventHandler<bool>,
    #[props(default)] size: ControlSize,
    #[props(default)] disabled: bool,
    described_by: Option<String>,
) -> Element {
    rsx! {
        Button {
            label, pressed, size, disabled, described_by,
            on_press: move |_| on_toggle.call(!pressed),
        }
    }
}

/// A stable, unique ID within a select, combobox or tablist and its display text.
/// Use HTML ID-safe keys that do not depend on order or translation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Choice {
    /// Value emitted to the owner.
    pub id: String,
    /// Visible, accessible name.
    pub label: String,
    /// Disabled entries stay visible and are skipped by keyboard navigation.
    pub disabled: bool,
}

impl Choice {
    /// Construct an enabled choice.
    pub fn new(id: impl Into<String>, label: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            disabled: false,
        }
    }
}

fn owns_key(event: &KeyboardEvent) -> bool {
    event.default_action_enabled() && !event.is_composing() && event.modifiers().is_empty()
}

/// Walk only the enabled IDs. A removed highlight starts a new traversal.
fn step<'a>(enabled: &[&'a str], from: Option<&str>, forward: bool) -> Option<&'a str> {
    let current = enabled.iter().position(|id| Some(*id) == from);
    match (current, forward) {
        (Some(index), true) => enabled.get(index + 1).or_else(|| enabled.first()),
        (Some(index), false) if index > 0 => enabled.get(index - 1),
        (_, true) => enabled.first(),
        (_, false) => enabled.last(),
    }
    .copied()
}

#[cfg(target_arch = "wasm32")]
fn element(id: &str) -> Option<web_sys::Element> {
    web_sys::window()?.document()?.get_element_by_id(id)
}

pub(crate) fn focus(_id: &str) {
    #[cfg(target_arch = "wasm32")]
    {
        use wasm_bindgen::JsCast;
        if let Some(target) = element(_id).and_then(|el| el.dyn_into::<web_sys::HtmlElement>().ok())
        {
            // A disabled or detached target may no longer be able to receive focus.
            let _ = target.focus();
        }
    }
}

pub(crate) const CSS: &str = r#"
.ui-btn, .ui-field {
    --control-height:var(--size-md);
    --control-padding:calc(var(--space-3) + var(--space-half));
}
:is(.ui-btn,.ui-field)[data-size=sm] { --control-height:var(--size-sm); --control-padding:var(--space-3) }
:is(.ui-btn,.ui-field)[data-size=lg] { --control-height:var(--size-lg); --control-padding:var(--space-4) }
.ui-btn, .ui-tab, .ui-field label {
    font:var(--type-label); letter-spacing:var(--tracking-label);
}
.ui-btn {
    display:inline-flex; align-items:center; justify-content:center; gap:var(--space-2);
    min-block-size:var(--control-height); max-inline-size:100%; min-inline-size:var(--size-sm);
    padding:var(--space-1) var(--control-padding); position:relative; cursor:pointer;
    color:var(--text); background:var(--surface); border:var(--stroke-hairline) solid var(--edge);
    border-radius:var(--radius-control); overflow-wrap:anywhere; text-align:center;
}
.ui-btn-text { display:grid; min-inline-size:0 }
.ui-btn-text > span { grid-area:1 / 1 }
.ui-btn-reserve { visibility:hidden }
.ui-btn[data-square] { inline-size:var(--control-height); block-size:var(--control-height); padding:0; flex:none; anchor-scope:--ui-tip; anchor-name:--ui-tip }
.ui-btn[data-variant=quiet] { border-color:transparent; background:transparent }
.ui-btn:is(:hover,.ui-preview-hover > *):enabled { background:var(--raised) }
.ui-btn[data-variant=neutral]:is(:hover,.ui-preview-hover > *):enabled { border-color:var(--accent) }
.ui-btn:is(:active,.ui-preview-press > *):enabled { background:var(--selected) }
.ui-btn[data-variant=neutral]:is(:active,.ui-preview-press > *):enabled { border-color:var(--accent) }
.ui-btn[data-variant=primary]:enabled { color:var(--on-action); background:var(--action); border-color:var(--action-edge) }
.ui-btn[data-variant=primary]:is(:hover,.ui-preview-hover > *):enabled { background:var(--action-hover) }
.ui-btn[data-variant=primary]:is(:active,.ui-preview-press > *):enabled { background:var(--action-pressed) }
.ui-btn[data-variant=destructive]:enabled { background:var(--danger-soft); color:var(--danger); border-color:var(--danger) }
.ui-btn[data-variant=destructive]:is(:hover,.ui-preview-hover > *):enabled { box-shadow:inset 0 0 0 1px }
.ui-btn[data-variant=destructive]:is(:active,.ui-preview-press > *):enabled { box-shadow:inset 0 0 0 2px }
.ui-btn[aria-pressed=true]:enabled { color:var(--accent); background:var(--selected); border-color:var(--accent) }
.ui-btn[aria-busy=true] { cursor:progress }
/* The name is always on the button. Only generate a visual copy while the
   trigger is active, so loading CSS or changing themes cannot reveal hints. */
.ui-btn[data-square]:not(:where([data-tip-dismissed],[aria-expanded=true])):is(:hover,:focus-visible)::after {
    content:attr(aria-label); position:absolute; inset-block-start:calc(100% + var(--space-1h));
    z-index:var(--layer-popover); inline-size:max-content; max-inline-size:min(24ch, 50vw);
    padding:var(--space-1h) var(--space-2); background:var(--raised); color:var(--text);
    border:1px solid var(--edge); border-radius:var(--radius-control); box-shadow:var(--shadow-menu);
    font:var(--type-caption); letter-spacing:var(--tracking-caption); animation:ui-control-pop var(--motion-base) var(--ease-standard)
}
.ui-btn[data-square]:not([data-tip-dismissed],[aria-expanded=true]):hover::before {
    content:""; position:absolute; inset:100% 0 auto; block-size:var(--space-2)
}
@supports (position-area:bottom) and (anchor-scope:--ui-tip) {
    .ui-btn[data-square]:is(:hover,:focus-visible)::after {
        position:fixed; position-anchor:--ui-tip; inset:auto; position-area:bottom span-right;
        margin-block:var(--space-1h); position-try-fallbacks:flip-inline,flip-block,flip-inline flip-block }
}
.ui-combo-popup:not([hidden]) { animation:ui-control-pop var(--motion-base) var(--ease-standard) }
@keyframes ui-control-pop { from { opacity:0; transform:translateY(-4px) } }
.ui-field { display:flex; flex-direction:column; gap:var(--space-1h); min-inline-size:0; overflow-wrap:anywhere }
.ui-field :is(input,textarea,select) {
    inline-size:100%; min-inline-size:var(--ui-target); min-block-size:var(--control-height);
    padding:var(--space-1) var(--control-padding); border-radius:var(--radius-control);
    border:var(--stroke-hairline) solid var(--edge); color:var(--text); background:var(--canvas);
    font:var(--type-body); letter-spacing:var(--tracking-body);
}
.ui-field :is(input,select) {
    margin:0; block-size:max(var(--control-height), calc(1lh + var(--space-2) + 2 * var(--stroke-hairline)));
}
.ui-field select { -webkit-appearance:none; appearance:none; text-overflow:ellipsis }
.ui-field textarea { padding-block:var(--space-2); resize:vertical }
.ui-field :is(input,textarea)::placeholder { color:var(--muted); opacity:1 }
.ui-field :is(input,textarea,select):hover { border-color:var(--accent) }
.ui-field :is(input,textarea,select)[aria-invalid=true] { border-color:var(--danger) }
.ui-field-help, .ui-field-error {
    font:var(--type-caption); letter-spacing:var(--tracking-caption); color:var(--muted);
}
.ui-field-error { color:var(--danger) }
.ui-input-row { display:flex; gap:var(--space-2); align-items:center; min-inline-size:0 }
.ui-field-box { flex:1 1 auto; min-inline-size:0; position:relative; display:flex; align-items:center }
.ui-field-box > svg { position:absolute; pointer-events:none; color:var(--muted); inset-inline-start:var(--control-padding) }
.ui-field-box[data-leading] input { padding-inline-start:calc(var(--control-padding) + var(--icon-inline) + var(--space-2)) }
.ui-field-box[data-trailing] > svg { inset-inline:auto var(--control-padding) }
.ui-field-box[data-trailing] > :is(input,select) { padding-inline-end:calc(var(--control-padding) + var(--icon-inline) + var(--space-2)) }
.ui-field-unit { color:var(--muted); max-inline-size:40% }
.ui-combo-popup {
    position:absolute; inset-block-start:calc(100% + var(--space-1)); inset-inline:0;
    z-index:var(--layer-popover); max-block-size:min(320px, var(--room, 50dvh)); overflow:auto;
    padding:var(--space-1); background:var(--surface); color:var(--text);
    border:1px solid var(--edge); border-radius:var(--radius-panel); box-shadow:var(--shadow-menu);
}
.ui-combo-popup[data-above=true] { inset-block:auto calc(100% + var(--space-1)) }
.ui-combo-popup ul { padding:0; margin:0; list-style:none }
.ui-combo-popup li {
    display:flex; align-items:center; gap:var(--space-2); cursor:pointer; padding:var(--space-1) var(--space-3);
    min-block-size:var(--size-md); border-radius:var(--radius-control);
}
.ui-combo-popup li:hover { background:var(--raised) }
.ui-combo-popup li[aria-selected=true] { background:var(--selected); color:var(--accent) }
.ui-combo-popup li[data-active=true] { box-shadow:inset 0 0 0 var(--stroke-focus) var(--focus) }
.ui-combo-popup li[aria-disabled=true] { color:var(--muted); background:var(--canvas); cursor:default }
.ui-combo-message { padding:var(--space-2); display:flex; align-items:center; flex-wrap:wrap; gap:var(--space-2) }
.ui-control-grid { display:grid; grid-template-columns:repeat(auto-fit,minmax(min(100%,240px),1fr)); gap:var(--space-4); align-items:start }
.ui-preview-focus > .ui-btn { outline:var(--stroke-focus) solid var(--focus); outline-offset:var(--stroke-offset) }
.ui-control-samples .ui-field-box:has(.ui-combo-popup:not([hidden])) { display:grid; gap:var(--space-1); grid-template-columns:minmax(0,1fr) }
.ui-control-samples .ui-field-box[data-trailing] > svg { grid-area:1 / 1 }
.ui-control-samples .ui-combo-popup { position:static }

.ui-tabs { min-inline-size:0 }
.ui-tablist {
    display:flex; gap:var(--space-2); overflow-x:auto; padding:var(--space-1);
    border-block-end:1px solid var(--border); scroll-padding-inline:var(--space-1);
}
.ui-tab {
    color:var(--muted); background:transparent; min-block-size:var(--space-10);
    flex:none; padding:var(--space-1) var(--space-3); cursor:pointer;
    border:0; border-block-end:2px solid transparent;
}
.ui-tab:hover:enabled { background:var(--raised) }
.ui-tab:active:enabled { background:var(--selected) }
.ui-tab[aria-selected=true] { color:var(--accent); border-color:var(--accent) }
.ui-tabs [role=tabpanel] { margin-block-start:var(--space-4) }
.ui-btn:disabled, .ui-tab:disabled, .ui-field :is(input,textarea,select):disabled {
    color:var(--muted); background:var(--canvas); border:1px solid var(--border); opacity:1; cursor:default;
    -webkit-text-fill-color:currentColor;
}
@media (pointer:coarse) {
    .ui .ui-btn, .ui .ui-field { --control-height:var(--size-lg) }
    .ui .ui-combo-popup li, .ui .ui-tab, .ui .ui-btn { min-block-size:var(--size-lg); min-inline-size:var(--size-lg) }
}
@media (forced-colors:active) {
    .ui .ui-btn, .ui .ui-field :is(input,textarea,select) { border-color:ButtonText }
    .ui .ui-tab[aria-selected=true], .ui .ui-btn[aria-pressed=true] { border-color:Highlight }
    .ui-combo-popup li[data-active=true] { outline:2px solid Highlight; outline-offset:-2px }
}
"#;

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    fn render(root: fn() -> Element) -> String {
        let mut dom = VirtualDom::new(root);
        dom.rebuild_in_place();
        dioxus::ssr::render(&dom)
    }

    #[test]
    fn disabled_busy_and_pressed_are_distinguishable() {
        let html = render(|| {
            rsx! {
                Button { label: "Delete", icon_only: true, icon: Glyph::Trash, disabled: true, on_press: |_| {} }
                Button { label: "Save draft", pending: "Saving", on_press: |_| {} }
                Toggle { label: "Running", pressed: true, on_toggle: |_| {} }
            }
        });
        assert!(html.contains("aria-label=\"Delete\""));
        assert!(html.contains("disabled"));
        assert!(html.contains("aria-busy=\"true\""));
        assert!(html.contains("aria-disabled=\"true\""));
        assert!(html.contains("aria-pressed=\"true\""));
        assert!(html.contains("Saving"));
    }

    #[test]
    fn label_hint_and_correction_are_linked_to_the_native_field() {
        let html = render(|| {
            rsx! {
                TextField {
                    id: "name", label: "Group", value: "Lobby 3", required: true,
                    hint: "Use a unique name.", error: "Use lowercase letters.", on_edit: |_| {},
                }
            }
        });
        assert!(html.contains("for=\"name\""));
        assert!(html.contains("aria-describedby=\"name-hint name-error\""));
        assert!(html.contains("aria-invalid=\"true\""));
        assert!(html.contains("id=\"name-hint\""));
        assert!(html.contains("id=\"name-error\""));
        assert!(html.contains("value=\"Lobby 3\""));
        assert!(html.contains("required"));
    }

    #[test]
    fn flat_and_filterable_choices_share_the_field_and_chevron() {
        let html = render(|| {
            let choices = vec![Choice::new("one", "Lobby"), Choice::new("two", "Survival")];
            rsx! {
                Select { id: "target", label: "Transfer to", value: "two", options: choices.clone(),
                    error: "Select a running group.", required: true, on_select: |_| {} }
                ComboBox { id: "find", label: "Find a group", options: crate::ReadState::Ready(choices),
                    on_select: |_| {}, on_retry: |_| {} }
            }
        });
        assert_eq!(html.matches("data-trailing=\"true\"").count(), 2);
        assert_eq!(html.matches("data-size=\"md\"").count(), 2);
        let chevron = render(|| rsx! { Icon { glyph: Glyph::ChevronDown } });
        assert!(chevron.contains("aria-hidden=\"true\""));
        assert_eq!(html.matches(&chevron).count(), 2);
        assert!(html.contains("for=\"target\""));
        assert!(html.contains("<select id=\"target\""));
        assert!(html.contains("aria-describedby=\"target-error\""));
        assert!(html.contains("aria-invalid=\"true\""));
        assert!(html.contains("role=\"combobox\""));
        assert!(CSS.contains("appearance:none"));
        assert!(CSS.contains("[data-trailing] > :is(input,select)"));
    }

    #[test]
    fn composites_use_real_id_references_and_one_focus_stop() {
        let html = render(|| {
            let choices = vec![Choice::new("a", "Alpha"), Choice::new("b", "Beta")];
            rsx! {
                ComboBox {
                    id: "find", label: "Find", options: crate::ReadState::Ready(choices.clone()),
                    selected: choices[1].clone(), initially_open: true, on_select: |_| {}, on_retry: |_| {},
                }
                Tabs { id: "details", label: "Details", selected: "b", tabs: choices, on_select: |_| {}, "Beta" }
            }
        });
        for (attr, target) in [
            ("aria-activedescendant", "find-option-b"),
            ("aria-controls", "find-options"),
            ("aria-controls", "details-panel-b"),
            ("aria-labelledby", "details-tab-b"),
        ] {
            assert!(html.contains(&format!("{attr}=\"{target}\"")));
            assert!(html.contains(&format!("id=\"{target}\"")));
        }
        // One tab stop on the strip, one on the active panel.
        assert_eq!(html.matches("tabindex=\"0\"").count(), 2);
    }
}
