//! The moderation staff directory of the selected network: who has an
//! explicit entry with which rank, longest duration, kinds and scopes, and the
//! limits that apply without one. Directory managers (the `moderation.staff`
//! grant) also edit and remove entries here. The editor sets network-wide
//! scope; narrower scopes stay available through `moderation.staff.set`.

use super::accounts::{AccountField, Recipient, recipient_name, recipients};
use atoll_ui::{
    Alert, AlertTone, Button, ButtonVariant, Checkbox, EmptyKind, EmptyState, Spinner, Tag,
    TagTone, TextField, TextKind,
};
use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    instances::{Proposal, failure, read},
    staff::Change,
    workspace::Session,
};

pub(crate) const LIST: &str = "moderation.staff.list";
pub(crate) const SET: &str = "moderation.staff.set";
pub(crate) const REMOVE: &str = "moderation.staff.remove";

/// Limits of one account, as `moderation.staff.list` returns them.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub(crate) struct Limits {
    rank: u16,
    max_duration_secs: u64,
    #[serde(default)]
    scopes: Vec<Value>,
    #[serde(default)]
    address_ranges: bool,
    #[serde(default)]
    kinds: Option<Vec<String>>,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub(crate) struct Entry {
    account: String,
    limits: Limits,
    #[serde(default)]
    characters: Vec<String>,
}

/// Output of `moderation.staff.list`.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub(crate) struct Directory {
    entries: Vec<Entry>,
    role_default: Limits,
    manager: Limits,
    revision: u64,
}

impl Directory {
    // Keep an existing entry's rank even when the form was filled by
    // selecting its account directly instead of pressing Edit.
    fn rank(&self, account: &str) -> u16 {
        self.entries
            .iter()
            .find(|entry| entry.account == account.trim())
            .map_or(self.role_default.rank, |entry| entry.limits.rank)
    }
}

fn duration(secs: u64) -> String {
    if secs == u64::MAX {
        "no limit".into()
    } else if secs.is_multiple_of(86_400) {
        format!("{} days", secs / 86_400)
    } else if secs.is_multiple_of(3_600) {
        format!("{} hours", secs / 3_600)
    } else {
        format!("{secs} seconds")
    }
}

fn summary(limits: &Limits) -> String {
    let kinds = limits
        .kinds
        .as_ref()
        .map_or("all kinds".to_owned(), |kinds| kinds.join(", "));
    let scopes = if limits.scopes.iter().any(|s| s == "network") {
        "whole network".to_owned()
    } else {
        format!("{} scopes", limits.scopes.len())
    };
    let address = if limits.address_ranges {
        " · address ranges"
    } else {
        ""
    };
    format!(
        "Up to {} · {kinds} · {scopes}{address}",
        duration(limits.max_duration_secs)
    )
}

/// The edit form's values, as typed.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Draft {
    account: String,
    hours: String,
    /// Exact seconds of the entry being edited, until someone edits the hours.
    kept_secs: Option<u64>,
    kinds: String,
    address_ranges: bool,
}

impl Draft {
    fn edit_hours(&mut self, hours: String) {
        self.hours = hours;
        self.kept_secs = None;
    }

    /// What the hours field cannot show about the duration it keeps.
    fn hours_hint(&self) -> Option<String> {
        self.kept_secs
            .filter(|secs| *secs == u64::MAX || !secs.is_multiple_of(3_600))
            .map(|secs| {
                format!(
                    "This entry allows {}. That stays unless you change this field.",
                    duration(secs)
                )
            })
    }
}

/// The form filled from an existing entry. Narrower scopes cannot be typed
/// here, so the form edits entries of the whole network only.
pub(crate) fn draft_of(entry: &Entry) -> Draft {
    Draft {
        account: entry.account.clone(),
        hours: (entry.limits.max_duration_secs / 3_600).max(1).to_string(),
        kept_secs: Some(entry.limits.max_duration_secs),
        kinds: entry
            .limits
            .kinds
            .as_ref()
            .map_or_else(String::new, |kinds| kinds.join(", ")),
        address_ranges: entry.limits.address_ranges,
    }
}

/// Turn the form into `moderation.staff.set` input, or say which field is wrong.
pub(crate) fn input(draft: &Draft, directory: &Directory) -> Result<Value, &'static str> {
    let account = draft.account.trim();
    if !account.starts_with("acc_") {
        return Err("Choose a moderator.");
    }
    let max_duration_secs = match draft.kept_secs {
        Some(secs) => secs,
        None => draft
            .hours
            .trim()
            .parse()
            .ok()
            .filter(|hours: &u64| *hours > 0)
            .ok_or("Enter the longest mute or ban in whole hours.")?
            .saturating_mul(3_600),
    };
    let kinds: Vec<&str> = draft
        .kinds
        .split(',')
        .map(str::trim)
        .filter(|kind| !kind.is_empty())
        .collect();
    let known = ["warn", "kick", "ban", "mute", "confine"];
    if kinds.iter().any(|kind| !known.contains(kind)) {
        return Err("Kinds are warn, kick, ban, mute and confine, separated by commas.");
    }
    Ok(json!({
        "account_id": account,
        "expected_revision": directory.revision,
        "limits": {
            "rank": directory.rank(account),
            "max_duration_secs": max_duration_secs,
            "scopes": ["network"],
            "address_ranges": draft.address_ranges,
            "kinds": if kinds.is_empty() { Value::Null } else { json!(kinds) },
        }
    }))
}

/// Team and rights in Settings.
#[component]
pub(crate) fn StaffDirectory() -> Element {
    let session = use_context::<Session>();
    if session.network.is_none() || !session.catalog.read().iter().any(|op| op.name == LIST) {
        return rsx! {};
    }
    rsx! { DirectoryEditor {} }
}

#[component]
fn DirectoryEditor() -> Element {
    let session = use_context::<Session>();
    let manage = session.catalog.read().iter().any(|op| op.name == SET);
    let client = session.client;
    let mut data = use_resource(move || async move {
        let client = client();
        let directory = read::<Directory>(&client, LIST, &json!({})).await?;
        let accounts = recipients(&client, "moderation.staff.candidates").await?;
        Ok::<_, atoll_types::ApiError>((directory, accounts))
    });
    let mut change = use_signal(|| None::<Proposal>);
    let view = data.read();
    let labels = view
        .as_ref()
        .and_then(|r| r.as_ref().ok())
        .map(|(_, people)| people.clone())
        .unwrap_or_default();
    let mut propose = move |remove: bool, account: String, input: Value| {
        let mut scope = session.scope();
        scope.target = recipient_name(&labels, &account);
        change.set(Some(Proposal {
            title: if remove {
                "Remove staff entry".into()
            } else {
                "Save staff entry".into()
            },
            operation: if remove { REMOVE } else { SET },
            input,
            scope,
            destructive: remove,
        }));
    };
    let mut save_entry = propose.clone();
    rsx! {
        match &*view {
            None => rsx! { Spinner { label: "Reading the staff directory…" } },
            Some(Err(e)) => rsx! {
                Alert { title: "Staff directory unavailable", tone: AlertTone::Warning, body: failure(e) }
                Button { label: "Try again", on_press: move |_| data.restart() }
            },
            Some(Ok((directory, accounts))) => rsx! {
                Panel { directory: directory.clone(), accounts:accounts.clone(), manage, busy: change().is_some(),
                    on_set: move |input: Value| {
                        let account = input["account_id"].as_str().unwrap_or_default().to_owned();
                        save_entry(false, account, input);
                    },
                    on_remove: move |account: String| {
                        let input = json!({"account_id": account});
                        propose(true, account, input);
                    } }
            },
        }
        if let Some(proposal) = change() {
            Change { explanation: if proposal.destructive {
                    "Remove these limits. The limits for the staff member’s role will apply."
                } else { "Save the actions and duration for this staff member." },
                proposal,
                on_close: move |_| change.set(None),
                on_applied: move |_| data.restart() }
        }
    }
}

/// Directory and editor. Pure, so it renders on the server in tests.
#[component]
pub(crate) fn Panel(
    directory: Directory,
    #[props(default)] accounts: Vec<Recipient>,
    manage: bool,
    busy: bool,
    on_set: EventHandler<Value>,
    on_remove: EventHandler<String>,
) -> Element {
    let mut draft = use_signal(Draft::default);
    let mut invalid = use_signal(|| None::<&'static str>);
    let snapshot = directory.clone();
    let eligible = accounts.iter().any(|a| a.id == draft.read().account);
    let save = move |event: FormEvent| {
        event.prevent_default();
        if !eligible {
            invalid.set(Some("Choose a moderator."));
            return;
        }
        match input(&draft(), &snapshot) {
            Ok(value) => {
                invalid.set(None);
                on_set.call(value);
            }
            Err(message) => invalid.set(Some(message)),
        }
    };
    rsx! {
        section { aria_label: "Moderation staff directory",
            h3 { "Moderation staff directory" }
            div { class: "ui-stack studio-staff-directory",
                p { class: "ui-caption",
                    "Roles decide who moderates. Set limits here on actions and duration."
                }
                ul { class: "ui-stack", aria_label: "Limits without an entry",
                    li { class: "ui-row",
                        Tag { label: "Role default", tone: TagTone::Neutral }
                        span { "{summary(&directory.role_default)} · staff with a moderator role and no entry" }
                    }
                    li { class: "ui-row",
                        Tag { label: "Manager", tone: TagTone::Blue }
                        span { "{summary(&directory.manager)} · accounts that may manage this directory" }
                    }
                }
                if directory.entries.is_empty() {
                    EmptyState { title: "No explicit entries", kind: EmptyKind::FirstUse, compact: true,
                        guidance: "Every moderator uses the role default until a manager sets an entry." }
                } else {
                    ul { class: "ui-stack", aria_label: "Staff entries",
                        for entry in directory.entries.iter() {
                            li { class: "ui-row", key: "{entry.account}",
                                strong { "{recipient_name(&accounts, &entry.account)}" }
                                details { summary { "Technical details" }
                                    p { "Rank {entry.limits.rank}" }
                                    atoll_ui::page::CopyField { label: "Account ID", value: entry.account.clone(), compact: true }
                                }
                                span { "{summary(&entry.limits)}" }
                                if !entry.characters.is_empty() {
                                    span { class: "ui-caption", "{entry.characters.len()} bound characters" }
                                }
                                if manage {
                                    if accounts.iter().any(|a| a.id == entry.account) && entry.limits.scopes.iter().all(|s| s == "network") {
                                        Button { label: "Edit", disabled: busy, variant: ButtonVariant::Secondary,
                                            on_press: {
                                                let entry = entry.clone();
                                                move |_| draft.set(draft_of(&entry))
                                            } }
                                    }
                                    Button { label: "Remove", disabled: busy, variant: ButtonVariant::Secondary,
                                        on_press: {
                                            let account = entry.account.clone();
                                            move |_| on_remove.call(account.clone())
                                        } }
                                }
                            }
                        }
                    }
                }
                if manage && accounts.is_empty() {
                    p { "No other moderator has access to this network." }
                } else if manage {
                    form { class: "ui-stack", aria_label: "Set a staff entry",
                        onsubmit: save,
                        h3 { "Set an entry" }
                        AccountField { id: "staff-account", accounts, value: draft().account, disabled: busy,
                            on_edit: move |v| draft.write().account = v }
                        details { summary { "Technical details" }
                            p { "Rank {directory.rank(&draft().account)} · role default {directory.role_default.rank} · manager {directory.manager.rank}" }
                        }
                        TextField { id: "staff-hours", label: "Longest mute or ban (hours)", kind: TextKind::Number,
                            value: draft().hours, hint: draft().hours_hint(), disabled: busy,
                            on_edit: move |v| draft.write().edit_hours(v) }
                        TextField { id: "staff-kinds", label: "Kinds", value: draft().kinds, disabled: busy,
                            hint: "warn, kick, ban, mute, confine. Leave empty for all kinds.",
                            on_edit: move |v| draft.write().kinds = v }
                        Checkbox { id: "staff-address", label: "May act on address ranges",
                            checked: draft().address_ranges, disabled: busy,
                            on_toggle: move |v| draft.write().address_ranges = v }
                        if let Some(message) = invalid() {
                            p { class: "ui-caption", role: "alert", "{message}" }
                        }
                        Button { label: "Review entry", submit: true, disabled: busy || !eligible }
                        p { class: "ui-caption",
                            "Nobody changes their own entry or grants more than they hold, except address ranges, which nobody has by default. You review the change before it applies."
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
#[cfg(not(target_arch = "wasm32"))]
mod tests {
    use super::*;

    #[component]
    fn Fixture(directory: Directory, manage: bool) -> Element {
        let accounts = vec![Recipient {
            id: "acc_01TEST".into(),
            display_name: "Watch".into(),
        }];
        rsx! { Panel { directory, accounts, manage, busy: false, on_set: |_| {}, on_remove: |_| {} } }
    }

    fn directory() -> Directory {
        serde_json::from_value(json!({
            "entries": [{"account": "acc_01TEST", "characters": [],
                "limits": {"rank": 5, "max_duration_secs": 7200, "scopes": ["network"],
                    "address_ranges": false, "kinds": ["warn", "mute"]}}],
            "role_default": {"rank": 1, "max_duration_secs": 2_592_000, "scopes": ["network"],
                "address_ranges": false},
            "manager": {"rank": 1000, "max_duration_secs": u64::MAX, "scopes": ["network"],
                "address_ranges": false},
            "revision": 3
        }))
        .unwrap()
    }

    fn render(manage: bool) -> String {
        dioxus::ssr::render_element(rsx! { Fixture { directory: directory(), manage } })
    }

    #[test]
    fn managers_see_entries_and_the_editor() {
        let html = render(true);
        assert!(html.contains("Moderation staff directory"));
        assert!(html.contains("acc_01TEST"));
        assert!(html.contains("Up to 2 hours · warn, mute · whole network"));
        assert!(html.contains("Up to 30 days · all kinds"));
        assert!(html.contains("no limit"));
        assert!(html.contains("Set an entry"));
        assert!(html.contains("Watch") && !html.contains("Staff account ID"));
        assert!(!html.contains("staff-rank") && !html.contains("Rank (1 to 999)"));
        assert!(html.contains("Technical details") && html.contains("Rank 5"));
        assert!(html.contains("Remove"));
        assert!(html.contains("Edit"));
        assert!(html.contains("type=\"submit\""));
    }

    #[test]
    fn readers_see_the_directory_without_controls() {
        let html = render(false);
        assert!(html.contains("acc_01TEST"));
        assert!(!html.contains("Set an entry"));
        assert!(!html.contains("Remove"));
    }

    #[test]
    fn the_form_names_the_wrong_field() {
        let mut draft = Draft {
            account: "acc_01TEST".into(),
            hours: "2".into(),
            kept_secs: None,
            kinds: "warn, mute".into(),
            address_ranges: false,
        };
        let value = input(&draft, &directory()).unwrap();
        assert_eq!(value["limits"]["max_duration_secs"], 7200);
        assert_eq!(value["limits"]["kinds"], json!(["warn", "mute"]));
        assert_eq!(value["expected_revision"], 3);
        // Editing starts from the entry's own values.
        let kept = Draft {
            kept_secs: Some(7200),
            ..draft.clone()
        };
        assert_eq!(draft_of(&directory().entries[0]), kept);
        assert_eq!(value["limits"]["rank"], 5);
        draft.account = "acc_OTHER".into();
        assert_eq!(input(&draft, &directory()).unwrap()["limits"]["rank"], 1);
        draft.kinds = "jail".into();
        assert!(
            input(&draft, &directory())
                .unwrap_err()
                .starts_with("Kinds are")
        );
        draft.kinds.clear();
        assert_eq!(
            input(&draft, &directory()).unwrap()["limits"]["kinds"],
            Value::Null
        );
    }

    #[test]
    fn an_untouched_duration_keeps_its_seconds() {
        for (secs, hint) in [
            (600, Some("600 seconds")),
            (5_400, Some("5400 seconds")),
            (7_200, None),
            (u64::MAX, Some("no limit")),
        ] {
            let mut entry = directory().entries[0].clone();
            entry.limits.max_duration_secs = secs;
            let mut draft = draft_of(&entry);
            let sent = input(&draft, &directory()).unwrap();
            assert_eq!(sent["limits"]["max_duration_secs"], secs);
            assert_eq!(sent["limits"]["rank"], 5);
            match (draft.hours_hint(), hint) {
                (Some(shown), Some(expected)) => assert!(shown.contains(expected), "{shown}"),
                (shown, expected) => assert_eq!(shown.as_deref(), expected),
            }
            // Typing the value on display counts as an edit.
            draft.edit_hours("1".into());
            assert_eq!(draft.hours_hint(), None);
            let sent = input(&draft, &directory()).unwrap();
            assert_eq!(sent["limits"]["max_duration_secs"], 3_600);
        }
    }
}
