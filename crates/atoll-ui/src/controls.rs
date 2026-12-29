//! Native controls and keyboard composites. Values belong to the caller. A highlight or a
//! search query belongs to the mounted control and is never submitted as a selection.

use crate::{Glyph, Icon};
use dioxus::prelude::*;

pub(crate) mod checks;
mod choices;
mod fields;
mod number;
pub(crate) mod slider;
mod tabs;
mod tree;

pub use checks::*;
pub use choices::*;
pub use fields::*;
pub use number::*;
pub use slider::*;
pub use tabs::*;
pub use tree::*;

#[cfg(feature = "gallery")]
mod gallery;
#[cfg(feature = "gallery")]
pub use gallery::*;

/// Minimum control geometry. Actions stay on one line and targets expand for touch.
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
    /// Filled alternative action. Neutral remains its backwards-compatible spelling.
    Secondary,
    /// Low-emphasis action on a neutral surface.
    Quiet,
    /// Transparent toolbar action. Quiet has the same appearance.
    Ghost,
    /// Underlined action. Use `href` to navigate.
    Link,
    /// Raised face in a translucent frame for prominent play actions.
    Game,
    /// Consequential action after review.
    Destructive,
}

impl ButtonVariant {
    fn token(self) -> &'static str {
        match self {
            Self::Neutral => "neutral",
            Self::Primary => "primary",
            Self::Secondary => "secondary",
            Self::Quiet => "quiet",
            Self::Ghost => "ghost",
            Self::Link => "link",
            Self::Game => "game",
            Self::Destructive => "destructive",
        }
    }
}

/// Native action, disclosure or toggle. Set `href` for a navigation link.
/// Set `shell_link` for internal routes to use [`crate::ShellNavigation`] when
/// available. Modified clicks still follow the native link.
/// Pass a verb such as “Saving” in `pending`, or use `loading` for dots alone.
/// Both retain focus and block activation. For unavailable actions pass `disabled`
/// and use `described_by` to point to a visible explanation. A `submit` button
/// outside of its form, such as in the footer of a dialog, names that form.
#[component]
pub fn Button(
    label: String,
    #[props(default)] on_press: EventHandler<()>,
    #[props(default)] variant: ButtonVariant,
    #[props(default)] size: ControlSize,
    #[props(default)] disabled: bool,
    #[props(default)] icon_only: bool,
    #[props(default)] submit: bool,
    form: Option<String>,
    #[props(default)] loading: bool,
    #[props(default)] full_width: bool,
    href: Option<String>,
    #[props(default)] shell_link: bool,
    id: Option<String>,
    icon: Option<Glyph>,
    pending: Option<String>,
    pressed: Option<bool>,
    expanded: Option<bool>,
    controls: Option<String>,
    described_by: Option<String>,
) -> Element {
    let busy = loading || pending.is_some();
    let blocked = disabled || busy;
    let dots_only = loading && pending.is_none();
    let square = icon_only && icon.is_some();
    let full = full_width && !square;
    let mut tooltip_dismissed = use_signal(|| false);
    let mut activated_width = use_signal(|| None::<String>);
    // A namespaced property uses CSSOM under a strict CSP. Omit the
    // attribute entirely until a pending button has a measured width.
    let mut sizing = Vec::new();
    if pending.is_some()
        && !square
        && !full
        && let Some(width) = activated_width()
    {
        sizing.push(Attribute::new("inline-size", width, Some("style"), false));
    }
    let name = pending.as_deref().unwrap_or(&label);
    let accessible_name = if dots_only {
        Some(format!("{label} · Loading"))
    } else {
        square.then(|| name.to_owned())
    };
    let leading = if pending.is_some() {
        Some(Glyph::Clock)
    } else if pressed == Some(true) {
        Some(Glyph::Check)
    } else {
        icon
    };
    let content = rsx! {
        if let Some(glyph) = leading { Icon { glyph } }
        if !square {
            span { class: "ui-btn-text", title: "{name}",
                if pending.is_some() {
                    span { class: "ui-btn-reserve", aria_hidden: "true", "{label}" }
                }
                span { "{name}" }
            }
            if expanded.is_some() { Icon { glyph: Glyph::ChevronDown } }
        }
        if dots_only { span { class: "ui-btn-progress", aria_hidden: "true" } }
    };
    let game = variant == ButtonVariant::Game;
    let class = if game {
        "ui-btn ui-game-frame"
    } else {
        "ui-btn"
    };
    let face = if game {
        rsx! { span { class: "ui-game-face", {content} } }
    } else {
        content
    };
    let dismiss_tip = move |event: KeyboardEvent| {
        if square
            && expanded != Some(true)
            && !tooltip_dismissed()
            && owns_key(&event)
            && event.key() == Key::Escape
        {
            event.stop_propagation();
            event.prevent_default();
            tooltip_dismissed.set(true);
        }
    };
    let navigate = shell_link
        .then(try_consume_context::<crate::ShellNavigation>)
        .flatten();
    let destination = href.clone();
    let activate = move |event: MouseEvent| {
        if blocked {
            event.prevent_default();
            event.stop_propagation();
        } else {
            if !square && !full {
                activated_width.set(button_width(&event));
            }
            if shell_link
                && let Some(url) = &destination
                && !crate::shell::follow(event, url, navigate)
            {
                return;
            }
            on_press.call(());
        }
    };
    let dismissed = (square && tooltip_dismissed()).then_some("true");
    if let Some(url) = href {
        return rsx! {
            a {
                class, id, href: (!blocked).then_some(url),
                role: blocked.then_some("link"), tabindex: (busy && !disabled).then_some("0"),
                "data-size": size.token(), "data-variant": variant.token(),
                "data-square": square.then_some("true"), "data-full": full.then_some("true"),
                "data-tip-dismissed": dismissed, "data-loading": dots_only.then_some("true"),
                aria_label: accessible_name, aria_describedby: described_by,
                aria_busy: busy.then_some("true"), aria_disabled: blocked.then_some("true"),
                onclick: activate, onkeydown: dismiss_tip,
                onpointerenter: move |_| tooltip_dismissed.set(false),
                onfocus: move |_| tooltip_dismissed.set(false),
                ..sizing,
                {face}
            }
        };
    }
    rsx! {
        button {
            class,
            id,
            r#type: if submit && !busy { "submit" } else { "button" },
            form,
            "data-size": size.token(),
            "data-variant": variant.token(),
            "data-square": square.then_some("true"),
            "data-tip-dismissed": dismissed,
            "data-full": full.then_some("true"),
            "data-loading": dots_only.then_some("true"),
            disabled,
            aria_label: accessible_name,
            aria_pressed: pressed.map(|v| v.to_string()),
            aria_expanded: expanded.map(|v| v.to_string()),
            aria_controls: controls,
            aria_busy: busy.then_some("true"),
            aria_disabled: busy.then_some("true"),
            aria_describedby: described_by,
            onclick: activate,
            onpointerenter: move |_| tooltip_dismissed.set(false),
            onfocus: move |_| tooltip_dismissed.set(false),
            onkeydown: dismiss_tip,
            ..sizing,
            {face}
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
        let button = target.closest(".ui-btn").ok()??;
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

pub(crate) const BUTTON_CSS: &str = r#"
.ui-btn, .ui-field, .ui-tabs {
    --control-height:var(--size-md);
    --control-padding:calc(var(--space-3) + var(--space-half));
}
:is(.ui-btn,.ui-field,.ui-tabs)[data-size=sm] { --control-height:var(--size-sm); --control-padding:var(--space-3) }
:is(.ui-btn,.ui-field,.ui-tabs)[data-size=lg] { --control-height:var(--size-lg); --control-padding:var(--space-4) }
.ui-btn, .ui-tab, .ui-field > label, .ui-field-label, .ui-field-inline > label {
    font:var(--type-label);
    letter-spacing:var(--tracking-label); text-transform:none;
}
.ui-btn {font:600 .875rem/1.43 var(--font-body)}
.ui-tab {font:500 .9375rem/1.4667 var(--font-body)}
.ui-btn, .ui-game-face {
    display:inline-flex; align-items:center; justify-content:center; gap:var(--space-2);
    position:relative; padding:var(--space-1) var(--control-padding);
}
.ui-btn {
    min-block-size:var(--control-height); max-inline-size:100%; min-inline-size:var(--ui-target);
    cursor:pointer; color:var(--text); background:var(--raised);
    border:var(--stroke-hairline) solid var(--border); border-radius:var(--radius-control);
    white-space:nowrap; overflow-wrap:normal; text-align:center; text-decoration:none;
}
.ui-btn:not([data-square]) { min-inline-size:max(var(--ui-target), min(100%, 4.5rem)) }
/* The full name remains in the accessibility tree and the label's native tooltip. */
.ui-btn-text { display:grid; min-inline-size:0; grid-template-columns:minmax(0,1fr) }
.ui-btn-text > span { grid-area:1 / 1; white-space:nowrap; overflow:hidden; text-overflow:ellipsis }
.ui-btn-reserve { visibility:hidden }
.ui-btn[data-full] { inline-size:100% }
.ui-btn[data-square] {
    inline-size:var(--control-height); block-size:var(--control-height);
    padding:0; flex:none; anchor-scope:--ui-tip; anchor-name:--ui-tip;
}
.ui-btn:is([data-variant=quiet],[data-variant=ghost],[data-variant=link]) {
    border-color:transparent; background:transparent;
}
.ui-btn[data-variant=link] { color:var(--accent); text-decoration:underline; text-underline-offset:0.25em }
.ui-btn[data-variant=primary] { color:var(--on-action); background:var(--action); border-color:var(--action-edge) }
.ui-btn[data-variant=destructive] {
    background:var(--tag-red); border-color:var(--tag-red); color:var(--on-tag-red);
}
.ui-btn[aria-pressed=true] { color:var(--accent); background:var(--selected); border-color:var(--accent) }
.ui-btn:not(:disabled,[aria-disabled=true]):is(:hover,.ui-preview-hover > *) {
    border-color:var(--edge-strong,var(--text));
}
.ui-btn:is([data-variant=quiet],[data-variant=ghost],[data-variant=link]):not(:disabled,[aria-disabled=true]):is(:hover,.ui-preview-hover > *) {
    background:var(--raised);
}
/* A selected toggle keeps its accent ink and selected fill together on hover. */
.ui-btn[data-variant=primary]:not(:disabled,[aria-disabled=true],[aria-pressed=true]):is(:hover,.ui-preview-hover > *) { background:var(--action-hover) }
.ui-btn:not(:disabled,[aria-disabled=true],[data-variant=game]):is(:active,.ui-preview-press > *) {
    color:var(--accent); background:var(--selected); border-color:var(--accent);
}
.ui-btn[data-variant=primary]:not(:disabled,[aria-disabled=true]):is(:active,.ui-preview-press > *) {
    background:var(--action-pressed); color:var(--on-action); border-color:var(--action-edge);
}
.ui-btn[data-variant=destructive]:not(:disabled,[aria-disabled=true]):is(:active,.ui-preview-press > *) {
    color:var(--danger); background:var(--danger-soft); border-color:var(--danger);
}

/* Swap the frame's bottom space to the top without moving the hit target. */
.ui-btn.ui-game-frame {
    --game-depth:var(--space-1h);
    --game-height:calc(var(--control-height) + var(--space-4));
    min-block-size:var(--game-height); align-items:stretch; padding:0 0 var(--game-depth);
    background:var(--game-frame); border:var(--stroke-strong) solid var(--card-edge);
    transition:padding var(--motion-base) var(--ease-standard), border-color var(--motion-base) var(--ease-standard);
}
.ui-game-face {
    font:400 1.5rem/1 var(--font-display);
    flex:auto; color:light-dark(var(--on-action),var(--text)); background:var(--game-accent);
    border:var(--stroke-strong) solid var(--game-face-edge);
    text-shadow:var(--shadow-pixel-text);
}
.ui-game-frame[data-square] { inline-size:var(--game-height); block-size:var(--game-height) }
.ui-btn[data-square] .ui-game-face { padding:0 }
.ui-btn:not(:disabled,[aria-disabled=true]):is(:hover,.ui-preview-hover > *) .ui-game-face { border-color:currentColor }
.ui-game-frame:not(:disabled,[aria-disabled=true]):is(:active,.ui-preview-press > *) {
    padding-block:var(--game-depth) 0;
}
"#;

pub(crate) const CSS: &str = r#"
.ui-btn[aria-busy=true] { cursor:progress }
.ui-btn[data-loading] :is(.ui-icon,.ui-btn-text) { visibility:hidden }
.ui-btn-progress { position:absolute; inset:0; margin:auto }
.ui-btn[aria-busy=true]:not([data-loading]) .ui-icon:first-child path { visibility:hidden }
.ui-btn-progress, .ui-btn[aria-busy=true]:not([data-loading]) .ui-icon:first-child {
    inline-size:16px; block-size:16px;
    background:linear-gradient(currentColor 0 0) 0 50% / 4px 4px no-repeat,
        linear-gradient(currentColor 0 0) 50% 50% / 4px 4px no-repeat,
        linear-gradient(currentColor 0 0) 100% 50% / 4px 4px no-repeat;
    animation:ui-progress-dots 900ms steps(3,end) infinite;
}
@keyframes ui-progress-dots {
    0% { clip-path:inset(0 12px 0 0) }
    100% { clip-path:inset(0 -6px 0 0) }
}
/* The name is always on the button. Only generate a visual copy while the
   trigger is active, so loading CSS or changing themes cannot reveal hints. */
.ui-btn[data-square]:not(:where([data-tip-dismissed],[aria-expanded=true])):is(:hover,:focus-visible)::after {
    content:attr(aria-label); position:absolute; inset-block-start:calc(100% + var(--space-1h));
    z-index:var(--layer-popover); inline-size:max-content; max-inline-size:min(24ch, 50vw);
    padding:var(--space-1h) var(--space-2); background:var(--raised); color:var(--text);
    border:var(--stroke-hairline) solid var(--edge); border-radius:var(--radius-sm); text-transform:none;
    white-space:normal; overflow-wrap:anywhere; font:var(--type-body); letter-spacing:var(--tracking-body);
    animation:ui-control-pop var(--motion-base) var(--ease-standard)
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
.ui-field {
    --field-extra:0px;
    display:flex; flex-direction:column; gap:var(--space-1h); min-inline-size:0; overflow-wrap:anywhere;
}
.ui-field-inline { display:flex; gap:var(--space-2); align-items:center }
.ui-field-inline > label { cursor:pointer }
.ui-field-inline:has(:disabled) > label { color:var(--muted); cursor:default }
.ui-field :where(input:not([type=checkbox],[type=radio],[type=range]),textarea,select),
.ui-text-area[data-mirror]::after {
    inline-size:100%; min-inline-size:var(--ui-target); min-block-size:var(--control-height);
    padding:calc(var(--space-1) - var(--field-extra)) calc(var(--control-padding) - var(--field-extra)); border-radius:var(--radius-control);
    border:var(--stroke-hairline) solid var(--edge); color:var(--text); background:var(--canvas);
    font:var(--type-body); letter-spacing:var(--tracking-body);
    transition:border-color var(--motion-base) var(--ease-standard);
}
.ui-field-box > :is(input,select) {
    margin:0; block-size:max(var(--control-height), calc(1lh + var(--space-2) + 2 * var(--stroke-hairline)));
}
.ui-field select { -webkit-appearance:none; appearance:none; text-overflow:ellipsis }
.ui-input-row:has(.ui-btn) input[type=search]::-webkit-search-cancel-button,
.ui-number input::-webkit-inner-spin-button, .ui-number input::-webkit-outer-spin-button { appearance:none }
.ui-number input { appearance:textfield; font-variant-numeric:tabular-nums }
.ui-number { flex-wrap:wrap }
.ui-number .ui-field-box { flex:1 1 4em; min-inline-size:var(--ui-target) }
.ui-number .ui-field-unit { overflow-wrap:anywhere }
/* Keep the input still when its pointer controls appear. Native keyboard
   stepping stays on the input, even on devices without hover. */
.ui-number:not(:hover, :focus-within) > .ui-btn { visibility:hidden }
@media (hover:none), (pointer:coarse) {
  .ui-number > .ui-btn { display:none }
}
.ui-text-area { flex:1; display:grid; grid-template-columns:minmax(0,1fr) }
.ui-text-area textarea, .ui-text-area[data-mirror]::after {
    grid-area:1 / 1; padding-block:calc(var(--space-2) - var(--field-extra)); white-space:pre-wrap; overflow-wrap:anywhere;
}
.ui-text-area textarea { resize:vertical; margin:0 }
.ui-text-area[data-mirror] textarea { resize:none }
/* Match line wrapping without layout reads. A space preserves a trailing newline. */
.ui-text-area[data-mirror]::after { content:attr(data-mirror) " "; visibility:hidden }
.ui-field :is(input,textarea)::placeholder { color:var(--muted); opacity:1 }
.ui-field :where(input:not([type=checkbox],[type=radio],[type=range]),textarea,select):enabled:is(:hover,.ui-preview-hover *) {
    border-color:var(--edge-strong,var(--text));
}
.ui-field :where(input:not([type=checkbox],[type=radio],[type=range]),textarea,select):enabled:is(:focus,:active,.ui-preview-focus *,.ui-preview-press *) {
    --field-extra:calc(var(--stroke-strong,2px) - var(--stroke-hairline));
    border-color:var(--focus); border-width:var(--stroke-strong,2px);
}
.ui .ui-field :is(input,textarea,select)[aria-invalid=true] { border-color:var(--danger) }
.ui-field-help, .ui-field-error, .ui-field-count {
    font:var(--type-body); letter-spacing:var(--tracking-body); color:var(--muted);
}
.ui-field-count { text-align:end; font-variant-numeric:tabular-nums }
.ui-field-error { color:var(--danger) }
.ui-input-row { display:flex; gap:var(--space-2); align-items:center; min-inline-size:0 }
/* Reserve the reveal action's full width. Only the input yields in a narrow field. */
.ui-input-row:has(> .ui-btn:not([data-square])) {
    display:grid; grid-template-columns:minmax(0,1fr) max-content; grid-auto-flow:column; grid-auto-columns:max-content;
}
.ui-input-row > .ui-btn:not([data-square]) { min-inline-size:max-content }
/* A unit in a password row must not create another max-content column. */
.ui-input-row:has(> .ui-btn:not([data-square])) > .ui-field-unit {
    grid-row:2; grid-column:1 / -1; max-inline-size:100%;
}
.ui-field-box { flex:1 1 auto; min-inline-size:0; position:relative; display:flex; align-items:center }
.ui-field-box > svg { position:absolute; pointer-events:none; color:var(--muted); inset-inline-start:var(--control-padding) }
.ui-field-box[data-leading] input { padding-inline-start:calc(var(--control-padding) + var(--icon-inline) + var(--space-2) - var(--field-extra)) }
.ui-field-box[data-trailing] > svg { inset-inline:auto var(--control-padding) }
.ui-field-box[data-trailing] > :is(input,select) { padding-inline-end:calc(var(--control-padding) + var(--icon-inline) + var(--space-2) - var(--field-extra)) }
.ui-field-unit { color:var(--muted); max-inline-size:40% }
.ui-combo-popup {
    position:absolute; inset-block-start:calc(100% + var(--space-1)); inset-inline:0;
    z-index:var(--layer-popover); max-block-size:min(320px, var(--room, 50dvh)); overflow:auto;
    padding:var(--space-1); background:var(--surface); color:var(--text);
    border:var(--stroke-strong) solid var(--edge); border-radius:var(--radius-panel);
}
.ui-combo-popup[data-above=true] { inset-block:auto calc(100% + var(--space-1)) }
.ui-combo-popup ul { padding:0; margin:0; list-style:none }
.ui-combo-popup li {
    display:flex; align-items:center; gap:var(--space-2); cursor:pointer; padding:var(--space-1) var(--space-3);
    min-block-size:var(--size-md); border-radius:var(--radius-control); scroll-margin-block:var(--space-1);
}
.ui-combo-popup li:hover { background:var(--raised) }
.ui-combo-popup li[aria-selected=true] { background:var(--selected); color:var(--accent) }
.ui-combo-popup li[data-active=true] { position:relative; outline:var(--stroke-focus) solid var(--focus); outline-offset:var(--stroke-offset) }
.ui-combo-popup li[aria-disabled=true] { color:var(--muted); background:var(--canvas); cursor:default }
.ui-combo-message { padding:var(--space-2); display:flex; align-items:center; flex-wrap:wrap; gap:var(--space-2) }
.ui-control-grid { display:grid; grid-template-columns:repeat(auto-fit,minmax(min(100%,240px),1fr)); gap:var(--space-4); align-items:start }
.ui-control-columns { gap:var(--space-6); border-block-start:var(--stroke-hairline) solid var(--border); padding-block:var(--space-4) }
.ui-control-columns h4, .ui-action-line > strong { color:var(--muted); font:var(--type-code) }
.ui-action-line > strong { flex:0 0 6rem }
.ui-control-samples h3:not(:first-child) { margin-block-start:var(--space-4) }
.ui-preview-focus > .ui-btn, .ui-preview-focus :is(.ui-field-box > input,textarea,select,.ui-tab[aria-selected=true]) {
    outline:var(--stroke-focus) solid var(--focus); outline-offset:var(--stroke-offset);
}
.ui-control-samples .ui-field-box:has(.ui-combo-popup:not([hidden])) { display:grid; gap:var(--space-1); grid-template-columns:minmax(0,1fr) }
.ui-control-samples .ui-field-box[data-trailing] > svg { grid-area:1 / 1 }
.ui-control-samples .ui-combo-popup { position:static }

.ui-tabs { min-inline-size:0 }
.ui-tablist {
    display:flex; gap:var(--space-1); overflow-x:auto; position:relative; padding:var(--space-1);
    scroll-padding-inline:var(--space-1);
}
.ui-tab {
    --tab-depth:var(--space-1h);
    position:relative; isolation:isolate; flex:none; cursor:pointer; white-space:nowrap; min-inline-size:max-content;
    min-block-size:calc(var(--control-height) + var(--space-3));
    color:var(--text); background:var(--surface);
    padding:var(--space-1) var(--control-padding) calc(var(--space-1) + var(--tab-depth));
    border:var(--stroke-strong) solid var(--card-edge); border-radius:var(--radius-control);
}
.ui-tab::before {
    content:""; position:absolute; inset:0 0 var(--tab-depth); z-index:-1;
    border:var(--stroke-strong,2px) solid var(--edge);
    background:var(--card,var(--raised));
}
.ui-tab:enabled:is(:hover,.ui-preview-hover *)::before { border-color:var(--edge-strong,var(--text)) }
.ui-tab:enabled:is(:active,.ui-preview-press *), .ui-tab[aria-selected=true] {
    padding-block:calc(var(--space-1) + var(--tab-depth)) var(--space-1);
    border-color:transparent; background:var(--canvas);
}
.ui-tab:enabled:is(:active,.ui-preview-press *)::before, .ui-tab[aria-selected=true]::before {
    inset:var(--tab-depth) 0 0; background:var(--surface); border-color:var(--card-edge,var(--border));
}
.ui-tab[aria-selected=true]::after {
    content:""; position:absolute; inset-inline:30%; inset-block-end:0;
    block-size:var(--stroke-strong,2px); background:currentColor;
}
.ui-tabs [role=tabpanel] { margin-block-start:var(--space-2) }
.ui-tab:disabled::before { background:var(--canvas); border-color:var(--border) }
.ui-btn:is(:disabled,[aria-disabled=true]:not([aria-busy=true])), .ui-btn:disabled .ui-game-face,
.ui-btn[aria-disabled=true]:not([aria-busy=true]) .ui-game-face, .ui-tab:disabled,
.ui-field :where(input:not([type=checkbox],[type=radio],[type=range]),textarea,select):disabled {
    color:var(--muted); background:var(--canvas); border-color:var(--border); opacity:1; cursor:default;
    text-shadow:none; -webkit-text-fill-color:currentColor;
}
@media (pointer:coarse) {
    .ui :is(.ui-btn,.ui-field,.ui-tabs) { --control-height:var(--size-lg) }
    .ui .ui-combo-popup li { min-block-size:var(--size-lg); min-inline-size:var(--size-lg) }
}
@media (forced-colors:active) {
    .ui .ui-btn, .ui .ui-game-face, .ui .ui-field :is(input,textarea,select) { border-color:ButtonText }
    .ui .ui-tab[aria-selected=true], .ui .ui-btn[aria-pressed=true] { border-color:Highlight }
    .ui-tab[aria-selected=true]::after { background:Highlight; forced-color-adjust:none }
    .ui-combo-popup li[data-active=true] { outline-color:Highlight }
    .ui-btn[aria-busy=true] .ui-icon:first-child path { visibility:visible }
    .ui-btn-progress { forced-color-adjust:none; color:ButtonText }
}
"#;

#[cfg(all(test, not(target_arch = "wasm32")))]
fn render(root: fn() -> Element) -> String {
    let mut dom = VirtualDom::new(root);
    dom.rebuild_in_place();
    dioxus::ssr::render(&dom)
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    #[test]
    fn primary_toggles_keep_the_selected_palette_on_hover() {
        let html = render(|| {
            rsx! { Button { label: "Follow", variant: ButtonVariant::Primary, pressed: true } }
        });
        assert!(html.contains("aria-pressed=\"true\""));
        assert!(BUTTON_CSS.contains(
            ".ui-btn[aria-pressed=true] { color:var(--accent); background:var(--selected)"
        ));
        let hover = BUTTON_CSS
            .split_once("background:var(--action-hover)")
            .unwrap()
            .0;
        assert!(
            hover
                .rsplit_once('}')
                .unwrap()
                .1
                .contains("[aria-pressed=true]")
        );
    }

    #[test]
    fn game_face_sits_inside_the_pressable_frame_and_loading_keeps_its_label() {
        let html = render(|| {
            rsx! {
                div { class: "ui-preview-press",
                    Button { label: "Launch", variant: ButtonVariant::Game, size: ControlSize::Large,
                        icon: Glyph::Play, full_width: true, on_press: |_| {} }
                }
                Button { label: "Deploy", variant: ButtonVariant::Game, submit: true, loading: true, on_press: |_| {} }
            }
        });
        assert_eq!(html.matches("class=\"ui-btn ui-game-frame\"").count(), 2);
        assert_eq!(html.matches("class=\"ui-game-face\"").count(), 2);
        assert!(html.contains("data-variant=\"game\""));
        assert!(html.contains("data-size=\"lg\""));
        assert!(html.contains("data-full=\"true\""));
        assert!(html.contains("aria-label=\"Deploy · Loading\""));
        assert!(html.contains("aria-busy=\"true\" aria-disabled=\"true\""));
        assert!(html.contains("class=\"ui-btn-progress\""));
        assert!(html.contains(">Deploy</span>"));
        assert!(!html.contains("type=\"submit\""));
        for cue in [
            ".ui-game-frame:not(:disabled,[aria-disabled=true]):is(:active,.ui-preview-press > *)",
            "padding-block:var(--game-depth) 0",
            "var(--game-frame)",
            "var(--game-face-edge)",
            "var(--shadow-pixel-text)",
        ] {
            assert!(BUTTON_CSS.contains(cue), "{cue}");
        }
    }

    #[test]
    fn links_follow_native_navigation_only_when_available() {
        let html = render(|| {
            rsx! {
                Button { label: "Maps", variant: ButtonVariant::Secondary, href: "#maps" }
                Button { label: "Server", variant: ButtonVariant::Ghost, href: "#server", disabled: true }
                Button { label: "Logs", icon: Glyph::Files, icon_only: true, href: "#logs", loading: true }
                Button { label: "Retry", variant: ButtonVariant::Link, on_press: |_| {} }
            }
        });
        assert_eq!(html.matches("<a ").count(), 3);
        assert_eq!(html.matches(" href=").count(), 1);
        assert!(html.contains("href=\"#maps\""));
        assert_eq!(html.matches("role=\"link\"").count(), 2);
        assert_eq!(html.matches("aria-disabled=\"true\"").count(), 2);
        assert!(html.contains("aria-label=\"Logs · Loading\""));
        assert!(html.contains("data-variant=\"link\""));
        assert_eq!(html.matches("<button ").count(), 1);
    }

    #[test]
    fn a_required_combo_keeps_hint_and_error_connected_while_loading() {
        let html = render(|| {
            rsx! {
                ComboBox { id: "active-map", label: "Map", required: true,
                    selected: Choice::new("pier", "Pier"), options: crate::ReadState::Loading,
                    hint: "Choose a map.", error: "Choose an available map.",
                    on_select: |_| {}, on_retry: |_| {} }
            }
        });
        for cue in [
            "for=\"active-map\"",
            "value=\"Pier\"",
            "required=true",
            "readonly=true",
            "aria-busy=\"true\"",
            "aria-invalid=\"true\"",
            "aria-expanded=\"false\"",
            "aria-describedby=\"active-map-hint active-map-error\"",
            "role=\"status\"",
        ] {
            assert!(html.contains(cue), "{cue}");
        }
        assert!(!html.contains("aria-activedescendant"));
    }

    #[test]
    fn specialized_text_inputs_name_their_actions_and_keep_secrets_out_of_html() {
        let html = render(|| {
            rsx! {
                SearchField { id: "find-map", label: "Map", value: "Harbor", hint: "Filter maps.", on_edit: |_| {} }
                PasswordField { id: "code", label: "Access key", value: "private-draft",
                    required: true, autocomplete: "current-password", error: "Try again.", on_edit: |_| {} }
            }
        });
        assert!(html.contains("type=\"search\""));
        assert!(html.contains("aria-label=\"Clear Map\""));
        assert!(html.contains("aria-describedby=\"find-map-hint\""));
        assert!(html.contains("for=\"code\""));
        assert!(html.contains("type=\"password\""));
        assert!(html.contains("autocomplete=\"current-password\""));
        assert!(html.contains("aria-controls=\"code\""));
        assert!(html.contains("aria-describedby=\"code-error\""));
        assert!(html.contains("aria-invalid=\"true\""));
        assert!(html.contains(">Show</span>"));
        assert!(!html.contains("private-draft"));
    }

    #[test]
    fn narrow_fields_reserve_the_reveal_action_and_long_labels_keep_their_full_name() {
        let html = render(|| {
            rsx! {
                PasswordField { id: "key", label: "Access key", value: "", on_edit: |_| {} }
                Button { label: "Open all network settings", href: "#settings" }
                Button { label: "Apply", pending: "Applying the selected changes" }
            }
        });
        for label in [
            "Show",
            "Open all network settings",
            "Applying the selected changes",
        ] {
            assert!(html.contains(&format!(r#"class="ui-btn-text" title="{label}""#)));
            assert!(html.contains(&format!(">{label}</span>")));
        }
        for cue in [
            "grid-template-columns:minmax(0,1fr) max-content",
            ".ui-input-row > .ui-btn:not([data-square]) { min-inline-size:max-content }",
        ] {
            assert!(CSS.contains(cue), "{cue}");
        }
        assert!(BUTTON_CSS.contains("white-space:nowrap; overflow:hidden; text-overflow:ellipsis"));
    }

    #[test]
    fn a_long_unit_cannot_crowd_the_password_input_or_its_actions() {
        let html = render(|| {
            rsx! {
                TextField { id: "token", label: "Token", kind: TextKind::Password, value: "",
                    revealable: true, unit: "Characters remaining before the limit", on_edit: |_| {} }
            }
        });
        assert!(html.contains("class=\"ui-input-row\""));
        assert!(html.contains("class=\"ui-field-unit\" id=\"token-unit\""));
        assert!(html.contains("aria-describedby=\"token-unit\""));
        assert!(html.contains(">Show</span>"));
        assert!(CSS.contains("grid-row:2; grid-column:1 / -1; max-inline-size:100%"));
    }

    #[test]
    fn textarea_mirrors_wrapping_and_counts_the_same_units_as_maxlength() {
        let html = render(|| {
            rsx! {
                TextArea { id: "notes", label: "Notes", value: "🌊\n", max_length: 12, rows: 2,
                    hint: "Include the map name.", error: "Add a name.", on_edit: |_| {} }
                TextArea { id: "plain", label: "Draft", value: "", counter: false, autosize: false, on_edit: |_| {} }
            }
        });
        assert!(html.contains("for=\"notes\""));
        assert!(html.contains("rows=\"2\""));
        assert!(html.contains("maxlength=\"12\""));
        assert!(html.contains("aria-describedby=\"notes-hint notes-error notes-count\""));
        assert_eq!(html.matches("data-mirror=").count(), 1);
        assert!(html.contains("id=\"notes-count\">3 / 12 characters"));
        assert!(!html.contains("plain-count"));
    }

    #[test]
    fn number_draft_has_named_steppers_and_the_lower_limit_disables_only_decrement() {
        let html = render(|| {
            rsx! {
                NumberField { id: "limit", label: "Limit", value: "4", min: 4, max: 32, step: 4, unit: "players",
                    required: true, hint: "Multiple of four.", error: "Choose a larger group.", on_edit: |_| {} }
            }
        });
        for cue in [
            "for=\"limit\"",
            "type=\"number\"",
            "step=\"4\"",
            "aria-valuenow=\"4\"",
            "aria-label=\"Decrease Limit\"",
            "aria-label=\"Increase Limit\"",
            "aria-invalid=\"true\"",
            "aria-describedby=\"limit-hint limit-error limit-unit\"",
        ] {
            assert!(html.contains(cue), "{cue}");
        }
        assert_eq!(html.matches("disabled=true").count(), 1);
        assert_eq!(html.matches("aria-controls=\"limit\"").count(), 2);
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
    fn combobox_announces_one_match_in_the_singular() {
        let html = render(|| {
            rsx! {
                ComboBox {
                    id: "find", label: "Find", options: crate::ReadState::Ready(vec![Choice::new("one", "Lobby")]),
                    initially_open: true, on_select: |_| {}, on_retry: |_| {},
                }
            }
        });
        assert!(html.contains(r#"role="status">1 result</span>"#));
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
