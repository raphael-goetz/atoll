//! AI moderation assist for one case: whether triage runs (and why not), the
//! state of the newest assessment, the case's advisory annotations with their
//! history, and the accept or dismiss review. Nothing here can sanction; every annotation is labeled
//! advisory.

use atoll_types::{ApiError, ErrorCode};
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
/// Time between two looks at a running assessment. Every look is an audited
/// read, so not more often than somebody waiting for a minute needs.
const LOOK_MS: u32 = 5_000;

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
    decisions: Decisions,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Deserialize)]
pub(crate) struct Decisions {
    days: u32,
    accepted: usize,
    overridden: usize,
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

/// Result of `moderation.assist.get`.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub(crate) struct CaseData {
    request: Option<Request>,
    annotations: Vec<Annotation>,
    failures: Vec<Failure>,
}

/// The newest assessment and the state of its job.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub(crate) struct Request {
    job_id: String,
    state: String,
    refused: Option<String>,
    at: String,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub(crate) struct Failure {
    job_id: String,
    reason: String,
    at: String,
}

/// One annotation. The assessment is absent when reading it needs the
/// evidence grant.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub(crate) struct Annotation {
    number: u32,
    assessment: Option<Assessment>,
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

fn failure_text(reason: &str) -> &'static str {
    match reason {
        "invalid_answer" => {
            "The model did not answer in the required form. Only this case is affected. You can run triage again."
        }
        "timed_out" => "The provider did not answer in time. You can run triage again.",
        "too_long" => "The case text is longer than one request may be.",
        "budget_too_small" => {
            "This case needs more of the budget than is left. Shorter cases may still work."
        }
        "person_unknown" => {
            "Somebody in this case is no longer known, for example after an erasure, so their name could not be removed. Nothing was sent."
        }
        "request_rejected" => {
            "The provider would not process the text of this case. Only this case is affected."
        }
        "provider_busy" => "The provider is busy. Try again later.",
        "interrupted" => {
            "The server stopped during the assessment. It is not repeated by itself. You can run triage again."
        }
        "provider_failed" => "The provider failed, so triage is paused for the network.",
        "budget_exhausted" => "The budget is spent, so triage is paused for the network.",
        _ => "The assessment ended without a result.",
    }
}

/// Why a request was refused. The server says it for triage in words of its
/// own, such as a second running assessment or an erased person.
fn refusal(error: &ApiError) -> String {
    match error.code {
        ErrorCode::Conflict | ErrorCode::RateLimited => error.message.clone(),
        _ => failure(error),
    }
}

/// What to read again after a look at the case.
#[derive(Debug, PartialEq)]
enum Next {
    /// The assessment still runs: only the case.
    Case,
    /// An assessment ended: the budget or a pause may have changed.
    Status,
    Nothing,
}

/// Decide from the newest request, remembering which one was seen last.
fn next(seen: &mut Option<Option<Request>>, case: &CaseData) -> Next {
    let before = seen.replace(case.request.clone());
    if case.running() {
        Next::Case
    } else if before.is_some_and(|before| before != case.request) {
        Next::Status
    } else {
        Next::Nothing
    }
}

impl CaseData {
    fn running(&self) -> bool {
        self.request
            .as_ref()
            .is_some_and(|r| matches!(r.state.as_str(), "queued" | "running"))
    }

    /// Title, text and time of the newest assessment, unless it left an
    /// annotation.
    fn progress(&self) -> Option<(&'static str, &'static str, &str)> {
        let request = self.request.as_ref()?;
        let failed = self
            .failures
            .iter()
            .rev()
            .find(|f| f.job_id == request.job_id);
        Some(match (request.state.as_str(), failed) {
            ("queued", _) => (
                "Assessment queued",
                "It starts as soon as the server is free. You can keep working on the case.",
                request.at.as_str(),
            ),
            ("running", _) => (
                "Assessment running",
                "Waiting for the model, two minutes at most. You can keep working on the case.",
                request.at.as_str(),
            ),
            ("cancelled", _) => (
                "Assessment cancelled",
                "Nothing was stored.",
                request.at.as_str(),
            ),
            (_, Some(failure)) => (
                "Assessment failed",
                failure_text(&failure.reason),
                failure.at.as_str(),
            ),
            ("failed", None) => (
                "Assessment refused",
                match request.refused.as_deref() {
                    Some("forbidden") => {
                        "A permission or an approval was withdrawn before the assessment ended. Nothing was stored."
                    }
                    Some("unauthorized") => {
                        "The account that asked was disabled or removed, or its token ended, before the assessment ended. Nothing was stored."
                    }
                    Some("conflict") => {
                        "Triage was turned off or paused, or the provider was replaced, before the assessment ended. Nothing was stored."
                    }
                    _ => "The server could not finish the assessment. Nothing was stored.",
                },
                request.at.as_str(),
            ),
            _ => return None,
        })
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
        if catalog.iter().any(|op| op.name == super::timeline::GET) {
            return rsx! { super::timeline::Timeline { case } };
        }
        return rsx! {
            EmptyState { title: "AI moderation assist unavailable", kind: EmptyKind::MissingAccess,
                compact: true, guidance: "Ask an administrator for moderation assist access." }
        };
    }
    let can_run = catalog.iter().any(|op| op.name == TRIAGE);
    drop(catalog);
    let client = session.client;
    let id = case.clone();
    let mut status =
        use_resource(
            move || async move { read::<AssistStatus>(&client(), STATUS, &json!({})).await },
        );
    let mut data = use_resource(move || {
        let id = id.clone();
        async move { read::<CaseData>(&client(), GET, &json!({ "id": id })).await }
    });
    // Look again only while an assessment runs. A failed read ends this too.
    use_future(move || async move {
        let mut seen = None;
        loop {
            let next = match &*data.peek() {
                Some(Ok(case)) => next(&mut seen, case),
                _ => Next::Nothing,
            };
            match next {
                Next::Case => data.restart(),
                Next::Status => status.restart(),
                Next::Nothing => {}
            }
            crate::live::wait(LOOK_MS).await;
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
                    Ok(_) => {
                        data.restart();
                        status.restart();
                    }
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
                let c = client();
                let result = async {
                    let plan = c.plan(TRIAGE, &input).await?;
                    c.apply::<serde_json::Value>(TRIAGE, &input, plan.plan_id, None)
                        .await
                }
                .await;
                busy.set(false);
                match result {
                    Ok(_) => {
                        error.set(None);
                        data.restart();
                    }
                    Err(e) => error.set(Some(refusal(&e))),
                }
            });
        }
    };
    let (setting, view) = (status.read(), data.read());
    rsx! {
        if let Some(message) = error() {
            Alert { title: "AI moderation assist request failed", tone: AlertTone::Warning, body: message }
        }
        match (&*setting, &*view) {
            (None, _) | (_, None) => rsx! { Spinner { label: "Reading advisory annotations…" } },
            (Some(Err(e)), _) | (_, Some(Err(e))) => rsx! {
                Alert { title: "Annotations unavailable", tone: AlertTone::Warning, body: failure(e) }
                Button { label: "Read again", variant: ButtonVariant::Secondary,
                    on_press: move |_| {
                        data.restart();
                        status.restart();
                    } }
            },
            (Some(Ok(status)), Some(Ok(case))) => rsx! {
                Panel { status: status.clone(), case: case.clone(), busy: busy(),
                    can_run, on_review: review.clone(), on_run: run.clone() }
            },
        }
    }
}

/// Status, the newest assessment and the annotation history. Pure, so it renders on the server in tests.
#[component]
pub(crate) fn Panel(
    status: AssistStatus,
    case: CaseData,
    busy: bool,
    can_run: bool,
    on_review: EventHandler<(u32, bool)>,
    on_run: EventHandler<()>,
) -> Element {
    let provider = status
        .provider
        .as_ref()
        .map_or("none".to_owned(), |p| format!("{} · {}", p.kind, p.model));
    let running = case.running();
    let decisions = status.decisions;
    let decided = decisions.accepted + decisions.overridden;
    let CaseData { annotations, .. } = &case;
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
                    StatTile { label: "Accepted by staff", reading: reading(format!("{} of {decided}", decisions.accepted), &format!("Reviews in {} days, {} overridden", decisions.days, decisions.overridden)) }
                }
                if let Some((title, text, at)) = case.progress() {
                    div { role: "status",
                        Alert { title, tone: if running { AlertTone::Info } else { AlertTone::Warning },
                            body: "{text} ({at})" }
                    }
                }
                if can_run {
                    Button { label: "Run triage", disabled: busy || running || !status.active,
                        variant: ButtonVariant::Secondary, on_press: move |_| on_run.call(()) }
                }
                if annotations.is_empty() && !running {
                    EmptyState { title: "No annotations yet", kind: EmptyKind::FirstUse, compact: true,
                        guidance: if status.enabled { "Run triage to get an advisory score and summary." } else { "Turn the assist on to get advisory scores." } }
                }
                if !annotations.is_empty() {
                    p { class: "ui-caption", "Names are replaced before the text is sent. Player A is the reported player." }
                }
                ol { class: "ui-stack studio-annotations", reversed: true,
                    for a in annotations.iter().rev() {
                        li { key: "{a.number}", class: "studio-annotation",
                            div { class: "ui-row",
                                Tag { label: "Advisory", tone: TagTone::Yellow }
                                if let Some(assessment) = &a.assessment {
                                    strong { "Score {assessment.score} of 100" }
                                    span { class: "ui-caption", "{assessment.labels.join(\", \")} · uncertainty {assessment.uncertainty}" }
                                }
                            }
                            if let Some(assessment) = &a.assessment {
                                p { "{assessment.summary}" }
                            } else {
                                p { "Made from preserved chat. Reading it needs the evidence grant." }
                            }
                            p { class: "ui-caption", "#{a.number} · {a.provider} · {a.model} · {a.at}" }
                            match &a.review {
                                Some(r) => rsx! {
                                    p { class: "ui-caption",
                                        if r.accepted { "Accepted by staff · {r.at}" } else { "Dismissed by staff · {r.at}" }
                                    }
                                },
                                None if a.assessment.is_none() => rsx! {
                                    p { class: "ui-caption", "Not reviewed yet" }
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
    fn PanelFixture(status: AssistStatus, case: CaseData) -> Element {
        rsx! {
            Panel { status, case, busy: false, can_run: true, on_review: |_| {}, on_run: |_| {} }
        }
    }

    fn render(status: AssistStatus, case: CaseData) -> String {
        dioxus::ssr::render_element(rsx! { PanelFixture { status, case } })
    }

    fn active() -> AssistStatus {
        AssistStatus {
            enabled: true,
            active: true,
            off_reason: None,
            provider: Some(Provider {
                kind: "local".into(),
                model: "fake-local".into(),
            }),
            remaining_tokens: 1500,
            decisions: Decisions {
                days: 30,
                accepted: 3,
                overridden: 2,
            },
        }
    }

    #[test]
    fn annotations_are_labeled_advisory_with_their_history() {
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
            active(),
            CaseData {
                annotations: vec![
                    entry(
                        0,
                        72,
                        json!({"accepted": false, "by": "acct_y", "at": "2026-12-22T01:05:00Z"}),
                    ),
                    entry(1, 64, json!(null)),
                ],
                ..CaseData::default()
            },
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
            "3 of 5",
            "2 overridden",
            "Player A is the reported player",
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
            "provider": null, "remaining_tokens": 0,
            "decisions": {"days": 30, "accepted": 0, "overridden": 0}
        }))
        .unwrap();
        let html = render(status, CaseData::default());
        assert!(html.contains("Triage is off"));
        assert!(html.contains("budget is spent"));
        assert!(html.contains("No annotations yet"));
        assert!(html.contains("disabled"), "run is disabled while off");
    }

    fn requested(state: &str, refused: Option<&str>, failure: Option<&str>) -> String {
        let failures = failure.map(|reason| Failure {
            job_id: "job_1".into(),
            reason: reason.into(),
            at: "2026-12-22T01:02:00Z".into(),
        });
        let case = CaseData {
            request: Some(Request {
                job_id: "job_1".into(),
                state: state.into(),
                refused: refused.map(str::to_owned),
                at: "2026-12-22T01:00:00Z".into(),
            }),
            annotations: vec![],
            failures: failures.into_iter().collect(),
        };
        render(active(), case)
    }

    #[test]
    fn a_running_assessment_blocks_a_second_one_and_shows_no_spinner() {
        for (state, title) in [
            ("queued", "Assessment queued"),
            ("running", "Assessment running"),
        ] {
            let html = requested(state, None, None);
            assert!(html.contains(title), "{html}");
            assert!(html.contains("disabled"), "{html}");
            assert!(!html.contains("ui-spinner"), "{html}");
            assert!(!html.contains("No annotations yet"), "{html}");
        }
    }

    #[test]
    fn a_running_assessment_reads_only_the_case_and_its_end_the_status_once() {
        let case = |state: &str| CaseData {
            request: Some(Request {
                job_id: "job_1".into(),
                state: state.into(),
                ..Request::default()
            }),
            ..CaseData::default()
        };
        let mut seen = None;
        // What the panel has just loaded needs no second look.
        assert_eq!(next(&mut seen, &CaseData::default()), Next::Nothing);
        assert_eq!(next(&mut seen, &case("queued")), Next::Case);
        assert_eq!(next(&mut seen, &case("running")), Next::Case);
        assert_eq!(next(&mut seen, &case("running")), Next::Case);
        assert_eq!(next(&mut seen, &case("committed")), Next::Status);
        assert_eq!(next(&mut seen, &case("committed")), Next::Nothing);
        assert_eq!(next(&mut None, &case("committed")), Next::Nothing);
    }

    #[test]
    fn a_refusal_of_triage_keeps_the_words_of_the_server() {
        let text = |code| refusal(&ApiError::new(code, "Two are running"));
        assert_eq!(text(ErrorCode::RateLimited), "Two are running");
        assert_eq!(text(ErrorCode::Conflict), "Two are running");
        assert!(text(ErrorCode::Forbidden).contains("access"));
    }

    #[test]
    fn a_failed_or_refused_assessment_says_why() {
        for (state, refused, failure, text) in [
            (
                "committed",
                None,
                Some("invalid_answer"),
                "Only this case is affected",
            ),
            (
                "committed",
                None,
                Some("timed_out"),
                "did not answer in time",
            ),
            (
                "committed",
                None,
                Some("budget_too_small"),
                "Shorter cases may still work",
            ),
            (
                "committed",
                None,
                Some("person_unknown"),
                "Nothing was sent",
            ),
            ("failed", Some("conflict"), None, "turned off or paused"),
            ("failed", Some("forbidden"), None, "approval was withdrawn"),
            ("failed", Some("unauthorized"), None, "disabled or removed"),
            ("cancelled", None, None, "Assessment cancelled"),
        ] {
            let html = requested(state, refused, failure);
            assert!(html.contains(text), "{text} missing in {html}");
        }
        assert!(!requested("committed", None, None).contains("Assessment "));
    }

    #[test]
    fn an_annotation_from_preserved_chat_names_the_missing_grant() {
        let case = serde_json::from_value(json!({
            "request": null, "failures": [],
            "annotations": [{"number": 0, "advisory": true, "evidence": true, "withheld": true,
                "assessment": null, "sources": null, "provider": "local", "model": "fake-local",
                "case_revision": 1, "requested_by": "acct_x", "at": "2026-12-22T01:00:00Z",
                "review": null}]
        }))
        .unwrap();
        let html = render(active(), case);
        assert!(html.contains("needs the evidence grant"), "{html}");
        assert!(html.contains("#0 · local · fake-local"), "{html}");
        assert!(!html.contains(">Accept<"), "{html}");
    }
}
