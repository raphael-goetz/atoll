//! Optional motion for editorial content. The static document is always readable.

use crate::Side;
use dioxus::prelude::*;

#[cfg(feature = "gallery")]
mod art;
#[cfg(target_arch = "wasm32")]
mod browser;
#[cfg(feature = "gallery")]
mod gallery;
#[cfg(feature = "gallery")]
pub use gallery::MotionGallery;

#[cfg(target_arch = "wasm32")]
pub(crate) use browser::{method, use_reduced_motion};

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn use_reduced_motion() -> ReadSignal<bool> {
    use_signal(|| true).into()
}

/// Reveal this block once when it first intersects the viewport. A nonzero
/// `stagger_ms` animates direct element children separately. Delay is capped
/// at 250 ms so a long list cannot hold up an interaction. Set `enabled` to
/// false for live data, or to avoid nesting entrances.
#[component]
pub fn Reveal(
    #[props(default = true)] enabled: bool,
    #[props(default)] stagger_ms: u16,
    class: Option<String>,
    children: Element,
) -> Element {
    let class = class.map_or_else(|| "ui-reveal".into(), |name| format!("ui-reveal {name}"));
    let mut phase = use_signal(|| {
        #[cfg(target_arch = "wasm32")]
        if enabled && browser::can_observe() {
            return "waiting";
        }
        "ready"
    });
    let mut attrs = Vec::new();
    if stagger_ms > 0 {
        attrs.push(Attribute::new(
            "--reveal-step",
            format!("{}ms", stagger_ms.min(250)),
            Some("style"),
            false,
        ));
    }
    // Dioxus Web's visible event is backed by a shared IntersectionObserver
    // and web_sys::IntersectionObserverEntry. Removing the listener unobserves
    // this node. Only a browser with the API can enter the waiting state.
    #[cfg(target_arch = "wasm32")]
    if enabled && matches!(phase(), "waiting" | "enter") {
        attrs.push(dioxus::html::onvisible(move |event: VisibleEvent| {
            if *phase.peek() != "waiting" || matches!(event.is_intersecting(), Ok(false)) {
                return;
            }
            if browser::motion_allowed() {
                phase.set("enter");
                spawn(async move {
                    // Retire the selector after the slowest child so subsequent
                    // list edits and preference changes cannot replay the entrance.
                    gloo_timers::future::TimeoutFuture::new(600).await;
                    phase.set("shown");
                });
            } else {
                phase.set("shown");
            }
        }));
    }
    rsx! {
        div {
            class, "data-reveal": if enabled { phase() } else { "off" },
            "data-stagger": (stagger_ms > 0).then_some("true"),
            onfocusin: move |_| {
                if matches!(*phase.peek(), "waiting" | "enter") {
                    phase.set("shown");
                }
            },
            ..attrs,
            {children}
        }
    }
}

/// A decorative veil over one physical edge. Put this after the scrolling
/// child inside a positioned wrapper. `depth` is measured in CSS pixels.
#[component]
pub fn ProgressiveBlur(#[props(default)] edge: Side, #[props(default = 64)] depth: u16) -> Element {
    let edge = match edge {
        Side::Top => "top",
        Side::Right => "right",
        Side::Bottom => "bottom",
        Side::Left => "left",
    };
    let sizing = vec![Attribute::new(
        "--blur-depth",
        format!("{depth}px"),
        Some("style"),
        false,
    )];
    rsx! {
        div { class: "ui-progressive-blur", "data-edge": edge, aria_hidden: "true", ..sizing }
    }
}

/// Native navigation link with a persistent underline and a thicker sweep on
/// hover or focus. The owner supplies a trusted destination.
#[component]
pub fn AnimatedLink(href: String, label: String) -> Element {
    rsx! { a { class: "ui-animated-link", href, span { "{label}" } } }
}

/// Progressive enhancement for an in-document state change.
pub struct ViewTransition;

impl ViewTransition {
    /// Apply a synchronous state update exactly once. With browser support
    /// and a motion preference, the browser snapshots either side of the
    /// update. All other environments apply it immediately.
    pub fn start(update: impl FnOnce() + 'static) {
        #[cfg(target_arch = "wasm32")]
        browser::transition(update);
        #[cfg(not(target_arch = "wasm32"))]
        update();
    }
}

pub(super) fn stylesheet() -> String {
    [
        CSS,
        #[cfg(feature = "gallery")]
        gallery::CSS,
    ]
    .join("\n")
}

const CSS: &str = r#"
@media (prefers-reduced-motion:no-preference) {
  .ui-reveal[data-reveal=waiting]:not(:focus-within) { opacity:0 }
  .ui-reveal[data-reveal=enter]:not([data-stagger],:focus-within),
  .ui-reveal[data-reveal=enter][data-stagger]:not(:focus-within) > * {
    animation:ui-reveal-in var(--motion-slow) var(--ease-standard) backwards;
  }
  .ui-reveal[data-reveal=enter][data-stagger] > :nth-child(2) { --reveal-order:1 }
  .ui-reveal[data-reveal=enter][data-stagger] > :nth-child(3) { --reveal-order:2 }
  .ui-reveal[data-reveal=enter][data-stagger] > :nth-child(4) { --reveal-order:3 }
  .ui-reveal[data-reveal=enter][data-stagger] > :nth-child(5) { --reveal-order:4 }
  .ui-reveal[data-reveal=enter][data-stagger] > :nth-child(n+6) { --reveal-order:5 }
  .ui-reveal[data-reveal=enter][data-stagger]:not(:focus-within) > * {
    animation-delay:min(250ms,calc(var(--reveal-order,0) * var(--reveal-step)));
  }
  @keyframes ui-reveal-in {
    from { opacity:0; transform:translateY(var(--space-1)); filter:blur(4px) }
    to { opacity:1; transform:none; filter:none }
  }
  .ui-animated-link span { transition:background-size var(--motion-base) var(--ease-standard) }
}
.ui-animated-link { max-inline-size:100%; text-decoration:none }
.ui-animated-link span {
  text-decoration:underline; text-decoration-thickness:var(--stroke-hairline); text-underline-offset:3px;
  background:linear-gradient(currentColor,currentColor) left bottom / 0 var(--stroke-strong) no-repeat;
}
.ui-animated-link:dir(rtl) span { background-position:right bottom }
.ui-animated-link:is(:hover,:focus,.ui-preview-hover *,.ui-preview-focus *,:active,.ui-preview-press *) span {
  background-size:100% var(--stroke-strong)
}
.ui-animated-link:is(:active,.ui-preview-press *) { color:var(--text) }
.ui-preview-focus .ui-animated-link { outline:var(--stroke-focus) solid var(--focus); outline-offset:var(--stroke-offset) }
.ui-progressive-blur {
  position:absolute; pointer-events:none; inset:0; --blur-surface:var(--canvas);
  background:linear-gradient(var(--blur-direction),transparent,var(--blur-surface));
}
.ui-progressive-blur[data-edge=top] { bottom:auto; --blur-direction:to top }
.ui-progressive-blur[data-edge=right] { left:auto; --blur-direction:to right }
.ui-progressive-blur[data-edge=bottom] { top:auto; --blur-direction:to bottom }
.ui-progressive-blur[data-edge=left] { right:auto; --blur-direction:to left }
.ui-progressive-blur:is([data-edge=top],[data-edge=bottom]) { height:min(50%,var(--blur-depth)) }
.ui-progressive-blur:is([data-edge=left],[data-edge=right]) { width:min(50%,var(--blur-depth)) }
.ui-progressive-blur::before,.ui-progressive-blur::after {
  content:""; position:absolute; inset:0; backdrop-filter:blur(2px);
  mask-image:linear-gradient(var(--blur-direction),transparent,currentColor 65%);
}
.ui-progressive-blur::after {
  backdrop-filter:blur(6px); mask-image:linear-gradient(var(--blur-direction),transparent 30%,currentColor);
}
:focus-within > .ui-progressive-blur { visibility:hidden }
@media (prefers-reduced-motion:reduce) {
  .ui-reveal[data-reveal=waiting] { opacity:1 }
  .ui-reveal[data-reveal=enter],.ui-reveal[data-reveal=enter] > * { animation:none }
  .ui-animated-link span { transition:none }
}
@media (forced-colors:active) {
  .ui-progressive-blur { display:none }
  .ui-animated-link:is(:hover,:focus) span { text-decoration-thickness:var(--stroke-strong) }
}
"#;

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;
