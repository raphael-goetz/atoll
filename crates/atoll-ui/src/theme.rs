use dioxus::prelude::*;

use crate::{Button, ButtonVariant, Glyph, Icon};

/// Relative luminance of an sRGB color after mixing in a percentage of white.
/// A zero percentage measures an opaque theme color directly.
pub(crate) fn luminance(rgb: u32, white: u8) -> f64 {
    let channel = |shift: u32| {
        let byte = f64::from((rgb >> shift) & 255);
        let c = (byte + (255.0 - byte) * f64::from(white) / 100.0).round() / 255.0;
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * channel(16) + 0.7152 * channel(8) + 0.0722 * channel(0)
}

/// Whole Studio palette. Can also be scoped to an individual preview.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Theme {
    /// Fallback palette for fixed previews.
    #[default]
    Dark,
    /// Explicit light palette.
    Light,
}

/// A persistent choice, independent of the current desktop color scheme.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ThemePreference {
    /// Let the generated media query follow the operating system.
    System,
    /// Always use the light palette.
    Light,
    /// Always use the dark palette.
    #[default]
    Dark,
}

impl ThemePreference {
    /// Stable preference value for form controls and storage.
    pub fn name(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    /// Missing and unrecognized preferences use the dark palette.
    pub fn from_name(name: &str) -> Self {
        match name {
            "light" => Self::Light,
            "system" => Self::System,
            _ => Self::Dark,
        }
    }
}

/// Compact native picker for the sign-in header and workspace tools. The
/// accessible name works in both layouts without document-wide control IDs.
#[component]
pub fn ThemePicker(
    preference: ThemePreference,
    on_change: EventHandler<ThemePreference>,
) -> Element {
    let glyph = match preference {
        ThemePreference::System => Glyph::Settings,
        ThemePreference::Light => Glyph::Sun,
        ThemePreference::Dark => Glyph::Moon,
    };
    rsx! {
        span { class: "ui-theme-picker", "data-preference": preference.name(),
            Icon { glyph }
            select {
                aria_label: "Theme", title: "Theme", value: preference.name(),
                onchange: move |event| on_change.call(ThemePreference::from_name(&event.value())),
                for (choice, label) in [
                    (ThemePreference::Dark, "Dark"),
                    (ThemePreference::Light, "Light"),
                    (ThemePreference::System, "System"),
                ] {
                    option { value: choice.name(), selected: choice == preference, "{label}" }
                }
            }
            Icon { glyph: Glyph::ChevronDown }
        }
    }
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

pub(crate) const PICKER_CSS: &str = r#"
.ui-theme-picker { position:relative; display:inline-flex; align-items:center; max-inline-size:100%; margin-inline-start:auto; color:var(--text) }
.ui-theme-picker > svg { position:absolute; pointer-events:none; inset-inline-start:var(--space-2) }
.ui-theme-picker > svg:last-child { inset-inline:auto var(--space-2) }
.ui .ui-theme-picker select { appearance:none; min-block-size:max(var(--size-md),var(--ui-target));
  padding-inline:calc(var(--space-4) + var(--icon-inline)); background:var(--raised);
  border:var(--stroke-hairline) solid var(--edge); border-radius:var(--radius-control);
  font:var(--type-label); letter-spacing:var(--tracking-label); text-transform:none }
.ui .ui-theme-picker select:is(:hover,.ui-preview-hover *) { border-color:var(--edge-strong) }
.ui .ui-theme-picker select:is(:active,.ui-preview-press *) { background:var(--selected) }
.ui .ui-theme-picker select:is(:focus-visible,.ui-preview-focus *) {
  outline:var(--stroke-focus) solid var(--focus); outline-offset:var(--stroke-offset) }
"#;

pub(crate) const CSS: &str = r#"
body.ui, body:has(.ui) { margin: 0; background: var(--canvas) }
.ui, .ui *, .ui *::before, .ui *::after { box-sizing: border-box }
/* A grid or flex item must not inherit its minimum from a table, SVG or
   unbroken label. Zero specificity keeps explicit control target sizes. */
:where(.ui, .ui *) { min-inline-size: 0 }
/* macOS thickens letters. That blurs the pixel fonts and lets a heading reach
   out of its box, where a thin line stays behind when the page changes. */
.ui { --ui-target: var(--size-sm); max-inline-size:100%; color: var(--text); background: var(--canvas);
  font: var(--type-body); letter-spacing: var(--tracking-body); overflow-wrap: anywhere;
  -webkit-font-smoothing: antialiased; -moz-osx-font-smoothing: grayscale }
.ui-page { background:var(--canvas); color:var(--text) }
.ui-band { background:var(--canvas-band); color:var(--text) }
.ui :where(h1,h2,h3,h4,h5,h6,p,figure,pre,dl,dd) { margin: 0 }
.ui :where(h1,h2,h3,h4,h5,h6),.ui-display { text-wrap:balance; font-synthesis:none }
.ui .ui-display { font:var(--type-display); letter-spacing:var(--tracking-display) }
.ui :where(h1) { font: var(--type-title); letter-spacing: var(--tracking-title) }
.ui :where(h2) { font: var(--type-heading); letter-spacing: var(--tracking-heading) }
.ui :where(h3) { font:var(--type-subhead); letter-spacing:var(--tracking-subhead) }
.ui :where(h4,h5,h6) { font:var(--type-body); font-weight:600; letter-spacing:var(--tracking-body) }
.ui :where(strong,summary) { font-weight:600 }
.ui :where(button,thead th) { font: var(--type-label); letter-spacing: var(--tracking-label); text-transform:none }
.ui :where(code,pre,samp,kbd,td[data-numeric=true]) { font: var(--type-code); letter-spacing: var(--tracking-code); text-transform:none }
.ui :where(table,time,code,pre,output) { font-variant-numeric: tabular-nums }
.ui :where(a) { color: var(--accent); text-decoration: underline; text-underline-offset: 3px; display: inline-flex; align-items: center }
.ui :where(a:hover) { text-decoration-thickness: var(--stroke-strong) }
.ui :where(button,select,summary) { cursor: pointer }
.ui :where(button) { background: transparent; padding: 0; border: 0; white-space: nowrap; overflow-wrap: normal }
.ui :where(button,input,textarea,select) { color: inherit; color-scheme: inherit; max-inline-size: 100%; border-radius:var(--radius-control) }
.ui :where(input,textarea,select) { font: var(--type-body); letter-spacing: var(--tracking-body) }
.ui :where(input,textarea)::placeholder { color: var(--muted); opacity: 1 }
.ui :where(a,button,summary,select,textarea,input:not([type=hidden]),[role=option]) {
  min-inline-size: var(--ui-target); min-block-size: var(--ui-target);
  transition-property: background-color, border-color, color; transition-duration: var(--motion-fast);
  transition-timing-function: var(--ease-exit) }
.ui :where(a,button,summary,select,textarea,input,[role=option]):is(:hover,:active,:focus-visible) {
  transition-timing-function: var(--ease-standard) }
.ui :is(:disabled,[aria-disabled=true]):not([aria-busy=true]) { cursor: default }
.ui :where(:disabled,[aria-disabled=true]) { opacity: 1 }
.ui :where(button,input,select,textarea):disabled {
  color: var(--muted); background-color: var(--canvas); border-color: var(--border);
  -webkit-text-fill-color: currentColor }
.ui :where(a,button,[role=button])[aria-busy=true] { cursor: progress }
.ui :where([hidden]) { display: none !important }
.ui :focus-visible { outline: var(--stroke-focus) solid var(--focus); outline-offset: var(--stroke-offset) }
.ui :where([tabindex],a,button,input,textarea,select,summary) {
  scroll-margin-block: calc(var(--layout-bar) + var(--space-2)) var(--space-2);
  scroll-margin-inline: calc(var(--stroke-offset) + var(--stroke-focus)) }
.ui::selection,.ui ::selection { background: var(--action); color: var(--on-action); text-shadow:none }
@supports selector(::-webkit-scrollbar) {
  :where(html:has(.ui),.ui,.ui *)::-webkit-scrollbar { width:10px; height:10px }
  :where(html:has(.ui),.ui,.ui *)::-webkit-scrollbar-track { background:var(--canvas); border-radius:0 }
  :where(html:has(.ui),.ui,.ui *)::-webkit-scrollbar-thumb { background:var(--edge); border-radius:0 }
  :where(html:has(.ui),.ui,.ui *)::-webkit-scrollbar-thumb:hover { background:var(--edge-strong) }
}
@supports not selector(::-webkit-scrollbar) {
  :where(html:has(.ui),.ui,.ui *) { scrollbar-color:var(--edge) var(--canvas) }
}
.ui-sr-only,.ui .ui-skip:not(:focus) { position: absolute; clip-path: inset(50%); inline-size: 1px; block-size: 1px; overflow: hidden; white-space: nowrap }
.ui-stack { display: flex; flex-direction: column; gap: var(--space-4); min-inline-size: 0 }
.ui-row { display: flex; align-items: center; flex-wrap: wrap; gap: var(--space-2); min-inline-size: 0 }
.ui-row > *, .ui-stack > *, .ui-grid > * { max-inline-size: 100% }
.ui-caption { font: var(--type-caption); letter-spacing: var(--tracking-caption); color: var(--muted); font-variant-numeric: tabular-nums; text-transform:none }
.ui kbd { border: var(--stroke-hairline) solid var(--border); padding: var(--space-half) var(--space-1h); border-radius: var(--radius-sm); background: var(--raised); color: var(--text) }
.ui-eyebrow { font: var(--type-eyebrow); letter-spacing: var(--tracking-eyebrow); color: var(--muted); text-transform: none }
.ui-pixel-shadow { text-shadow:var(--shadow-pixel-text) }
.ui-pixelated { image-rendering:pixelated }
.ui-mark,.ui-wordmark,.ui-icon { flex: none; vertical-align: middle }
.ui-icon[data-directional=true]:dir(rtl) { transform: scaleX(-1) }
@media (width < 768px) {
  .ui .ui-display { font:var(--type-title); letter-spacing:var(--tracking-title) }
  .ui :where(h1),.ui .ui-page-head h1 { font:400 2.25rem/1 var(--font-display) }
  .ui :where(h2) { font:var(--type-subhead); letter-spacing:var(--tracking-subhead) }
}
@media (pointer: coarse) {
  .ui { --ui-target: var(--size-lg) }
  .ui :where(a,button,summary,select,textarea,input:not([type=hidden]),[role=option]) {
    min-block-size: var(--size-lg); min-inline-size: var(--size-lg) }
}
@media (prefers-reduced-motion: reduce) {
  .ui, .ui *, .ui *::before, .ui *::after { animation: none !important; transition: none !important; scroll-behavior: auto !important }
  html:has(.ui) { scroll-behavior:auto !important }
  ::view-transition-group(*),::view-transition-old(*),::view-transition-new(*) { animation:none !important }
}
@media (forced-colors: active) {
  .ui-pixel-shadow { text-shadow:none }
  .ui :focus-visible { outline-color: Highlight !important }
  .ui :is([aria-selected=true],[aria-current=page],[aria-pressed=true]) { border: var(--stroke-strong) solid Highlight !important }
  .ui :is(button,input,textarea,select) { border-color: ButtonText !important }
  .ui :is(:disabled,[aria-disabled=true]):not([aria-busy=true]) { color: GrayText !important }
  .ui svg[aria-hidden=true]:not(.ui-icon,.ui-mark) :is(polyline,line,path) { stroke: CanvasText }
}
"#;

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    #[test]
    fn focus_rings_use_the_shared_width_and_clearance_in_every_family() {
        let css: String = crate::stylesheet().split_whitespace().collect();
        assert!(css.contains(".ui:focus-visible{outline:var(--stroke-focus)solidvar(--focus);outline-offset:var(--stroke-offset)}"));
        for rule in css.split('}') {
            let Some((selector, declarations)) = rule.rsplit_once('{') else {
                continue;
            };
            if !selector.contains(":focus-visible") {
                continue;
            }
            for property in declarations.split(';') {
                if property.starts_with("outline:") {
                    assert_eq!(
                        property, "outline:var(--stroke-focus)solidvar(--focus)",
                        "{selector}"
                    );
                }
                if property.starts_with("outline-offset:") {
                    assert_eq!(
                        property, "outline-offset:var(--stroke-offset)",
                        "{selector}"
                    );
                }
            }
        }
    }

    #[test]
    fn footer_and_shell_ink_stays_readable_on_variable_backdrops() {
        let tokens = include_str!("../../../design/tokens.css");
        let hex = |s: &str| u32::from_str_radix(&s[..6], 16).unwrap();
        for mode in ["dark", "light"] {
            let marker = format!("[data-theme=\"{mode}\"] {{");
            let palette = tokens
                .split_once(&marker)
                .unwrap()
                .1
                .split_once('}')
                .unwrap()
                .0;
            let color = |key: &str| hex(palette.split_once(&format!("--{key}: #")).unwrap().1);
            let check = |ink: &str, fill: u32, minimum: f64| {
                let a = luminance(color(ink), 0);
                let b = luminance(fill, 0);
                let ratio = (a.max(b) + 0.05) / (a.min(b) + 0.05);
                assert!(ratio >= minimum, "{mode} {ink} on #{fill:06X} = {ratio}");
            };

            // Footer stops move monotonically from the center to the edges.
            let glow = palette
                .split_once("--glow-footer:")
                .unwrap()
                .1
                .split_once(';')
                .unwrap()
                .0;
            for stop in glow.split('#').skip(1) {
                for ink in ["text", "muted", "accent"] {
                    check(ink, hex(stop), 4.5);
                }
            }

            // At 82% canvas opacity the worst underlying frame is white in
            // dark mode and black in light mode. Round towards lower contrast.
            assert!(crate::shell::CSS.contains("var(--canvas) 82%,transparent"));
            let bar = if mode == "dark" { 0x2e2e2e } else { 0xd1d1d1 };
            for ink in ["text", "muted", "accent"] {
                check(ink, bar, 4.5);
            }
        }
    }

    #[component]
    fn PickerFixture(preference: ThemePreference) -> Element {
        rsx! { ThemePicker { preference, on_change: |_| {} } }
    }

    #[test]
    fn root_defaults_to_dark_and_toggle_names_the_next_theme() {
        let render = |app: fn() -> Element| {
            let mut dom = VirtualDom::new(app);
            dom.rebuild_in_place();
            dioxus::ssr::render(&dom)
        };
        let dark = render(|| {
            rsx! {
                UiRoot { ThemeToggle { theme:Theme::Dark, on_change: |_| {} } }
            }
        });
        assert!(dark.contains(r#"<div class="ui" data-theme="dark">"#));
        assert_eq!(dark.matches("<style>").count(), 1);
        assert!(dark.contains("Light mode"));
        let light = render(|| {
            rsx! {
                UiRoot { theme:Theme::Light, ThemeToggle { theme:Theme::Light, on_change: |_| {} } }
            }
        });
        assert!(light.contains(r#"<div class="ui" data-theme="light">"#));
        assert!(light.contains("Dark mode"));
        for html in [&dark, &light] {
            assert!(html.contains("<button "));
            assert!(html.contains(r#"type="button""#));
            assert!(html.contains(r#"aria-hidden="true""#));
        }
    }

    #[test]
    fn picker_retains_the_preference_even_when_the_desktop_palette_changes() {
        assert_eq!(ThemePreference::default(), ThemePreference::Dark);
        assert_eq!(ThemePreference::from_name(""), ThemePreference::Dark);
        assert_eq!(ThemePreference::from_name("invalid"), ThemePreference::Dark);
        for preference in [
            ThemePreference::System,
            ThemePreference::Light,
            ThemePreference::Dark,
        ] {
            assert_eq!(ThemePreference::from_name(preference.name()), preference);
            let html = dioxus::ssr::render_element(rsx! { PickerFixture { preference } });
            assert!(html.contains("aria-label=\"Theme\""));
            assert!(html.contains(&format!("data-preference=\"{}\"", preference.name())));
            assert_eq!(html.matches("<option").count(), 3);
            assert_eq!(html.matches("selected=true").count(), 1);
            assert!(html.contains(&format!("value=\"{}\" selected=true", preference.name())));
        }
    }
}
