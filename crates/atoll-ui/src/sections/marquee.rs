use dioxus::prelude::*;

use crate::{Glyph, Icon, Reveal};

/// A continuously moving strip of static, ID-free content such as logos or quotes.
///
/// Reserve a unique `id` and its `-pause` suffix. The second copy is inert.
/// Checking the native pause control or requesting reduced motion displays every
/// original item in reading order, including those outside the moving window.
/// Set `reveal: false` on nested sections so the strip enters as a single unit.
#[component]
pub fn Marquee(
    id: String,
    label: String,
    #[props(default)] vertical: bool,
    #[props(default)] reverse: bool,
    #[props(default = true)] reveal: bool,
    children: Element,
) -> Element {
    let axis = if vertical { "vertical" } else { "horizontal" };
    rsx! {
        div {
            class: "ui-marquee", id: "{id}", role: "group", aria_label: "{label}",
            "data-axis": axis, "data-reverse": "{reverse}",
            Reveal { enabled: reveal,
                input {
                    class: "ui-marquee-pause ui-sr-only", id: "{id}-pause", r#type: "checkbox",
                    aria_label: "Pause motion for {label}",
                }
                label { class: "ui-marquee-label", r#for: "{id}-pause",
                    span { Icon { glyph: Glyph::Check } }
                    "Pause motion"
                }
                div { class: "ui-marquee-frame",
                    div { class: "ui-marquee-set", {children.clone()} }
                    div { class: "ui-marquee-set ui-marquee-copy", aria_hidden: "true", inert: true,
                        {children}
                    }
                }
            }
        }
    }
}

/// A quotation with its attribution. The adjacent name makes the avatar decorative.
#[component]
pub fn Testimonial(avatar: String, name: String, role: String, quote: String) -> Element {
    rsx! {
        figure { class: "ui-testimonial",
            figcaption {
                img { src: avatar, alt: "", width: "44", height: "44", loading: "lazy" }
                div {
                    span { class: "ui-testimonial-name", "{name}" }
                    span { class: "ui-testimonial-role", "{role}" }
                }
            }
            blockquote { "{quote}" }
        }
    }
}

pub(super) const CSS: &str = r#"
.ui-marquee { container-type:inline-size; --marquee-gap:var(--space-4); --marquee-shift:-100%;
  --marquee-axis:row; --marquee-motion:ui-marquee-across; --marquee-mask:to right }
.ui-marquee:dir(rtl) { --marquee-shift:100% }
.ui-marquee[data-axis=vertical] { --marquee-axis:column; --marquee-motion:ui-marquee-up;
  --marquee-mask:to bottom }
.ui-marquee-set { display:flex; flex-flow:var(--marquee-axis) wrap; gap:var(--marquee-gap);
  justify-content:center }
.ui-marquee-set > * { max-inline-size:100cqi }
.ui-marquee[data-axis=vertical] .ui-marquee-set { align-items:center }
.ui-marquee-copy { display:none }
.ui-marquee-label { display:flex; inline-size:fit-content; max-inline-size:100%;
  min-block-size:var(--ui-target); gap:var(--space-2); align-items:center; cursor:pointer;
  margin:0 0 var(--space-2) auto; color:var(--muted);
  font:var(--type-label); letter-spacing:var(--tracking-label); text-transform:uppercase }
.ui-marquee-label span { display:grid; border:var(--stroke-hairline) solid currentColor; flex:none }
.ui-marquee-pause:not(:checked) + .ui-marquee-label svg { visibility:hidden }
.ui-marquee-label:hover,.ui-preview-hover .ui-marquee-label { color:var(--text) }
.ui-marquee-label:active,.ui-preview-press .ui-marquee-label { background:var(--raised) }
.ui-marquee-pause:focus-visible + .ui-marquee-label,.ui-preview-focus .ui-marquee-label {
  outline:var(--stroke-focus) solid var(--focus); outline-offset:var(--stroke-offset) }
/* The default is a wrapped collection. Only a moving strip needs clipping and a second set.
   The end padding makes each translation include exactly one inter-set gap. */
@media (prefers-reduced-motion:no-preference) {
  :where(.ui-marquee-pause:not(:checked)) ~ .ui-marquee-frame {
    display:flex; flex-direction:var(--marquee-axis); overflow:clip }
  :where(.ui-marquee:not(:hover,:focus-within) .ui-marquee-pause:not(:checked)) ~ .ui-marquee-frame {
    mask-image:linear-gradient(var(--marquee-mask),transparent,currentColor 12%,currentColor 88%,transparent) }
  :where(.ui-marquee-pause:not(:checked)) ~ .ui-marquee-frame .ui-marquee-set {
    display:flex; flex:none; flex-wrap:nowrap; justify-content:space-around;
    min-inline-size:100%; padding-inline-end:var(--marquee-gap);
    animation:var(--marquee-motion) 60s linear infinite }
  :where(.ui-marquee-pause:not(:checked)) ~ .ui-marquee-frame .ui-marquee-set > * { flex:none }
  .ui-marquee[data-axis=vertical] .ui-marquee-pause:not(:checked) ~ .ui-marquee-frame {
    block-size:clamp(20rem,60svh,32rem) }
  .ui-marquee[data-axis=vertical] .ui-marquee-pause:not(:checked) ~ .ui-marquee-frame .ui-marquee-set {
    min-block-size:100%; padding-inline-end:0; padding-block-end:var(--marquee-gap) }
  .ui-marquee[data-reverse=true] .ui-marquee-frame .ui-marquee-set { animation-direction:reverse }
  .ui-marquee:is(:hover,:focus-within) .ui-marquee-frame .ui-marquee-set { animation-play-state:paused }
  /* The static catalog suppresses animations. Keep each strip scrollable there. */
  .gallery .ui-marquee-frame { overflow:auto; position:relative; mask-image:none }
  .gallery .ui-marquee-frame .ui-marquee-copy { display:none }
  @keyframes ui-marquee-across { to { transform:translateX(var(--marquee-shift)) } }
  @keyframes ui-marquee-up { to { transform:translateY(-100%) } }
  .ui-testimonial { transition:border-color var(--motion-base) var(--ease-standard) }
}
@media (prefers-reduced-motion:reduce) {
  .ui-marquee-pause,.ui-marquee-label { display:none }
}
.ui-testimonial { inline-size:min(100%,24rem); padding:var(--space-6); color:var(--text);
  background:var(--card); border:var(--stroke-hairline) solid var(--card-edge) }
.ui-marquee .ui-testimonial { inline-size:min(100cqi,24rem) }
.ui-testimonial:hover,.ui-preview-hover .ui-testimonial { border-color:var(--card-edge-hover) }
.ui-testimonial figcaption { display:flex; align-items:center; gap:var(--space-4); flex-wrap:wrap }
.ui-testimonial figcaption div { flex:1 1 8rem }
.ui-testimonial img { image-rendering:pixelated; object-fit:cover; flex:none }
.ui-testimonial-name { display:block; font:var(--type-subhead); letter-spacing:var(--tracking-subhead) }
.ui-testimonial-role { display:block; margin-block-start:var(--space-1); text-transform:uppercase;
  color:var(--muted); font:var(--type-caption); letter-spacing:var(--tracking-caption) }
.ui-testimonial blockquote { margin:var(--space-5) 0 0; font:var(--type-body); font-size:1.125rem; letter-spacing:var(--tracking-body) }
"#;

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    #[test]
    fn only_the_original_attribution_and_quote_are_exposed() {
        let html = dioxus::ssr::render_element(rsx! {
            Marquee { id: "quotes", label: "Build notes",
                Testimonial { avatar: "sail.svg", name: "Sail", role: "Builder", quote: "A new island." }
            }
        });
        assert!(html.contains("data-axis=\"horizontal\""));
        assert!(html.contains("aria-label=\"Build notes\""));
        assert!(html.contains("type=\"checkbox\""));
        assert!(html.contains("id=\"quotes-pause\""));
        assert!(html.contains("for=\"quotes-pause\""));
        assert_eq!(html.matches("ui-marquee-copy").count(), 1);
        let (original, copy) = html.split_once("ui-marquee-copy").unwrap();
        let attributes = html
            .split('<')
            .find(|tag| tag.contains("ui-marquee-copy"))
            .unwrap()
            .split_once('>')
            .unwrap()
            .0;
        assert!(attributes.contains("aria-hidden=\"true\""));
        assert!(attributes.contains(" inert"));
        for set in [original, copy] {
            assert!(set.contains("<figcaption>"));
            assert!(set.contains("alt=\"\""));
            assert!(set.contains(">Sail</span>"));
            assert!(set.contains(">Builder</span>"));
            assert_eq!(
                set.matches("<blockquote>A new island.</blockquote>")
                    .count(),
                1
            );
        }
    }

    #[test]
    fn both_axes_respect_motion_preferences_and_pause_for_reading() {
        let html = dioxus::ssr::render_element(rsx! {
            Marquee { id: "marks", label: "Project marks", vertical: true, reverse: true,
                span { "Reef" }
            }
        });
        assert!(html.contains("data-axis=\"vertical\""));
        assert!(html.contains("data-reverse=\"true\""));
        let (base, motion) = CSS
            .split_once("@media (prefers-reduced-motion:no-preference)")
            .unwrap();
        let (motion, reduced) = motion
            .split_once("@media (prefers-reduced-motion:reduce)")
            .unwrap();
        assert!(base.contains(".ui-marquee-copy { display:none }"));
        assert!(base.contains("flex-flow:var(--marquee-axis) wrap"));
        assert!(base.contains(".ui-marquee-set > * { max-inline-size:100cqi }"));
        assert!(!base.contains("animation:"));
        assert!(
            motion.contains("translateX(var(--marquee-shift))")
                && motion.contains("translateY(-100%)")
        );
        assert!(motion.contains(":where(.ui-marquee-pause:not(:checked)) ~ .ui-marquee-frame"));
        assert!(motion.contains(":is(:hover,:focus-within)"));
        assert!(motion.contains("animation-play-state:paused"));
        assert!(motion.contains("animation-direction:reverse"));
        assert!(reduced.contains(".ui-marquee-pause,.ui-marquee-label { display:none }"));
    }
}
