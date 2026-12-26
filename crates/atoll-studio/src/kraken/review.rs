//! Draft and release review. Every vote is scoped to the displayed candidate
//! and every new submission invalidates the previous round of decisions.

mod copy;
mod diff;
mod preview;

use atoll_types::{ApiError, ErrorCode};
use atoll_ui::{
    Badge, Button, ButtonVariant, Card, Choice, Glyph, Select, Status, StatusPill, Tag, TagTone,
    TextField, TextKind,
};
use dioxus::prelude::*;
use serde_json::{Value, json};

use super::{
    Cms, View,
    release::{Consumers, EffectiveSettings},
};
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
}

fn pin(row: &Value) -> Value {
    json!({"draft_id":row["draft_id"], "environment":row["environment"],
        "edit_version":row["edit_version"], "candidate":row["candidate"],
        "closed":!row["status"].is_string()})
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
                "The draft changed. Refresh the review queue to inspect the new edit.",
            ));
        }
    }
    Ok(())
}

fn status(row: &Value) -> &'static str {
    match text(row, "status") {
        "editing" => "Editing",
        "in_review" => "In review",
        "changes_requested" => "Changes requested",
        "approved" => "Approved",
        "discarded" => "Discarded",
        _ if row["status"]["published"].is_string() => "Published",
        _ => "Unknown",
    }
}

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
                "The draft changed. Refresh the review queue.",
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

#[component]
pub(super) fn Review(draft: String) -> Element {
    let cms = use_context::<Cms>();
    let mut listing = use_resource(move || async move {
        cms.pages("draft.list", json!({"environment":cms.environment()}))
            .await
    });
    let mut round = use_signal(|| 0u64);
    let mut limit = use_signal(|| 10usize);
    let mut refresh = move || {
        round += 1;
        listing.restart();
    };
    let env = cms.environment();
    let result = listing.read();
    let rows = match result.as_ref() {
        Some(Ok(rows)) => rows,
        Some(Err(error)) => {
            return rsx! {
                p { role: "alert", class: "ui-field-error", "{diagnostic(error)}" }
                Button { label: "Retry review queue", on_press: move |_| refresh() }
            };
        }
        None => return rsx! { p { role: "status", "Loading review queue…" } },
    };
    let mut choices = vec![Choice::new("", "Compare retained releases")];
    choices.extend(
        rows.iter()
            .filter(|row| row["status"].is_string() || row["draft_id"] == draft)
            .map(|row| {
                Choice::new(
                    text(row, "draft_id"),
                    format!(
                        "{} · {} · v{}",
                        text(row, "name"),
                        status(row),
                        row["edit_version"]
                    ),
                )
            }),
    );
    let selected = rows.iter().find(|row| row["draft_id"] == draft);
    rsx! {
        div { class: "k-stack",
            div { class: "ui-row k-heading",
                h2 { "Review · {env}" }
                Button { label: "Refresh queue", icon: Glyph::Retry, on_press: move |_| refresh() }
            }
            if draft.is_empty() {
                Card { title: "Review queue",
                    div { class: "kr-stack",
                        if choices.len() == 1 {
                            p { "No open proposals. Save an entry in a draft to start a review." }
                            Link { to: View::Explorer.route(Some(cms.network),cms.env), "Open explorer" }
                        }
                        for row in rows.iter().filter(|row| row["status"].is_string()).take(limit()) {
                            article { class: "ui-row k-heading", key: "{text(row, \"draft_id\")}",
                                Link { to: View::Review { draft: text(row,"draft_id").into() }
                                    .route(Some(cms.network), cms.env), {text(row, "name")} }
                                if !row["agent"].is_null() { Badge { label: "Delegated" } }
                                span { class: "ui-field-help", {format!("Edit {}", row["edit_version"])} }
                                {super::draft_tag(status(row))}
                            }
                        }
                        if choices.len() > limit() + 1 {
                            Button { label: "Show more proposals", on_press: move |_| limit += 10 }
                        }
                    }
                }
                for round in [round()] {
                    diff::Comparison { key: "{round}", draft: draft.clone(), baseline: String::new(), changes: vec![] }
                }
            } else {
                Select { id: "kr-review-queue", label: "Review queue", options: choices, value: draft.clone(),
                    on_select: move |v| cms.go(View::Review { draft: v }) }
                if listing.state().cloned() != UseResourceState::Ready {
                    p { role: "status", "Refreshing review…" }
                } else if let Some(selected) = selected {
                    DraftReview { key: "{draft}/{round}", draft, listed: selected.clone(),
                        on_refresh: move |_| refresh() }
                } else {
                    p { role: "alert", "This proposal is no longer available. Choose another draft." }
                }
            }
        }
    }
}

#[component]
fn DraftReview(draft: String, listed: Value, on_refresh: EventHandler<()>) -> Element {
    let cms = use_context::<Cms>();
    let expected = use_signal(|| pin(&listed));
    let stale = use_signal(|| false);
    let compared = use_signal(|| false);
    use_context_provider(|| ReviewPin {
        expected,
        stale,
        compared,
    });
    let target = draft.clone();
    let mut data = use_resource(move || {
        let target = target.clone();
        let listed = listed.clone();
        async move { ReviewData::load(cms, &target, &listed).await }
    });
    let view = data.read();
    let review = match view.as_ref() {
        Some(Ok(review)) => review,
        Some(Err(error)) => {
            return rsx! {
                p { role: "alert", class: "ui-field-error", "{diagnostic(error)}" }
                Button { label: "Refresh review", on_press: on_refresh }
            };
        }
        None => return rsx! { p { role: "status", "Loading proposal…" } },
    };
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
    let environment = cms.environment();
    rsx! {
        div { class: "k-stack",
            if stale() {
                p { role: "alert", class: "ui-field-error", "This submission changed. Refresh the queue before reviewing it." }
            }
            div { class: "k-split",
                div { class: "k-stack",
                    Card { title: text(item, "name"),
                        tag: rsx! { {super::draft_tag(status(item))} },
                        div { class: "kr-stack",
                            div { class: "ui-row",
                                span { "Edit {version}" }
                                if delegated { Tag { label: "Delegated proposal · AI or API", tone: TagTone::Pink } }
                            }
                            p { "Author · " code { {text(item, "author")} } }
                            if let Some(id) = item["source_release"].as_str() {
                                p { "Locked source · " code { "{id}" } }
                            }
                            {brief(&item["brief"])}
                            if delegated && !immutable && !stale() && !review.overlay.is_empty() && cms.can("draft.create") {
                                copy::CopyProposal { draft: item.clone(), changes: review.overlay.clone() }
                            }
                        }
                    }
                    diff::Comparison { draft: draft.clone(), baseline, changes: review.changes.clone() }
                    ChangedEntries { draft: draft.clone(), changes: review.changes.clone(),
                        editable: !immutable && !delegated && cms.can("draft.patch") }
                }
                div { class: "k-stack",
                    EffectiveSettings { environment: environment.clone() }
                    Card { title: "Recovery",
                        if let Some(id) = item["proposal"]["parent"].as_str().or_else(||item["base"].as_str()) {
                            p { "After publication, restore " code { "{id}" } " as a new generation from Releases." }
                        } else {
                            p { "No earlier deployment. Before publishing, revise the draft or request changes." }
                        }
                    }
                }
            }
            Consumers { environment }
            Card { title: "Discussion",
                div { class: "kr-stack",
                    if review.discussion.is_empty() { p { class: "ui-field-help", "No comments or decisions yet." } }
                    for row in &review.discussion { {comment(row, round)} }
                }
            }
            if item["status"].is_string() {
                Decision { key: "{version}/{round}/decide", item: item.clone(), refreshing: data.state().cloned() != UseResourceState::Ready || stale(),
                    empty: !immutable && review.changes.is_empty() && review.overlay.is_empty(),
                    on_change: move |_| data.restart(), on_submit: on_refresh }
            }
        }
    }
}

fn brief(value: &Value) -> Element {
    rsx! {
        if let Some(source) = value["source"].as_str() {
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

fn comment(row: &Value, round: &str) -> Element {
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
            div { class: "ui-row",
                Badge { label }
                if row["candidate"] != round { Badge { label: "Earlier submission" } }
                if !row["agent"].is_null() { Badge { label: "Delegated" } }
                code { {text(row, "reviewer")} }
                time { datetime: "{at}", "{at}" }
            }
            if let Some(note) = note { p { "{note}" } }
        }
    }
}

#[component]
fn ChangedEntries(draft: String, changes: Vec<Value>, editable: bool) -> Element {
    let cms = use_context::<Cms>();
    let entries = changes
        .iter()
        .filter_map(|row| row["after"].as_object().map(|_| &row["after"]))
        .collect::<Vec<_>>();
    let mut id = use_signal(|| {
        entries
            .first()
            .map(|row| text(row, "id").to_owned())
            .unwrap_or_default()
    });
    let selected = entries.iter().find(|entry| entry["id"] == id());
    let options = entries
        .iter()
        .map(|entry| Choice::new(text(entry, "id"), text(entry, "key")))
        .collect::<Vec<_>>();
    rsx! {
        Card { title: "Saved preview",
            div { class: "k-stack",
                if let Some(entry) = selected {
                    Select { id: "kr-preview-entry", label: "Changed entry", value: id(), options, on_select: move |v| id.set(v) }
                    for selected_id in [id()] {
                        Preview { key: "{selected_id}", draft: draft.clone(), id: selected_id }
                    }
                    if editable {
                        Link { to: View::Entry {
                            id: id(), draft: draft.clone(), schema: text(entry,"schema").to_owned(),
                            version: entry["schema_version"].as_u64().unwrap_or_default() as u32,
                        }.route(Some(cms.network), cms.env), "Edit this entry" }
                    }
                } else {
                    p { "No added or updated entries to preview." }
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
            "The release graph or settings changed. Run checks again before submitting.",
        ));
    }
    cms.save(op, input, plan).await
}

#[component]
fn Decision(
    item: Value,
    refreshing: bool,
    empty: bool,
    on_change: EventHandler<()>,
    on_submit: EventHandler<()>,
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
    let compared = (guard.compared)();
    let too_long = note.read().trim().len() > 2048;
    let note_invalid = note.read().trim().is_empty() || too_long;
    let unavailable = refreshing || !cms.connected();
    let busy = pending().is_some();
    let act = {
        let snapshot = item.clone();
        use_callback(move |op: &'static str| {
            if pending().is_some() || unavailable || !cms.connected() {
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
                    Ok(_) if op == "review.request" => on_submit.call(()),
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
    let approvals = &item["approvals"];
    let required = &item["required_approvals"];
    let can_submit = cms.can("review.request") && item["agent"].is_null();
    let network = cms.network();
    let env = cms.environment();
    let id = text(&item, "draft_id");
    rsx! {
        Card { title: "Review checks",
            div { class: "k-stack",
                p { "Network " code { "{network}" } " · {env} · " code { "{id}" } }
                if checking { p { role: "status", "Checking the release graph…" } }
                else {
                    match checks.read().as_ref() {
                        Some(Ok(report)) => rsx! {
                            div { class: "ui-row",
                                StatusPill { status: Status::Healthy, label: "Checks passed" }
                                span { {format!("Generation {} · {} entries · {} artifacts · Settings v{}",
                                    report["generation"], report["entries"], report["artifacts"], report["settings_version"])} }
                            }
                            for warning in warnings(report) {
                                p { key: "{warning}", class: "ui-field-help", "{warning}" }
                            }
                            details { class: "ui-disclosure",
                                summary { "Verified snapshot" }
                                code { {text(report, "digest")} }
                            }
                        },
                        Some(Err(e)) => rsx! {
                            p { class: "ui-field-error", role: "alert", "Checks failed · {diagnostic(e)}" }
                            if let Some(entry) = e.details["id"].as_str() {
                                Link { to: View::Entry { schema: String::new(), version: 0, draft: id.into(), id: entry.into() }
                                    .route(Some(cms.network), cms.env), "Inspect entry {entry}" }
                            }
                        },
                        None => rsx! {},
                    }
                }
                div { class: "ui-row",
                    Button { label: "Run checks again", disabled: checking || busy, on_press: move |_| checks.restart() }
                    span { "{approvals} of {required} approvals" }
                    if item["exclude_author"] == true { Badge { label: "Independent reviewer required" } }
                    if item["blocked"] == true { StatusPill { status: Status::Blocked, label: "Changes requested" } }
                }
                if empty {
                    p { "Add a change to this draft before requesting review." }
                } else if !compared {
                    p { "Load the comparison before submitting or approving these changes." }
                }
                if submit {
                    if can_submit {
                        p { "Only the author can submit. Submission freezes this edit, its dependencies and destination for review." }
                        Button { label: "Request review", variant: ButtonVariant::Primary,
                            disabled: unavailable || busy || !verified || !compared || empty, pending: busy.then(|| "Submitting…".to_owned()),
                            on_press: move |_| act.call("review.request") }
                    } else {
                        p { "Only the originating author and credential can submit this proposal." }
                    }
                } else {
                    p { "Decisions apply only to candidate " code { "{candidate}" } ". Publication is separate." }
                    if cms.can("review.comment") {
                        TextField { id: "kr-review-note", kind: TextKind::Multiline,
                            label: "Review comment", value: note(), disabled: busy, on_edit: move |v| note.set(v),
                            hint: "A comment is required when requesting changes.",
                            error: too_long.then(|| "Limit comments to 2,048 bytes.".to_owned()) }
                    }
                    div { class: "ui-row",
                        if cms.can("review.comment") {
                            Button { label: "Add comment", disabled: unavailable || busy || note_invalid,
                                on_press: move |_| act.call("review.comment") }
                            Button { label: "Request changes", disabled: unavailable || busy || note_invalid,
                                on_press: move |_| act.call("review.request_changes") }
                        }
                        if cms.can("review.approve") {
                            Button { label: "Approve", disabled: unavailable || busy || !verified || !compared,
                                variant: if approved { ButtonVariant::Neutral } else { ButtonVariant::Primary },
                                on_press: move |_| act.call("review.approve") }
                        }
                        if approved && cms.can("release.publish") {
                            Link { to: View::Release { draft: id.into() }.route(Some(cms.network),cms.env), "Review publication" }
                        }
                    }
                }
                if busy { p { role: "status", "Saving decision…" } }
                if !error.read().is_empty() { p { class: "ui-field-error", role: "alert", "{error}" } }
                if !receipt.read().is_empty() { p { role: "status", "{receipt}" } }
            }
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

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
                {comment(&json!({"candidate":"previous","decision":"approve"}), "current")}
                {comment(&json!({"candidate":"current","decision":{"request_changes":"Check the <link>"}}),"current")}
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
