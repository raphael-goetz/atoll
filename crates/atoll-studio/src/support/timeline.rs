//! A case list never includes evidence. Fetch the selected case with the
//! reader's own grants, and render only snapshots that passed verification.
pub(crate) mod decision;
use decision::{APPEAL_WARNING, Decision, Progress, Reviewed, Said, Steps};

use crate::staff::history::When;
use atoll_types::{
    AccountId, ApiError, AppealId, CaseId, NetworkId, Timestamp, chat::CaseSnapshot,
    players::PlayerRef,
};
use atoll_ui::{
    Button, ButtonVariant, Checkbox, Choice, Modal, ModalKind, Select, TextField,
    page::{CopyField, Details, Trouble, Waiting},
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
    live::reads::{use_kept, warning},
    player::PlayerName,
    staff::{
        About, Change, Decisions, Roster, offers, problem,
        sanctions::{self, Past, SanctionForm, Under},
    },
    workspace::Session,
};

pub(super) const GET: &str = "moderation.case.get";
pub(crate) const LIST: &str = "moderation.case.list";
const COMMENT: &str = "moderation.case.comment";
const CLAIM: &str = "moderation.case.claim";
const RESOLVE: &str = "moderation.case.resolve";
const DECIDE: &str = "moderation.appeal.decide";
pub(super) const CODE_NOTICE: &str = "Sent on the web by someone with the code.";

#[derive(Clone, Deserialize)]
pub(crate) struct View {
    pub case: Case,
    intact: Vec<bool>,
    withheld: bool,
}

#[derive(Clone, Deserialize)]
pub(crate) struct Case {
    pub id: CaseId,
    pub subject: PlayerRef,
    pub revision: u64,
    pub status: String,
    pub(super) priority: String,
    pub(super) assignee: Option<String>,
    pub created_at: Timestamp,
    timeline: Vec<Event>,
    evidence: Vec<CaseSnapshot>,
}

#[derive(Clone, Deserialize)]
struct Event {
    revision: u64,
    at: Timestamp,
    kind: Kind,
}

impl Event {
    fn in_history(&self) -> bool {
        matches!(
            self.kind,
            Kind::Claimed { .. }
                | Kind::Reassigned { .. }
                | Kind::EvidenceAttached {}
                | Kind::AppealDecided { .. }
        )
    }
}

#[derive(Clone, Deserialize)]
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
        via: Option<String>,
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

#[derive(Clone, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Reporter {
    Player(PlayerRef),
    Staff(String),
}

impl Case {
    pub(crate) fn reason(&self) -> &str {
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

    /// How the report ended last, in the shape of the change that ends it.
    fn closed_with(&self) -> Option<Value> {
        self.timeline
            .iter()
            .rev()
            .find_map(|event| match &event.kind {
                Kind::Resolved {
                    note, resolution, ..
                } => Some(json!({"resolution":resolution,"note":note})),
                _ => None,
            })
    }

    /// The report behind a new decision about this player.
    pub(crate) fn under(&self, own: Option<AccountId>, staff: &[Account]) -> Under {
        if self.pending().is_some() {
            return Under::Leave(self.id, "The open appeal waits for its own answer.".into());
        }
        match &self.assignee {
            Some(owner) if own.is_none_or(|own| own.to_string() != *owner) => Under::Leave(
                self.id,
                format!(
                    "The open report stays with {}.",
                    accounts::person(staff, owner).unwrap_or_else(|| "whoever has it".into())
                ),
            ),
            _ => Under::Close(Decision::new(
                self.id,
                self.subject,
                self.revision,
                self.status == "open",
            )),
        }
    }

    pub(crate) fn is_appeal(&self) -> bool {
        self.timeline
            .iter()
            .any(|e| matches!(e.kind, Kind::AppealFiled { .. }))
    }

    /// Label the pending appeal, or the latest filing in a closed case.
    pub(super) fn sent_with_code(&self) -> bool {
        let pending = self.pending();
        self.timeline
            .iter()
            .rev()
            .find_map(|event| match &event.kind {
                Kind::AppealFiled { appeal, via } if pending.is_none_or(|id| id == *appeal) => {
                    Some(via.as_deref() == Some("code"))
                }
                _ => None,
            })
            .unwrap_or(false)
    }

    pub(super) fn updated_at(&self) -> Timestamp {
        self.timeline
            .last()
            .map_or(self.created_at, |event| event.at)
    }

    /// Reopened reports wait from the new appeal, not the original filing.
    pub(crate) fn waiting_since(&self) -> Timestamp {
        self.pending_entry().map_or(self.created_at, |(_, at)| at)
    }

    pub(crate) fn pending(&self) -> Option<AppealId> {
        self.pending_entry().map(|(id, _)| id)
    }

    fn pending_entry(&self) -> Option<(AppealId, Timestamp)> {
        self.timeline.iter().rev().find_map(|event| {
            let Kind::AppealFiled {appeal, ..} = event.kind else { return None };
            (!self.timeline.iter().any(|e| matches!(e.kind,
                Kind::AppealDecided {appeal:id} | Kind::AppealSettledByErasure {appeal:id} if appeal == id
            ))).then_some((appeal, event.at))
        })
    }

    pub(crate) fn history(&self) -> impl Iterator<Item = (Timestamp, String)> + '_ {
        self.timeline.iter().filter_map(|event| {
            let detail = match &event.kind {
                Kind::Reported { reason, .. } => format!("Reported for {reason}"),
                Kind::AppealFiled { .. } => "Filed an appeal.".into(),
                Kind::AppealDecided { .. } => "The appeal was decided.".into(),
                Kind::Resolved { note, .. } => format!("Report closed. {note}"),
                _ => return None,
            };
            Some((event.at, detail))
        })
    }
}

pub(crate) fn link(network: NetworkId, case: CaseId) -> String {
    crate::Route::Support {
        network: Some(network.to_string()),
        case: Some(case.to_string()),
    }
    .to_string()
}

#[derive(Clone, Default)]
pub(crate) struct PlayerReports {
    pub rows: Vec<View>,
    pub limited: bool,
}

impl PlayerReports {
    /// Whether the closed reports read earlier still cover everything. A
    /// report that was open then and is not open now has been closed since.
    fn cover(&self, open: &[View]) -> bool {
        self.rows
            .iter()
            .filter(|row| row.case.status != "resolved")
            .all(|row| open.iter().any(|now| now.case.id == row.case.id))
    }
}

/// Finding closed reports makes the server read every closed report of the
/// network. Pass the last answer to read only what is still open.
pub(crate) async fn for_player(
    client: &atoll_client::Client,
    subject: PlayerRef,
    last: Option<PlayerReports>,
) -> Result<PlayerReports, ApiError> {
    let find = async |status: &str| {
        let input = json!({"subject":subject,"status":status,"limit":100});
        crate::control::list::<View>(client, LIST, input).await
    };
    let mut rows = match find("open").await {
        Ok(rows) => rows,
        Err(error) if error.code == atoll_types::ErrorCode::InvalidInput => {
            // Previous hosts reject the subject field. Keep their narrower
            // view honest when older reports could have been cut off.
            let mut rows = crate::control::list::<View>(client, LIST, json!({"limit":100})).await?;
            let limited = rows.len() == 100;
            rows.retain(|row| row.case.subject == subject);
            return Ok(PlayerReports { rows, limited });
        }
        Err(error) => return Err(error),
    };
    // A claim between the two reads can put a report in both answers.
    for claimed in find("claimed").await? {
        rows.retain(|row| row.case.id != claimed.case.id);
        rows.push(claimed);
    }
    let closed = match last.filter(|last| last.cover(&rows)) {
        Some(last) => last.rows,
        None => find("resolved").await?,
    };
    let closed = closed
        .into_iter()
        .filter(|row| row.case.status == "resolved")
        .filter(|row| !rows.iter().any(|now| now.case.id == row.case.id))
        .collect::<Vec<_>>();
    rows.extend(closed);
    rows.sort_by_key(|row| std::cmp::Reverse((row.case.created_at, row.case.id)));
    Ok(PlayerReports {
        rows,
        limited: false,
    })
}

/// Filter before applying the server's limit. Otherwise a busy queue could
/// hide the oldest waiting reports or all of the current reviewer’s claims.
pub(super) async fn queue(
    client: &atoll_client::Client,
    status: &str,
    mine: bool,
) -> Result<Vec<View>, ApiError> {
    crate::control::list(
        client,
        LIST,
        json!({
            "status":status, "limit":100, "mine":mine, "oldest_first":status != "resolved"
        }),
    )
    .await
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
        Kind::Commented { by, text } => rsx! {
            div { class: "players-note", strong { "Staff note · {who(by)}" } p { "{text}" } }
        },
        Kind::Resolved {
            by,
            note,
            resolution,
        } => rsx! {
            strong { "Closed by {who(by)}" }
            if resolution != "no_action" { " with a warning, kick, mute or ban" }
            p { "{note}" }
        },
        Kind::EvidenceReferenced { reference } => rsx! {
            if !reference.is_empty() {
                "Evidence linked"
            } else { "Evidence reference removed" }
        },
        Kind::EvidenceAttached {} => rsx! { "Evidence attached" },
        Kind::EvidenceErased {} => rsx! { "Evidence removed" },
        Kind::Claimed { by } => rsx! { "{who(by)} took this" },
        Kind::Reassigned { by } => rsx! { "Passed on by {who(by)}" },
        Kind::AppealFiled { appeal, .. } => rsx! { AppealText { id: *appeal } },
        Kind::AppealDecided { .. } => rsx! { "Appeal decided" },
        Kind::AppealSettledByErasure { .. } => rsx! { "Appeal closed after data erasure" },
    };
    rsx! {
        li { key: "{event.revision}", {text} span { class: "ui-caption", " " When { at: event.at.to_string() } } }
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
                        " · " When { at: snapshot.evidence.dispatch.record.at.to_string() }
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
pub(super) fn Report(id: CaseId) -> Element {
    let workspace = use_context::<Session>();
    let roster = use_context::<Roster>();
    let changes = use_context::<Workload>().changes;
    let accounts = accounts::use_accounts();
    let client = workspace.client;
    let (mut view, delay) = use_kept(move || async move {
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
            {warning(delay, "this report")}
            h2 { "About " PlayerName { reference: case.subject } }
            ol { class: "players-events",
                for event in case.timeline.iter().filter(|event| !event.in_history()) { {event_line(event, &accounts)} }
            }
            {evidence(view)}
            CaseAssist { case: id.to_string() }
            Answer { subject: case.subject, id, revision: case.revision, status: case.status.clone(),
                appeal: case.pending(), assignee: case.assignee.clone() }
            NoteEditor { reports: vec![(id, case.revision)], prefix: "report" }
            if case.timeline.iter().any(Event::in_history) {
                Details { label: "History",
                    ol { class: "players-events",
                        for event in case.timeline.iter().filter(|event| event.in_history()) { {event_line(event, &accounts)} }
                    }
                }
            }
            if roster.selected().is_none() {
                Details { label: "Technical details",
                    super::Figures {}
                    CopyField { label: "Report ID", value: id.to_string() }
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

#[derive(Clone, Deserialize)]
struct Appeal {
    sanction: atoll_types::moderation::SanctionId,
    via: Option<String>,
    #[serde(default)]
    second_web_appeal: bool,
    /// Who may not decide it, because the decision was theirs.
    #[serde(default)]
    excluded: Vec<AccountId>,
    statement: String,
    verdict: Option<Verdict>,
}
#[derive(Clone, Deserialize)]
struct Verdict {
    outcome: Value,
    response: String,
    #[serde(default)]
    allow_another: bool,
}

#[component]
fn AppealText(id: AppealId) -> Element {
    let session = use_context::<Session>();
    let changes = use_context::<Workload>().changes;
    let (mut appeal, delay) = use_kept(move || async move {
        changes();
        read::<Appeal>(
            &(session.client)(),
            "moderation.appeal.get",
            &json!({"id":id}),
        )
        .await
    });
    rsx! {
        {warning(delay, "this appeal")}
        strong { "Appeal" }
        match &*appeal.read() {
            None => rsx! { Waiting { what: "the appeal" } },
            Some(Err(_)) => rsx! { Button { label: "Try loading the appeal again", on_press: move |_| appeal.restart() } },
            Some(Ok(a)) => rsx! {
                if a.via.as_deref() == Some("code") {
                    p { class: "ui-caption", "{CODE_NOTICE}" }
                }
                p { "{a.statement}" }
                if let Some(verdict) = &a.verdict {
                    p { strong {
                        if verdict.outcome == "lift" { "Taken back" }
                        else if verdict.outcome == "uphold" { "Nothing changed" }
                        else { "Shortened" }
                    } " · {verdict.response}" }
                    if verdict.allow_another {
                        p { class: "ui-caption", "The team allowed one more appeal." }
                    }
                }
            },
        }
    }
}

/// A note goes to the first of `reports`, given with their revisions and the
/// latest first. If somebody closes that report and a new one comes in, what
/// is typed stays with the report it was begun on.
#[component]
pub(crate) fn NoteEditor(reports: Vec<(CaseId, u64)>, prefix: String) -> Element {
    let workspace = use_context::<Session>();
    let feedback = use_context::<crate::actions::Feedback>();
    let router = router();
    let mut changes = use_context::<Workload>().changes;
    let mut text = use_signal(String::new);
    let mut begun = use_signal(|| None::<CaseId>);
    let mut busy = use_signal(|| false);
    let mut failed = use_signal(|| None::<String>);
    if !offers(&workspace.catalog.read(), COMMENT) {
        return rsx! {};
    }
    let known = reports.iter().find(|(id, _)| begun() == Some(*id));
    let Some(&(id, revision)) = known.or(reports.first()) else {
        return rsx! {};
    };
    let hint = if reports.first().is_some_and(|(latest, _)| *latest != id) {
        "Only staff can see this note. It goes to the report you began it on, not to the new one."
    } else if prefix == "profile" {
        "Only staff can see this note on the most recent report."
    } else {
        "Only staff can see this note."
    };
    let empty = text().trim().is_empty();
    // Nobody but the team sees a note, so nothing asks before it is saved.
    let add = move |_| {
        let body = text().trim().to_owned();
        if *busy.peek() || body.is_empty() {
            return;
        }
        busy.set(true);
        failed.set(None);
        let input = json!({"id":id,"expected_revision":revision,"change":{"comment":body}});
        let address = router.full_route_string();
        spawn(async move {
            match super::inbox::apply((workspace.client)(), COMMENT, input).await {
                Ok(()) => {
                    feedback.saved("Staff note saved.", address);
                    text.set(String::new());
                    begun.set(None);
                }
                Err(error) => failed.set(Some(problem(&error))),
            }
            busy.set(false);
            changes += 1;
        });
    };
    rsx! {
        Details { label: "Add a note for the team",
            div { class: "ui-stack",
                TextField { id: "{prefix}-note", label: "Staff note", value: text(), read_only: busy(),
                    hint: "{hint}", error: failed(), on_edit: move |v: String| {
                        begun.set((!v.is_empty()).then_some(id));
                        text.set(v);
                    } }
                Button { id: "{prefix}-note-save", label: "Add note", variant: ButtonVariant::Secondary,
                    disabled: empty || !workspace.connected(), pending: busy().then(|| "Saving".to_owned()), on_press: add }
            }
        }
    }
}

/// What a staff member can do with a report. Whoever answers it has it: the
/// answer takes the report by itself.
#[component]
fn Answer(
    subject: PlayerRef,
    id: CaseId,
    revision: u64,
    status: String,
    appeal: Option<AppealId>,
    assignee: Option<String>,
) -> Element {
    let workspace = use_context::<Session>();
    let can = |op| offers(&workspace.catalog.read(), op);
    let roster = use_context::<Roster>();
    let accounts = accounts::use_accounts();
    let (mut record, delay) = sanctions::use_record(subject);
    let mut choosing = use_signal(|| false);
    let mut closing = use_signal(|| false);
    let name = roster.name(subject).unwrap_or_else(|| "this player".into());
    let current = record.read();
    let data = current
        .as_ref()
        .and_then(|r| r.as_ref().ok())
        .and_then(Option::as_ref);
    let decision = Decision::new(id, subject, revision, status == "open");
    if status == "resolved" {
        return rsx! {};
    }
    let own = data
        .and_then(|record| record.limits.as_ref())
        .map(|own| own.account.to_string());
    // Unknown on an older server, which checks it with the decision.
    let owner = assignee
        .as_ref()
        .and_then(|owner| accounts::has(&accounts, owner, own.as_ref() == Some(owner)));
    let owner = rsx! {
        if let Some(text) = owner { p { class: "ui-caption", "{text}" } }
    };
    let theirs = assignee
        .as_ref()
        .zip(own.as_ref())
        .is_some_and(|(owner, own)| owner != own);
    if theirs {
        return rsx! {
            {owner}
            p { class: "ui-caption", "Only whoever has this can answer it. A manager of the team can pass it on." }
        };
    }
    let take = can(CLAIM) && status == "open" && !accounts::alone(&accounts);
    if let Some(appeal) = appeal {
        return rsx! {
            {warning(delay, "earlier decisions")}
            {owner}
            if can(DECIDE) && can(CLAIM) {
                AppealDecision { key: "{appeal}", appeal, decision, name, own, past: data.map(|record| record.past.clone()).unwrap_or_default() }
            } else {
                p { "Somebody with the right to decide appeals has to answer this." }
            }
            if take { MoreActions { decision } }
        };
    }
    let can_close = can(CLAIM) && can(RESOLVE);
    let can_issue = can_close
        && can("sanction.issue")
        && can("sanction.list")
        && data.is_none_or(sanctions::Record::decides);
    let under = data
        .map(|record| {
            let here = record.past.iter().filter(|past| past.case == id);
            here.cloned().collect::<Vec<_>>()
        })
        .unwrap_or_default();
    rsx! {
        {warning(delay, "earlier decisions")}
        {owner}
        div { class: "ui-row",
            if can_issue {
                Button { id: "report-sanction", label: "Kick, mute or ban", expanded: choosing(),
                    variant: ButtonVariant::Secondary, on_press: move |_| choosing.toggle() }
            }
            if can_close {
                Button { id: "report-close", label: "Close report", variant: ButtonVariant::Secondary,
                    disabled: !workspace.connected(), on_press: move |_| closing.set(true) }
            }
            if take { MoreActions { decision } }
        }
        if closing() {
            CloseReport { decision, name: name.clone(), under, on_close: move |_| closing.set(false) }
        }
        if choosing() && can_issue {
            if let Some(history) = data {
                SanctionForm { subject, name, under: Under::Close(decision), record: history.clone(), prefix: "report" }
            } else if matches!(&*current, Some(Err(_))) {
                Button { label: "Try loading earlier decisions again", on_press: move |_| record.restart() }
            } else {
                Waiting { what: "earlier decisions" }
            }
        }
    }
}

/// Taking a report without an answer yet, so that nobody else starts on it.
#[component]
fn MoreActions(decision: Decision) -> Element {
    let workspace = use_context::<Session>();
    let mut changes = use_context::<Workload>().changes;
    let mut busy = use_signal(|| false);
    let mut failed = use_signal(|| None::<String>);
    rsx! {
        atoll_ui::DropdownMenu { id: "report-actions", label: "More actions", disabled: busy() || !workspace.connected(),
            items: vec![atoll_ui::MenuItem::new("claim", "I’ll take it")],
            on_select: move |_| {
                if *busy.peek() { return; }
                busy.set(true);
                failed.set(None);
                spawn(async move {
                    let result = super::inbox::apply((workspace.client)(), CLAIM, decision.claim()).await;
                    if let Err(error) = result { failed.set(Some(problem(&error))); }
                    busy.set(false);
                    changes += 1;
                });
            } }
        if let Some(text) = failed() { p { role: "alert", "{text}" } }
    }
}

/// One way to close a report, with a reason that is filled in.
#[component]
fn CloseReport(
    decision: Decision,
    name: String,
    /// What was decided under this report already, the latest first.
    under: Vec<Past>,
    on_close: EventHandler<()>,
) -> Element {
    let workspace = use_context::<Session>();
    let mut changes = use_context::<Workload>().changes;
    let mut note = use_signal(|| {
        under
            .first()
            .map_or_else(|| "Nothing wrong".to_owned(), |past| past.reason.clone())
    });
    let mut outcome = use_signal(|| {
        under
            .first()
            .map_or_else(|| "nothing".to_owned(), |past| past.id.to_string())
    });
    let mut busy = use_signal(|| false);
    let mut failed = use_signal(|| None::<String>);
    let mut progress = use_signal(Progress::default);
    let mut planned = use_signal(|| None::<atoll_types::Plan>);
    let decisions = use_context::<Decisions>();
    let feedback = use_context::<crate::actions::Feedback>();
    let roster = use_context::<Roster>();
    let now = Timestamp::now();
    let kept = under.iter().find(|past| past.id.to_string() == outcome());
    let resolution = kept.map_or_else(|| json!("no_action"), |past| json!({"sanctioned":past.id}));
    let explanation = kept.map_or_else(
        || format!("Nothing happens to {name}. The report stays under Done."),
        |past| {
            format!(
                "The {} of {name} stays as it is. The report stays under Done.",
                past.what.thing()
            )
        },
    );
    let mut outcomes: Vec<_> = under
        .iter()
        .map(|past| {
            Choice::new(
                past.id.to_string(),
                format!("{} · {}", past.line(now), past.reason),
            )
        })
        .collect();
    outcomes.push(Choice::new("nothing", "Nothing happened"));
    let empty = note().trim().is_empty();
    // This dialog names everything that happens, so its button is the consent.
    let title = format!("Close the report about {name}?");
    let send = move |_| {
        if *busy.peek() {
            return;
        }
        busy.set(true);
        failed.set(None);
        let input = decision.close(&resolution, note().trim());
        let client = (workspace.client)();
        let said = Said {
            player: name.clone(),
            done: "stopped",
        };
        let mut reached = *progress.peek();
        let first = planned.peek().clone();
        let run = async move {
            // A new attempt reads the report again and needs no second review.
            let plan = match first {
                Some(plan) if reached.started() => Ok(plan),
                _ => client.plan(RESOLVE, &input).await,
            };
            let result = match &plan {
                Err(error) => Err(problem(error)),
                Ok(plan) => {
                    let reviewed = Reviewed {
                        operation: RESOLVE,
                        input: &input,
                        plan,
                        said: &said,
                        durations: false,
                    };
                    Steps::Report(decision)
                        .run(&client, reviewed, &mut reached)
                        .await
                }
            };
            if let Err(message) = &result {
                if busy.try_peek().is_ok() {
                    busy.set(false);
                    progress.set(reached);
                    planned.set(plan.ok());
                    failed.set(Some(message.clone()));
                }
            } else {
                feedback.saved("Report closed.", link(roster.network, decision.case()));
                if busy.try_peek().is_ok() {
                    on_close.call(());
                }
            }
            changes += 1;
            result.map(|_| ())
        };
        if !decisions.run(About::Report(decision.case()), run) {
            busy.set(false);
            failed.set(Some("A decision is already being saved.".into()));
        }
    };
    rsx! {
        Modal { id: "close-report", title, kind: ModalKind::Form,
            on_dismiss: move |_| on_close.call(()), pending: busy(),
            actions: rsx! {
                Button { id: "close-report-confirm", label: "Close report", variant: ButtonVariant::Primary,
                    disabled: empty || !workspace.connected(), pending: busy().then(|| "Saving".to_owned()),
                    on_press: send }
            },
            div { class: "ui-stack",
                p { "{explanation}" }
                if !under.is_empty() {
                    Select { id: "close-report-kind", label: "What happened", value: outcome(), options: outcomes,
                        on_select: move |value| outcome.set(value) }
                }
                TextField { id: "close-report-reason", label: "Why (only the team sees it)", value: note(),
                    max_length: 1024, on_edit: move |text| note.set(text) }
                if let Some(text) = failed() { p { role: "alert", "{text}" } }
            }
        }
    }
}

fn appeal_outcome(choice: &str, length: &str, thing: &str) -> Option<(Value, String)> {
    match choice {
        "uphold" => Some((json!("uphold"), format!("Keep the {thing}"))),
        "lift" => Some((json!("lift"), format!("Take back the {thing}"))),
        "reduce" => {
            let duration = sanctions::seconds(length)?;
            let (_, label) = sanctions::LENGTHS.iter().find(|(key, _)| *key == length)?;
            Some((
                json!({"reduce":{"duration_seconds":duration}}),
                format!("Shorten the {thing} to {label}"),
            ))
        }
        _ => None,
    }
}

/// The lengths that end earlier than the decision does now.
fn shorter(past: Option<&Past>, now: Timestamp) -> Vec<Choice> {
    let left = past
        .and_then(|past| past.until)
        .map(|end| end.duration_since(now).map_or(0, |left| left.as_secs()));
    sanctions::LENGTHS
        .into_iter()
        .filter(|(value, _)| {
            sanctions::seconds(value).is_some_and(|length| left.is_none_or(|left| length < left))
        })
        .map(|(value, label)| Choice::new(value, label))
        .collect()
}

#[component]
fn AppealDecision(
    appeal: AppealId,
    decision: Decision,
    name: String,
    /// The account of the reader, where the server says it.
    own: Option<String>,
    past: Vec<Past>,
) -> Element {
    let workspace = use_context::<Session>();
    let mut changes = use_context::<Workload>().changes;
    let (mut filing, _) = use_kept(move || async move {
        read::<Appeal>(
            &(workspace.client)(),
            "moderation.appeal.get",
            &json!({"id":appeal}),
        )
        .await
    });
    let mut choice = use_signal(String::new);
    let mut reason = use_signal(String::new);
    let mut reply = use_signal(String::new);
    let mut allow_another = use_signal(|| false);
    let mut length = use_signal(|| "600".to_owned());
    let mut asked = use_signal(|| None::<(Proposal, String, Option<Steps>)>);
    let current = filing.read();
    let filed = match &*current {
        None => return rsx! { Waiting { what: "your options" } },
        Some(Err(_)) => {
            return rsx! {
                Button { label: "Try loading your options again", on_press: move |_| filing.restart() }
            };
        }
        Some(Ok(filed)) => filed,
    };
    let about = past.iter().find(|past| past.id == filed.sanction);
    if filed
        .excluded
        .iter()
        .any(|account| Some(account.to_string()) == own)
    {
        return rsx! {
            p { "You decided this yourself, so somebody else from the team has to answer the appeal." }
        };
    }
    let thing = about.map_or("decision", |past| past.what.thing());
    let lengths = shorter(about, Timestamp::now());
    let span = lengths
        .iter()
        .find(|option| option.id == length())
        .or(lengths.first())
        .map(|option| option.id.clone())
        .unwrap_or_default();
    let mut choices = vec![
        Choice::new("", "Choose an answer"),
        Choice::new("uphold", format!("Keep the {thing}")),
    ];
    if !lengths.is_empty() {
        choices.push(Choice::new("reduce", format!("Shorten the {thing}")));
    }
    choices.push(Choice::new("lift", format!("Take back the {thing}")));
    let (outcome, button) = appeal_outcome(&choice(), &span, thing).map_or_else(
        || (None, "Answer the appeal".to_owned()),
        |(value, title)| (Some(value), title),
    );
    let code = filed.via.as_deref() == Some("code");
    let ended = about
        .and_then(|past| past.until)
        .is_some_and(|end| end <= Timestamp::now());
    let may_allow = code
        && !filed.second_web_appeal
        && !ended
        && matches!(choice().as_str(), "uphold" | "reduce");
    let missing = outcome.is_none() || reason().trim().is_empty() || reply().trim().is_empty();
    let ask = {
        let button = button.clone();
        let name = name.clone();
        move |_| {
            let Some(outcome) = &outcome else { return };
            let response = reply().trim().to_owned();
            let mut scope = workspace.scope();
            scope.target = format!("{button}?");
            let mut decide = json!({"id":appeal,"expected_revision":decision.revision,"outcome":outcome,
                "reason":reason().trim(),"response":response});
            let mut explanation = if code {
                format!("Anyone with the code can read “{response}”.")
            } else {
                format!("{name} reads: “{response}”.")
            };
            explanation.push_str(" The report closes after the last appeal is answered.");
            if may_allow && allow_another() {
                decide["allow_another"] = json!(true);
                explanation.push_str(" The same code can be used to appeal once more.");
            }
            let (operation, input, steps) = if decision.open {
                (
                    CLAIM,
                    decision.claim(),
                    Some(Steps::Appeal { decision, decide }),
                )
            } else {
                (DECIDE, decide, None)
            };
            asked.set(Some((
                Proposal {
                    title: button.clone(),
                    operation,
                    input,
                    scope,
                    destructive: true,
                },
                explanation,
                steps,
            )));
        }
    };
    rsx! {
        div { class: "ui-stack",
            Select { id: "appeal-outcome", label: "Your answer", value: choice(), options: choices,
                on_select: move |v| {
                    allow_another.set(false);
                    choice.set(v);
                } }
            if choice() == "reduce" {
                Select { id: "appeal-length", label: "Time left from now", value: span, options: lengths,
                    on_select: move |v| length.set(v) }
            }
            TextField { id: "appeal-reason", label: "Why (only the team sees it)", value: reason(), on_edit: move |v| reason.set(v) }
            TextField { id: "appeal-response", label: "Answer to the player", value: reply(),
                hint: code.then(|| "Anyone with the code can read this. Leave out names and team notes.".to_owned()),
                on_edit: move |v| reply.set(v) }
            if may_allow {
                Checkbox { id: "appeal-allow-another", label: "Allow one more appeal with this code",
                    checked: allow_another(), on_toggle: move |value| allow_another.set(value) }
            }
            Button { id: "appeal-decide", label: button, variant: ButtonVariant::Secondary,
                disabled: missing || !workspace.connected() || asked.read().is_some(), on_press: ask }
            if let Some((proposal, explanation, steps)) = asked() {
                Change { proposal, explanation, steps, done: "Appeal answered.".to_owned(),
                    explained: APPEAL_WARNING.to_owned(), on_close: move |_| asked.set(None),
                    on_applied: move |_| changes += 1 }
            }
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use atoll_types::chat::MessageId;

    #[test]
    fn an_answer_to_an_appeal_is_named_after_the_recorded_outcome() {
        assert_eq!(
            appeal_outcome("uphold", "", "mute"),
            Some((json!("uphold"), "Keep the mute".into()))
        );
        assert_eq!(
            appeal_outcome("lift", "", "ban"),
            Some((json!("lift"), "Take back the ban".into()))
        );
        let (decision, button) = appeal_outcome("reduce", "3600", "ban").unwrap();
        assert_eq!(decision, json!({"reduce":{"duration_seconds": 3600}}));
        assert_eq!(button, "Shorten the ban to 1 hour");
        assert_eq!(appeal_outcome("reduce", "forever", "ban"), None);
        assert_eq!(appeal_outcome("", "", "ban"), None);
    }

    #[test]
    fn erased_and_decided_appeals_do_not_replace_another_pending_appeal() {
        let (one, two, three) = (
            AppealId::generate(),
            AppealId::generate(),
            AppealId::generate(),
        );
        let at = Timestamp::now();
        let created = at
            .checked_sub(std::time::Duration::from_secs(86_400))
            .unwrap();
        let event = |kind| json!({"revision":1,"at":at,"kind":kind});
        let mut case: Case = serde_json::from_value(json!({
            "id":CaseId::generate(),"subject":PlayerRef::generate(),"revision":5,"status":"claimed",
            "priority":"normal","created_at":created,"evidence":[],"timeline":[
                event(json!({"appeal_filed":{"appeal":one}})),
                event(json!({"appeal_decided":{"appeal":one}})),
                event(json!({"appeal_filed":{"appeal":two,"via":"code"}})),
                event(json!({"appeal_filed":{"appeal":three,"via":"game"}})),
                event(json!({"appeal_settled_by_erasure":{"appeal":three}})),
            ]
        }))
        .unwrap();
        assert_eq!(case.pending(), Some(two));
        assert!(case.sent_with_code());
        assert!(case.is_appeal());
        assert_eq!(case.waiting_since(), at);
        assert_eq!(case.updated_at(), at);
        case.timeline.push(Event {
            revision: 6,
            at,
            kind: Kind::AppealDecided { appeal: two },
        });
        assert!(case.pending().is_none());
        assert!(!case.sent_with_code());
        assert_eq!(case.waiting_since(), created);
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
