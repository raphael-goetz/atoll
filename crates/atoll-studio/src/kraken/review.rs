//! Draft and release review. Every vote is scoped to the displayed candidate
//! and every new submission invalidates the previous round of decisions.

mod changes;
mod copy;
mod diff;
mod preview;

use atoll_types::{ApiError, ErrorCode};
use atoll_ui::{
    Button, ButtonVariant, TextField, TextKind,
    page::{Ago, CopyField, Details, PageHead},
};
use dioxus::prelude::*;
use serde_json::{Value, json};

use super::{Cms, View, back, environment_label, release};
pub(super) use diff::Comparison;
pub(super) use preview::{Preview, rich};

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or_default()
}

fn diagnostic(error: &ApiError) -> String {
    let path = text(&error.details, "path");
    if path.is_empty() {
        error.message.clone()
    } else {
        format!("{path} · {}", error.message)
    }
}

// draft.preview and release.diff resolve a draft by ID. They can span
// multiple requests, so compare the round *after* reading the last page.
// The server separately checks the exact candidate on every decision.
#[derive(Clone, Copy)]
struct ReviewPin {
    expected: Signal<Value>,
    stale: Signal<bool>,
    compared: Signal<bool>,
    open_plan: Signal<bool>,
}

fn pin(row: &Value) -> Value {
    json!({"draft_id":row["draft_id"], "environment":row["environment"],
        "edit_version":row["edit_version"], "candidate":row["candidate"],
        "closed":!row["status"].is_string()})
}

// Only continue a solo author's click when the refreshed list identifies
// the exact approved submission. Opening a link never creates a plan.
fn continue_to_plan(receipt: Option<&Value>, row: &Value) -> bool {
    receipt.is_some_and(|saved| {
        saved["status"] == "approved"
            && row["status"] == "approved"
            && saved["candidate"].is_string()
            && pin(saved) == pin(row)
    })
}

async fn verify(cms: Cms, guard: Option<ReviewPin>) -> Result<(), ApiError> {
    if let Some(mut guard) = guard {
        let expected = guard.expected.peek().clone();
        let latest = cms
            .read("draft.get", json!({"draft_id":expected["draft_id"]}))
            .await?;
        if expected != pin(&latest) {
            guard.stale.set(true);
            return Err(ApiError::new(
                ErrorCode::Conflict,
                "Someone edited these changes. Refresh before continuing.",
            ));
        }
    }
    Ok(())
}

fn status(row: &Value) -> &'static str {
    match text(row, "status") {
        "editing" => crate::words::term("draft"),
        "in_review" => "In review",
        "changes_requested" => "Changes requested",
        "approved" => "Approved",
        "discarded" => "Discarded",
        _ if row["status"]["published"].is_string() => "Published",
        _ => "Unknown",
    }
}

#[derive(PartialEq)]
struct ReviewData {
    draft: Value,
    changes: Vec<Value>,
    discussion: Vec<Value>,
    overlay: Vec<Value>,
}

impl ReviewData {
    async fn load(cms: Cms, id: &str, listed: &Value) -> Result<Self, ApiError> {
        let input = json!({"draft_id": id});
        let changes = cms.pages("draft.diff", input.clone()).await?;
        let discussion = cms.pages("review.list", input.clone()).await?;
        let draft = cms.read("draft.get", input).await?;
        if draft["environment"] != cms.environment() || pin(&draft) != pin(listed) {
            return Err(ApiError::new(
                ErrorCode::Conflict,
                "Someone edited these changes. Refresh before continuing.",
            ));
        }
        let overlay = listed["changes"].as_array().cloned().unwrap_or_default();
        Ok(Self {
            draft,
            changes,
            discussion,
            overlay,
        })
    }
}

/// Old review and release links share the same gated path. Never let a
/// missing selection fall through to a different person's draft.
fn selected<'a>(rows: &'a [Value], id: &str) -> Option<&'a Value> {
    if !id.is_empty() {
        return rows.iter().find(|r| r["draft_id"] == id);
    }
    let mut open = rows.iter().filter(|row| row["status"].is_string());
    let first = open.next()?;
    open.next().is_none().then_some(first)
}

#[component]
pub(super) fn Review(draft: String) -> Element {
    let cms = use_context::<Cms>();
    // Replace the list and its chosen comparison together. A lost response
    // halfway through must not unmount the current comment or approval.
    let mut round = use_signal(|| 0u64);
    let request = draft.clone();
    let (board, mut listing) = crate::content::use_check(move || {
        let request = request.clone();
        let checked = *round.peek();
        async move {
            let rows = cms
                .pages("draft.list", json!({"environment":cms.environment()}))
                .await?;
            let review = match selected(&rows, &request) {
                Some(row) => Some(std::rc::Rc::new(
                    ReviewData::load(cms, text(row, "draft_id"), row).await?,
                )),
                None => None,
            };
            Ok((rows, review, checked))
        }
    });
    let mut limit = use_signal(|| 10usize);
    let mut submitted = use_signal(|| None::<Value>);
    let mut refresh = move |receipt: Option<Value>| {
        submitted.set(receipt);
        round += 1;
        listing.restart();
    };
    let env = environment_label(&cms.env.read());
    let result = board.read();
    let refreshing = listing.state().cloned() != UseResourceState::Ready || result.error.is_some();
    let (rows, review, checked) = match (&result.value, &result.error) {
        (Some(state), _) => state,
        (None, Some(error)) => {
            return rsx! {
                p { role: "alert", class: "ui-field-error", "{diagnostic(error)}" }
                Button { label: "Try again", on_press: move |_| refresh(None) }
            };
        }
        (None, None) => {
            return rsx! {
                PageHead { title: "Publish", back: back(cms), summary: rsx! {} }
                atoll_ui::page::Waiting { what: "changes to publish" }
            };
        }
    };
    let pending = rows
        .iter()
        .filter(|r| r["status"].is_string())
        .collect::<Vec<_>>();
    let chosen = selected(rows, &draft);
    let listed = chosen.is_none() && draft.is_empty();
    // A one-item draft keeps its original title after a rename. The change
    // below shows the current name from the exact revision instead.
    let subject = chosen
        .filter(|row| row["changes"].as_array().is_none_or(|rows| rows.len() != 1))
        .map(|row| text(row, "name"))
        .unwrap_or_default();
    let published = chosen.is_some_and(|r| r["status"]["published"].is_string());
    let summary = if cms.envs.read().len() == 1 || draft.is_empty() {
        subject.to_owned()
    } else if subject.is_empty() {
        env
    } else {
        format!("{subject} · {env}")
    };
    rsx! {
        div { class: "kr-publication",
            PageHead {
                title: if published { "Published changes" } else { "Publish" },
                back: back(cms),
                summary: rsx! { "{summary}" },
                actions: rsx! {
                    if !listed && pending.len() > 1 {
                        Link { to: View::Review { draft: String::new() }.route(Some(cms.network),cms.env), "All changes" }
                    }
                    release::More { on_refresh: move |_| refresh(None) }
                }
            }
            if draft.is_empty() {
                release::DestinationPicker { versions: false }
            }
            if let Some(at)=result.stale_since() {
                crate::live::RefreshNotice { last_success:at,on_retry:move |_|listing.restart() }
            } else if refreshing {
                p { class: "ui-loading", role: "status", "Refreshing changes…" }
            }
            if let (Some(row), Some(review)) = (chosen,review) {
                for id in [text(row, "draft_id").to_owned()] {
                    DraftReview { key: "{pin(row)}/{checked}", draft: id, review:review.clone(), refreshing,
                        open_plan: continue_to_plan(submitted.read().as_ref(), row), on_refresh: refresh,
                        on_change:move |_|listing.restart() }
                }
            } else if !draft.is_empty() {
                p { role: "alert", "This change is no longer available." }
                Link { to: View::Review { draft: String::new() }.route(Some(cms.network), cms.env), "See other changes" }
            } else if pending.is_empty() {
                p { "Nothing to publish." }
                Link { to: View::Explorer.route(Some(cms.network), cms.env), "Open Content" }
            } else {
                section { class: "kr-stack",
                    h2 { "Choose what to publish" }
                    for row in pending.iter().take(limit()) {
                        Link { class: "ui-row kr-list-line kr-choice", key: "{text(row, \"draft_id\")}",
                            to: View::Review { draft: text(row,"draft_id").into() }.route(Some(cms.network), cms.env),
                            strong { {text(row, "name")} }
                            if !row["agent"].is_null() { span { class: "kr-subtle", "From a tool" } }
                            if let Some(changes) = row["changes"].as_array().filter(|a| !a.is_empty()) {
                                span { class: "kr-subtle", {changes::count(changes.len())} }
                            }
                            if row["status"] != "editing" { span { {status(row)} } }
                        }
                    }
                    if pending.len() > limit() {
                        Button { label: "Show more changes", on_press: move |_| limit += 10 }
                    }
                }
            }
        }
    }
}

#[component]
fn DraftReview(
    draft: String,
    review: std::rc::Rc<ReviewData>,
    refreshing: bool,
    on_change: EventHandler<()>,
    open_plan: bool,
    on_refresh: EventHandler<Option<Value>>,
) -> Element {
    let cms = use_context::<Cms>();
    let mut published = use_signal(|| None::<Value>);
    let installation = use_hook(crate::origin_client);
    let mut names = use_resource(move || release::staff_names(cms, installation.clone()));
    let expected = use_signal(|| pin(&review.draft));
    let open_plan = use_signal(|| open_plan);
    let stale = use_signal(|| false);
    let compared = use_signal(|| false);
    use_context_provider(|| ReviewPin {
        expected,
        stale,
        compared,
        open_plan,
    });
    if let Some(receipt) = published() {
        return rsx! { release::Published { receipt } };
    }
    let item = &review.draft;
    let version = &item["edit_version"];
    let immutable = !item["source_release"].is_null() || !item["status"].is_string();
    let delegated = !item["agent"].is_null();
    let baseline = item["proposal"]["parent"]
        .as_str()
        .or_else(|| item["base"].as_str())
        .unwrap_or_default()
        .to_owned();
    let round = text(item, "candidate");
    let needs_review = requires_review(item);
    let directory = names.read();
    let people = directory.as_ref().and_then(|result| result.as_ref().ok());
    let details = rsx! {
        div { class: "k-stack",
            if let Some(source) = item["brief"]["source"].as_str() {
                CopyField { label: "Proposal source", value: source, compact: true }
            }
            CopyField { label: "Author", value: text(item, "author"), compact: true }
            if let Some(name) = item["name"].as_str() { p { "Draft name · {name}" } }
            CopyField { label: "Draft", value: draft.clone(), compact: true }
            p { "Edit {version}" }
            if let Some(id) = item["source_release"].as_str() {
                CopyField { label: "Locked source", value: id, compact: true }
            }
            if !round.is_empty() {
                CopyField { label: "Checked changes", value: round, compact: true }
            }
            if !baseline.is_empty() {
                CopyField { label: "Previous version", value: baseline.clone(), compact: true }
            }
            for (index, row) in review.discussion.iter().enumerate() {
                if let Some(id) = row["reviewer"].as_str() {
                    CopyField { label: format!("Reviewer for decision {}", index + 1), value: id, compact: true }
                }
            }
            release::EffectiveSettings { environment: cms.environment() }
        }
    };
    rsx! {
        if stale() {
            p { role: "alert", class: "ui-field-error", "Someone edited these changes." }
            Button { label: "Refresh", on_press: move |_| on_refresh.call(None) }
        }
        section { class: "k-stack",
            div { class: "ui-row k-heading",
                h2 { "What changed" }
                if let Some(name) = people.and_then(|p| p.get(text(item, "author"))) {
                    span { class: "kr-subtle", "By {name}" }
                }
                if delegated { span { class: "kr-subtle", "Submitted by a tool" } }
                if item["status"] != "editing" && item["status"] != "in_review" {
                    span { class: "kr-subtle", {status(item)} }
                }
            }
            if matches!(directory.as_ref(), Some(Err(_))) {
                div { class: "ui-row",
                    p { class: "kr-subtle", "Staff names are unavailable." }
                    Button { label: "Retry names", on_press: move |_| names.restart() }
                }
            }
            if !item["source_release"].is_null() {
                p { "From a published version" }
            }
            {brief(&item["brief"])}
            if delegated && !immutable && !stale() && !review.overlay.is_empty() && cms.can("draft.create") {
                fieldset { class:"k-form-root", disabled:refreshing,
                    copy::CopyProposal { draft: item.clone(), changes: review.overlay.clone() }
                }
            }
            if !review.changes.is_empty() {
                ChangedEntries { draft: draft.clone(), changes: review.changes.clone(),
                    editable: !immutable && !delegated && cms.can("draft.patch") }
            }
        }
        Comparison { draft: draft.clone(), baseline, changes: review.changes.clone() }
        if needs_review || !review.discussion.is_empty() {
            section { class: "kr-stack",
                h2 { if needs_review { "Who needs to review" } else { "Previous reviews" } }
                if needs_review {
                    p { {review_summary(item)} }
                }
                for row in &review.discussion { {comment(row, round, people.and_then(|p| p.get(text(row, "reviewer"))))} }
            }
        }
        if item["status"].is_string() {
            Decision { key: "{version}/{round}/decide", item: item.clone(),
                refreshing: refreshing || stale(),
                empty: !immutable && review.changes.is_empty() && review.overlay.is_empty(),
                effect: changes::player_effect(&review.changes),
                on_change, on_submit: on_refresh,
                on_publish: move |receipt| published.set(Some(receipt)),
                {details}
            }
        } else {
            Link { to: View::Release { draft: String::new() }.route(Some(cms.network), cms.env), "See published versions" }
            Details { label: "Technical details", remember: "content.publish.changes", {details} }
        }
    }
}

fn requires_review(item: &Value) -> bool {
    item["required_approvals"].as_u64().unwrap_or_default() > 0 || item["blocked"] == true
}

fn review_summary(item: &Value) -> String {
    let required = item["required_approvals"].as_u64().unwrap_or_default();
    let approvals = item["approvals"].as_u64().unwrap_or_default();
    if required == 0 {
        return "A reviewer requested changes. They can approve this edit to withdraw the request."
            .into();
    }
    let independent = item["exclude_author"] == true;
    if approvals == 0 && required == 1 {
        return if independent {
            "A reviewer who didn’t make these changes must approve them."
        } else {
            "Anyone with review access can approve."
        }
        .into();
    }
    let rule = if independent { "independent " } else { "" };
    let noun = if required == 1 {
        "approval"
    } else {
        "approvals"
    };
    format!("{approvals} of {required} {rule}{noun}")
}

fn brief(value: &Value) -> Element {
    rsx! {
        if let Some(source) = value["source"].as_str().filter(|s| !s.starts_with("Delegated proposal ")) {
            p { strong { "Proposal source · " } "{source}" }
        }
        for (field, label) in [("assumptions", "Assumptions"), ("questions", "Open questions")] {
            if let Some(rows) = value[field].as_array().filter(|r| !r.is_empty()) {
                div { key: "{field}",
                    h4 { "{label}" }
                    ul { for row in rows { li { {row.as_str().unwrap_or_default()} } } }
                }
            }
        }
    }
}

fn comment(row: &Value, round: &str, name: Option<&String>) -> Element {
    let decision = &row["decision"];
    let (label, note) = if decision == "approve" {
        ("Approved", None)
    } else if let Some(comment) = decision["comment"].as_str() {
        ("Comment", Some(comment))
    } else {
        ("Requested changes", decision["request_changes"].as_str())
    };
    let at = text(row, "at");
    rsx! {
        article { class: "kr-stack",
            div { class: "ui-row kr-subtle",
                if let Some(name) = name { strong { "{name}" } }
                span { "{label}" }
                if row["candidate"] != round { span { "Earlier submission" } }
                if !row["agent"].is_null() { span { "From a tool" } }
                if !at.is_empty() { Ago { at: at.to_owned() } }
            }
            if let Some(note) = note { p { "{note}" } }
        }
    }
}

#[component]
fn ChangedEntries(draft: String, changes: Vec<Value>, editable: bool) -> Element {
    let cms = use_context::<Cms>();
    let mut id = use_signal(|| {
        changes
            .first()
            .map(|row| text(row, "id").to_owned())
            .unwrap_or_default()
    });
    let selected = changes.iter().find(|row| row["id"] == id());
    let mut limit = use_signal(|| 10usize);
    rsx! {
        div { class: "k-stack",
            if changes.len() > 1 {
                p { class: "kr-subtle", {changes::count(changes.len())} }
                for row in changes.iter().take(limit()) {
                    for key in [text(row, "id").to_owned()] {
                        button { key: "{key}", class: "ui-row kr-list-line kr-choice", r#type: "button",
                            aria_pressed: key == id(), onclick: move |_| id.set(key.clone()),
                            strong { {changes::label(row)} }
                            span { class: "kr-subtle", {changes::description(row)} }
                        }
                    }
                }
                if limit() < changes.len() {
                    Button { label: "Show more", on_press: move |_| limit += 10 }
                }
            }
            if let Some(row) = selected {
                for selected_id in [id()] {
                    changes::BeforeAfter { key: "{selected_id}", draft: draft.clone(), row: row.clone() }
                }
                if let Some(entry) = row.get("after").filter(|v| v.is_object()) {
                    if editable {
                        Link { to: View::Entry {
                            id: id(), draft: draft.clone(), schema: text(entry,"schema").to_owned(),
                            version: entry["schema_version"].as_u64().unwrap_or_default() as u32,
                        }.route(Some(cms.network), cms.env), "Edit this {crate::kraken::kind_name(text(entry, \"schema\"))}" }
                    }
                }
            }
        }
    }
}

fn decision_input(item: &Value, op: &str, note: &str) -> Value {
    if op == "review.request" {
        json!({"draft_id":item["draft_id"],"expected":item["edit_version"]})
    } else {
        let mut input = json!({"draft_id":item["draft_id"], "candidate":item["candidate"]});
        if matches!(op, "review.comment" | "review.request_changes") {
            input["text"] = json!(note.trim());
        }
        input
    }
}

/// What the checks found outside the draft, such as replaced files.
fn warnings(report: &Value) -> Vec<String> {
    let rows = report["warnings"].as_array().into_iter().flatten();
    rows.filter_map(Value::as_str).map(str::to_owned).collect()
}

async fn decide(
    cms: Cms,
    op: &str,
    input: Value,
    checked: Option<Value>,
) -> Result<Value, ApiError> {
    if op != "review.request" {
        return cms.write(op, input).await;
    }
    // A disjoint publication may move the head without changing this draft's
    // edit version. Freeze only the graph and environment that passed checks.
    let plan = cms.plan(op, input.clone()).await?;
    if checked.as_ref() != plan.impact.changes.get("proposal") || checked.is_none() {
        return Err(ApiError::new(
            ErrorCode::Conflict,
            "The content or its settings changed. Run the checks again.",
        ));
    }
    cms.save(op, input, plan).await
}

#[component]
fn Decision(
    item: Value,
    refreshing: bool,
    empty: bool,
    effect: String,
    on_change: EventHandler<()>,
    on_submit: EventHandler<Option<Value>>,
    on_publish: EventHandler<Value>,
    children: Element,
) -> Element {
    let cms = use_context::<Cms>();
    let guard = use_context::<ReviewPin>();
    let mut note = use_signal(String::new);
    let mut pending = use_signal(|| None::<&'static str>);
    let mut error = use_signal(String::new);
    let mut receipt = use_signal(String::new);
    let mut checks = use_resource({
        let input = decision_input(&item, "review.request", "");
        move || {
            let input = input.clone();
            async move {
                let report = cms.read("draft.validate", input).await?;
                verify(cms, Some(guard)).await?;
                Ok::<_, ApiError>(report)
            }
        }
    });
    let checking = checks.state().cloned() != UseResourceState::Ready;
    let verified = !checking && matches!(checks.read().as_ref(), Some(Ok(_)));
    let empty = empty
        && !matches!(checks.read().as_ref(),Some(Ok(report)) if report["pack_files"].as_array().is_some_and(|files|!files.is_empty()));
    let compared = (guard.compared)();
    let too_long = note.read().trim().len() > 2048;
    let note_invalid = note.read().trim().is_empty() || too_long;
    let unavailable = refreshing || !cms.connected();
    let busy = pending().is_some();
    let required = requires_review(&item);
    let solo = !required && cms.can("release.publish");
    let act = {
        let snapshot = item.clone();
        use_callback(move |op: &'static str| {
            if pending().is_some()
                || unavailable
                || !cms.connected()
                || (guard.stale)()
                || (matches!(op, "review.approve" | "review.request")
                    && (!verified || !compared || empty))
            {
                return;
            }
            pending.set(Some(op));
            error.set(String::new());
            receipt.set(String::new());
            let input = decision_input(&snapshot, op, &note.read());
            let checked = checks
                .read()
                .as_ref()
                .and_then(|result| result.as_ref().ok())
                .cloned();
            spawn(async move {
                match decide(cms, op, input, checked).await {
                    Ok(receipt) if op == "review.request" => {
                        on_submit.call(solo.then_some(receipt));
                    }
                    Ok(_) => {
                        receipt.set(
                            match op {
                                "review.approve" => "Approval recorded for this submission.",
                                "review.comment" => "Comment added.",
                                _ => "Changes requested.",
                            }
                            .into(),
                        );
                        if op != "review.approve" {
                            note.set(String::new());
                        }
                        on_change.call(());
                    }
                    Err(e) => error.set(diagnostic(&e)),
                }
                pending.set(None);
            });
        })
    };
    let submit = item["candidate"].is_null();
    let approved = item["status"] == "approved";
    let candidate = text(&item, "candidate");
    let can_submit = cms.can("review.request") && item["agent"].is_null();
    let id = text(&item, "draft_id");
    let ready = !unavailable && !busy && verified && compared && !empty;
    rsx! {
        if required && !submit {
            div { class: "kr-stack",
                if cms.can("review.comment") || cms.can("review.request_changes") {
                    details { class: "ui-disclosure",
                        summary {
                            if !cms.can("review.request_changes") { "Comment" }
                            else if !cms.can("review.comment") { "Request changes" }
                            else { "Comment or request changes" }
                        }
                        TextField { id: "kr-review-note", kind: TextKind::Multiline,
                            label: "Comment", value: note(), disabled: busy, on_edit: move |v| note.set(v),
                            error: too_long.then(|| "Shorten your comment to 2,048 bytes or less.".to_owned()) }
                        div { class: "ui-row",
                            if cms.can("review.comment") {
                                Button { label: "Add comment", disabled: unavailable || busy || note_invalid,
                                    on_press: move |_| act.call("review.comment") }
                            }
                            if cms.can("review.request_changes") {
                                Button { label: "Request changes", disabled: unavailable || busy || note_invalid,
                                    on_press: move |_| act.call("review.request_changes") }
                            }
                        }
                    }
                }
                if cms.can("review.approve") {
                    Button { id: "kr-approve", label: "Approve", disabled: !ready,
                        variant: if approved { ButtonVariant::Neutral } else { ButtonVariant::Game },
                        on_press: move |_| act.call("review.approve") }
                }
            }
        }
        section { class: "kr-stack",
            h2 { "What players will see" }
            p { "{effect}" }
            release::Consumers { environment: cms.environment(), before: true }
        }
        section { class: "kr-stack",
            if checking {
                p { class: "ui-loading", role: "status", "Checking the changes…" }
            } else {
                match checks.read().as_ref() {
                    Some(Ok(report)) => rsx! {
                        if let Some(files) = report["pack_files"].as_array() {
                            h3 { "Pack files" }
                            for file in files.iter().filter_map(Value::as_str) {
                                p { key: "{file}", "{file}" }
                            }
                        }
                        for warning in warnings(report) {
                            p { key: "{warning}", class: "ui-field-help", "{warning}" }
                        }
                    },
                    Some(Err(e)) => rsx! {
                        p { class: "ui-field-error", role: "alert", "Checks failed · {diagnostic(e)}" }
                        if let Some(entry) = e.details["id"].as_str() {
                            Link { to: View::Entry { schema: String::new(), version: 0, draft: id.into(), id: entry.into() }
                                .route(Some(cms.network), cms.env), "Open the problem" }
                        }
                        Button { label: "Run checks again", disabled: busy, on_press: move |_| checks.restart() }
                    },
                    None => rsx! {},
                }
            }
            if empty {
                p { "Save a change in Content before publishing." }
            } else if !compared {
                p { class: "ui-loading", role: "status", "Waiting for the comparison…" }
            }
            if submit {
                if can_submit {
                    Button { id: "kr-submit", label: if required { "Request review" } else if solo { "Review and publish" } else { "Submit changes" },
                        variant: ButtonVariant::Game, disabled: !ready, pending: busy.then(|| "Preparing…".to_owned()),
                        on_press: move |_| act.call("review.request") }
                } else {
                    p { "Ask the original author to prepare these changes." }
                }
            } else if approved && verified && compared && !empty && !busy {
                fieldset { class:"k-stack k-form-root", disabled:unavailable,
                    release::Publication { draft: id.to_owned(), candidate: candidate.to_owned(),
                        open_plan: guard.open_plan, on_reload: move |_| on_submit.call(None), on_publish }
                }
            } else if !approved && !busy {
                p { role: "status", "Waiting for approval" }
            }
            if busy && !submit { p { role: "status", "Saving…" } }
            if !error.read().is_empty() { p { class: "ui-field-error", role: "alert", "{error}" } }
            if !receipt.read().is_empty() { p { role: "status", "{receipt}" } }
        }
        Details { label: "Technical details", remember: "content.publish.changes",
            if let Some(Ok(report)) = checks.read().as_ref() {
                p { "Checks passed" }
                p { {format!("Version {} with {} entries and {} artifacts · Settings v{}",
                    report["generation"], report["entries"], report["artifacts"], report["settings_version"])} }
                CopyField { label: "Snapshot", value: text(report, "digest"), compact: true }
            }
            {children}
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    #[test]
    fn only_a_fresh_solo_submission_can_open_its_own_confirmation() {
        let receipt = json!({"status":"approved","environment":"dev","draft_id":"a",
            "candidate":"snapshot","edit_version":3});
        assert!(continue_to_plan(Some(&receipt), &receipt));
        assert!(!continue_to_plan(None, &receipt));
        for (field, changed) in [
            ("status", json!("in_review")),
            ("status", json!("changes_requested")),
            ("draft_id", json!("b")),
            ("environment", json!("production")),
            ("candidate", json!("other")),
            ("edit_version", json!(4)),
        ] {
            let mut row = receipt.clone();
            row[field] = changed;
            assert!(!continue_to_plan(Some(&receipt), &row));
            assert!(!continue_to_plan(Some(&row), &receipt));
        }
    }

    #[test]
    fn a_single_open_change_is_selected_but_a_missing_link_never_picks_another() {
        let mut rows = vec![
            json!({"draft_id":"a", "status":{"published":"earlier"}}),
            json!({"draft_id":"b", "status":"editing"}),
        ];
        assert_eq!(selected(&rows, ""), Some(&rows[1]));
        assert_eq!(selected(&rows, "a"), Some(&rows[0]));
        assert!(selected(&rows, "unknown").is_none());
        rows.push(json!({"draft_id":"c", "status":"approved"}));
        assert!(selected(&rows, "").is_none());
        assert_eq!(selected(&rows, "c"), Some(&rows[2]));
    }

    #[test]
    fn solo_authors_skip_discussion_but_cannot_ignore_an_objection() {
        let mut item = json!({"required_approvals":0, "approvals":0, "blocked":false});
        assert!(!requires_review(&item));
        item["blocked"] = json!(true);
        assert!(requires_review(&item));
        assert!(review_summary(&item).contains("requested changes"));
        let independent = json!({"required_approvals":2, "approvals":1, "exclude_author":true});
        assert!(requires_review(&independent));
        assert_eq!(review_summary(&independent), "1 of 2 independent approvals");
        let live = json!({"required_approvals":1, "approvals":0, "exclude_author":true});
        assert_eq!(
            review_summary(&live),
            "A reviewer who didn’t make these changes must approve them."
        );
    }

    #[test]
    fn a_vote_keeps_the_same_comparison_but_an_edit_resubmission_or_publication_invalidates_it() {
        let mut item = json!({"environment":"dev", "draft_id":"draft", "candidate":"before",
            "status":"in_review", "edit_version":12});
        let original = pin(&item);
        item["status"] = json!("approved");
        assert_eq!(pin(&item), original);
        for (key, value) in [
            ("environment", json!("production")),
            ("draft_id", json!("another")),
            ("candidate", json!("after")),
            ("edit_version", json!(13)),
            ("status", json!({"published":"release"})),
        ] {
            let mut changed = item.clone();
            changed[key] = value;
            assert_ne!(pin(&changed), original);
        }
    }

    #[test]
    fn submission_binds_edit_and_decisions_bind_exact_displayed_candidate() {
        let row = json!({"draft_id":"draft","candidate":"current","edit_version":12});
        assert_eq!(
            decision_input(&row, "review.request", ""),
            json!({"draft_id":"draft","expected":12})
        );
        assert_eq!(
            decision_input(&row, "review.approve", "unsent"),
            json!({"draft_id":"draft","candidate":"current"})
        );
        assert_eq!(
            decision_input(&row, "review.request_changes", "  Amend the title  "),
            json!({"draft_id":"draft","candidate":"current","text":"Amend the title"})
        );
    }

    #[test]
    fn renders_untrusted_briefs_and_separates_earlier_votes_from_current_discussion() {
        let mut dom = VirtualDom::new(|| {
            rsx! {
                {brief(&json!({"source":"<script>brief</script>","questions":["Which locale?"],"assumptions":["Live updates"]}))}
                {comment(&json!({"candidate":"previous","decision":"approve"}), "current", None)}
                {comment(&json!({"candidate":"current","decision":{"request_changes":"Check the <link>"}}),"current", None)}
            }
        });
        dom.rebuild_in_place();
        let html = dioxus::ssr::render(&dom);
        for part in [
            "&#60;script&#62;brief",
            "Open questions",
            "Which locale?",
            "Live updates",
            "Earlier submission",
            "Approved",
            "Requested changes",
            "Check the &#60;link&#62;",
        ] {
            assert!(html.contains(part), "missing {part}: {html}");
        }
    }
}
