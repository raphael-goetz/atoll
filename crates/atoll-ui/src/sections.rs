//! Page sections for public pages, onboarding and documentation. The page owner
//! supplies the main landmark, unique IDs, trusted destinations and media.

use crate::{Button, ButtonVariant, ControlSize, Reveal, Tag};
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

/// Section eyebrows use the same tones as [`Tag`].
pub use crate::TagTone as SectionTone;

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
/// [`SectionHeader`] heading ID as `labelled_by`. Set `reveal: false` when
/// the blocks inside the section have their own entrances.
#[component]
pub fn Section(
    id: Option<String>,
    labelled_by: Option<String>,
    #[props(default)] band: bool,
    #[props(default = true)] reveal: bool,
    children: Element,
) -> Element {
    rsx! {
        section { id, class: "ui-section", "data-band": "{band}", aria_labelledby: labelled_by,
            Container {
                Reveal { class: "ui-section-content", enabled: reveal, {children} }
            }
        }
    }
}

/// A display heading with optional category and introduction. The optional
/// `id` belongs to the heading itself, so a region can reference it. Set
/// `reveal: false` when an enclosing block already animates the introduction.
#[component]
pub fn SectionHeader(
    title: String,
    id: Option<String>,
    eyebrow: Option<String>,
    lead: Option<String>,
    #[props(default)] tone: SectionTone,
    #[props(default)] centered: bool,
    #[props(default)] level: SectionLevel,
    #[props(default = true)] reveal: bool,
) -> Element {
    rsx! {
        Reveal { enabled: reveal,
            div { class: "ui-section-header", "data-centered": "{centered}",
                if let Some(text) = eyebrow {
                    Tag { label: text, tone }
                }
                SectionTitle { level, class: "ui-section-title", title, id }
                if let Some(text) = lead {
                    p { class: "ui-section-lead", "{text}" }
                }
            }
        }
    }
}

#[component]
fn SectionAction(link: SectionLink, #[props(default)] secondary: bool) -> Element {
    let variant = if secondary {
        ButtonVariant::Secondary
    } else {
        ButtonVariant::Primary
    };
    rsx! {
        Button { label: link.label, href: link.href, variant, size: ControlSize::Large }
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
.ui-section[data-band=true] { background:var(--canvas-band) }
.ui-section-content { display:grid; grid-template-columns:minmax(0,1fr); gap:var(--space-8) }
.ui-section-header { display:flex; flex-direction:column; align-items:flex-start; gap:var(--space-3); text-align:start }
.ui-section-header[data-centered=true] { align-items:center; text-align:center }
.ui-section-title,.ui-section-card-title {
  margin:0; color:inherit; font:var(--type-heading); font-size:clamp(2.25rem, 5vw, 3rem);
  letter-spacing:var(--tracking-heading); text-wrap:balance;
}
.ui-section-card-title { font:var(--type-subhead); letter-spacing:var(--tracking-subhead) }
.ui-section-lead,.ui-section-copy {
  max-inline-size:52ch; color:var(--muted); font:var(--type-body); font-size:clamp(1rem, 2vw, 1.125rem);
  letter-spacing:var(--tracking-body); text-wrap:pretty;
}
.ui-section-header[data-centered=true] .ui-section-lead { max-inline-size:44ch }
.ui-band-actions > .ui-btn,.ui-feature-body > .ui-btn { min-block-size:var(--space-12) }
"#;

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;
