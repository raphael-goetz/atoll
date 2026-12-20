use dioxus::prelude::*;

use crate::{Button, ButtonVariant, Glyph};

/// Whole Studio palette. Can also be scoped to an individual preview.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Theme {
    /// Default, including before a preference has been set.
    #[default]
    Dark,
    /// Explicit light palette.
    Light,
}

impl Theme {
    /// Value of the root `data-theme` attribute.
    pub fn name(self) -> &'static str {
        match self {
            Self::Dark => "dark",
            Self::Light => "light",
        }
    }

    /// The other palette.
    pub fn alternate(self) -> Self {
        match self {
            Self::Dark => Self::Light,
            Self::Light => Self::Dark,
        }
    }

    /// Call before mounting the browser app. Blocked storage falls back to dark.
    #[cfg(target_arch = "wasm32")]
    pub fn restore() -> Self {
        let saved = web_sys::window()
            .and_then(|w| w.local_storage().ok().flatten())
            .and_then(|storage| storage.get_item("atoll.theme").ok().flatten());
        let theme = if saved.as_deref() == Some("light") {
            Self::Light
        } else {
            Self::Dark
        };
        theme.apply();
        theme
    }

    /// Apply and save an explicit choice. The in-memory choice still works with
    /// storage disabled. Update the owner's theme signal to match.
    #[cfg(target_arch = "wasm32")]
    pub fn choose(self) -> Result<(), wasm_bindgen::JsValue> {
        self.apply();
        if let Some(storage) = web_sys::window()
            .map(|w| w.local_storage())
            .transpose()?
            .flatten()
        {
            storage.set_item("atoll.theme", self.name())?;
        }
        Ok(())
    }

    #[cfg(target_arch = "wasm32")]
    fn apply(self) {
        if let Some(root) = web_sys::window()
            .and_then(|w| w.document())
            .and_then(|d| d.document_element())
        {
            let _ = root.set_attribute("data-theme", self.name());
        }
    }
}

/// Explicit user choice. Set the owner's theme to the emitted value and use
/// `Theme::choose` in the browser to persist it.
#[component]
pub fn ThemeToggle(theme: Theme, on_change: EventHandler<Theme>) -> Element {
    let next = theme.alternate();
    let (label, icon) = match next {
        Theme::Dark => ("Dark mode", Glyph::Moon),
        Theme::Light => ("Light mode", Glyph::Sun),
    };
    rsx! {
        Button { label, icon, variant: ButtonVariant::Quiet, on_press: move |_| on_change.call(next) }
    }
}

/// Mount once at the Dioxus root. A server or static host can supply the same
/// `data-theme` on the document element before first paint.
#[component]
pub fn UiRoot(#[props(default)] theme: Theme, children: Element) -> Element {
    let sheet = use_hook(crate::stylesheet);
    // Keep the viewport, including native scrollbars, on the owner's theme.
    // Applying a prop does not save it as an explicit user preference.
    #[cfg(target_arch = "wasm32")]
    use_effect(use_reactive((&theme,), |(theme,)| theme.apply()));
    rsx! {
        style { dangerous_inner_html: sheet }
        div { class: "ui", "data-theme": theme.name(), {children} }
    }
}

pub(crate) const CSS: &str = r#"
:root, [data-theme="dark"] { --ui-brand: var(--action) }
[data-theme="light"] { --ui-brand: var(--accent) }
body.ui, body:has(.ui) { margin: 0; background: var(--canvas) }
.ui, .ui *, .ui *::before, .ui *::after { box-sizing: border-box }
/* A grid or flex item must not inherit its minimum from a table, SVG or
   unbroken label. Zero specificity keeps explicit control target sizes. */
:where(.ui, .ui *) { min-inline-size: 0 }
.ui { max-inline-size: 100% }
.ui { --ui-target: var(--size-sm); color: var(--text); background: var(--canvas);
  font: var(--type-body); letter-spacing: var(--tracking-body); overflow-wrap: anywhere;
  -webkit-font-smoothing: antialiased }
.ui :where(h1,h2,h3,h4,p,figure,pre,dl,dd) { margin: 0 }
.ui :where(h1) { font: var(--type-title); letter-spacing: var(--tracking-title) }
.ui :where(h2) { font: var(--type-heading); letter-spacing: var(--tracking-heading) }
.ui :where(h3,h4) { font: var(--type-subhead); letter-spacing: var(--tracking-subhead) }
.ui :where(strong,summary,button) { font: var(--type-label); letter-spacing: var(--tracking-label) }
.ui :where(code,pre) { font: var(--type-code); letter-spacing: var(--tracking-code) }
.ui :where(table,time,code,pre,output) { font-variant-numeric: tabular-nums }
.ui :where(a) { color: var(--accent); text-decoration: underline; text-underline-offset: 3px; display: inline-flex; align-items: center }
.ui :where(button,select,summary) { cursor: pointer }
.ui :where(button) { background: transparent; padding: 0; border: 0; border-radius: var(--radius-control) }
.ui :where(button,input,textarea,select) { color: inherit; color-scheme: inherit; max-inline-size: 100%; overflow-wrap: anywhere }
.ui :where(input,textarea,select) { font: var(--type-body); letter-spacing: var(--tracking-body) }
.ui :where(input,textarea)::placeholder { color: var(--muted); opacity: 1 }
.ui :where(a,button,summary,select,textarea,input:not([type=hidden]),[role=option]) {
  min-inline-size: var(--ui-target); min-block-size: var(--ui-target);
  transition-property: background-color, border-color, color; transition-duration: var(--motion-fast);
  transition-timing-function: var(--ease-exit) }
.ui :where(a,button,summary,select,textarea,input,[role=option]):is(:hover,:active,:focus-visible) {
  transition-timing-function: var(--ease-standard) }
.ui :disabled { cursor: default }
.ui :where([hidden]) { display: none !important }
.ui :focus-visible { outline: var(--stroke-focus) solid var(--focus); outline-offset: var(--stroke-offset) }
.ui :where([tabindex],a,button,input,textarea,select,summary) { scroll-margin-block: calc(var(--layout-bar) + var(--space-2)) var(--space-2) }
.ui ::selection { background: var(--selected); color: var(--accent) }
.ui-sr-only,.ui .ui-skip:not(:focus) { position: absolute; clip-path: inset(50%); inline-size: 1px; block-size: 1px; overflow: hidden; white-space: nowrap }
.ui-stack { display: flex; flex-direction: column; gap: var(--space-4); min-inline-size: 0 }
.ui-row { display: flex; align-items: center; flex-wrap: wrap; gap: var(--space-2); min-inline-size: 0 }
.ui-row > *, .ui-stack > *, .ui-grid > * { max-inline-size: 100% }
.ui-caption, .ui kbd { font: var(--type-caption); letter-spacing: var(--tracking-caption); color: var(--muted); font-variant-numeric: tabular-nums }
.ui kbd { border: 1px solid var(--border); padding: var(--space-half) var(--space-1h); border-radius: var(--radius-sm); background: var(--raised); color: var(--text) }
.ui-eyebrow { font: var(--type-eyebrow); letter-spacing: var(--tracking-eyebrow); color: var(--muted); text-transform: uppercase }
.ui-mark { color: var(--ui-brand) }
.ui-mark,.ui-icon { flex: none; vertical-align: middle }
.ui-icon[data-directional=true]:dir(rtl) { transform: scaleX(-1) }
@media (pointer: coarse) {
  .ui { --ui-target: var(--size-lg) }
  .ui :where(a,button,summary,select,textarea,input:not([type=hidden]),[role=option]) {
    min-block-size: var(--size-lg); min-inline-size: var(--size-lg) }
}
@media (prefers-reduced-motion: reduce) {
  .ui, .ui *, .ui *::before, .ui *::after { animation: none !important; transition: none !important; scroll-behavior: auto !important }
}
@media (forced-colors: active) {
  .ui :focus-visible { outline-color: Highlight !important }
  .ui :is([aria-selected=true],[aria-current=page],[aria-pressed=true]) { border: 2px solid Highlight !important }
  .ui :is(button,input,textarea,select) { border-color: ButtonText !important }
  .ui :disabled { color: GrayText !important }
  .ui svg[aria-hidden=true]:not(.ui-icon,.ui-mark) :is(polyline,line,path) { stroke: CanvasText }
}
"#;
