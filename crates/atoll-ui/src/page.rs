//! Shared parts for list, detail and creation pages. Links are real URLs and
//! participate in Studio's draft guard through the optional shell router.
use crate::{Button, ButtonVariant, Glyph, ShellNavigation, Skeleton, Sparkline, shell::follow};
use dioxus::prelude::*;

mod style;
pub(crate) use style::CSS;
#[cfg(feature = "gallery")]
mod gallery;
#[cfg(feature = "gallery")]
pub use gallery::PageGallery;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;

/// The list above a detail page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BackLink {
    /// Name of the parent list.
    pub label: String,
    /// Full address, including the network when selected.
    pub href: String,
}

/// A linkable section. Only outstanding requests for attention have a count.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PageTab {
    /// Short section name.
    pub label: String,
    /// Complete link to this section.
    pub href: String,
    /// Unanswered requests. Zero omits the badge.
    pub waiting: u32,
}

/// A real link that asks the workspace before leaving an editor.
#[component]
pub fn PageLink(
    href: String,
    #[props(default)] current: bool,
    #[props(default = "ui-page-link".into())] class: String,
    title: Option<String>,
    children: Element,
) -> Element {
    let navigate = try_consume_context::<ShellNavigation>();
    rsx! {
        a { class, href: href.clone(), aria_current: current.then_some("page"),
            aria_label: title.clone(), title,
            onclick: move |event| { follow(event, &href, navigate); },
            {children}
        }
    }
}

/// One heading, with the most important actions beside it.
#[component]
pub fn PageHead(
    title: String,
    back: Option<BackLink>,
    summary: Option<Element>,
    actions: Option<Element>,
) -> Element {
    rsx! {
        header { class: "ui-page-head",
            div {
                if let Some(back) = back {
                    PageLink { href: back.href, span { aria_hidden: "true", "‹ " } "{back.label}" }
                }
                h1 { tabindex: "-1", "{title}" }
                if let Some(summary) = summary { div { class: "ui-page-summary", {summary} } }
            }
            if let Some(actions) = actions { div { class: "ui-page-actions", {actions} } }
        }
    }
}

/// Route navigation, not a local tab widget. Pass the selected href as current.
#[component]
pub fn PageTabs(label: String, current: String, tabs: Vec<PageTab>) -> Element {
    rsx! {
        nav { class: "ui-page-tabs", aria_label: label,
            for tab in tabs {
                PageLink { key: "{tab.href}", current: current == tab.href, href: tab.href.clone(),
                    "{tab.label}"
                    if tab.waiting > 0 {
                        span { class: "ui-wait-count", "{tab.waiting}" span { class: "ui-sr-only", " waiting" } }
                    }
                }
            }
        }
    }
}

/// A connected sequence in reading order. Give every child a stable key so
/// changing a nearby step leaves keyboard focus and disclosures in place.
#[component]
pub fn StepList(label: String, children: Element) -> Element {
    rsx! { ol { class: "ui-step-list", aria_label: label, {children} } }
}

/// One step. The summary is a native disclosure when there are controls.
/// A first, read-only event may have a description without any controls.
#[component]
pub fn ConnectedStep(
    number: usize,
    sentence: String,
    detail: Option<String>,
    status: Option<String>,
    children: Option<Element>,
) -> Element {
    rsx! {
        li { class: "ui-connected-step",
            span { class: "ui-step-number", aria_hidden: "true", "{number}" }
            if let Some(controls) = children {
                details {
                    summary {
                        "{sentence}"
                        if let Some(status) = status {
                            span { class: "ui-caption", " · {status}" }
                        }
                    }
                    if let Some(detail) = detail { p { class: "ui-caption", "{detail}" } }
                    div { class: "ui-stack", {controls} }
                }
            } else {
                div {
                    strong { "{sentence}" }
                    if let Some(detail) = detail { p { class: "ui-caption", "{detail}" } }
                }
            }
        }
    }
}

/// The square is decorative. The text always carries the meaning.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mood {
    /// Healthy or complete.
    Good,
    /// Needs review.
    Attention,
    /// Failed or blocked.
    Bad,
    /// Inactive or unknown.
    Idle,
}

/// A colored square and explicit description.
#[component]
pub fn StateText(mood: Mood, text: String) -> Element {
    let tone = match mood {
        Mood::Good => "good",
        Mood::Attention => "attention",
        Mood::Bad => "bad",
        Mood::Idle => "idle",
    };
    rsx! { span { class: "ui-state-text", "data-mood": tone, "{text}" } }
}

/// A list row. Secondary buttons are siblings of the link.
#[component]
pub fn Row(
    title: String,
    detail: Option<String>,
    leading: Option<Element>,
    actions: Option<Element>,
    href: Option<String>,
) -> Element {
    rsx! {
        div { class: "ui-page-row",
            {leading}
            div { class: "ui-row-text",
                strong {
                    if let Some(href) = href { PageLink { href, "{title}" } } else { "{title}" }
                }
                if let Some(detail) = detail { div { class: "ui-page-detail", "{detail}" } }
            }
            if let Some(actions) = actions { div { class: "ui-page-actions", {actions} } }
        }
    }
}

/// A link to an object, with an optional picture and independent actions.
/// Set `top_level` for cards directly below the page title.
#[component]
pub fn ThingCard(
    title: String,
    href: String,
    #[props(default)] top_level: bool,
    picture: Option<Element>,
    state: Option<Element>,
    detail: Option<String>,
    actions: Option<Element>,
) -> Element {
    // A long name breaks after the dot, never in front of it.
    let title = title.replace(" · ", "\u{a0}· ");
    rsx! {
        article { class: "ui-thing",
            if let Some(picture) = picture { div { class: "ui-thing-picture", {picture} } }
            if top_level {
                h2 { PageLink { href, "{title}" } }
            } else {
                h3 { PageLink { href, "{title}" } }
            }
            {state}
            if let Some(detail) = detail { p { class: "ui-page-detail", "{detail}" } }
            if let Some(actions) = actions { div { class: "ui-page-actions", {actions} } }
        }
    }
}

/// A measurement. A missing trend takes no space.
#[component]
pub fn Figure(value: String, label: String, #[props(default)] trend: Vec<f64>) -> Element {
    rsx! {
        figure { class: "ui-figure",
            strong { "{value}" }
            figcaption { "{label}" }
            if trend.iter().any(|v| v.is_finite()) {
                Sparkline { samples: trend.into_iter().map(|v| v.is_finite().then_some(v)).collect() }
            }
        }
    }
}

/// The value stays selectable when the browser denies clipboard access.
#[component]
pub fn CopyField(
    label: String,
    value: String,
    #[props(default)] compact: bool,
    hint: Option<String>,
) -> Element {
    let (copy, feedback) = crate::panes::use_copy(value.clone());
    rsx! {
        div { class: "ui-copy-field", "data-compact": "{compact}",
            span { "{label}" }
            div {
                code { "{value}" }
                Button { label: "Copy {label}", icon_only: true, variant: ButtonVariant::Quiet,
                    disabled: value.is_empty(), icon: if feedback() == "Copied" { Glyph::Check } else { Glyph::Copy },
                    on_press: copy }
            }
            if let Some(hint) = hint { span { class: "ui-page-detail", "{hint}" } }
            span { role: "status", class: "ui-page-detail", "{feedback}" }
        }
    }
}

/// Browser preference shared by the account menu and technical disclosures.
#[derive(Clone, Copy, PartialEq)]
pub struct TechnicalDetails(pub Signal<bool>);

impl TechnicalDetails {
    /// Create once at the application root. Unknown preferences are off.
    pub fn load() -> Self {
        Self(Signal::new(
            crate::preferences::read("show", "technical") == Some(1),
        ))
    }

    /// Apply immediately, including when browser storage is disabled.
    pub fn set(mut self, enabled: bool) {
        self.0.set(enabled);
        crate::preferences::write("show", "technical", usize::from(enabled));
    }
}

/// Optional preference names must be fixed UI keys, never record IDs or text.
/// Pass `error: true` for diagnostic details needed to resolve a failure.
#[component]
pub fn Details(
    label: String,
    #[props(default)] open: bool,
    #[props(default)] error: bool,
    remember: Option<&'static str>,
    children: Element,
) -> Element {
    let preference = remember.or(match label.as_str() {
        "Technical details" => Some("technical"),
        "More options" => Some("options"),
        _ => None,
    });
    let mut expanded = use_signal(|| {
        preference
            .and_then(|key| crate::preferences::read("details", key))
            .filter(|value| *value <= 1)
            .map_or(open, |value| value == 1)
    });
    if label == "Technical details"
        && !error
        && !try_consume_context::<TechnicalDetails>().is_some_and(|show| (show.0)())
    {
        return rsx! {};
    }
    rsx! {
        details { class: "ui-page-details", open: expanded(),
            summary { onclick: move |event| {
                event.prevent_default();
                expanded.toggle();
                if let Some(key) = preference {
                    crate::preferences::write("details", key, usize::from(expanded()));
                }
            }, "{label}" }
            {children}
        }
    }
}

/// Elapsed time in whole units, including the direction for scheduled events.
pub fn relative_time(seconds: i64) -> String {
    let age = seconds.unsigned_abs();
    let (count, unit) = match age {
        0..60 if seconds < 0 => return "in less than a minute".into(),
        0..60 => return "just now".into(),
        60..3600 => (age / 60, "minute"),
        3600..86400 => (age / 3600, "hour"),
        _ => (age / 86400, "day"),
    };
    let plural = if count == 1 { "" } else { "s" };
    if seconds < 0 {
        format!("in {count} {unit}{plural}")
    } else {
        format!("{count} {unit}{plural} ago")
    }
}

#[cfg(any(test, target_arch = "wasm32"))]
fn event_time(seconds: i64, local_date: impl FnOnce() -> String) -> String {
    if seconds >= 86_400 {
        local_date()
    } else {
        relative_time(seconds)
    }
}

/// Show the age for one day, then the local date. Keep the full local time
/// on hover and for assistive technology. Static rendering
/// retains the original RFC 3339 value without guessing the visitor's zone.
#[component]
pub fn Ago(at: String) -> Element {
    #[cfg(target_arch = "wasm32")]
    let (text, full) = {
        use web_sys::js_sys::Date;
        let mut now = use_signal(Date::now);
        use_future(move || async move {
            loop {
                gloo_timers::future::TimeoutFuture::new(30_000).await;
                now.set(Date::now());
            }
        });
        let date = Date::new(&wasm_bindgen::JsValue::from_str(&at));
        if date.get_time().is_finite() {
            (
                event_time(((now() - date.get_time()) / 1000.).floor() as i64, || {
                    format!(
                        "{:04}-{:02}-{:02}",
                        date.get_full_year(),
                        date.get_month() + 1,
                        date.get_date()
                    )
                }),
                String::from(date.to_string()),
            )
        } else {
            (at.clone(), at.clone())
        }
    };
    #[cfg(not(target_arch = "wasm32"))]
    let (text, full) = (at.clone(), at.clone());
    rsx! { time { datetime: at, title: full.clone(), aria_label: "{text}, {full}", "{text}" } }
}

/// A modal creation flow. The owner validates each step and controls progress.
/// Pass a message that belongs to no single field as `problem`: it stands
/// beside the buttons, where a long step cannot hide it.
#[component]
pub fn Steps(
    title: String,
    step: usize,
    of: usize,
    next: String,
    pending: Option<String>,
    on_back: EventHandler<()>,
    on_next: EventHandler<()>,
    on_cancel: EventHandler<()>,
    #[props(default)] disabled: bool,
    problem: Option<String>,
    /// `false` once there is nothing left to go back to.
    #[props(default = true)]
    can_go_back: bool,
    /// `false` once there is nothing left to cancel.
    #[props(default = true)]
    can_cancel: bool,
    children: Element,
) -> Element {
    let id = format!("ui-steps-{}", dioxus::core::current_scope_id().0);
    let busy = pending.is_some();
    let dismiss = move |()| {
        if !busy {
            on_cancel.call(());
        }
    };
    rsx! {
        crate::overlay::Panel { id: id.clone(), class: "ui-modal ui-steps", initial: "h2", on_dismiss: dismiss,
            header { class: "ui-panel-title",
                h2 { id: "{id}-title", tabindex: "-1", "{title}" }
                span { role: "status", "Step {step} of {of}" }
            }
            div { class: "ui-panel-body", {children} }
            if let Some(problem) = problem { p { class: "ui-steps-problem", role: "alert", "{problem}" } }
            footer { class: "ui-panel-actions",
                if can_cancel { Button { label: "Cancel", variant: ButtonVariant::Quiet, disabled: busy, on_press: dismiss } }
                if step > 1 && can_go_back { Button { label: "Back", disabled: busy, on_press: on_back } }
                Button { label: next, variant: ButtonVariant::Game, disabled, pending, on_press: on_next }
            }
        }
    }
}

/// A non-modal inspector. On narrow screens the panel flows below the list.
#[component]
pub fn SidePanel(title: String, on_close: EventHandler<()>, children: Element) -> Element {
    let id = format!("ui-side-{}", dioxus::core::current_scope_id().0);
    rsx! {
        crate::overlay::Panel { id: id.clone(), class: "ui-side-panel", docked: true, initial: "h2", on_dismiss: on_close,
            header { class: "ui-panel-title",
                h2 { id: "{id}-title", tabindex: "-1", "{title}" }
                Button { label: "Close", icon_only: true, icon: Glyph::Close, variant: ButtonVariant::Quiet, on_press: on_close }
            }
            {children}
        }
    }
}

/// A selectable template, with a persistent pressed state for keyboard users.
#[component]
pub fn Choice(
    title: String,
    detail: String,
    picture: Option<Element>,
    #[props(default)] selected: bool,
    on_select: EventHandler<()>,
) -> Element {
    rsx! {
        button { class: "ui-thing ui-choice", r#type: "button", aria_pressed: "{selected}", onclick: move |_| on_select.call(()),
            if let Some(picture) = picture { span { class: "ui-thing-picture", {picture} } }
            strong { "{title}" if selected { crate::Icon { glyph: Glyph::Check } } }
            span { class: "ui-page-detail", "{detail}" }
        }
    }
}

/// First load of one named region.
#[component]
pub fn Waiting(what: String) -> Element {
    rsx! {
        div { class: "ui-page-wait", role: "status", aria_busy: "true",
            span { class: "ui-sr-only", "Loading {what}" }
            Skeleton {} Skeleton {} Skeleton {}
        }
    }
}

/// A failed read and an action to retry just this region.
#[component]
pub fn Trouble(
    title: String,
    body: String,
    code: Option<String>,
    on_retry: EventHandler<()>,
) -> Element {
    rsx! {
        section { class: "ui-stack",
            div { role: "alert", h2 { "{title}" } p { "{body}" } }
            if let Some(code) = code {
                Details { label: "Technical details", error: true, CopyField { label: "Error code", value: code } }
            }
            div { Button { label: "Try again", icon: Glyph::Retry, on_press: on_retry } }
        }
    }
}
