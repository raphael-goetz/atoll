//! Page sections for public pages, onboarding and documentation. The page owner
//! supplies the main landmark, unique IDs, trusted destinations and media.

use dioxus::prelude::*;

#[cfg(feature = "gallery")]
mod art;
mod features;
#[cfg(feature = "gallery")]
mod gallery;
mod hero;
mod marquee;
mod support;

pub use features::*;
#[cfg(feature = "gallery")]
pub use gallery::*;
pub use hero::*;
pub use marquee::*;
pub use support::*;

/// Native heading rank, independent of the display size of a page block.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SectionLevel {
    /// The one page title.
    H1,
    /// A major section.
    #[default]
    H2,
    /// A subsection or card.
    H3,
    /// A nested subsection.
    H4,
    /// A fifth-level heading in long documentation.
    H5,
    /// The deepest HTML heading.
    H6,
}

#[component]
fn SectionTitle(level: SectionLevel, class: String, title: String, id: Option<String>) -> Element {
    match level {
        SectionLevel::H1 => rsx! { h1 { id, class, "{title}" } },
        SectionLevel::H2 => rsx! { h2 { id, class, "{title}" } },
        SectionLevel::H3 => rsx! { h3 { id, class, "{title}" } },
        SectionLevel::H4 => rsx! { h4 { id, class, "{title}" } },
        SectionLevel::H5 => rsx! { h5 { id, class, "{title}" } },
        SectionLevel::H6 => rsx! { h6 { id, class, "{title}" } },
    }
}

/// Eyebrow color. Put the category in the visible text as well.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SectionTone {
    /// Neutral description.
    #[default]
    Neutral,
    /// Red chip.
    Red,
    /// Blue chip.
    Blue,
    /// Yellow chip.
    Yellow,
    /// Green chip.
    Green,
    /// Pink chip.
    Pink,
    /// Amber chip.
    Amber,
}

/// An ordinary navigation destination supplied by the page owner.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SectionLink {
    /// Visible destination or action name.
    pub label: String,
    /// Trusted URL or local fragment.
    pub href: String,
}

impl SectionLink {
    /// Build a link from its visible name and destination.
    pub fn new(label: impl Into<String>, href: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            href: href.into(),
        }
    }
}

/// A centered column with page gutters. Place it inside a full-width background.
/// [`Section`] already includes one.
#[component]
pub fn Container(children: Element) -> Element {
    rsx! { div { class: "ui-section-container", {children} } }
}

/// A full-width block with consistent vertical spacing and an inner [`Container`].
/// Use `band` for the alternate background. To name the region, pass its
/// [`SectionHeader`] heading ID as `labelled_by`.
#[component]
pub fn Section(
    id: Option<String>,
    labelled_by: Option<String>,
    #[props(default)] band: bool,
    children: Element,
) -> Element {
    rsx! {
        section { id, class: "ui-section", "data-band": "{band}", aria_labelledby: labelled_by,
            Container { {children} }
        }
    }
}

/// A display heading with optional category and introduction. The optional
/// `id` belongs to the heading itself, so a region can reference it.
#[component]
pub fn SectionHeader(
    title: String,
    id: Option<String>,
    eyebrow: Option<String>,
    lead: Option<String>,
    #[props(default)] tone: SectionTone,
    #[props(default)] centered: bool,
    #[props(default)] level: SectionLevel,
) -> Element {
    rsx! {
        div { class: "ui-section-header", "data-centered": "{centered}",
            if let Some(text) = eyebrow {
                span { class: "ui-section-tag", "data-tone": "{tone:?}", "{text}" }
            }
            SectionTitle { level, class: "ui-section-title", title, id }
            if let Some(text) = lead {
                p { class: "ui-section-lead", "{text}" }
            }
        }
    }
}

#[component]
fn SectionAction(link: SectionLink, #[props(default)] secondary: bool) -> Element {
    rsx! {
        a { class: "ui-section-action", href: link.href, "data-secondary": "{secondary}",
            "{link.label}"
        }
    }
}

pub(super) fn stylesheet() -> String {
    [CSS, hero::CSS, features::CSS, marquee::CSS, support::CSS].join("\n")
}

const CSS: &str = r#"
.ui-section-container {
  --section-gutter:clamp(var(--space-4), 8vw, var(--space-8));
  inline-size:min(64rem, 100% - 2 * var(--section-gutter)); margin-inline:auto;
  overflow-wrap:anywhere; container:ui-section / inline-size;
}
.ui-section { padding-block:clamp(var(--space-8), 7vw, var(--space-16)); background:var(--canvas); color:var(--text) }
.ui-section[data-band=true] { background:var(--canvas-band, var(--surface)) }
.ui-section > .ui-section-container { display:grid; grid-template-columns:minmax(0,1fr); gap:var(--space-8) }
.ui-section-header { display:flex; flex-direction:column; align-items:flex-start; gap:var(--space-3); text-align:start }
.ui-section-header[data-centered=true] { align-items:center; text-align:center }
.ui-section-title,.ui-section-card-title {
  margin:0; color:inherit; font:400 clamp(2.25rem, 5vw, 3rem)/.95 var(--font-display, system-ui);
  letter-spacing:normal; text-wrap:balance;
}
.ui-section-card-title { font-size:2rem; line-height:1 }
.ui-section-lead,.ui-section-copy {
  max-inline-size:52ch; color:var(--muted); font:400 clamp(1rem, 2vw, 1.125rem)/1.55 var(--font-body, system-ui);
  letter-spacing:normal; text-wrap:pretty;
}
.ui-section-header[data-centered=true] .ui-section-lead { max-inline-size:44ch }
.ui-section-tag,.ui-section-action {
  max-inline-size:100%; font:400 1rem/1.25 var(--font-pixel, ui-monospace);
  text-transform:uppercase; letter-spacing:normal; overflow-wrap:anywhere;
}
.ui-section-tag { padding:var(--space-half) var(--space-2); background:var(--tag-neutral, var(--raised)); color:var(--on-tag-neutral, var(--text)) }
.ui-section-tag[data-tone=Red] { background:var(--tag-red, #ff5252); color:var(--on-tag-red, #100000) }
.ui-section-tag[data-tone=Blue] { background:var(--tag-blue, #488fff); color:var(--on-tag-blue, #00112e) }
.ui-section-tag[data-tone=Yellow] { background:var(--tag-yellow, #ffdb39); color:var(--on-tag-yellow, #291e00) }
.ui-section-tag[data-tone=Green] { background:var(--tag-green, #14db88); color:var(--on-tag-green, #002719) }
.ui-section-tag[data-tone=Pink] { background:var(--tag-pink, #ff60ae); color:var(--on-tag-pink, #2a0017) }
.ui-section-tag[data-tone=Amber] { background:var(--tag-amber, #ffb31e); color:var(--on-tag-amber, #2a1900) }
.ui-section-action {
  display:inline-flex; align-items:center; justify-content:center; text-align:center; text-decoration:none;
  min-block-size:var(--space-12); padding:var(--space-2) var(--space-5); border:1px solid var(--action-edge);
  color:var(--on-action); background:var(--action); border-radius:0;
}
.ui-section-action:is(:hover,.ui-preview-hover *) { background:var(--action-hover) }
.ui-section-action:is(:active,.ui-preview-press *) { background:var(--action-pressed) }
.ui-section-action[data-secondary=true] { background:var(--card, var(--raised)); color:var(--text); border-color:var(--card-edge, var(--edge)) }
.ui-section-action[data-secondary=true]:is(:hover,.ui-preview-hover *) { border-color:var(--card-edge-hover, var(--text)) }
.ui-section-action[data-secondary=true]:is(:active,.ui-preview-press *) { background:var(--surface) }
.ui-section-action:is(:focus-visible,.ui-preview-focus *) { outline:var(--stroke-focus) solid var(--focus); outline-offset:var(--stroke-offset) }
@media (prefers-reduced-motion: no-preference) {
  .ui-section-header { animation:ui-section-in var(--motion-slow) var(--ease-standard) }
  @keyframes ui-section-in { from { opacity:0; filter:blur(4px) } to { opacity:1; filter:blur(0) } }
}
@media (forced-colors: active) {
  .ui-section-action,.ui-section-tag { border:1px solid ButtonText }
}
"#;

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;
