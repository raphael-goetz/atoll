use crate::{Button, ButtonVariant, ControlSize, Glyph, Icon};
use dioxus::{html::input_data::MouseButton, prelude::*};
use std::collections::VecDeque;

/// Urgency and persistence of feedback.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ToastKind {
    /// Persistent message without a status.
    Neutral,
    /// Persistent result of a successful operation.
    Success,
    /// Persistent information that might not appear anywhere else.
    Info,
    /// Immediate attention required. Announced assertively.
    Danger,
    /// A duplicate of a result also available in the originating view.
    Copy,
    /// Persistent acknowledgment, presented like [`Self::Success`].
    Saved,
    /// Persistent, non-urgent warning.
    Warning,
    /// Immediate failure, presented like [`Self::Danger`].
    Error,
}

impl ToastKind {
    fn policy(self) -> Self {
        match self {
            Self::Saved => Self::Success,
            Self::Error => Self::Danger,
            kind => kind,
        }
    }

    fn presentation(self) -> (&'static str, Glyph) {
        match self {
            Self::Neutral => ("neutral", Glyph::Chat),
            Self::Saved | Self::Success => ("success", Glyph::Check),
            Self::Warning => ("warning", Glyph::Warning),
            Self::Error | Self::Danger => ("danger", Glyph::Close),
            Self::Info => ("info", Glyph::Activity),
            Self::Copy => ("info", Glyph::Copy),
        }
    }
}

/// An individual notice. IDs must be unique over the lifetime of the queue.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Toast {
    /// Identity independent of queue position.
    pub id: u64,
    /// Feedback policy.
    pub kind: ToastKind,
    /// Short, complete result.
    pub summary: String,
    /// Optional explanation.
    pub detail: Option<String>,
    /// An available operation. Actionable notices never expire automatically.
    pub action: Option<String>,
}

/// Owner-managed queue. At most three messages are visible at once.
#[derive(Clone, Default, PartialEq, Eq, Debug)]
pub struct ToastQueue(VecDeque<Toast>);

impl ToastQueue {
    /// Suppress duplicate IDs and repeated messages without actions.
    pub fn push(&mut self, toast: Toast) {
        if !self.0.iter().any(|t| {
            t.id == toast.id
                || (t.action.is_none()
                    && toast.action.is_none()
                    && t.kind.policy() == toast.kind.policy()
                    && t.summary == toast.summary
                    && t.detail == toast.detail)
        }) {
            self.0.push_back(toast);
        }
    }

    /// Remove a resolved or dismissed notice.
    pub fn dismiss(&mut self, id: u64) {
        self.0.retain(|t| t.id != id);
    }

    /// Visible notices in arrival order.
    pub fn visible(&self) -> impl Iterator<Item = &Toast> {
        self.0.iter().take(3)
    }
}

/// Owner handles delivery and acknowledges resolution by updating the queue.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToastIntent {
    /// Dismissed by the operator or timed out.
    Dismiss(u64),
    /// Operator chose the named action.
    Act(u64),
}

/// Place inside the owning view or open dialog. No focus is taken on arrival.
#[component]
pub fn ToastStack(queue: ToastQueue, on_intent: EventHandler<ToastIntent>) -> Element {
    if queue.0.is_empty() {
        return rsx! {};
    }
    rsx! { VisibleStack { queue, on_intent } }
}

// Keep DOM listeners scoped to a nonempty stack.
#[component]
fn VisibleStack(queue: ToastQueue, on_intent: EventHandler<ToastIntent>) -> Element {
    #[cfg(target_arch = "wasm32")]
    let clearance = {
        // Moving between notices must preserve the control that led into the stack.
        use_context_provider(|| FocusOrigin(Signal::new(None)));
        use_clearance(&queue)
    };
    #[cfg(not(target_arch = "wasm32"))]
    let clearance = Vec::<Attribute>::new();
    rsx! {
        div { class: "ui-toasts", role: "region", aria_label: "Notifications",
            ..clearance,
            for toast in queue.visible() {
                Notice { key: "{toast.id}", toast: toast.clone(), on_intent }
            }
        }
    }
}

#[cfg(target_arch = "wasm32")]
#[derive(Clone, Copy)]
struct FocusOrigin(Signal<Option<web_sys::HtmlElement>>);

// Lift the bottom edge just above a focused control when the stack still fits.
// A focused map or main region can span the whole viewport. Its bounds must
// never collapse the stack into the few pixels above the region.
#[cfg(any(test, target_arch = "wasm32"))]
fn lift(height: f64, stack: f64, top: f64, bottom: f64) -> f64 {
    let gap = 24.0;
    if bottom > height - stack - gap && top >= stack + 2.0 * gap && top < height {
        height - top + gap
    } else {
        0.0
    }
}

#[cfg(target_arch = "wasm32")]
fn use_clearance(queue: &ToastQueue) -> Vec<Attribute> {
    use web_sys::Element;

    let scope = dioxus::core::current_scope_id().0;
    let mut clearance = use_signal(|| 0.0);
    let place = use_callback(move |()| {
        let Some(window) = web_sys::window() else {
            return;
        };
        let Some(doc) = window.document() else { return };
        let Ok(Some(stack)) = doc.query_selector(&format!(r#".ui-toasts[data-stack="{scope}"]"#))
        else {
            return;
        };
        let Some(height) = window.inner_height().ok().and_then(|h| h.as_f64()) else {
            return;
        };
        let active = doc
            .active_element()
            .filter(|e| !matches!(e.tag_name().as_str(), "BODY" | "HTML"));
        if active
            .as_ref()
            .is_some_and(|node| stack.contains(Some(node)))
        {
            return;
        }
        let bounds = stack.get_bounding_client_rect();
        let control = active
            .as_ref()
            .map(Element::get_bounding_client_rect)
            .filter(|r| r.right() + 4.0 >= bounds.left() && r.left() - 4.0 <= bounds.right());
        let offset = control.map_or(0.0, |r| {
            lift(
                height,
                f64::from(stack.scroll_height()),
                r.top(),
                r.bottom(),
            )
        });
        if *clearance.peek() != offset {
            clearance.set(offset);
        }
    });

    let visible: Vec<_> = queue.visible().map(|t| t.id).collect();
    use_effect(use_reactive((&visible,), move |_| place.call(())));
    crate::overlay::use_window_events(&["focusin", "resize", "scroll"], move |_| place.call(()));
    // Dioxus applies namespaced styles via CSSOM, compatible with Studio's CSP.
    let mut attrs = vec![
        Attribute::new("data-stack", scope.to_string(), None, false),
        dioxus::html::onresize(move |_| place.call(())),
    ];
    if clearance() > 0.0 {
        attrs.push(Attribute::new(
            "--ui-toast-lift",
            format!("{}px", clearance()),
            Some("style"),
            false,
        ));
    }
    attrs
}

// Each mounted notice owns its timer. Time in the queue never counts against it.
#[cfg(any(test, target_arch = "wasm32"))]
#[derive(Clone, Copy)]
struct Countdown(u32);

#[cfg(any(test, target_arch = "wasm32"))]
impl Countdown {
    const INTERVAL_MS: u32 = 100;

    fn new(toast: &Toast) -> Option<Self> {
        (toast.kind == ToastKind::Copy && toast.action.is_none()).then_some(Self(6000))
    }

    fn tick(&mut self, hovered: bool, focused: bool, hidden: bool) -> bool {
        if hovered || focused || hidden || self.0 == 0 {
            return false;
        }
        self.0 = self.0.saturating_sub(Self::INTERVAL_MS);
        self.0 == 0
    }
}

#[derive(Clone, Copy)]
struct Swipe {
    pointer: i32,
    x: f64,
    y: f64,
}

impl Swipe {
    fn offset(self, x: f64, y: f64) -> f64 {
        let dx = x - self.x;
        if dx.abs() > (y - self.y).abs() * 1.5 {
            dx
        } else {
            0.0
        }
    }

    fn dismisses(self, pointer: i32, x: f64, y: f64) -> bool {
        self.pointer == pointer && self.offset(x, y).abs() >= 64.0
    }
}

fn start_swipe(event: &PointerEvent) -> Option<Swipe> {
    if !event.is_primary() || event.trigger_button() != Some(MouseButton::Primary) {
        return None;
    }
    #[cfg(target_arch = "wasm32")]
    {
        use dioxus::web::WebEventExt;
        use wasm_bindgen::JsCast;
        let target = event
            .try_as_web_event()?
            .target()?
            .dyn_into::<web_sys::Element>()
            .ok()?;
        if target.closest("button").ok()?.is_some() {
            return None;
        }
        target
            .closest(".ui-toast")
            .ok()??
            .set_pointer_capture(event.pointer_id())
            .ok()?;
    }
    let position = event.client_coordinates();
    Some(Swipe {
        pointer: event.pointer_id(),
        x: position.x,
        y: position.y,
    })
}

#[component]
fn Notice(toast: Toast, on_intent: EventHandler<ToastIntent>) -> Element {
    let (tone, glyph) = toast.kind.presentation();
    let urgent = toast.kind.policy() == ToastKind::Danger;
    let id = toast.id;
    let mut dismissed = use_signal(|| false);
    let mut dismiss = move || {
        if !dismissed.replace(true) {
            on_intent.call(ToastIntent::Dismiss(id));
        }
    };
    let mut hovering = use_signal(|| false);
    let mut focused = use_signal(|| false);
    let mut swipe = use_signal(|| None::<Swipe>);
    let mut offset = use_signal(|| 0.0);
    let translation = if offset() == 0.0 {
        Vec::new()
    } else {
        vec![Attribute::new(
            "translate",
            format!("{}px", offset()),
            Some("style"),
            false,
        )]
    };
    #[cfg(target_arch = "wasm32")]
    let FocusOrigin(mut origin) = use_context::<FocusOrigin>();
    // Let assistive technology register the empty region before adding its
    // message. Static snapshots have no effect pass and render the final text.
    #[cfg(target_arch = "wasm32")]
    let ready = {
        let mut mounted = use_signal(|| false);
        use_effect(move || mounted.set(true));
        mounted()
    };
    #[cfg(not(target_arch = "wasm32"))]
    let ready = true;
    #[cfg(target_arch = "wasm32")]
    {
        let timer = Countdown::new(&toast);
        use_future(move || async move {
            let Some(mut timer) = timer else { return };
            loop {
                gloo_timers::future::TimeoutFuture::new(Countdown::INTERVAL_MS).await;
                let hidden = web_sys::window()
                    .and_then(|w| w.document())
                    .is_none_or(|doc| doc.hidden());
                if timer.tick(*hovering.peek(), *focused.peek(), hidden) {
                    dismiss();
                    break;
                }
            }
        });
        use_drop(move || {
            let restore = *focused.peek();
            let previous = origin.peek().clone();
            if restore
                && let Some(target) = previous
                && target.is_connected()
            {
                let _ = target.focus();
            }
        });
    }
    rsx! {
        div { class: "ui-toast", "data-tone": tone,
            onpointerenter: move |_| hovering.set(true), onpointerleave: move |_| hovering.set(false),
            onpointerdown: move |event| {
                if let Some(start) = start_swipe(&event) {
                    swipe.set(Some(start));
                }
            },
            onpointermove: move |event| {
                if let Some(start) = *swipe.peek()
                    && start.pointer == event.pointer_id()
                {
                    let point = event.client_coordinates();
                    offset.set(start.offset(point.x, point.y));
                }
            },
            onpointerup: move |event| {
                if !event.is_primary() { return; }
                offset.set(0.0);
                let point = event.client_coordinates();
                if let Some(start) = swipe.write().take()
                    && start.dismisses(event.pointer_id(), point.x, point.y)
                {
                    dismiss();
                }
            },
            onlostpointercapture: move |_| { swipe.set(None); offset.set(0.0); },
            onpointercancel: move |_| { swipe.set(None); offset.set(0.0); },
            onfocusin: move |_event| {
                #[cfg(target_arch = "wasm32")]
                {
                    use dioxus::web::WebEventExt;
                    use wasm_bindgen::JsCast;
                    if let Some(target) = _event.try_as_web_event().and_then(|e| e.related_target())
                        .and_then(|t| t.dyn_into::<web_sys::HtmlElement>().ok())
                        .filter(|t| t.closest(".ui-toasts").ok().flatten().is_none()) {
                        origin.set(Some(target));
                    }
                }
                focused.set(true);
            },
            onfocusout: move |_| focused.set(false),
            ..translation,
            Icon { glyph, size: 20 }
            div {
                div {
                    role: if urgent { "alert" } else { "status" },
                    aria_live: if urgent { "assertive" } else { "polite" },
                    aria_atomic: "true",
                    if ready {
                        strong { "{toast.summary}" }
                        if let Some(detail) = toast.detail { p { "{detail}" } }
                    }
                }
                if let Some(action) = toast.action {
                    Button { label: action, size: ControlSize::Small, variant: ButtonVariant::Primary,
                        on_press: move |_| on_intent.call(ToastIntent::Act(id)) }
                }
            }
            Button { label: format!("Dismiss {}", toast.summary), icon: Glyph::Close, icon_only: true, size: ControlSize::Small,
                variant: ButtonVariant::Quiet, on_press: move |_| dismiss() }
        }
    }
}

pub(crate) const CSS: &str = r#"
.ui-toasts { display: grid; gap: var(--space-2); z-index: var(--layer-toast); position: fixed;
 --toast-bottom: max(var(--space-4),env(safe-area-inset-bottom,0px),env(keyboard-inset-height,0px),var(--ui-toast-lift,0px));
 inset-block-end: var(--toast-bottom); inset-inline-end: var(--space-4);
 inline-size: min(360px,100vw - var(--space-8)); max-block-size: calc(100dvh - var(--toast-bottom) - var(--space-4));
 grid-auto-rows: max-content;
 overflow: hidden auto; overscroll-behavior: contain }
.ui-toasts:empty { display: none }
.ui-toast {
 --toast-stripe: var(--tag-neutral,var(--edge)); --toast-icon: var(--text);
 display: grid; grid-template-columns: auto minmax(0,1fr) auto; align-items: start; gap: var(--space-3);
 padding: var(--space-3); background: var(--card,var(--surface)); color: var(--text);
 border: var(--stroke-strong) solid var(--card-edge); border-radius: var(--radius-panel);
 border-inline-start-color: var(--toast-stripe); touch-action: pan-y pinch-zoom;
 transition: border-color var(--motion-base) var(--ease-standard);
 animation: ui-notice-in var(--motion-base) var(--ease-standard) }
.ui-toast[data-tone=success] { --toast-stripe: var(--tag-green,var(--success)); --toast-icon: var(--success) }
.ui-toast[data-tone=warning] { --toast-stripe: var(--tag-amber,var(--warning)); --toast-icon: var(--warning) }
.ui-toast[data-tone=danger] { --toast-stripe: var(--tag-red,var(--danger)); --toast-icon: var(--danger) }
.ui-toast[data-tone=info] { --toast-stripe: var(--tag-blue,var(--info)); --toast-icon: var(--info) }
.ui-toast:is(:hover,:focus-within,.ui-toast-hover *) {
 border-block-color: var(--card-edge-hover,var(--edge)); border-inline-end-color: var(--card-edge-hover,var(--edge)) }
.ui-toast > svg { margin-block-start: var(--space-1); color: var(--toast-icon) }
.ui-toast strong { display: block; font: var(--type-body); font-weight:600; letter-spacing: var(--tracking-body) }
.ui-toast p { margin-block-start: var(--space-1); color: var(--muted); font: var(--type-body); letter-spacing: var(--tracking-body) }
.ui-toast .ui-btn:not([data-square]) { margin-block-start: var(--space-2) }
.ui-toast-focus .ui-toast > .ui-btn { outline: var(--stroke-focus) solid var(--focus); outline-offset: var(--stroke-offset) }
.ui-toast-active .ui-toast > .ui-btn { background: var(--selected); color: var(--accent) }
@keyframes ui-notice-in { from { opacity: 0; transform: translateY(4px) } }
@media (prefers-reduced-motion: reduce) { .ui-toast { transition: none; animation: none } }
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bottom_stack_clears_a_button_but_never_shrinks_to_the_area_above_the_map() {
        assert_eq!(lift(900., 104., 56., 900.), 0.);
        assert_eq!(lift(900., 104., 90., 130.), 0.);
        assert_eq!(lift(900., 104., 820., 860.), 104.);
        assert_eq!(lift(390., 360., 320., 360.), 0.);
    }

    fn notice(id: u64, kind: ToastKind) -> Toast {
        Toast {
            id,
            kind,
            summary: format!("Notice {id}"),
            detail: Some("More information".into()),
            action: None,
        }
    }

    #[test]
    fn deduplicates_before_promoting_the_next_notice() {
        let mut queue = ToastQueue::default();
        for (id, name) in ["A", "B", "A", "C", "D"].into_iter().enumerate() {
            queue.push(Toast {
                id: id as u64,
                summary: name.into(),
                detail: None,
                action: None,
                kind: ToastKind::Saved,
            });
        }
        assert_eq!(queue.visible().map(|t| t.id).collect::<Vec<_>>(), [0, 1, 3]);
        queue.dismiss(1);
        assert_eq!(queue.visible().map(|t| t.id).collect::<Vec<_>>(), [0, 3, 4]);
    }

    #[test]
    fn duplicate_ids_and_legacy_aliases_do_not_displace_queued_notices() {
        let mut queue = ToastQueue::default();
        queue.push(notice(1, ToastKind::Saved));
        queue.push(notice(1, ToastKind::Warning));
        queue.push(Toast {
            id: 2,
            ..notice(1, ToastKind::Success)
        });
        for id in 3..=7 {
            queue.push(notice(id, ToastKind::Neutral));
        }
        queue.dismiss(5);
        queue.dismiss(1);
        queue.dismiss(1);
        assert_eq!(queue.visible().map(|t| t.id).collect::<Vec<_>>(), [3, 4, 6]);
        queue.dismiss(4);
        assert_eq!(queue.visible().map(|t| t.id).collect::<Vec<_>>(), [3, 6, 7]);
    }

    #[test]
    fn only_a_copy_without_an_action_can_expire() {
        for kind in [
            ToastKind::Neutral,
            ToastKind::Success,
            ToastKind::Info,
            ToastKind::Warning,
            ToastKind::Danger,
            ToastKind::Saved,
            ToastKind::Error,
        ] {
            assert!(Countdown::new(&notice(1, kind)).is_none());
        }
        let actionable = Toast {
            action: Some("Undo".into()),
            ..notice(1, ToastKind::Copy)
        };
        assert!(Countdown::new(&actionable).is_none());
    }

    #[test]
    fn copy_expires_once_after_six_visible_seconds_excluding_all_pauses() {
        let Some(mut clock) = Countdown::new(&notice(1, ToastKind::Copy)) else {
            panic!("a duplicate result should expire");
        };
        for _ in 0..59 {
            assert!(!clock.tick(false, false, false));
            assert!(!clock.tick(true, false, false));
            assert!(!clock.tick(false, true, false));
            assert!(!clock.tick(false, false, true));
        }
        assert!(clock.tick(false, false, false));
        assert!(!clock.tick(false, false, false));
    }

    #[test]
    fn swipe_dismisses_in_either_direction_but_preserves_scrolling_and_taps() {
        let start = Swipe {
            pointer: 7,
            x: 120.0,
            y: 120.0,
        };
        assert!(start.dismisses(7, 56.0, 126.0));
        assert!(start.dismisses(7, 200.0, 116.0));
        assert!(!start.dismisses(7, 120.0, 120.0));
        assert!(!start.dismisses(7, 183.0, 120.0));
        assert!(!start.dismisses(7, 200.0, 220.0));
        assert!(!start.dismisses(8, 200.0, 116.0));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn ssr_names_the_stack_and_announces_only_visible_text_at_the_right_priority() {
        let mut dom = VirtualDom::new(|| {
            let mut queue = ToastQueue::default();
            queue.push(notice(1, ToastKind::Neutral));
            queue.push(notice(2, ToastKind::Success));
            queue.push(notice(3, ToastKind::Warning));
            queue.push(notice(4, ToastKind::Danger));
            let mut urgent = ToastQueue::default();
            urgent.push(Toast {
                action: Some("Retry".into()),
                ..notice(5, ToastKind::Danger)
            });
            urgent.push(notice(6, ToastKind::Info));
            urgent.push(notice(7, ToastKind::Error));
            rsx! {
                ToastStack { queue, on_intent: |_| {} }
                ToastStack { queue: urgent, on_intent: |_| {} }
            }
        });
        dom.rebuild_in_place();
        let html = dioxus::ssr::render(&dom);
        for tone in ["neutral", "success", "warning", "danger", "info"] {
            assert!(html.contains(&format!(r#"data-tone="{tone}""#)));
        }
        assert_eq!(html.matches(r#"aria-label="Notifications""#).count(), 2);
        assert_eq!(
            html.matches(r#"role="status" aria-live="polite""#).count(),
            4
        );
        assert_eq!(
            html.matches(r#"role="alert" aria-live="assertive""#)
                .count(),
            2
        );
        assert_eq!(html.matches(r#"aria-atomic="true""#).count(), 6);
        assert!(html.contains(r#"aria-label="Dismiss Notice 5""#));
        assert!(html.contains("Retry"));
        assert!(!html.contains("Notice 4"));
        assert!(CSS.contains("var(--tag-red,"));
        assert!(CSS.contains("border-radius: var(--radius-panel)"));
    }
}
