//! Fixed-ratio previews, native video and keyboard-operable image collections.

mod carousel;
mod lightbox;
mod video;

pub use carousel::*;
pub use lightbox::*;
pub use video::*;

use dioxus::prelude::*;

/// Reserve a frame before media loads. The ratio is (width, height) and
/// defaults to 16:9. Use `pixelated` for sprites and whole-pixel artwork.
/// Direct images fill the frame. Videos retain the entire picture.
#[component]
pub fn MediaFrame(
    #[props(default = (16, 9))] ratio: (u16, u16),
    #[props(default)] pixelated: bool,
    children: Element,
) -> Element {
    let (width, height) = match ratio {
        (0, _) | (_, 0) => (16, 9),
        ratio => ratio,
    };
    let sizing = vec![Attribute::new(
        "aspect-ratio",
        format!("{width} / {height}"),
        Some("style"),
        false,
    )];
    rsx! {
        div { class: "ui-media-frame", "data-pixelated": "{pixelated}", ..sizing,
            {children}
        }
    }
}

pub(super) fn stylesheet() -> String {
    [CSS, carousel::CSS, lightbox::CSS, video::CSS].join("\n")
}

const CSS: &str = r#"
.ui-media-frame {
  position:relative; isolation:isolate; display:grid; place-items:center;
  grid-template: minmax(0,1fr) / minmax(0,1fr);
  inline-size:100%; aspect-ratio:16/9; background:var(--canvas-band);
  border:var(--stroke-hairline) solid var(--card-edge)
}
.ui-media-frame > :is(img,svg,video,canvas) {
  grid-area:1/1; display:block; inline-size:100%; block-size:100%; object-fit:cover;
}
.ui-media-frame > video { object-fit:contain; background:var(--canvas) }
.ui-media-frame[data-pixelated=true] :is(img,svg,video,canvas) { image-rendering:pixelated }
"#;

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    #[test]
    fn ratio_and_pixel_rendering_are_local_to_the_frame() {
        let html = dioxus::ssr::render_element(rsx! {
            MediaFrame { ratio: (4,3), pixelated: true, img { src: "coast.png", alt: "Coast" } }
            MediaFrame { ratio: (0,1), "Waiting for map" }
        });
        assert!(html.contains("aspect-ratio:4 / 3"), "{html}");
        assert!(html.contains("aspect-ratio:16 / 9"));
        assert!(html.contains("data-pixelated=\"true\""));
        assert!(html.contains("data-pixelated=\"false\""));
        assert!(html.contains("alt=\"Coast\""));
        assert!(CSS.contains("image-rendering:pixelated"));
    }

    #[test]
    fn video_exposes_a_poster_controls_and_native_caption_tracks_without_autoplay() {
        let html = dioxus::ssr::render_element(rsx! {
            VideoFrame { id: "tour", label: "Tour of the pier", src: "pier.webm", poster: "pier.png",
                autoplay: true, captions: rsx! {
                    track { kind: "captions", srclang: "en", label: "English", src: "pier.vtt" }
                }
            }
        });
        for part in [
            "<video",
            "controls",
            "playsinline",
            "preload=\"none\"",
            "poster=\"pier.png\"",
            "aria-label=\"Tour of the pier\"",
            "src=\"pier.webm\"",
            "Play video",
            "aria-controls=\"tour\"",
            "<track",
            "kind=\"captions\"",
            "src=\"pier.vtt\"",
            "srclang=\"en\"",
        ] {
            assert!(html.contains(part), "missing {part} in {html}");
        }
        assert!(!html.contains("autoplay"));
        assert!(!html.contains("muted"));
    }

    #[test]
    fn missing_video_keeps_the_still_and_explains_the_disabled_action() {
        let html = dioxus::ssr::render_element(rsx! {
            VideoFrame { id: "dusk", label: "Sunset", poster: "dusk.png" }
        });
        assert!(html.contains("poster=\"dusk.png\""));
        assert!(html.contains("Poster only"));
        assert!(html.contains(" disabled"));
        assert!(!html.contains(" src="));
    }
}
