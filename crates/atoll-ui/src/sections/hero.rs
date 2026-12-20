use super::{Container, SectionAction, SectionHeader, SectionLevel, SectionLink, SectionTone};
use crate::Reveal;
use dioxus::prelude::*;

/// Decorative hero art. Keep all essential information in the visible text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HeroMedia {
    /// A single full-bleed image URL.
    Image(String),
    /// A silent loop with a required still image.
    Video {
        /// Still image for initial paint, reduced motion and unavailable video.
        poster: String,
        /// Omit the source while the clip is unavailable or still loading.
        src: Option<String>,
    },
}

/// A full-width page introduction. Reserve `id` and `{id}-title` for this block.
/// Set `level` when the host already supplies a page title.
#[component]
pub fn Hero(
    id: String,
    title: String,
    lead: String,
    media: HeroMedia,
    primary: Option<SectionLink>,
    secondary: Option<SectionLink>,
    eyebrow: Option<String>,
    #[props(default)] tone: SectionTone,
    #[props(default = SectionLevel::H1)] level: SectionLevel,
    #[props(default = true)] reveal: bool,
) -> Element {
    rsx! {
        section { id: "{id}", class: "ui-media-band ui-hero", "data-theme": "dark", aria_labelledby: "{id}-title",
            Container {
                Reveal { enabled: reveal, stagger_ms: 50,
                    SectionHeader { id: "{id}-title", title, lead, centered: true, level, eyebrow, tone }
                    if primary.is_some() || secondary.is_some() {
                        div { class: "ui-band-actions",
                            if let Some(link) = primary { SectionAction { link } }
                            if let Some(link) = secondary { SectionAction { link, secondary: true } }
                        }
                    }
                }
            }
            match media {
                HeroMedia::Image(src) => rsx! {
                    img { class: "ui-band-image", src, alt: "", fetchpriority: "high" }
                },
                HeroMedia::Video { poster, src } => rsx! { HeroVideo { poster, src } },
            }
        }
    }
}

#[component]
fn HeroVideo(poster: String, src: Option<String>) -> Element {
    // The native checkbox also works in a static render. On a mounted page,
    // take the playing element out of the DOM when the visitor chooses a still.
    let mut still = use_signal(|| false);
    rsx! {
        img { class: "ui-band-image", src: "{poster}", alt: "", fetchpriority: "high" }
        if src.is_some() {
            label { class: "ui-hero-still",
                input { r#type: "checkbox", checked: still(), onchange: move |event| still.set(event.checked()) }
                "Show still image"
            }
        }
        if !still() {
            video {
                class: "ui-hero-video", aria_hidden: "true", tabindex: "-1",
                muted: true, autoplay: true, r#loop: true, playsinline: true, poster: "{poster}",
                if let Some(url) = src {
                    source { src: url, "media": "(prefers-reduced-motion: no-preference)" }
                }
            }
        }
    }
}

/// A compact closing invitation on an image. Reserve `id` and `{id}-title`.
#[component]
pub fn CtaBand(
    id: String,
    image: String,
    title: String,
    lead: String,
    action: SectionLink,
    #[props(default)] level: SectionLevel,
    #[props(default = true)] reveal: bool,
) -> Element {
    rsx! {
        section { id: "{id}", class: "ui-media-band ui-cta-band", "data-theme": "dark", aria_labelledby: "{id}-title",
            img { class: "ui-band-image", src: image, alt: "", loading: "lazy" }
            Container {
                Reveal { enabled: reveal, stagger_ms: 50,
                    SectionHeader { id: "{id}-title", title, lead, centered: true, level }
                    div { class: "ui-band-actions", SectionAction { link: action } }
                }
            }
        }
    }
}

pub(super) const CSS: &str = r#"
.ui-media-band {
  position:relative; isolation:isolate; display:grid; grid-template-columns:minmax(0,1fr);
  align-content:center; min-block-size:24rem; padding-block:var(--space-16);
  color:var(--text); background:var(--canvas);
}
.ui-hero { min-block-size:95svh; padding-block:var(--space-4); grid-template-rows:1fr auto 1fr }
.ui-hero > .ui-section-container { grid-row:2; margin-block:var(--space-12) }
.ui-band-image,.ui-hero-video,.ui-media-band::before {
  position:absolute; inset:0; inline-size:100%; block-size:100%; pointer-events:none;
  object-fit:cover; image-rendering:pixelated; z-index:-2;
}
/* Cap media luminance even at the transparent end of the themed gradient. */
.ui-band-image,.ui-hero-video { filter:brightness(.36) }
.ui-media-band::before {
  content:""; z-index:-1;
  background:var(--overlay-hero);
}
/* The surrounding reveal owns the entrance, including the opt-out. */
:where(.ui-media-band) .ui-section-header { animation:none }
.ui-media-band .ui-section-title { max-inline-size:38rem }
.ui-media-band .ui-section-lead { color:var(--text) }
.ui-hero .ui-section-title { font:var(--type-display); font-size:clamp(3rem, 8vw, 4.5rem); letter-spacing:var(--tracking-display) }
.ui-hero .ui-section-header .ui-section-lead { max-inline-size:28rem; font:var(--type-lead); letter-spacing:var(--tracking-lead) }
.ui-band-actions { display:flex; flex-wrap:wrap; justify-content:center; gap:var(--space-4); margin-block-start:var(--space-6) }
.ui-hero-still {
  grid-row:3; place-self:end; margin-inline:var(--space-4);
  display:flex; align-items:center; gap:var(--space-2); padding-inline:var(--space-3);
  min-block-size:var(--size-lg); max-inline-size:calc(100% - var(--space-8));
  background:var(--card); color:var(--text); cursor:pointer;
  font:var(--type-label); letter-spacing:var(--tracking-label); text-transform:uppercase;
}
.ui-hero-still input { margin:0; accent-color:var(--action) }
.ui-hero-still:has(:checked) ~ .ui-hero-video { display:none }
@container ui-section (width < 32rem) {
  .ui-band-actions { flex-direction:column; align-items:center }
  .ui-hero .ui-band-actions > .ui-btn[data-variant=primary] { inline-size:100% }
}
@media (prefers-reduced-motion:reduce) {
  .ui-hero-video,.ui-hero-still { display:none }
}
@media (forced-colors:active) {
  .ui-band-image,.ui-hero-video,.ui-hero-still,.ui-media-band::before { display:none }
}
"#;
