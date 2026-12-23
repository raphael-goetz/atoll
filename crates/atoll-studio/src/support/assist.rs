//! AI moderation assist for one case: whether triage runs (and why not),
//! the case's advisory annotations with their history, and the accept or
//! dismiss review. Nothing here can sanction; every annotation is labeled
//! advisory.

use atoll_ui::{
    Alert, AlertTone, Button, ButtonVariant, Card, EmptyKind, EmptyState, Spinner, StatTile, Tag,
    TagTone,
};
use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::json;

use crate::{
    instances::{failure, read},
    overview::reading,
    workspace::Session,
};

const STATUS: &str = "moderation.assist.status";
const GET: &str = "moderation.assist.get";
const TRIAGE: &str = "moderation.assist.triage";
const REVIEW: &str = "moderation.assist.review";

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub(crate) struct Provider {
    kind: String,
    model: String,
}

/// Fields of `moderation.assist.status` the panel uses.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub(crate) struct AssistStatus {
    enabled: bool,
    active: bool,
    off_reason: Option<String>,
    provider: Option<Provider>,
    remaining_tokens: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub(crate) struct Assessment {
    score: u8,
    labels: Vec<String>,
    summary: String,
    uncertainty: String,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub(crate) struct Review {
    accepted: bool,
    at: String,
}

/// One entry of `moderation.assist.get`.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub(crate) struct Annotation {
    number: u32,
    assessment: Assessment,
    provider: String,
    model: String,
    at: String,
    review: Option<Review>,
}

fn off_text(reason: Option<&str>) -> &'static str {
    match reason {
        Some("disabled") => "AI moderation assist is turned off for this network.",
        Some("no_provider") => "No model provider is configured for this network.",
        Some("provider_needs_owner") => {
            "The provider uses a private address and was saved before that needed permission. An owner of the installation must save it again in the Tern settings."
        }
        Some("remote_not_approved") => {
            "The provider is remote and sending moderation material to it has not been approved."
        }
        Some("budget_exhausted") => {
            "The token or cost budget is spent. Raise it and turn the assist on again."
        }
        Some("provider_failed") => "The provider failed. Turn the assist on again to retry.",
        _ => "AI moderation assist is not running.",
    }
}

/// Loads and reviews the annotations of one case.
#[component]
pub(crate) fn CaseAssist(case: String) -> Element {
    let session = use_context::<Session>();
    let catalog = session.catalog.read();
    if ![STATUS, GET]
        .iter()
        .all(|n| catalog.iter().any(|op| op.name == *n))
    {
        return rsx! {
            EmptyState { title: "AI moderation assist unavailable", kind: EmptyKind::MissingAccess,
                compact: true, guidance: "Ask an administrator for moderation assist access." }
        };
    }
    let can_run = catalog.iter().any(|op| op.name == TRIAGE);
    drop(catalog);
    let client = session.client;
    let id = case.clone();
    let mut data = use_resource(move || {
        let id = id.clone();
        async move {
            let status = read::<AssistStatus>(&client(), STATUS, &json!({})).await?;
            let list = read::<Vec<Annotation>>(&client(), GET, &json!({ "id": id })).await?;
            Ok::<_, atoll_types::ApiError>((status, list))
        }
    });
    let mut busy = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    let review = {
        let case = case.clone();
        move |(number, accepted): (u32, bool)| {
            let input = json!({ "id": case, "number": number, "accepted": accepted });
            busy.set(true);
            spawn(async move {
                let c = client();
                let result = async {
                    let plan = c.plan(REVIEW, &input).await?;
                    c.confirm(&plan.digest)
                        .apply::<serde_json::Value>(REVIEW, &input, plan.plan_id, None)
                        .await
                }
                .await;
                busy.set(false);
                match result {
                    Ok(_) => data.restart(),
                    Err(e) => error.set(Some(failure(&e))),
                }
            });
        }
    };
    let run = {
        let case = case.clone();
        move |_| {
            let input = json!({ "id": case });
            busy.set(true);
            spawn(async move {
                let result = read::<serde_json::Value>(&client(), TRIAGE, &input).await;
                busy.set(false);
                match result {
                    Ok(_) => data.restart(),
                    Err(e) => error.set(Some(failure(&e))),
                }
            });
        }
    };
    let view = data.read();
    rsx! {
        if let Some(message) = error() {
            Alert { title: "AI moderation assist request failed", tone: AlertTone::Warning, body: message }
        }
        match &*view {
            None => rsx! { Spinner { label: "Reading advisory annotations…" } },
            Some(Err(e)) => rsx! {
                Alert { title: "Annotations unavailable", tone: AlertTone::Warning, body: failure(e) }
            },
            Some(Ok((status, list))) => rsx! {
                Panel { status: status.clone(), annotations: list.clone(), busy: busy(),
                    can_run, on_review: review.clone(), on_run: run.clone() }
            },
        }
    }
}

/// Status and annotation history. Pure, so it renders on the server in tests.
#[component]
pub(crate) fn Panel(
    status: AssistStatus,
    annotations: Vec<Annotation>,
    busy: bool,
    can_run: bool,
    on_review: EventHandler<(u32, bool)>,
    on_run: EventHandler<()>,
) -> Element {
    let provider = status
        .provider
        .as_ref()
        .map_or("none".to_owned(), |p| format!("{} · {}", p.kind, p.model));
    rsx! {
        Card { title: "AI moderation assist",
            div { class: "ui-stack studio-assist",
                div { class: "ui-row",
                    Tag { label: "Advisory", tone: TagTone::Yellow }
                    span { class: "ui-caption",
                        "Suggestions never sanction, reply or change the case. Staff decide."
                    }
                }
                if status.active {
                    p { class: "ui-caption", role: "status", "Triage is on · provider {provider}" }
                } else {
                    Alert { title: "Triage is off", tone: AlertTone::Info,
                        body: off_text(status.off_reason.as_deref()) }
                }
                div { class: "studio-metrics",
                    StatTile { label: "Annotations", reading: reading(annotations.len().to_string(), "For this case") }
                    StatTile { label: "Tokens left", reading: reading(atoll_ui::format_number(status.remaining_tokens), "Shared with Tern") }
                }
                if can_run {
                    Button { label: "Run triage", disabled: busy || !status.active,
                        variant: ButtonVariant::Secondary, on_press: move |_| on_run.call(()) }
                }
                if annotations.is_empty() {
                    EmptyState { title: "No annotations yet", kind: EmptyKind::FirstUse, compact: true,
                        guidance: if status.enabled { "Run triage to get an advisory score and summary." } else { "Turn the assist on to get advisory scores." } }
                }
                ol { class: "ui-stack studio-annotations", reversed: true,
                    for a in annotations.iter().rev() {
                        li { key: "{a.number}", class: "studio-annotation",
                            div { class: "ui-row",
                                Tag { label: "Advisory", tone: TagTone::Yellow }
                                strong { "Score {a.assessment.score} of 100" }
                                span { class: "ui-caption", "{a.assessment.labels.join(\", \")} · uncertainty {a.assessment.uncertainty}" }
                            }
                            p { "{a.assessment.summary}" }
                            p { class: "ui-caption", "#{a.number} · {a.provider} · {a.model} · {a.at}" }
                            match &a.review {
                                Some(r) => rsx! {
                                    p { class: "ui-caption",
                                        if r.accepted { "Accepted by staff · {r.at}" } else { "Dismissed by staff · {r.at}" }
                                    }
                                },
                                None => {
                                    let number = a.number;
                                    rsx! {
                                        div { class: "ui-row",
                                            Button { label: "Accept", disabled: busy,
                                                on_press: move |_| on_review.call((number, true)) }
                                            Button { label: "Dismiss", disabled: busy, variant: ButtonVariant::Secondary,
                                                on_press: move |_| on_review.call((number, false)) }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    #[component]
    fn PanelFixture(status: AssistStatus, annotations: Vec<Annotation>) -> Element {
        rsx! {
            Panel { status, annotations, busy: false, can_run: true, on_review: |_| {}, on_run: |_| {} }
        }
    }

    fn render(status: AssistStatus, annotations: Vec<Annotation>) -> String {
        dioxus::ssr::render_element(rsx! { PanelFixture { status, annotations } })
    }

    #[test]
    fn annotations_are_labeled_advisory_with_their_history() {
        let status: AssistStatus = serde_json::from_value(json!({
            "enabled": true, "active": true, "off_reason": null,
            "provider": {"kind": "local", "endpoint": "http://127.0.0.1:1/v1", "model": "fake-local"},
            "remaining_tokens": 1500
        }))
        .unwrap();
        let entry = |number: u32, score: u8, review: serde_json::Value| -> Annotation {
            serde_json::from_value(json!({
                "number": number, "advisory": true, "provider": "local", "model": "fake-local",
                "at": "2026-12-22T01:00:00Z", "requested_by": "acct_x", "review": review,
                "assessment": {"score": score, "labels": ["harassment"], "summary": "Insults.",
                    "uncertainty": "medium", "sources": [0]}
            }))
            .unwrap()
        };
        let html = render(
            status,
            vec![
                entry(
                    0,
                    72,
                    json!({"accepted": false, "by": "acct_y", "at": "2026-12-22T01:05:00Z"}),
                ),
                entry(1, 64, json!(null)),
            ],
        );
        assert!(html.matches(">Advisory<").count() >= 3, "{html}");
        for expected in [
            "Score 72 of 100",
            "Score 64 of 100",
            "Dismissed by staff",
            ">Accept<",
            ">Dismiss<",
            "#0 · local · fake-local",
            "Triage is on",
            "Tokens left",
            "never sanction",
        ] {
            assert!(html.contains(expected), "{expected} missing in {html}");
        }
        assert!(
            !html.contains("acct_x"),
            "requester IDs stay out of the page"
        );
        assert!(html.find("Score 64").unwrap() < html.find("Score 72").unwrap());
    }

    #[test]
    fn off_states_explain_why() {
        let status: AssistStatus = serde_json::from_value(json!({
            "enabled": true, "active": false, "off_reason": "budget_exhausted",
            "provider": null, "remaining_tokens": 0
        }))
        .unwrap();
        let html = render(status, vec![]);
        assert!(html.contains("Triage is off"));
        assert!(html.contains("budget is spent"));
        assert!(html.contains("No annotations yet"));
        assert!(html.contains("disabled"), "run is disabled while off");
    }
}
