use super::{AnimatedLink, ProgressiveBlur, Reveal, ViewTransition, art::Sky};
use crate::{
    Alert, AlertTone, Button, ButtonVariant, Carousel, Glyph, Lightbox, LightboxImage, MediaFrame,
    Side, Spinner, Tag, TagTone, VideoFrame,
};
use dioxus::prelude::*;

fn slide(sky: Sky) -> Element {
    rsx! {
        MediaFrame { pixelated: true, img { src: sky.url(), alt: sky.alt(), loading: "lazy" } }
    }
}

/// Static review samples for both palettes. On a mounted page the lightbox
/// opens from its trigger instead of appearing inline.
#[component]
pub fn MotionGallery() -> Element {
    let mut night = use_signal(|| false);
    let mut inspect = use_signal(|| false);
    let sky = if night() { Sky::Night } else { Sky::Dusk };
    let views = [Sky::Morning, Sky::Dusk, Sky::Night];
    rsx! {
        div { class: "ui-stack ui-motion-gallery",
            Reveal { class: "ui-motion-pair", stagger_ms: 50,
                div { class: "ui-stack ui-motion-intro",
                    Tag { label: "Map preview", tone: TagTone::Blue }
                    h3 { "Windmill Bay" }
                    p { "Check the path from the tide pools to the mill. Switch to night to see which windows light the way." }
                    div { class: "ui-row",
                        Button {
                            label: if night() { "Show sunset" } else { "Show night" },
                            icon: if night() { Glyph::Sun } else { Glyph::Moon },
                            variant: ButtonVariant::Primary,
                            on_press: move |_| ViewTransition::start(move || night.toggle()),
                        }
                        AnimatedLink { href: "#motion-zoom", label: "Inspect the artwork" }
                    }
                }
                {slide(sky)}
            }
            h3 { "Edge blur" }
            div { class: "ui-motion-edges",
                for (edge, label) in [(Side::Top,"Top"), (Side::Right,"Right"), (Side::Bottom,"Bottom"), (Side::Left,"Left")] {
                    figure { key: "{label}",
                        MediaFrame { pixelated: true,
                            img { src: Sky::Morning.url(), alt: "", loading: "lazy" }
                            ProgressiveBlur { edge, depth: 80 }
                        }
                        figcaption { class: "ui-caption", "{label}" }
                    }
                }
            }
            h3 { "Carousels" }
            div { class: "ui-motion-pair",
                div { class: "ui-stack",
                    h4 { "Browse by hand" }
                    Carousel { id: "motion-manual", label: "Village views", slides: views.map(slide).into() }
                }
                div { class: "ui-stack",
                    h4 { "Automatic rotation" }
                    Carousel { id: "motion-auto", label: "Night patrol", autoplay: true,
                        slides: vec![slide(Sky::Night), slide(Sky::Dusk), slide(Sky::Morning)] }
                }
            }
            h3 { id: "motion-zoom", "Pixel inspection" }
            if cfg!(target_arch = "wasm32") {
                div { class: "ui-row",
                    Button { label: "Open viewer", icon: Glyph::Search, on_press: move |_| inspect.set(true) }
                }
            }
            if cfg!(not(target_arch = "wasm32")) || inspect() {
                Lightbox { id: "motion-viewer", title: "Windmill Bay", initial_index: 1, initial_zoom: 5,
                    images: views.map(|sky| LightboxImage::new(sky.url(), sky.alt(), 128, 72)).into(),
                    on_dismiss: move |_| inspect.set(false) }
            }
            h3 { "Video and stills" }
            div { class: "ui-motion-pair",
                div { class: "ui-stack",
                    h4 { "Video poster" }
                    VideoFrame {
                        id: "motion-tour", label: "Walk to the mill", poster: Sky::Night.url(), pixelated: true,
                        captions: rsx! { track { kind: "captions", srclang: "en", label: "English",
                            src: "data:text/vtt,WEBVTT%0A%0A00%3A00.000%20--%3E%2000%3A03.000%0ATake%20the%20coastal%20path." } }
                    }
                }
                div { class: "ui-stack",
                    h4 { "Frame ratios" }
                    div { class: "ui-motion-ratios",
                        figure {
                            MediaFrame { ratio: (4,3), img { src: Sky::Dusk.url(), alt: Sky::Dusk.alt(), loading: "lazy" } }
                            figcaption { class: "ui-caption", "4 ∶ 3 · Default" }
                        }
                        figure {
                            MediaFrame { ratio: (1,1), pixelated: true, img { src: Sky::Morning.url(), alt: Sky::Morning.alt(), loading: "lazy" } }
                            figcaption { class: "ui-caption", "1 ∶ 1 · Pixelated" }
                        }
                    }
                }
            }
            h3 { "Interaction states" }
            div { class: "ui-motion-edges",
                for (class, label) in [
                    ("", "Default"), ("ui-preview-hover", "Hover"),
                    ("ui-preview-focus", "Focus"), ("ui-preview-press", "Pressed"),
                ] {
                    div { key: "{label}", class: "ui-stack ui-motion-state {class}",
                        span { class: "ui-caption", "{label}" }
                        AnimatedLink { href: "#motion-zoom", label: "Inspect artwork" }
                        Button { label: "Play video", icon: Glyph::Play, variant: ButtonVariant::Primary }
                    }
                }
            }
            Reveal { class: "ui-motion-states", enabled: false,
                div { class: "ui-stack",
                    h4 { "One slide" }
                    Carousel { id: "motion-single", label: "Final artwork", slides: vec![slide(Sky::Night)] }
                }
                div { class: "ui-stack",
                    h4 { "Loading" }
                    MediaFrame { Spinner { label: "Loading preview" } }
                }
                div { class: "ui-stack",
                    h4 { "Unavailable" }
                    Alert { tone: AlertTone::Danger, title: "Clip unavailable",
                        body: "Check the video source and try again." }
                    Carousel { id: "motion-empty", label: "Saved views", slides: vec![] }
                }
            }
        }
    }
}

pub(super) const CSS: &str = r#"
.ui-motion-gallery > h3 { margin-block-start:var(--space-4); scroll-margin-block-start:calc(var(--layout-bar) + var(--space-4)) }
.ui-motion-pair,.ui-motion-edges,.ui-motion-states,.ui-motion-ratios {
  display:grid; gap:var(--space-4); align-items:start;
  grid-template-columns:repeat(auto-fit,minmax(min(100%,25rem),1fr))
}
.ui-motion-edges { grid-template-columns:repeat(auto-fit,minmax(min(100%,14rem),1fr)) }
.ui-motion-states { grid-template-columns:repeat(auto-fit,minmax(min(100%,18rem),1fr)) }
.ui-motion-ratios { grid-template-columns:minmax(0,4fr) minmax(0,3fr) }
.ui-motion-gallery figcaption { margin-block-start:var(--space-2) }
.ui-motion-intro { align-self:center; align-items:start; padding-block:var(--space-4) }
.ui-motion-intro p { color:var(--muted); max-inline-size:45ch }
.ui-motion-intro .ui-row { gap:var(--space-4) }
.ui-motion-state { align-items:start; background:var(--card); padding:var(--space-6);
  border:var(--stroke-hairline) solid var(--card-edge) }
"#;

#[cfg(all(test, not(target_arch = "wasm32")))]
#[test]
fn gallery_has_static_previews_with_local_media() {
    let html = dioxus::ssr::render_element(rsx! { MotionGallery {} });
    for cue in [
        "ui-reveal",
        "ui-animated-link",
        "ui-video-play",
        "ui-lightbox",
        "ui-carousel-track",
        "ui-preview-hover",
        "ui-preview-focus",
        "ui-preview-press",
        "Loading preview",
        "Clip unavailable",
        "No slides to show.",
        "id=\"motion-zoom\"",
    ] {
        assert!(html.contains(cue), "{cue}");
    }
    assert_eq!(html.matches("class=\"ui-progressive-blur\"").count(), 4);
    assert!(!html.contains("<script"));
    for src in html.split(" src=\"").skip(1) {
        assert!(src.starts_with("data:image/") || src.starts_with("data:text/vtt,"));
    }
}
