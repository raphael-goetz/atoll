//! A case list never includes evidence. Fetch the selected case with the
//! reader's own grants, and render only snapshots that passed verification.
mod decision;
pub(crate) use decision::Decision;

use atoll_types::{
    ApiError, AppealId, CaseId, NetworkId, Timestamp, chat::CaseSnapshot, players::PlayerRef,
};
use atoll_ui::{
    Button, ButtonVariant, Choice, Select, TextField,
    page::{Ago, CopyField, Details, Trouble, Waiting},
};
use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{
    Workload,
    accounts::{self, Account},
    assist::CaseAssist,
};
use crate::{
    instances::{Proposal, read},
    player::PlayerName,
    staff::{
        Change, Roster, Tab, offers, problem,
        sanctions::{self, Record, SanctionForm},
    },
    workspace::Session,
};

pub(super) const GET: &str = "moderation.case.get";
pub(crate) const LIST: &str = "moderation.case.list";
const COMMENT: &str = "moderation.case.comment";
const CLAIM: &str = "moderation.case.claim";
const RESOLVE: &str = "moderation.case.resolve";
const DECIDE: &str = "moderation.appeal.decide";

#[derive(Deserialize)]
pub(crate) struct View {
    pub case: Case,
    intact: Vec<bool>,
    withheld: bool,
}

#[derive(Deserialize)]
pub(crate) struct Case {
    pub id: CaseId,
    pub subject: PlayerRef,
    pub revision: u64,
    pub status: String,
    priority: String,
    assignee: Option<String>,
    pub created_at: Timestamp,
    timeline: Vec<Event>,
    evidence: Vec<CaseSnapshot>,
}

#[derive(Deserialize)]
struct Event {
    revision: u64,
    at: Timestamp,
    kind: Kind,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Reported {
        reporter: Reporter,
        reason: String,
        evidence: String,
    },
    EvidenceAttached {},
    EvidenceReferenced {
        reference: String,
    },
    EvidenceErased {},
    Claimed {
        by: String,
    },
    Commented {
        by: String,
        text: String,
    },
    Resolved {
        by: String,
        note: String,
        resolution: Value,
    },
    AppealFiled {
        appeal: AppealId,
    },
    AppealDecided {
        appeal: AppealId,
    },
    AppealSettledByErasure {
        appeal: AppealId,
    },
    Reassigned {
        by: String,
    },
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Reporter {
    Player(PlayerRef),
    Staff(String),
}

impl Case {
    fn reason(&self) -> &str {
        self.timeline
            .iter()
            .find_map(|event| match &event.kind {
                Kind::Reported { reason, .. } => Some(reason.as_str()),
                _ => None,
            })
            .unwrap_or("Report")
    }

    pub(crate) fn notes(&self) -> impl Iterator<Item = (Timestamp, &str, &str)> {
        self.timeline.iter().filter_map(|event| match &event.kind {
            Kind::Commented { by, text } => Some((event.at, by.as_str(), text.as_str())),
            _ => None,
        })
    }

    fn pending(&self) -> Option<AppealId> {
        self.timeline.iter().find_map(|event| {
            let Kind::AppealFiled {appeal} = event.kind else { return None };
            (!self.timeline.iter().any(|e| matches!(e.kind,
                Kind::AppealDecided {appeal:id} | Kind::AppealSettledByErasure {appeal:id} if appeal == id
            ))).then_some(appeal)
        })
    }

    pub(crate) fn history(&self) -> impl Iterator<Item = (Timestamp, String)> + '_ {
        self.timeline.iter().filter_map(|event| {
            let detail = match &event.kind {
                Kind::Reported { reason, .. } => format!("Reported for {reason}"),
                Kind::AppealFiled { .. } => "Filed an appeal.".into(),
                Kind::AppealDecided { .. } => "A reviewer decided the appeal.".into(),
                Kind::Resolved { note, .. } => format!("Report closed. {note}"),
                _ => return None,
            };
            Some((event.at, detail))
        })
    }
}

pub(crate) fn link(network: NetworkId, case: CaseId) -> String {
    format!("{}&case={case}", Tab::Reports.href(network))
}

pub(crate) async fn recent(
    client: &atoll_client::Client,
    status: Option<&str>,
) -> Result<Vec<View>, ApiError> {
    read(client, LIST, &json!({"status":status,"limit":100})).await
}

#[component]
pub(super) fn Reports(selected: Option<String>) -> Element {
    let workspace = use_context::<Session>();
    let roster = use_context::<Roster>();
    let changes = use_context::<Workload>().changes;
    let client = workspace.client;
    let nav = use_navigator();
    const FILTERS: [&str; 3] = ["waiting", "appeals", "resolved"];
    let mut filter = use_signal(|| {
        let saved = atoll_ui::preferences::read("filter", "reports-filter").unwrap_or_default();
        FILTERS.get(saved).copied().unwrap_or("waiting").to_owned()
    });
    let mut rows = use_resource(move || async move {
        changes();
        if !offers(&workspace.catalog.read(), LIST) {
            return Ok(vec![]);
        }
        if filter() == "resolved" {
            return recent(&client(), Some("resolved")).await;
        }
        let mut open = recent(&client(), Some("open")).await?;
        open.extend(recent(&client(), Some("claimed")).await?);
        open.sort_by_key(|row| (row.case.priority != "high", row.case.created_at));
        if filter() == "appeals" {
            open.retain(|row| row.case.pending().is_some());
        }
        Ok(open)
    });
    // A case can change order after a claim or be removed from this
    // filter after resolution. Preserve the selected case and its drafts.
    let mut pinned = use_signal(|| None);
    use_effect(move || {
        if let Some(Ok(rows)) = &*rows.read()
            && let Some(row) = rows.first()
            && pinned.peek().is_none()
        {
            pinned.set(Some(row.case.id));
        }
    });
    let cases = rows.read();
    let list = cases.as_ref().and_then(|r| r.as_ref().ok());
    let explicit = selected.as_deref().and_then(|v| v.parse::<CaseId>().ok());
    let invalid = selected.is_some() && explicit.is_none();
    let current = explicit
        .or(pinned())
        .or_else(|| list?.first().map(|view| view.case.id));
    rsx! {
        div { class: "players-inbox",
            section { class: "ui-stack", aria_label: "Reports and appeals",
                Select { id: "reports-filter", label: "Show", value: filter(), options: vec![
                    Choice::new("waiting","Waiting for staff"), Choice::new("appeals","Pending appeals"),
                    Choice::new("resolved","Resolved")],
                    on_select: move |v| {
                        if let Some(i) = FILTERS.iter().position(|option| *option == v) {
                            atoll_ui::preferences::write("filter","reports-filter",i);
                        }
                        pinned.set(None);
                        rows.clear();
                        filter.set(v);
                        nav.replace(Tab::Reports.href(roster.network));
                    } }
                match &*cases {
                    None => rsx! { Waiting { what: "reports" } },
                    Some(Err(error)) => rsx! {
                        Trouble { title: "Couldn’t load reports", body: problem(error), on_retry: move |_| rows.restart() }
                    },
                    Some(Ok(list)) if list.is_empty() => rsx! {
                        p { role: "status", "No reports here. Choose another view to see other cases." }
                    },
                    Some(Ok(list)) => rsx! {
                        ul { class: "players-inbox-list",
                            for view in list {
                                li { key: "{view.case.id}", class: "players-pick",
                                    "data-selected": "{current == Some(view.case.id)}",
                                    PlayerName { reference: view.case.subject }
                                    Link { to: link(roster.network, view.case.id),
                                        span { class: "players-snippet", "{view.case.reason()}" }
                                        span { class: "ui-caption",
                                            if view.case.pending().is_some() { "Appeal · " }
                                            if view.case.priority == "high" { "High priority · " }
                                            if view.case.status == "claimed" { "Claimed · " }
                                            Ago { at: view.case.created_at.to_string() }
                                        }
                                    }
                                }
                            }
                        }
                        if list.len() >= 100 { p { class: "ui-caption", "Showing up to 100 recent cases per state." } }
                    },
                }
            }
            if invalid {
                p { role: "alert", "This report link is invalid. Choose a report from the list." }
            } else if let Some(id) = current {
                Report { key: "{id}", id }
            }
        }
    }
}

fn event_line(event: &Event, staff: &[Account]) -> Element {
    let who = |id| accounts::name(staff, id);
    let text = match &event.kind {
        Kind::Reported {
            reporter,
            reason,
            evidence,
        } => rsx! {
            strong { "Reported by "
                match reporter {
                    Reporter::Staff(id) => rsx! { "{who(id)}" },
                    Reporter::Player(player) => rsx! { PlayerName { reference: *player } },
                }
            }
            p { "{reason}" }
            if evidence == "unavailable" { span { class: "ui-caption", "No chat was preserved with this statement. " } }
        },
        Kind::Commented { by, text } => rsx! { strong { "Staff note · {who(by)}" } p { "{text}" } },
        Kind::Resolved {
            by,
            note,
            resolution,
        } => rsx! {
            strong { "Resolved by {who(by)}" }
            if resolution == "no_action" { " without a sanction" } else { " with a sanction" }
            p { "{note}" }
        },
        Kind::EvidenceReferenced { reference } => rsx! {
            if !reference.is_empty() {
                "Evidence linked"
            } else { "Evidence reference removed" }
        },
        Kind::EvidenceAttached {} => rsx! { "Evidence attached" },
        Kind::EvidenceErased {} => rsx! { "Evidence removed" },
        Kind::Claimed { by } => rsx! { "Claimed by {who(by)}" },
        Kind::Reassigned { by } => rsx! { "Reassigned by {who(by)}" },
        Kind::AppealFiled { appeal } => rsx! { AppealText { id: *appeal } },
        Kind::AppealDecided { .. } => rsx! { "Appeal decided" },
        Kind::AppealSettledByErasure { .. } => rsx! { "Appeal closed after data erasure" },
    };
    rsx! {
        li { key: "{event.revision}", {text} span { class: "ui-caption", " " Ago { at: event.at.to_string() } } }
    }
}

fn evidence(view: &View) -> Element {
    if view.withheld {
        return rsx! { p { class: "ui-caption", "Preserved evidence requires separate access." } };
    }
    rsx! {
        if !view.case.evidence.is_empty() {
            h3 { "Chat evidence" }
            for (i, snapshot) in view.case.evidence.iter().enumerate() {
                if view.intact.get(i) == Some(&true) && snapshot.case_id == view.case.id {
                    blockquote { class: "players-evidence",
                        PlayerName { reference: snapshot.evidence.dispatch.record.sender }
                        " · " Ago { at: snapshot.evidence.dispatch.record.at.to_string() }
                        for line in &snapshot.evidence.dispatch.displayed {
                            p { "{line.display.text}" }
                        }
                        if let Some(text) = &snapshot.evidence.held_text {
                            p { strong { "Held by the filter · " } "{text}" }
                        }
                    }
                } else {
                    p { role: "alert", "A saved message failed verification. Its text is hidden." }
                }
            }
        }
    }
}

#[component]
fn Report(id: CaseId) -> Element {
    let workspace = use_context::<Session>();
    let roster = use_context::<Roster>();
    let changes = use_context::<Workload>().changes;
    let accounts = accounts::use_accounts();
    let client = workspace.client;
    let mut view = use_resource(move || async move {
        changes();
        read::<View>(&client(), GET, &json!({"id":id})).await
    });
    let current = view.read();
    let view = match &*current {
        None => return rsx! { Waiting { what: "this report" } },
        Some(Err(error)) => {
            return rsx! {
                Trouble { title: "Couldn’t load the report", body: problem(error), on_retry: move |_| view.restart() }
            };
        }
        Some(Ok(view)) => view,
    };
    let case = &view.case;
    rsx! {
        section { class: "players-report ui-stack", aria_label: "Report",
            h2 { "About " PlayerName { reference: case.subject } }
            if let Some(owner) = &case.assignee {
                p { class: "ui-caption", "Assigned to {accounts::name(&accounts, owner)}" }
            }
            ol { class: "players-events",
                for event in &case.timeline { {event_line(event, &accounts)} }
            }
            {evidence(view)}
            CaseAssist { case: id.to_string() }
            Decisions { subject: case.subject, id, revision: case.revision, status: case.status.clone(), appeal: case.pending() }
            NoteEditor { id, revision: case.revision, prefix: "report" }
            if roster.selected().is_none() {
                Details { label: "Technical details",
                    CopyField { label: "Case", value: id.to_string() }
                    for event in &case.timeline {
                        if let Kind::EvidenceReferenced { reference } = &event.kind {
                            if !reference.is_empty() {
                                CopyField { label: "Evidence reference", value: reference.clone() }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[derive(Deserialize)]
struct Appeal {
    statement: String,
    verdict: Option<Verdict>,
}
#[derive(Deserialize)]
struct Verdict {
    outcome: Value,
    response: String,
}

#[component]
fn AppealText(id: AppealId) -> Element {
    let session = use_context::<Session>();
    let changes = use_context::<Workload>().changes;
    let mut appeal = use_resource(move || async move {
        changes();
        read::<Appeal>(
            &(session.client)(),
            "moderation.appeal.get",
            &json!({"id":id}),
        )
        .await
    });
    rsx! {
        strong { "Appeal" }
        match &*appeal.read() {
            None => rsx! { Waiting { what: "the appeal" } },
            Some(Err(_)) => rsx! { Button { label: "Try loading the appeal again", on_press: move |_| appeal.restart() } },
            Some(Ok(a)) => rsx! {
                p { "{a.statement}" }
                if let Some(verdict) = &a.verdict {
                    p { strong {
                        if verdict.outcome == "lift" { "Lifted" }
                        else if verdict.outcome == "uphold" { "Upheld" }
                        else { "Reduced" }
                    } " · {verdict.response}" }
                }
            },
        }
    }
}

#[component]
fn ReviewButton(
    title: String,
    operation: &'static str,
    input: Value,
    explanation: String,
    #[props(default)] disabled: bool,
    on_saved: Option<EventHandler<()>>,
    report: Option<Decision>,
) -> Element {
    let workspace = use_context::<Session>();
    let mut changes = use_context::<Workload>().changes;
    let mut review = use_signal(|| None::<(Proposal, String, Option<Decision>)>);
    let mut done = use_signal(|| false);
    let mut scope = workspace.scope();
    scope.target = "Moderation report".into();
    let proposal = Proposal {
        title: title.clone(),
        operation,
        input,
        scope,
        destructive: operation == DECIDE,
    };
    rsx! {
        Button { id: report.map(|_| "report-dismiss".to_owned()), label: title,
            disabled: disabled || !workspace.connected() || review.read().is_some(),
            variant: if operation == CLAIM { ButtonVariant::Ghost } else { ButtonVariant::Secondary },
            on_press: move |_| {
                done.set(false);
                review.set(Some((proposal.clone(), explanation.clone(), report)));
            } }
        if let Some((proposal, explanation, report)) = review() {
            Change { proposal, explanation, report, on_close: move |_| review.set(None),
                on_applied: move |_| {
                    done.set(true);
                    changes += 1;
                    if let Some(handler) = on_saved { handler.call(()); }
                } }
        }
        if done() { p { role: "status", "Saved." } }
    }
}

#[component]
pub(crate) fn NoteEditor(id: CaseId, revision: u64, prefix: String) -> Element {
    let workspace = use_context::<Session>();
    let mut text = use_signal(String::new);
    if !offers(&workspace.catalog.read(), COMMENT) {
        return rsx! {};
    }
    let body = text().trim().to_owned();
    rsx! {
        div { class: "ui-stack players-note",
            TextField { id: "{prefix}-note", label: "Staff note", value: text(),
                hint: "Only staff can see this note.", on_edit: move |v| text.set(v) }
            ReviewButton { title: "Add note", operation: COMMENT, disabled: body.is_empty(),
                input: json!({"id":id,"expected_revision":revision,"change":{"comment":body}}),
                explanation: "Add a private note to this report. {body}", on_saved: move |_| text.set(String::new()) }
        }
    }
}

#[component]
fn Decisions(
    subject: PlayerRef,
    id: CaseId,
    revision: u64,
    status: String,
    appeal: Option<AppealId>,
) -> Element {
    let workspace = use_context::<Session>();
    let can = |op| offers(&workspace.catalog.read(), op);
    let roster = use_context::<Roster>();
    let mut record = sanctions::use_record(subject);
    let mut choosing = use_signal(|| false);
    let name = roster.name(subject).unwrap_or_else(|| "this player".into());
    let current = record.read();
    let data = current
        .as_ref()
        .and_then(|r| r.as_ref().ok())
        .and_then(Option::as_ref);
    let open = status == "open";
    let decision = Decision {
        id,
        subject,
        revision,
        open,
    };
    let can_decide = appeal.is_none() && can(CLAIM) && can(RESOLVE);
    let can_issue = can_decide && can("sanction.issue") && can("sanction.list");
    let take = if open {
        "Claim this report"
    } else {
        "Check that you own this report"
    };
    rsx! {
        if status != "resolved" {
            div { class: "ui-row",
                if can_issue {
                    Button { id: "report-sanction", label: "Kick, mute or ban", expanded: choosing(),
                        variant: ButtonVariant::Secondary, on_press: move |_| choosing.toggle() }
                }
                if can_decide {
                    ReviewButton { title: "Nothing wrong", operation: RESOLVE, report: decision,
                        explanation: "{take} about {name} and close it without a sanction. Record “Nothing wrong” as the reason.",
                        input: decision.dismiss() }
                }
                if open && can(CLAIM) {
                    ReviewButton { title: "Claim", operation: CLAIM,
                        explanation: "Take responsibility for reviewing this report about {name}.",
                        input: json!({"id":id,"expected_revision":revision,"change":"claim"}) }
                }
            }
            if let Some(appeal) = appeal {
                if status == "claimed" && can(DECIDE) { AppealDecision { appeal, revision } }
                else { p { "An independent staff member must claim this appeal before deciding it." } }
            } else {
                if choosing() && can_issue {
                    if let Some(history) = data {
                        SanctionForm { subject, name, case: id, report: decision, record: history.clone(), prefix: "report" }
                    } else if matches!(&*current, Some(Err(_))) {
                        Button { label: "Try loading sanctions again", on_press: move |_| record.restart() }
                    } else {
                        Waiting { what: "earlier sanctions" }
                    }
                }
                if status == "claimed" && can(RESOLVE) {
                    if data.is_some_and(|record| record.past.iter().any(|past| past.case == id)) {
                        Details { label: "Close with an existing sanction",
                            Resolve { id, revision, record: data.cloned() }
                        }
                    } else {
                        Details { label: "Close with a different reason",
                            Resolve { id, revision, record: data.cloned() }
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn Resolve(id: CaseId, revision: u64, record: Option<Record>) -> Element {
    let mut note = use_signal(String::new);
    let mut decision = use_signal(String::new);
    let mut options = vec![
        Choice::new("", "Choose an outcome"),
        Choice::new("no_action", "No action"),
    ];
    let mut resolution = (decision() == "no_action").then_some(json!("no_action"));
    for past in record.iter().flat_map(|r| &r.past).filter(|p| p.case == id) {
        options.push(Choice::new(
            past.id.to_string(),
            format!("{} · {}", past.action, past.reason),
        ));
        if past.id.to_string() == decision() {
            resolution = Some(json!({"sanctioned":past.id}));
        }
    }
    let outcome = options
        .iter()
        .find(|option| option.id == decision())
        .map_or_else(String::new, |option| option.label.clone());
    rsx! {
        div { class: "ui-stack",
            Select { id: "case-outcome", label: "Outcome", value: decision(), options,
                on_select: move |v| decision.set(v) }
            TextField { id: "case-conclusion", label: "Reason for closing", value: note(), on_edit: move |v| note.set(v) }
            ReviewButton { title: "Resolve report", operation: RESOLVE,
                explanation: "Close this report with “{outcome}”. Record the reason “{note}”.",
                disabled: resolution.is_none() || note().trim().is_empty(),
                input: json!({"id":id,"expected_revision":revision,"change":{"resolve":{"resolution":resolution,"note":note().trim()}}}) }
        }
    }
}

fn appeal_outcome(choice: &str, length: &str, at: Timestamp) -> Option<(Value, String)> {
    match choice {
        "uphold" => Some((json!("uphold"), "Uphold the sanction".into())),
        "lift" => Some((json!("lift"), "Lift the sanction".into())),
        "reduce" => {
            let end = sanctions::expiry(at, length)?;
            let (_, label) = sanctions::LENGTHS.iter().find(|(key, _)| *key == length)?;
            Some((
                json!({"reduce":{"expires_at":end}}),
                format!("Shorten the sanction to {label}"),
            ))
        }
        _ => None,
    }
}

#[component]
fn AppealDecision(appeal: AppealId, revision: u64) -> Element {
    let mut choice = use_signal(String::new);
    let mut reason = use_signal(String::new);
    let mut reply = use_signal(String::new);
    let mut length = use_signal(|| "600".to_owned());
    let (outcome, action) = appeal_outcome(&choice(), &length(), Timestamp::now()).map_or_else(
        || (None, "Decide appeal".to_owned()),
        |(value, title)| (Some(value), title),
    );
    rsx! {
        div { class: "ui-stack",
            Select { id: "appeal-outcome", label: "Appeal decision", value: choice(),
                options: vec![Choice::new("","Choose a decision"),Choice::new("uphold","Uphold the sanction"),
                    Choice::new("reduce","Shorten the sanction"),Choice::new("lift","Lift the sanction")],
                on_select: move |v| choice.set(v) }
            if choice() == "reduce" {
                Select { id: "appeal-length", label: "Time left from now", value: length(),
                    options: sanctions::LENGTHS[..4].iter().map(|(v,label)| Choice::new(*v,*label)).collect::<Vec<_>>(),
                    on_select: move |v| length.set(v) }
            }
            TextField { id: "appeal-reason", label: "Reason for staff", value: reason(), on_edit: move |v| reason.set(v) }
            TextField { id: "appeal-response", label: "Answer to the player", value: reply(), on_edit: move |v| reply.set(v) }
            ReviewButton { title: action.clone(), operation: DECIDE,
                disabled: outcome.is_none() || reason().trim().is_empty() || reply().trim().is_empty(),
                explanation: "{action} and close the appeal. Keep “{reason}” for staff. Send “{reply}” to the player.",
                input: json!({"id":appeal,"expected_revision":revision,"outcome":outcome,"reason":reason(),"response":reply()}) }
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use atoll_types::chat::MessageId;

    #[test]
    fn appeal_review_names_the_same_change_as_the_recorded_outcome() {
        let now = Timestamp::now();
        assert_eq!(
            appeal_outcome("uphold", "", now),
            Some((json!("uphold"), "Uphold the sanction".into()))
        );
        assert_eq!(
            appeal_outcome("lift", "", now),
            Some((json!("lift"), "Lift the sanction".into()))
        );
        let (decision, review) = appeal_outcome("reduce", "3600", now).unwrap();
        assert_eq!(
            decision,
            json!({"reduce":{"expires_at": sanctions::expiry(now, "3600").unwrap()}})
        );
        assert_eq!(review, "Shorten the sanction to 1 hour");
        assert_eq!(appeal_outcome("reduce", "forever", now), None);
        assert_eq!(appeal_outcome("", "", now), None);
    }

    #[test]
    fn erased_and_decided_appeals_do_not_replace_another_pending_appeal() {
        let (one, two, three) = (
            AppealId::generate(),
            AppealId::generate(),
            AppealId::generate(),
        );
        let at = Timestamp::now();
        let event = |kind| json!({"revision":1,"at":at,"kind":kind});
        let mut case: Case = serde_json::from_value(json!({
            "id":CaseId::generate(),"subject":PlayerRef::generate(),"revision":5,"status":"claimed",
            "priority":"normal","created_at":at,"evidence":[],"timeline":[
                event(json!({"appeal_filed":{"appeal":one}})),
                event(json!({"appeal_decided":{"appeal":one}})),
                event(json!({"appeal_filed":{"appeal":two}})),
                event(json!({"appeal_filed":{"appeal":three}})),
                event(json!({"appeal_settled_by_erasure":{"appeal":three}})),
            ]
        }))
        .unwrap();
        assert_eq!(case.pending(), Some(two));
        case.timeline.push(Event {
            revision: 6,
            at,
            kind: Kind::AppealDecided { appeal: two },
        });
        assert!(case.pending().is_none());
    }

    #[test]
    fn damaged_or_withheld_chat_is_never_printed_as_evidence() {
        let id = CaseId::generate();
        let at = Timestamp::now();
        let mut view:View = serde_json::from_value(json!({
            "intact":[false],"withheld":false,"case":{
                "id":id,"subject":PlayerRef::generate(),"revision":1,"status":"open","priority":"normal",
                "created_at":at,"timeline":[],"evidence":[{
                    "case_id":id,"frozen_at":at,"digest":"bad",
                    "evidence":{"held_text":"unverified chat","dispatch":{"record":{
                        "id":MessageId::generate(),"sender":PlayerRef::generate(),"channel":"public","at":at,
                        "configuration_revision":1,"filter":"default","filter_revision":1,"outcomes":["held"],"delivered":0
                    },"displayed":[]}}
                }]
            }
        })).unwrap();
        fn rendered(view: &View) -> String {
            dioxus::ssr::render_element(evidence(view))
        }
        let html = rendered(&view);
        assert!(html.contains("failed verification") && !html.contains("unverified chat"));
        view.intact.clear();
        assert!(!rendered(&view).contains("unverified chat"));
        view.intact.push(true);
        view.withheld = true;
        let html = rendered(&view);
        assert!(html.contains("requires separate access") && !html.contains("unverified chat"));
    }
}
