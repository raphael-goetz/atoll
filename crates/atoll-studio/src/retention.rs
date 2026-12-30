//! Installation-wide retention and hold review, including network bookmarks.

use std::{collections::BTreeMap, time::Duration};

use atoll_types::{OperationDescriptor, Timestamp};
use atoll_ui::{
    Alert, AlertTone, Button, ButtonVariant, Choice, KeyValue, NumberField, Select, Spinner,
    TextField,
    page::{Ago, CopyField, Details},
};
use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    Route,
    instances::{failure, read},
    integrations::settings::{
        change::{Change, Save},
        kept::{RefreshNotice, use_kept},
    },
};

const PREVIEW: &str = "privacy.retention.preview";
pub(crate) const CHANGE: &str = "privacy.retention.change";

pub(crate) fn route() -> Route {
    Route::RetentionSettings { network: None }
}

pub(crate) fn available(catalog: &[OperationDescriptor]) -> bool {
    catalog.iter().any(|op| op.name == PREVIEW)
}

const PERIODS: &[(&str, &str)] = &[
    ("messages", "Messages and support replies"),
    ("private_messages", "Private messages"),
    ("support", "Support conversations"),
    ("evidence", "Preserved case evidence"),
    ("staff_notes", "Staff notes and map comments"),
    ("annotations", "Model annotations"),
    ("history", "Session, edit and operation history"),
    ("game_results", "Game results and statistics"),
    ("webhooks", "Webhook delivery history"),
    ("audit", "Audit history, closed cases and appeals"),
    ("backups", "Backups before erasure"),
    ("export_hours", "Export access"),
];

fn unit(key: &str) -> &'static str {
    if key == "export_hours" {
        "hours"
    } else {
        "days"
    }
}

fn maximum(key: &str) -> i32 {
    if key == "export_hours" { 168 } else { 3650 }
}

fn minimum(key: &str) -> i32 {
    i32::from(key != "private_messages")
}

const GROUNDS: &[(&str, &str)] = &[
    ("active_case", "Active case"),
    ("legal_obligation", "Legal obligation"),
    ("security_audit", "Security audit"),
];

fn grounds(reason: &str) -> &'static str {
    GROUNDS
        .iter()
        .find(|(key, _)| *key == reason)
        .map_or("Unknown reason", |(_, label)| label)
}

#[derive(Clone, PartialEq, Deserialize)]
struct Hold {
    id: String,
    revision: u64,
    source: String,
    reason: String,
    review_at: Timestamp,
    until: Option<Timestamp>,
}

#[derive(Clone, Deserialize)]
struct Report {
    policy: BTreeMap<String, u32>,
    eligible: BTreeMap<String, usize>,
    protected: Vec<Hold>,
}

type Draft = BTreeMap<String, String>;

fn configure(values: &Draft) -> Option<Value> {
    let mut policy = BTreeMap::new();
    for &(key, _) in PERIODS {
        let n = values.get(key)?.parse::<i32>().ok()?;
        if !(minimum(key)..=maximum(key)).contains(&n) {
            return None;
        }
        policy.insert(key, n);
    }
    Some(json!({"configure": policy}))
}

fn next_review(day: &str, now: Timestamp) -> Option<Timestamp> {
    let review = format!("{}T00:00:00Z", day.trim())
        .parse::<Timestamp>()
        .ok()?;
    let latest = now.checked_add(Duration::from_secs(365 * 86400))?;
    (review > now && review <= latest).then_some(review)
}

// Always show the server's signed before and after values. The saved policy
// may have changed since this page loaded.
fn consequences(changes: &Value) -> (Vec<(String, String)>, bool) {
    let change = &changes["change"];
    let mut items = Vec::new();
    let mut warn = false;
    if let Some(policy) = change.get("configure") {
        for &(key, label) in PERIODS {
            let from = &changes["policy"][key];
            let to = &policy[key];
            if from != to {
                items.push((label.into(), format!("{from} → {to} {}", unit(key))));
                warn |= from.as_u64() > to.as_u64();
            }
        }
    } else if let Some(hold) = changes.get("hold") {
        items.push((
            "Current grounds".into(),
            grounds(hold["reason"].as_str().unwrap_or_default()).into(),
        ));
        items.push((
            "Review due".into(),
            hold["review_at"].as_str().unwrap_or_default().into(),
        ));
        items.push((
            "Expires".into(),
            hold["until"].as_str().unwrap_or("When released").into(),
        ));
        warn = change.get("release").is_some();
    }
    if let Some(renew) = change.get("renew") {
        items.push((
            "New grounds".into(),
            grounds(renew["reason"].as_str().unwrap_or_default()).into(),
        ));
        items.push((
            "Next review".into(),
            renew["review_at"].as_str().unwrap_or_default().into(),
        ));
        if let Some(end) = changes.get("renewed_until") {
            items.push((
                "Expires after renewal".into(),
                end.as_str().unwrap_or("When released").into(),
            ));
        }
    }
    (items, warn)
}

const DELETION: &str = "The next cleanup can permanently delete eligible records. Shorter download access takes effect immediately.";

pub(crate) fn sentences(changes: &Value) -> Vec<String> {
    let (items, warn) = consequences(changes);
    let mut lines = vec![
        items
            .into_iter()
            .map(|(name, value)| format!("{name} · {value}"))
            .collect::<Vec<_>>()
            .join(". "),
    ];
    if warn {
        lines.push(DELETION.into());
    }
    lines
}

pub(crate) fn summary(changes: &Value) -> Element {
    let (items, warn) = consequences(changes);
    rsx! {
        if !items.is_empty() { KeyValue { items } }
        if warn {
            Alert { title: "Check before confirming", tone: AlertTone::Warning,
                body: DELETION }
        }
    }
}

#[component]
pub(crate) fn RetentionSettings(network: Option<String>) -> Element {
    use crate::integrations::settings::{Layout, Section};
    rsx! { Layout { section:Section::Retention } }
}

#[component]
pub(crate) fn Settings(client: Signal<atoll_client::Client>, can_change: bool) -> Element {
    let (mut data, since) =
        use_kept(move || async move { read::<Report>(&client(), PREVIEW, &json!({})).await });
    let mut change = use_signal(|| None::<Change>);
    let mut saved = use_signal(|| false);
    let busy = change.read().is_some() || !can_change || since().is_some();
    let propose = use_callback(
        move |(title, target, input, destructive): (String, String, Value, bool)| {
            saved.set(false);
            change.set(Some(Change {
                action: title,
                op: CHANGE,
                input,
                summary: target,
                destructive,
            }));
        },
    );
    let view = data.read();
    rsx! {
        div { class: "ui-stack",
            RefreshNotice { since }
            if since().is_some() { Button { label:"Try again", on_press:move |_|data.restart() } }
            if saved() {
                p { role: "status", "Retention settings saved." }
            }
            match &*view {
                None => rsx! { Spinner { label: "Loading retention settings" } },
                Some(Err(error)) => rsx! {
                    Alert { title: "Cannot load retention settings", tone: AlertTone::Warning, body: failure(error) }
                    Button { label: "Try again", on_press: move |_| data.restart() }
                },
                Some(Ok(report)) => rsx! {
                    Periods { policy: report.policy.clone(), busy,
                        on_review: move |input| propose.call(("Save retention periods".into(), "All networks".into(), input, false)) }
                    Details { label: "Eligible for cleanup",
                        div { class: "ui-stack",
                            p { class: "ui-caption", "These counts use the saved periods. Protected records stay in place." }
                            if report.eligible.values().all(|count| *count == 0) {
                                p { "No records are due for removal." }
                            } else {
                                KeyValue { items: report.eligible.iter().filter(|(_, n)| **n > 0)
                                    .map(|(key, n)| (key.replace('_', " "), n.to_string())).collect::<Vec<_>>() }
                            }
                            Button { label: "Refresh counts", variant: ButtonVariant::Secondary,
                                disabled: change.read().is_some(), on_press: move |_| data.restart() }
                        }
                    }
                    if !report.protected.is_empty() {
                      section { class:"ui-stack settings-block", h3 { "Retention holds" }
                        p { class:"ui-caption", "A hold protects records that would otherwise be deleted." }
                        div { class: "ui-stack",
                            for hold in &report.protected {
                                HoldReview { key: "{hold.id}-{hold.revision}", hold: hold.clone(), busy,
                                    on_review: move |change| propose.call(change) }
                            }
                        }
                      }
                      Details { label:"Technical details",
                          for hold in &report.protected {
                              CopyField { label:format!("{} hold", grounds(&hold.reason)), value:hold.id.clone(), compact:true }
                          }
                      }
                    }
                },
            }
        }
        if change.read().is_some() {
            Save { client, request:change,
                on_saved: move |_| { saved.set(true); data.restart(); } }
        }
    }
}

fn keep_edits(draft: &mut Draft, previous: &Draft, mut saved: Draft) {
    for (key, value) in &mut saved {
        if let Some(edit) = draft.get(key)
            && Some(edit) != previous.get(key)
        {
            value.clone_from(edit);
        }
    }
    *draft = saved;
}

#[component]
fn Periods(policy: BTreeMap<String, u32>, busy: bool, on_review: EventHandler<Value>) -> Element {
    let initial: Draft = policy
        .iter()
        .map(|(k, n)| (k.clone(), n.to_string()))
        .collect();
    let mut draft = use_signal(|| initial.clone());
    let mut previous = use_signal(|| initial.clone());
    use_effect(use_reactive((&initial,), move |(values,)| {
        keep_edits(&mut draft.write(), &previous.peek(), values.clone());
        previous.set(values);
    }));
    if policy.len() != PERIODS.len() || PERIODS.iter().any(|(key, _)| !policy.contains_key(*key)) {
        return rsx! { Alert { title: "Policy format changed", tone: AlertTone::Warning,
        body: "Update Studio before editing these periods." } };
    }
    let input = configure(&draft.read());
    let unchanged = initial == *draft.read();
    rsx! {
        section { aria_label: "Retention periods",
            div { class: "ui-stack",
                p { "These limits apply to all networks, with 1 to 3,650 days for records, 1 to 168 hours for exports and at most 24 hours for live chat." }
                table { class:"retention-table",
                    thead { tr { th { scope:"col", "Records" } th { scope:"col", "Keep for" } } }
                    tbody {
                    for (key, label) in PERIODS.iter().copied() {
                        {
                            let value = draft.read().get(key).cloned().unwrap_or_default();
                            let min = minimum(key);
                            let max = maximum(key);
                            let error = (!value.parse::<i32>().is_ok_and(|n| (min..=max).contains(&n)))
                                .then(|| format!("Enter a whole number from {min} to {max}."));
                            rsx! {
                                tr { key: "{key}",
                                    th {scope:"row", "{label}"
                                        if key=="private_messages" {
                                            span {class:"ui-caption retention-help", "Set 0 to stop capture. Raising the limit leaves it off until staff enable it for a channel." }
                                        }
                                    }
                                    td { NumberField { id: "retention-{key}", label: label.to_owned(),
                                value, min, max, required: true, disabled: busy, error,
                                unit: unit(key).to_string(),
                                on_edit: move |v| { draft.write().insert(key.into(), v); } } }
                                }
                            }
                        }
                    }
                    }
                }
                if !unchanged { p {role:"status","You have unsaved retention changes."} }
                div { class: "ui-row",
                    Button { id: "retention-review", label: "Save periods", variant:if unchanged {ButtonVariant::Secondary} else {ButtonVariant::Game}, disabled: busy || unchanged || input.is_none(),
                        on_press: move |_| if let Some(value) = input.clone() { on_review.call(value) } }
                    if !unchanged {
                        Button { label: "Reset", variant: ButtonVariant::Secondary, disabled: busy,
                            on_press: move |_| draft.set(initial.clone()) }
                    }
                }
            }
        }
    }
}

#[component]
fn HoldReview(
    hold: Hold,
    busy: bool,
    on_review: EventHandler<(String, String, Value, bool)>,
) -> Element {
    let now = Timestamp::now();
    let mut reason = use_signal(|| hold.reason.clone());
    let mut date = use_signal(String::new);
    let native_ban = hold.source == "world";
    let review = next_review(&date.read(), now)
        .filter(|at| !native_ban || hold.until.is_none_or(|end| *at <= end));
    let source = hold.source.replace('_', " ");
    let target = format!("{source} · {}", grounds(&hold.reason));
    let release = target.clone();
    let id = hold.id;
    let release_id = id.clone();
    let revision = hold.revision;
    rsx! {
        section { class: "ui-stack settings-person",
            h4 { "{target}" }
            p {
                if hold.review_at <= now { "Review overdue since " } else { "Review due " }
                Ago { at:hold.review_at.to_string() }
                if let Some(at)=hold.until { " · Expires " Ago { at:at.to_string() } }
                else { " · Protected until released" }
            }
            if native_ban {
                p { class: "ui-caption", "End the ban on the server to release this hold. Review it before the ban expires." }
            }
            div { class: "ui-directory",
                Select { id: "retention-{id}-kind", label: "Reason for renewal",
                    options: GROUNDS.iter().map(|(key, label)| Choice::new(*key, *label)).collect::<Vec<_>>(),
                    value: reason(), disabled: busy || native_ban, on_select: move |v| reason.set(v) }
                TextField { id: "retention-{id}-date", label: "Next review date", value: date(), disabled: busy,
                    hint: "Use YYYY-MM-DD. Review starts at midnight UTC, within one year.".to_string(),
                    error: (!date.read().is_empty() && review.is_none()).then(|| if native_ban {
                        "Choose a future date within one year and before the ban expires.".to_string()
                    } else { "Choose a future date within one year.".to_string() }),
                    on_edit: move |v| date.set(v) }
            }
            div { class: "ui-row",
                Button { id: "retention-{id}-renew", label: "Review renewal", disabled: busy || review.is_none(),
                    on_press: move |_| if let Some(at) = review {
                        on_review.call(("Renew hold".into(), target.clone(),
                            json!({"renew":{"id":id, "review_at":at, "reason":reason()}}), false))
                    } }
                if !native_ban {
                    Button { id: "retention-{release_id}-release", label: "Review release", variant: ButtonVariant::Destructive,
                        disabled: busy, on_press: move |_| on_review.call(("Release hold".into(), release.clone(),
                            json!({"release":{"id":release_id, "expected_revision":revision}}), true)) }
                }
            }
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    #[test]
    fn refreshing_counts_preserves_edits_and_follows_unchanged_periods() {
        let previous = Draft::from([
            ("messages".into(), "30".into()),
            ("export_hours".into(), "12".into()),
        ]);
        let mut draft = previous.clone();
        draft.insert("messages".into(), String::new());
        let mut newer = previous.clone();
        newer.insert("export_hours".into(), "24".into());
        keep_edits(&mut draft, &previous, newer);
        assert_eq!(draft["messages"], "");
        assert_eq!(draft["export_hours"], "24");
    }

    #[test]
    fn only_private_capture_accepts_zero() {
        let defaults: Draft = PERIODS
            .iter()
            .map(|(key, _)| ((*key).into(), "1".into()))
            .collect();
        for &(key, _) in PERIODS {
            let mut values = defaults.clone();
            values.insert(key.into(), "0".into());
            assert_eq!(configure(&values).is_some(), key == "private_messages");
            values.insert(key.into(), "-1".into());
            assert!(configure(&values).is_none());
        }
    }

    #[test]
    fn native_ban_review_never_offers_a_release_or_new_reason() {
        fn example() -> Element {
            let hold = Hold {
                id: "test".into(),
                revision: 1,
                source: "world".into(),
                reason: "active_case".into(),
                review_at: Timestamp::now(),
                until: None,
            };
            rsx! { HoldReview { hold, busy: false, on_review: move |_| {} } }
        }
        let mut dom = VirtualDom::new(example);
        dom.rebuild_in_place();
        let html = dioxus::ssr::render(&dom);
        assert!(html.contains("End the ban on the server"));
        assert!(!html.contains("Review release"));
        let select = html
            .split("<select")
            .nth(1)
            .unwrap()
            .split('>')
            .next()
            .unwrap();
        assert!(select.contains("disabled"));
        assert!(html.contains("Review overdue"));
    }
}
