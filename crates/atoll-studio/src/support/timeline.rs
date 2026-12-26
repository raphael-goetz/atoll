//! A linked case is readable independently of moderation assist. The case
//! operation applies the evidence grant before returning timeline entries.

use atoll_types::{ErrorCode, Timestamp};
use atoll_ui::{Alert, AlertTone, Card, Spinner};
use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::json;

use crate::{
    instances::{failure, read},
    workspace::Session,
};

pub(super) const GET: &str = "moderation.case.get";

#[derive(Deserialize)]
struct View {
    case: Case,
    withheld: bool,
}

#[derive(Deserialize)]
struct Case {
    timeline: Vec<Event>,
}

#[derive(Deserialize)]
struct Event {
    revision: u64,
    at: Timestamp,
    kind: Kind,
}

// Keep the case text out of the dashboard and render it literally here.
#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Reported { reason: String },
    EvidenceAttached {},
    EvidenceReferenced { reference: String },
    EvidenceErased {},
    Claimed {},
    Commented { text: String },
    Resolved { note: String },
    AppealFiled {},
    AppealDecided {},
    Reassigned {},
}

fn entry(event: &Event) -> Element {
    let (label, detail) = match &event.kind {
        Kind::Reported { reason } => ("Report", reason.as_str()),
        Kind::Commented { text } => ("Staff note", text.as_str()),
        Kind::Resolved { note } => ("Resolved", note.as_str()),
        Kind::EvidenceReferenced { reference } => ("Evidence reference", reference.as_str()),
        Kind::EvidenceAttached {} => ("Evidence attached", ""),
        Kind::EvidenceErased {} => ("Evidence removed", ""),
        Kind::Claimed {} => ("Claimed", ""),
        Kind::AppealFiled {} => ("Appeal filed", ""),
        Kind::AppealDecided {} => ("Appeal decided", ""),
        Kind::Reassigned {} => ("Reassigned", ""),
    };
    let time = event
        .at
        .into_jiff()
        .strftime("%Y-%m-%d %H:%M:%S")
        .to_string();
    rsx! {
        li { key: "{event.revision}",
            strong { "{label}" }
            span { class: "ui-caption", " · {time} UTC" }
            if !detail.is_empty() { p { "{detail}" } }
        }
    }
}

#[component]
pub(super) fn Timeline(case: String) -> Element {
    let session = use_context::<Session>();
    let input = json!({"id":case});
    let view = use_resource(move || {
        let input = input.clone();
        async move {
            let result = read::<View>(&(session.client)(), GET, &input).await;
            if let Err(error) = &result
                && error.code == ErrorCode::Unauthorized
            {
                session.expired.call(());
            }
            result
        }
    });
    match &*view.read() {
        None => rsx! { Spinner { label: "Loading case timeline…" } },
        Some(Err(error)) => rsx! {
            Alert { title: "Case timeline unavailable", tone: AlertTone::Warning, body: failure(error) }
        },
        Some(Ok(view)) => rsx! {
            Card { title: "Case timeline",
                p { class: "ui-caption", "{case}" }
                if view.withheld {
                    p { class: "ui-caption", "Preserved evidence requires separate access." }
                }
                ol { class: "ui-stack", for event in &view.case.timeline { {entry(event)} } }
            }
        },
    }
}
