use crate::{Button, ButtonVariant, ControlSize, Glyph, Icon};
use dioxus::prelude::*;
use std::collections::VecDeque;

/// Urgency and persistence of feedback.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ToastKind {
    /// A duplicate of a result also available in the originating view.
    Copy,
    /// Persistent acknowledgment.
    Saved,
    /// Persistent, non-urgent warning.
    Warning,
    /// Immediate attention required.
    Error,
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
    /// Enqueue once per ID and message.
    pub fn push(&mut self, toast: Toast) {
        if !self.0.iter().any(|t| {
            t.id == toast.id
                || (t.kind == toast.kind
                    && t.summary == toast.summary
                    && t.detail == toast.detail
                    && t.action == toast.action)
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
    #[cfg(target_arch = "wasm32")]
    use_clearance(&queue);
    if queue.0.is_empty() {
        return rsx! {};
    }
    rsx! {
        div { class: "ui-toasts", role: "region", aria_label: "Notifications",
            for toast in queue.visible() {
                Notice { key: "{toast.id}", toast: toast.clone(), on_intent }
            }
        }
    }
}

// Constrain the stack to the larger free side of the focused control, including
// its ring. Leave the stack in place while the user is interacting with it.
#[cfg(target_arch = "wasm32")]
fn use_clearance(queue: &ToastQueue) {
    use wasm_bindgen::{JsCast, closure::Closure};
    use web_sys::Element;

    fn place() {
        let Some(window) = web_sys::window() else {
            return;
        };
        let Some(doc) = window.document() else { return };
        let Some(height) = window.inner_height().ok().and_then(|h| h.as_f64()) else {
            return;
        };
        let Ok(stacks) = doc.query_selector_all(".ui-toasts:not(:empty)") else {
            return;
        };
        let active = doc
            .active_element()
            .filter(|e| !matches!(e.tag_name().as_str(), "BODY" | "HTML"));
        for i in 0..stacks.length() {
            let Some(stack) = stacks.get(i).and_then(|n| n.dyn_into::<Element>().ok()) else {
                continue;
            };
            if active
                .as_ref()
                .is_some_and(|node| stack.contains(Some(node)))
            {
                continue;
            }
            let bounds = stack.get_bounding_client_rect();
            let control = active
                .as_ref()
                .map(Element::get_bounding_client_rect)
                .filter(|r| r.right() + 4.0 >= bounds.left() && r.left() - 4.0 <= bounds.right());
            let (above, below) = control.map_or((0.0, height), |r| (r.top(), height - r.bottom()));
            let top = above > below && below < f64::from(stack.scroll_height()) + 24.0;
            let room = (if top { above } else { below } - 24.0).max(0.0);
            let _ = stack.set_attribute("data-top", if top { "true" } else { "false" });
            let _ = stack.set_attribute("style", &format!("--ui-room:{room}px"));
        }
    }

    let visible: Vec<_> = queue.visible().map(|t| t.id).collect();
    use_effect(use_reactive((&visible,), |_| place()));
    let listeners = use_hook(|| {
        let window = web_sys::window()?;
        let callback = Closure::<dyn FnMut()>::new(place);
        for name in ["focusin", "resize", "scroll"] {
            let _ = window.add_event_listener_with_callback_and_bool(
                name,
                callback.as_ref().unchecked_ref(),
                true,
            );
        }
        Some(std::rc::Rc::new((window, callback)))
    });
    use_drop(move || {
        if let Some(listener) = listeners {
            for name in ["focusin", "resize", "scroll"] {
                let _ = listener.0.remove_event_listener_with_callback_and_bool(
                    name,
                    listener.1.as_ref().unchecked_ref(),
                    true,
                );
            }
        }
    });
}

#[component]
fn Notice(toast: Toast, on_intent: EventHandler<ToastIntent>) -> Element {
    let (tone, glyph) = match toast.kind {
        ToastKind::Copy => ("info", Glyph::Clock),
        ToastKind::Saved => ("success", Glyph::Check),
        ToastKind::Warning => ("warning", Glyph::Warning),
        ToastKind::Error => ("danger", Glyph::Close),
    };
    let id = toast.id;
    let mut hovering = use_signal(|| false);
    let mut focused = use_signal(|| false);
    #[cfg(target_arch = "wasm32")]
    let mut origin = use_signal(|| None::<web_sys::HtmlElement>);
    #[cfg(target_arch = "wasm32")]
    {
        let expires = toast.kind == ToastKind::Copy && toast.action.is_none();
        use_future(move || async move {
            if !expires {
                return;
            }
            let mut remaining = 60;
            while remaining > 0 {
                gloo_timers::future::TimeoutFuture::new(100).await;
                if !*hovering.peek()
                    && !*focused.peek()
                    && web_sys::window()
                        .and_then(|w| w.document())
                        .is_some_and(|doc| !doc.hidden())
                {
                    remaining -= 1;
                }
            }
            on_intent.call(ToastIntent::Dismiss(id));
        });
        use_drop(move || {
            if *focused.peek()
                && let Some(target) = origin.peek().as_ref()
            {
                let _ = target.focus();
            }
        });
    }
    rsx! {
        div { class: "ui-toast", "data-tone": tone,
            onpointerenter: move |_| hovering.set(true), onpointerleave: move |_| hovering.set(false),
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
            Icon { glyph }
            div { role: if toast.kind == ToastKind::Error { "alert" } else { "status" },
                strong { "{toast.summary}" }
                if let Some(detail) = toast.detail { p { "{detail}" } }
                if let Some(action) = toast.action {
                    Button { label: action, size: ControlSize::Small, on_press: move |_| on_intent.call(ToastIntent::Act(id)) }
                }
            }
            Button { label: format!("Dismiss {}", toast.summary), icon: Glyph::Close, icon_only: true, size: ControlSize::Small,
                variant: ButtonVariant::Quiet, on_press: move |_| on_intent.call(ToastIntent::Dismiss(id)) }
        }
    }
}

pub(crate) const CSS: &str = r#"
.ui-toasts { display: grid; gap: var(--space-2); z-index: var(--layer-toast); position: fixed;
 inset-block-end: max(var(--space-4), env(keyboard-inset-height, 0px)); inset-inline-end: var(--space-4);
 inline-size: min(360px,100vw - var(--space-8)); max-block-size: min(100dvh - var(--space-8),var(--ui-room,100dvh)); overflow-y: auto }
.ui-toasts[data-top=true] { inset-block: var(--space-4) auto }
.ui-toasts:empty { display: none }
.ui-toast { display: grid; grid-template-columns: auto minmax(0,1fr) auto; align-items: start; gap: var(--space-2);
 padding: var(--space-3); background: var(--surface); color: var(--text); border: 1px solid var(--edge);
 border-radius: var(--radius-panel); box-shadow: var(--shadow-menu); animation: ui-pop var(--motion-base) var(--ease-standard) }
.ui-toast > svg { margin-block-start: var(--space-half) }
.ui-toast[data-tone=success] > svg { color: var(--success) }
.ui-toast[data-tone=warning] > svg { color: var(--warning) }
.ui-toast[data-tone=danger] > svg { color: var(--danger) }
.ui-toast[data-tone=info] > svg { color: var(--info) }
.ui-toast .ui-btn:not([data-square]) { margin-block-start: var(--space-2) }
"#;

#[cfg(test)]
mod tests {
    use super::*;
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
}
