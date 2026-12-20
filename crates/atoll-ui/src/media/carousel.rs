use dioxus::prelude::*;

use crate::{Button, EmptyKind, EmptyState, Glyph, motion::use_reduced_motion};

pub(super) fn step(index: usize, count: usize, forward: bool) -> usize {
    let last = count.saturating_sub(1);
    match (forward, index.min(last)) {
        (true, current) if current < last => current + 1,
        (true, _) => 0,
        (false, 0) => last,
        (false, current) => current - 1,
    }
}

fn nearest(left: f64, width: i32, count: usize) -> usize {
    let index = (left.abs() / f64::from(width.max(1))).round() as usize;
    index.min(count.saturating_sub(1))
}

fn scroll(_id: &str, _next: usize) {
    #[cfg(target_arch = "wasm32")]
    if let Some(view) = web_sys::window()
        .and_then(|window| window.document())
        .and_then(|doc| doc.get_element_by_id(_id))
    {
        let rtl = view.matches(":dir(rtl)").unwrap_or_default();
        let offset = view.get_bounding_client_rect().width() * _next as f64;
        view.scroll_to_with_x_and_y(if rtl { -offset } else { offset }, 0.0);
    }
}

// A mouse click can focus the rotation button before activating it. Only
// keyboard focus should change its action in between those two events.
fn keyboard_focus(_event: &FocusEvent) -> bool {
    #[cfg(target_arch = "wasm32")]
    {
        use dioxus::web::WebEventExt;
        use wasm_bindgen::JsCast;
        if let Some(target) = _event
            .try_as_web_event()
            .and_then(|e| e.target())
            .and_then(|target| target.dyn_into::<web_sys::Element>().ok())
        {
            return target.matches(":focus-visible").unwrap_or(true);
        }
    }
    true
}

fn direction(event: &KeyboardEvent) -> Option<bool> {
    if !event.default_action_enabled() || event.is_composing() || !event.modifiers().is_empty() {
        return None;
    }
    let right = match event.key() {
        Key::ArrowRight => true,
        Key::ArrowLeft => false,
        _ => return None,
    };
    // Leave arrow keys inside slide content to its own controls.
    #[cfg(target_arch = "wasm32")]
    {
        use dioxus::web::WebEventExt;
        use wasm_bindgen::JsCast;
        let target = event
            .try_as_web_event()?
            .target()?
            .dyn_into::<web_sys::Element>()
            .ok()?;
        if !target
            .matches(".ui-carousel-track, .ui-carousel-controls .ui-btn")
            .ok()?
        {
            return None;
        }
        return Some(right ^ target.matches(":dir(rtl)").unwrap_or_default());
    }
    #[cfg(not(target_arch = "wasm32"))]
    Some(right)
}

/// A named, single-slide viewport with native scrolling and wrapping arrow controls.
///
/// Use an accessible `label` without the word “carousel”. Each element in
/// `slides` is one page. Reserve `id` for the scroll track. Optional rotation
/// advances every six seconds. Keyboard focus and manual navigation stop it
/// until requested again. Hover suspends it and reduced motion disables it.
#[component]
pub fn Carousel(
    id: String,
    label: String,
    slides: Vec<Element>,
    #[props(default)] autoplay: bool,
) -> Element {
    let mut current = use_signal(|| 0usize);
    let mut paused = use_signal(|| false);
    let mut hovered = use_signal(|| false);
    let reduced = use_reduced_motion();
    let count = slides.len();
    let selected = current().min(count.saturating_sub(1));
    let position = selected + 1;
    // Keep every slide accessible through native scrolling in static HTML.
    let mounted = cfg!(target_arch = "wasm32");
    let can_rotate = autoplay && count > 1;
    let rotating = can_rotate && mounted && !reduced() && !paused() && !hovered();

    // Scroll this track alone. Scrolling the target slide into view would also
    // move the enclosing workspace during autoplay.
    let track_id = id.clone();
    let advance = use_callback(move |forward| {
        let next = step(*current.peek(), count, forward);
        current.set(next);
        scroll(&track_id, next);
    });
    let mut manual = move |forward| {
        paused.set(true);
        advance.call(forward);
    };

    // Restart the timer after a pause instead of resuming a partial interval.
    #[cfg(target_arch = "wasm32")]
    use_resource(use_reactive((&rotating,), move |(running,)| async move {
        if running {
            loop {
                gloo_timers::future::TimeoutFuture::new(6_000).await;
                advance.call(true);
            }
        }
    }));

    if count == 0 {
        return rsx! {
            EmptyState { kind: EmptyKind::FirstUse, compact: true,
                title: label, guidance: "No slides to show." }
        };
    }

    rsx! {
        div {
            class: "ui-carousel", role: "group", aria_roledescription: "carousel", aria_label: "{label}",
            onmouseenter: move |_| hovered.set(true),
            onmouseleave: move |_| hovered.set(false),
            onfocusin: move |event| {
                if keyboard_focus(&event) { paused.set(true); }
            },
            onkeydown: move |event| {
                if count > 1 && let Some(forward) = direction(&event)
                {
                    event.prevent_default();
                    event.stop_propagation();
                    manual(forward);
                }
            },
            div { class: "ui-row ui-carousel-controls", "data-mounted": "{mounted}",
                span { class: "ui-caption ui-carousel-count", aria_hidden: "true", "{position} / {count}" }
                if can_rotate {
                    span { class: "ui-carousel-rotation",
                        Button {
                            label: if paused() { "Start slide rotation" } else { "Pause slide rotation" },
                            icon: if paused() { Glyph::Play } else { Glyph::Pause },
                            controls: id.clone(), icon_only: true, on_press: move |_| paused.toggle(),
                        }
                    }
                }
                span { class: "ui-carousel-previous",
                    Button {
                        label: "Previous slide", icon: Glyph::ChevronRight, icon_only: true,
                        controls: id.clone(), disabled: count < 2, on_press: move |_| manual(false),
                    }
                }
                Button {
                    label: "Next slide", icon: Glyph::ChevronRight, icon_only: true,
                    controls: id.clone(), disabled: count < 2, on_press: move |_| manual(true),
                }
            }
            div {
                id, class: "ui-carousel-track", tabindex: (count > 1).then_some("0"),
                role: "group", aria_label: "Slides", aria_atomic: "false",
                aria_live: if rotating { "off" } else { "polite" },
                onpointerdown: move |_| paused.set(true),
                onscroll: move |event| {
                    let index = nearest(event.scroll_left(), event.client_width(), count);
                    if index != *current.peek() { current.set(index); }
                },
                if mounted {
                    span { class: "ui-sr-only", "Slide {position} of {count}" }
                }
                for (index, slide) in slides.into_iter().enumerate() {
                    div {
                        class: "ui-carousel-slide", key: "{index}", role: "group",
                        aria_roledescription: "slide", aria_label: "{index + 1} of {count}",
                        // Boolean HTML attributes must be absent on the active page.
                        inert: (mounted && index != selected).then_some(true),
                        {slide}
                    }
                }
            }
        }
    }
}

pub(super) const CSS: &str = r#"
.ui-carousel { display:grid; grid-template-columns:minmax(0,1fr); gap:var(--space-3) }
.ui-carousel-controls { flex-wrap:nowrap }
.ui-carousel-controls[data-mounted=false]:not(.gallery *) { display:none }
.ui-carousel-count { margin-inline-end:auto; font-variant-numeric:tabular-nums }
.ui-carousel-previous,.ui-carousel-rotation { display:flex }
.ui-carousel-previous .ui-icon { rotate:180deg }
.ui-carousel-track { display:flex; position:relative; overflow-x:auto; scroll-snap-type:x mandatory;
  overscroll-behavior-x:contain; scrollbar-width:thin }
/* Keep the focus ring inside the scrollport without changing the snap distance. */
.ui-carousel-slide { flex:0 0 100%; scroll-snap-align:start; padding:var(--space-1) }
@media (prefers-reduced-motion:no-preference) {
  .ui-carousel-track[aria-live=off] { scroll-behavior:smooth }
}
@media (prefers-reduced-motion:reduce) {
  .ui-carousel-rotation { display:none }
  .ui-carousel-track { scroll-behavior:auto }
}
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_directions_wrap_and_short_lists_stay_in_bounds() {
        assert_eq!(step(0, 3, false), 2);
        assert_eq!(step(2, 3, true), 0);
        assert_eq!(step(1, 3, false), 0);
        assert_eq!(step(1, 3, true), 2);
        for forward in [true, false] {
            assert_eq!(step(0, 0, forward), 0);
            assert_eq!(step(0, 1, forward), 0);
            assert_eq!(step(usize::MAX, 1, forward), 0);
        }
    }

    #[test]
    fn swipes_select_the_nearest_page_in_either_direction() {
        assert_eq!(nearest(119.0, 240, 3), 0);
        assert_eq!(nearest(121.0, 240, 3), 1);
        assert_eq!(nearest(-240.0, 240, 3), 1);
        assert_eq!(nearest(730.0, 240, 3), 2);
        assert_eq!(nearest(0.0, 0, 0), 0);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn static_track_exposes_all_slides_and_defaults_to_manual() {
        let html = dioxus::ssr::render_element(rsx! {
            Carousel { id: "maps", label: "Map views",
                slides: vec![rsx! { "Wharf" }, rsx! { "Beacon" }] }
        });
        for part in [
            "aria-roledescription=\"carousel\"",
            "aria-label=\"Map views\"",
            "aria-label=\"Previous slide\"",
            "aria-label=\"Next slide\"",
            "aria-live=\"polite\"",
            "aria-atomic=\"false\"",
            "aria-label=\"1 of 2\"",
            "aria-label=\"2 of 2\"",
            "Wharf",
            "Beacon",
            "tabindex=\"0\"",
            "1 / 2",
        ] {
            assert!(html.contains(part), "{part}");
        }
        assert_eq!(html.matches("aria-roledescription=\"slide\"").count(), 2);
        assert_eq!(html.matches("aria-controls=\"maps\"").count(), 2);
        assert!(!html.contains(" inert"));
        assert!(!html.contains("slide rotation"));
        assert!(CSS.contains("scroll-snap-type:x mandatory"));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn rotation_control_precedes_navigation_and_respects_reduced_motion() {
        let html = dioxus::ssr::render_element(rsx! {
            Carousel { id: "builds", label: "Builds", autoplay: true,
                slides: vec![rsx! { "First" }, rsx! { "Second" }] }
        });
        let (before, after) = html.split_once("Pause slide rotation").unwrap();
        assert_eq!(before.matches("<button").count(), 1);
        assert!(after.contains("Previous slide"));
        assert!(!html.contains("aria-pressed"));
        assert!(CSS.contains("@media (prefers-reduced-motion:reduce)"));
        assert!(CSS.contains(".ui-carousel-rotation { display:none }"));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn empty_and_single_page_collections_offer_no_navigation() {
        let html = dioxus::ssr::render_element(rsx! {
            Carousel { id: "empty", label: "Builds", slides: vec![], autoplay: true }
            Carousel { id: "one", label: "Maps", slides: vec![rsx! { "Harbor" }], autoplay: true }
        });
        assert!(html.contains("No slides to show."));
        assert_eq!(html.matches("<button").count(), 2);
        assert_eq!(html.matches(" disabled").count(), 2);
        assert!(!html.contains("slide rotation"));
    }
}
