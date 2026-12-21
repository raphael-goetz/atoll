//! Pixel inspection at whole multiples of the source dimensions.

use super::carousel::step;
use crate::{Glyph, Modal, Toolbar, ToolbarAction, ToolbarPriority};
use dioxus::prelude::*;

/// One image with a trusted source, meaningful text alternative and intrinsic pixel size.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LightboxImage {
    /// Local or otherwise trusted image URL.
    pub src: String,
    /// Description of what can be seen in the image.
    pub alt: String,
    /// Width in source pixels.
    pub width: u32,
    /// Height in source pixels.
    pub height: u32,
}

impl LightboxImage {
    /// Describe the original image, before any thumbnail cropping or scaling.
    pub fn new(src: impl Into<String>, alt: impl Into<String>, width: u32, height: u32) -> Self {
        Self {
            src: src.into(),
            alt: alt.into(),
            width,
            height,
        }
    }
}

const MAX_ZOOM: u8 = 32;

fn zoom_step(current: u8, delta: i8) -> u8 {
    current.saturating_add_signed(delta).clamp(1, MAX_ZOOM)
}

/// Mount while open and remove on dismissal. The shared [`Modal`] handles
/// Escape, focus trapping and focus return. Supply a document-unique `id`.
///
/// `initial_index` is zero-based. `initial_zoom` defaults to actual size and
/// is clamped to 1–32×. Page Up / Page Down switch images, + and − zoom,
/// and 0 restores actual size. Focus the scroll region to pan with arrows.
#[component]
pub fn Lightbox(
    id: String,
    title: String,
    images: Vec<LightboxImage>,
    #[props(default)] initial_index: usize,
    #[props(default = 1)] initial_zoom: u8,
    on_dismiss: EventHandler<()>,
) -> Element {
    use ToolbarPriority::{Primary, Secondary};

    let count = images.len();
    let mut index = use_signal(|| initial_index);
    let active = index().min(count.saturating_sub(1));
    let mut zoom = use_signal(|| zoom_step(initial_zoom, 0));
    let scale = zoom();
    let mut navigate = move |forward| {
        if count > 1 {
            index.set(step(active, count, forward));
        }
    };
    let viewport = format!("{id}-image");
    let mut resize = move |delta| zoom.set(zoom_step(zoom(), delta));
    let toolbar_label = format!("{title} image controls");
    let mut actions = Vec::new();
    if count > 1 {
        actions.push(
            ToolbarAction::new("Previous image", Primary, move || navigate(false))
                .icon_only(Glyph::ChevronRight)
                .controls(viewport.clone()),
        );
        actions.push(
            ToolbarAction::new("Next image", Primary, move || navigate(true))
                .icon_only(Glyph::ChevronRight)
                .controls(viewport.clone()),
        );
    }
    let priority = if count > 1 { Secondary } else { Primary };
    actions.push(
        ToolbarAction::new("Zoom out", priority, move || resize(-1))
            .controls(viewport.clone())
            .disabled(scale == 1),
    );
    actions.push(
        ToolbarAction::new("Zoom in", priority, move || resize(1))
            .controls(viewport.clone())
            .disabled(scale == MAX_ZOOM),
    );
    rsx! {
        div {
            class: "ui-lightbox",
            onkeydown: move |event| {
                if count == 0 || event.is_composing() || !event.default_action_enabled()
                    || event.modifiers().intersects(Modifiers::CONTROL | Modifiers::META | Modifiers::ALT) {
                    return;
                }
                match event.key() {
                    Key::PageUp | Key::ArrowLeft => navigate(false),
                    Key::PageDown | Key::ArrowRight => navigate(true),
                    Key::Character(key) if key == "+" || key == "=" => resize(1),
                    Key::Character(key) if key == "-" => resize(-1),
                    Key::Character(key) if key == "0" => zoom.set(1),
                    _ => return,
                }
                event.prevent_default();
                event.stop_propagation();
            },
            Modal { id, title, on_dismiss,
                if let Some(image) = images.get(active) {
                    div { class: "ui-lightbox-layout",
                        ImageViewport { id: viewport.clone(), image: image.clone(), active, scale }
                        div { class: "ui-lightbox-controls",
                            onkeydown: move |event| {
                                // Arrows move between tools or through their menu, never to another image.
                                if matches!(event.key(), Key::ArrowLeft | Key::ArrowRight) {
                                    event.stop_propagation();
                                }
                            },
                            p { role: "status", class: "ui-caption", aria_atomic: "true",
                                "Image {active + 1} of {count} · {scale}×"
                                span { class: "ui-sr-only", " · {image.alt}" }
                            }
                            Toolbar { label: toolbar_label, actions }
                        }
                        p { id: "{viewport}-help", class: "ui-lightbox-help",
                            "Drag or use the arrow keys on the image to pan. Press 0 for actual size."
                            if count > 1 { " Page Up and Page Down switch images." }
                        }
                    }
                } else {
                    p { role: "status", "No images to show." }
                }
            }
        }
    }
}

#[component]
fn ImageViewport(id: String, image: LightboxImage, active: usize, scale: u8) -> Element {
    // Measure the pan relative to the image center in source pixels. A zoom
    // keeps that point in view, even as the browser clamps the scroll range.
    let mut pan_offset = use_signal(|| (active, 0.0, 0.0));
    #[cfg(target_arch = "wasm32")]
    use_effect(use_reactive(
        (&id, &active, &scale),
        move |(id, active, scale)| {
            if let Some(view) = web_sys::window()
                .and_then(|window| window.document())
                .and_then(|document| document.get_element_by_id(&id))
            {
                let (last, x, y) = *pan_offset.peek();
                let factor = if last == active {
                    f64::from(scale)
                } else {
                    0.0
                };
                view.set_scroll_left(
                    (view.scroll_width() - view.client_width()) / 2 + (x * factor).round() as i32,
                );
                view.set_scroll_top(
                    (view.scroll_height() - view.client_height()) / 2 + (y * factor).round() as i32,
                );
            }
        },
    ));
    rsx! {
        div {
            id: "{id}", class: "ui-lightbox-image", role: "region", tabindex: "0",
            aria_label: "Image viewport", aria_describedby: "{id}-help",
            onkeydown: move |event| {
                // Leave horizontal arrows to native scrolling while the viewport owns focus.
                if matches!(event.key(), Key::ArrowLeft | Key::ArrowRight) {
                    event.stop_propagation();
                }
            },
            onpointerdown: move |event| pan(event, true),
            onpointermove: move |event| pan(event, false),
            onscroll: move |event| {
                let x = event.scroll_left() - f64::from(event.scroll_width() - event.client_width()) / 2.0;
                let y = event.scroll_top() - f64::from(event.scroll_height() - event.client_height()) / 2.0;
                pan_offset.set((active, x / f64::from(scale), y / f64::from(scale)));
            },
            // Replace only the picture so keyboard focus stays on the viewport.
            for item in [image] {
                PixelImage { key: "{active}-{item.src}", image: item, scale }
            }
        }
    }
}

#[component]
fn PixelImage(image: LightboxImage, scale: u8) -> Element {
    let mut failed = use_signal(|| false);
    let width = image.width.saturating_mul(scale.into());
    let height = image.height.saturating_mul(scale.into());
    if failed() || image.src.trim().is_empty() || width == 0 || height == 0 {
        return rsx! { p { role: "alert", "Image unavailable. {image.alt}" } };
    }
    rsx! {
        img { class: "ui-pixelated", src: image.src, alt: image.alt, width: "{width}",
            height: "{height}", draggable: "false", referrerpolicy: "no-referrer",
            onerror: move |_| failed.set(true) }
    }
}

// Touch, wheel, scrollbar and keyboard scrolling are native. Capture the
// primary mouse pointer until release or cancellation for click-and-drag pan.
fn pan(_event: PointerEvent, _start: bool) {
    #[cfg(target_arch = "wasm32")]
    {
        use dioxus::web::WebEventExt;
        use wasm_bindgen::JsCast;
        let Some(event) = _event.try_as_web_event() else {
            return;
        };
        if event.pointer_type() != "mouse" {
            return;
        }
        let Some(view) = event
            .target()
            .and_then(|t| t.dyn_into::<web_sys::Element>().ok())
        else {
            return;
        };
        if _start && event.button() == 0 {
            let _ = view.set_pointer_capture(event.pointer_id());
        } else if view.has_pointer_capture(event.pointer_id()) {
            view.set_scroll_left(view.scroll_left() - event.movement_x());
            view.set_scroll_top(view.scroll_top() - event.movement_y());
        }
    }
}

pub(super) const CSS: &str = r#"
.ui .ui-lightbox > dialog.ui-modal:modal {
  inset:0; margin:0; inline-size:100%; max-inline-size:100%; block-size:100dvh; max-block-size:100dvh
}
.ui-lightbox > dialog > .ui-panel-actions { display:none }
.ui-lightbox > dialog > .ui-panel-body { flex:1 1 auto }
.ui-lightbox-layout {
  display:grid; grid-template-rows:minmax(8rem,1fr) auto auto; grid-template-columns:minmax(0,1fr);
  container:ui-lightbox / inline-size;
  block-size:100%; gap:var(--space-4)
}
.ui-lightbox-image {
  display:flex; overflow:auto; position:relative; overscroll-behavior:contain; direction:ltr; cursor:grab;
  background:var(--canvas); border:var(--stroke-hairline) solid var(--card-edge);
  user-select:none; overflow-anchor:none
}
.ui-lightbox-image:active { cursor:grabbing }
.ui-lightbox-image > * { margin:auto; flex:none; pointer-events:none }
.ui-lightbox-image > p { max-inline-size:100%; padding:var(--space-4) }
.ui-lightbox-controls { display:grid; align-items:center; grid-template-columns:minmax(0,1fr); gap:var(--space-2) }
.ui-lightbox-controls .ui-toolbar-action:first-child .ui-icon { rotate:180deg }
@container ui-lightbox (width >= 28rem) {
  .ui-lightbox-controls { grid-template-columns:fit-content(40%) minmax(0,1fr) }
  .ui-lightbox-controls .ui-toolbar { justify-content:flex-end }
}
.ui-lightbox-help { color:var(--muted) }
.ui-lightbox > dialog:not(:modal) .ui-lightbox-image { block-size:clamp(12rem,40dvh,26rem) }
"#;

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    fn render(root: fn() -> Element) -> String {
        let mut dom = VirtualDom::new(root);
        dom.rebuild_in_place();
        dioxus::ssr::render(&dom)
    }

    #[test]
    fn zoom_uses_whole_steps_and_stops_at_both_limits() {
        assert_eq!(zoom_step(0, -1), 1);
        assert_eq!(zoom_step(1, -1), 1);
        for scale in 1..MAX_ZOOM {
            assert_eq!(zoom_step(scale, 1), scale + 1);
            assert_eq!(zoom_step(scale + 1, -1), scale);
        }
        assert_eq!(zoom_step(MAX_ZOOM, 1), MAX_ZOOM);
        assert_eq!(zoom_step(u8::MAX, 1), MAX_ZOOM);
    }

    #[test]
    fn viewer_names_the_modal_image_and_pan_region_and_scales_source_pixels() {
        let html = render(|| {
            rsx! {
                Lightbox { id: "art", title: "Tile details", initial_index: 1, initial_zoom: 3,
                    images: vec![LightboxImage::new("one.png", "Pier", 16, 16),
                        LightboxImage::new("two.png", "Harbor", 32, 16)], on_dismiss: |_| {} }
            }
        });
        for part in [
            "role=\"dialog\"",
            "aria-modal=\"true\"",
            "aria-labelledby=\"art-title\"",
            "aria-label=\"Close\"",
            "aria-label=\"Image viewport\"",
            "aria-describedby=\"art-image-help\"",
            "tabindex=\"0\"",
            "class=\"ui-pixelated\"",
            "alt=\"Harbor\"",
            "width=\"96\"",
            "height=\"48\"",
            "Image 2 of 2 · 3×",
            "role=\"toolbar\" aria-label=\"Tile details image controls\"",
            "aria-label=\"More for Tile details image controls\"",
            "Previous image",
            "Next image",
            "Zoom in",
            "Zoom out",
        ] {
            assert!(html.contains(part), "missing {part} in {html}");
        }
        assert_eq!(html.matches("aria-controls=\"art-image\"").count(), 4);
        assert_eq!(html.matches("data-priority=\"primary\"").count(), 2);
        assert_eq!(html.matches("data-priority=\"secondary\"").count(), 2);
        assert!(!html.contains("one.png"));
    }

    #[test]
    fn a_single_image_keeps_zoom_controls_visible_even_on_a_phone() {
        let html = render(|| {
            rsx! {
                Lightbox { id: "art", title: "Tile", images: vec![LightboxImage::new("pier.png", "Pier", 16, 16)],
                    on_dismiss: |_| {} }
            }
        });
        assert_eq!(html.matches("data-priority=\"primary\"").count(), 2);
        assert_eq!(html.matches("aria-controls=\"art-image\"").count(), 2);
        assert!(!html.contains("Previous image"));
        assert!(!html.contains("More for"));
        assert!(html.contains("Zoom in") && html.contains("Zoom out"));
        assert!(html.contains(" disabled"));
    }

    #[test]
    fn empty_and_missing_images_have_a_text_fallback() {
        let html = render(|| {
            rsx! {
                Lightbox { id: "empty", title: "Empty album", images: vec![], on_dismiss: |_| {} }
                Lightbox { id: "missing", title: "Tile", initial_index: 99,
                    images: vec![LightboxImage::new("", "Stone", 16, 16)], on_dismiss: |_| {} }
            }
        });
        assert!(html.contains("No images to show."));
        assert!(html.contains("Image unavailable. Stone"));
        assert!(!html.contains("<img"));
        assert_eq!(html.matches("aria-label=\"Close\"").count(), 2);
    }
}
