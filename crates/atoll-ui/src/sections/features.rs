use super::{SectionAction, SectionHeader, SectionLevel, SectionLink, SectionTitle, SectionTone};
use crate::{Glyph, Icon, Reveal};
use dioxus::prelude::*;

/// A two-column story. Sibling rows alternate on wide screens unless
/// `media_first` is set explicitly. Narrow rows always begin with the image.
#[component]
pub fn FeatureRow(
    title: String,
    copy: String,
    image: String,
    alt: String,
    eyebrow: Option<String>,
    action: Option<SectionLink>,
    media_first: Option<bool>,
    #[props(default)] tone: SectionTone,
    #[props(default)] level: SectionLevel,
    #[props(default = true)] reveal: bool,
) -> Element {
    rsx! {
        article { class: "ui-feature-row", "data-media-first": media_first.map(|first| first.to_string()),
            Reveal { class: "ui-feature-halves", enabled: reveal, stagger_ms: 50,
                img { class: "ui-feature-image", src: image, alt, loading: "lazy", width: "640", height: "360" }
                div { class: "ui-feature-body",
                    SectionHeader { title, lead: copy, eyebrow, tone, level }
                    if let Some(link) = action { SectionAction { link } }
                }
            }
        }
    }
}

/// A responsive collection of [`Feature`] blocks or equally sized cards.
#[component]
pub fn FeatureGrid(#[props(default = true)] reveal: bool, children: Element) -> Element {
    rsx! { Reveal { class: "ui-feature-grid", enabled: reveal, stagger_ms: 50, {children} } }
}

/// A named capability with a decorative icon and a short explanation.
#[component]
pub fn Feature(
    icon: Glyph,
    title: String,
    copy: String,
    #[props(default = SectionLevel::H3)] level: SectionLevel,
) -> Element {
    rsx! {
        article { class: "ui-feature",
            Icon { glyph: icon, size: 32 }
            SectionTitle { level, class: "ui-section-card-title", title }
            p { class: "ui-section-copy", "{copy}" }
        }
    }
}

/// A three-column collection of [`BentoCard`] blocks. A narrow grid collapses
/// to one column and preserves DOM order.
#[component]
pub fn BentoGrid(#[props(default = true)] reveal: bool, children: Element) -> Element {
    rsx! { Reveal { class: "ui-bento-grid", enabled: reveal, stagger_ms: 50, {children} } }
}

/// A highlighted card. `wide` takes two tracks on desktop. Supply an optional
/// illustration in `media` and give meaningful images their own alt text.
#[component]
pub fn BentoCard(
    title: String,
    copy: String,
    icon: Option<Glyph>,
    action: Option<SectionLink>,
    media: Option<Element>,
    #[props(default)] wide: bool,
    #[props(default = SectionLevel::H3)] level: SectionLevel,
    children: Option<Element>,
) -> Element {
    rsx! {
        article { class: "ui-bento-card", "data-wide": "{wide}",
            if let Some(art) = media {
                div { class: "ui-bento-media", {art} }
            }
            div { class: "ui-bento-content",
                if let Some(glyph) = icon { Icon { glyph, size: 32 } }
                SectionTitle { level, class: "ui-section-card-title", title }
                p { class: "ui-section-copy", "{copy}" }
                if let Some(link) = action {
                    a { class: "ui-bento-link", href: link.href,
                        "{link.label}" Icon { glyph: Glyph::ArrowRight }
                    }
                }
                {children}
            }
        }
    }
}

pub(super) const CSS: &str = r#"
.ui-feature-row { container:ui-feature / inline-size }
.ui-section .ui-feature-row + .ui-feature-row { margin-block-start:var(--space-12) }
.ui-feature-halves { display:grid; grid-template-columns:minmax(0,1fr); align-items:center; gap:var(--space-6) }
.ui-feature-image {
  display:block; inline-size:100%; block-size:auto; aspect-ratio:16/9; object-fit:cover;
  image-rendering:pixelated; background:var(--surface); border:var(--stroke-hairline) solid var(--card-edge);
}
.ui-feature-body { display:flex; flex-direction:column; align-items:flex-start; gap:var(--space-6) }
.ui-feature-body > .ui-section-header { animation:none }
.ui-feature-body > * { max-inline-size:100% }
.ui-feature-body > .ui-btn { min-inline-size:min(100%,10rem) }
@container ui-feature (width >= 44rem) {
  .ui-feature-halves { grid-template-columns:repeat(2,minmax(0,1fr)); gap:clamp(var(--space-8),7cqi,var(--space-20)) }
  .ui-feature-row:not([data-media-first]):nth-child(odd of .ui-feature-row) .ui-feature-image,
  .ui-feature-row[data-media-first=false] .ui-feature-image { order:1 }
}
.ui-feature-grid {
  display:grid; grid-template-columns:repeat(auto-fit,minmax(min(100%,17rem),1fr));
  gap:var(--space-6);
}
.ui-feature,.ui-bento-content { display:flex; flex-direction:column; align-items:flex-start; gap:var(--space-3) }
.ui-feature > *,.ui-bento-content > * { max-inline-size:100% }
.ui-feature > svg,.ui-bento-content > svg { margin-block-end:var(--space-2) }
.ui-bento-grid {
  container:ui-bento / inline-size; display:grid; grid-template-columns:repeat(3,minmax(0,1fr));
  grid-auto-rows:minmax(22rem,auto); gap:var(--space-4);
}
.ui-bento-card {
  display:flex; flex-direction:column; background:var(--card); color:var(--text);
  border:var(--stroke-hairline) solid var(--card-edge); transition:border-color var(--motion-base) var(--ease-standard);
}
.ui-bento-card[data-wide=true] { grid-column:span 2 }
.ui-bento-card:is(:hover,:focus-within,.ui-preview-hover *) { border-color:var(--card-edge-hover) }
.ui-bento-media { display:grid; flex:1; grid-template-columns:minmax(0,1fr); min-block-size:10rem }
.ui-bento-media img,.ui-bento-media svg { display:block; inline-size:100%; block-size:100%; object-fit:cover; image-rendering:pixelated }
.ui-bento-media img { aspect-ratio:3/1 }
.ui-bento-content { margin-block-start:auto; padding:var(--space-6) }
.ui-bento-link { gap:var(--space-2); font:var(--type-label); letter-spacing:var(--tracking-label); text-transform:uppercase }
.ui-bento-link:is(:hover,.ui-preview-hover *) { text-decoration-thickness:var(--stroke-strong) }
.ui-preview-focus .ui-bento-link { outline:var(--stroke-focus) solid var(--focus); outline-offset:var(--stroke-offset) }
.ui-bento-link:is(:active,.ui-preview-press *) { color:var(--text) }
@container ui-bento (width < 46rem) {
  .ui-bento-grid > .ui-bento-card { grid-column:1/-1 }
}
"#;
