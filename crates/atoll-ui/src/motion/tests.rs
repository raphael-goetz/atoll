use super::*;

#[test]
fn server_html_has_no_hidden_or_pending_reveal_state() {
    let html = dioxus::ssr::render_element(rsx! {
        Reveal { class: "ui-stack", stagger_ms: 50,
            p { "New route" }
            AnimatedLink { href: "#pier", label: "Visit the pier" }
        }
        Reveal { enabled: false, "Live position" }
    });
    for cue in [
        "class=\"ui-reveal ui-stack\"",
        "data-reveal=\"ready\"",
        "data-reveal=\"off\"",
        "data-stagger=\"true\"",
        "--reveal-step:50ms",
        "New route",
        "Live position",
        "class=\"ui-animated-link\"",
        "href=\"#pier\"",
        "Visit the pier",
    ] {
        assert!(html.contains(cue), "missing {cue} in {html}");
    }
    for hidden in [
        "waiting",
        "opacity",
        "hidden",
        "display:none",
        "inert",
        "<script",
    ] {
        assert!(!html.contains(hidden), "{hidden} in {html}");
    }
    assert!(!CSS.contains("data-reveal=ready"));
}

#[test]
fn reduced_motion_and_keyboard_focus_bypass_the_entrance() {
    let css = crate::stylesheet();
    assert!(css.contains(".ui-reveal[data-reveal=waiting]:not(:focus-within)"));
    assert!(css.contains("animation-delay:min(250ms"));
    assert!(css.contains("transform:translateY(var(--space-1)); filter:blur(4px)"));
    let reduced = CSS
        .split_once("@media (prefers-reduced-motion:reduce)")
        .unwrap()
        .1;
    assert!(reduced.contains(".ui-reveal[data-reveal=waiting] { opacity:1 }"));
    assert!(reduced.contains("animation:none"));
    assert!(reduced.contains(".ui-animated-link span { transition:none }"));
    assert!(css.contains("::view-transition-new(*) { animation:none !important }"));
}

#[test]
fn each_veil_is_decorative_and_does_not_consume_pointer_events() {
    for (edge, label) in [
        (Side::Top, "top"),
        (Side::Right, "right"),
        (Side::Bottom, "bottom"),
        (Side::Left, "left"),
    ] {
        let html = dioxus::ssr::render_element(rsx! { ProgressiveBlur { edge, depth: 40 } });
        assert!(html.contains(&format!("data-edge=\"{label}\"")));
        assert!(html.contains("aria-hidden=\"true\""));
        assert!(html.contains("--blur-depth:40px"));
        assert!(CSS.contains(&format!("[data-edge={label}]")));
    }
    assert!(CSS.contains("pointer-events:none"));
    assert!(CSS.contains("backdrop-filter:blur("));
    assert!(CSS.contains(":focus-within > .ui-progressive-blur"));
}

#[test]
fn a_transition_applies_the_update_once_without_a_browser() {
    use std::{cell::Cell, rc::Rc};
    let count = Rc::new(Cell::new(0));
    let calls = count.clone();
    ViewTransition::start(move || calls.set(calls.get() + 1));
    assert_eq!(count.get(), 1);
}
