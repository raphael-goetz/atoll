//! Hand somebody a new password: because they forgot it, because their
//! invitation has ended, or because they may come back. The text to hand over
//! is the one of the invitation.
use super::super::private;
use super::{
    Account, Assignment,
    invite::{Handover, address_for},
    owner, rights, scope_name,
};
use crate::{
    instances::{failure, read},
    workspace::Session,
};
use atoll_client::Client;
use atoll_types::{AccountId, ApiError, ErrorCode, Plan, Timestamp};
use atoll_ui::{
    Button, ButtonVariant, Modal,
    page::{Details, Waiting},
};
use dioxus::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::time::Duration;
use zeroize::Zeroizing;

/// Serialized straight into the request, like the password of an invitation.
#[derive(Serialize)]
struct Input<'a> {
    account_id: AccountId,
    password: &'a str,
}

fn uncertain(error: &ApiError) -> bool {
    error.retryable && !matches!(error.code, ErrorCode::Conflict | ErrorCode::RateLimited)
}

fn calendar(month: usize, day: u32) -> String {
    const MONTHS: [&str; 12] = [
        "January",
        "February",
        "March",
        "April",
        "May",
        "June",
        "July",
        "August",
        "September",
        "October",
        "November",
        "December",
    ];
    format!("{day} {}", MONTHS.get(month).copied().unwrap_or_default())
}

/// The day of `at` where this browser is, for example "4 January".
pub(super) fn day(at: Timestamp) -> String {
    #[cfg(target_arch = "wasm32")]
    {
        let date = js_sys::Date::new(&at.to_string().into());
        calendar(date.get_month() as usize, date.get_date())
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let text = at.to_string();
        let mut parts = text.split(['-', 'T']).skip(1);
        let mut next = || parts.next().and_then(|part| part.parse::<u32>().ok());
        let month = next().unwrap_or(1).saturating_sub(1) as usize;
        calendar(month, next().unwrap_or(1))
    }
}

/// When the password that was just made ends. The host decides that. If it
/// can't be asked, a week from now is right to the minute.
pub(super) async fn works_until(client: &Client, id: AccountId) -> Timestamp {
    read::<Vec<Account>>(client, "account.list", &json!({}))
        .await
        .ok()
        .and_then(|people| people.into_iter().find(|person| person.id == id))
        .and_then(|person| person.password_expires_at)
        .unwrap_or_else(in_a_week)
}

pub(super) fn in_a_week() -> Timestamp {
    let now = Timestamp::now();
    now.checked_add(Duration::from_secs(7 * 24 * 60 * 60))
        .unwrap_or(now)
}

/// What the list says about a password that somebody else made, and whether
/// it has ended. Nothing about anybody who chose their own.
pub(super) fn waiting(person: &Account, now: Timestamp) -> Option<(String, bool)> {
    let until = person.password_expires_at?;
    let ended = until <= now;
    let text = match (person.last_login.is_some(), ended) {
        (false, false) => format!("Invited, the password works until {}.", day(until)),
        (false, true) => "The invitation has ended.".into(),
        (true, false) => format!("Has a new password that works until {}.", day(until)),
        (true, true) => "The new password has ended.".into(),
    };
    Some((text, ended))
}

fn refusal(error: &ApiError, name: &str, back: bool) -> String {
    if error.details["reason"] == "first_owner" {
        return format!(
            "{name} is the first owner, so nobody can give {name} a new password here. Stop Atoll on the computer that runs it, and run “atoll auth reset-password” there."
        );
    }
    match error.code {
        ErrorCode::Forbidden => format!(
            "You can’t do this, because {name} has rights that you don’t have yourself. Ask an owner."
        ),
        ErrorCode::Conflict if back => {
            format!("{name} can sign in already. Close this and look at the list again.")
        }
        ErrorCode::Conflict => {
            "Something changed in the meantime. Close this and look at the list again.".into()
        }
        _ => failure(error),
    }
}

#[derive(Clone, PartialEq)]
enum Stage {
    Asking,
    /// The host didn't answer. The new password may or may not work.
    Unsure(String),
    Done,
}

/// `person` as the list showed them. A disabled sign-in is enabled with it.
#[component]
pub(super) fn NewPassword(
    client: Signal<Client>,
    person: Account,
    /// `true` when the list of people may have changed.
    on_close: EventHandler<bool>,
) -> Element {
    let session = use_context::<Session>();
    let back = person.state != "active";
    let operation = if back {
        "account.enable"
    } else {
        "account.password.reset"
    };
    let (id, name) = (person.id, person.display_name.clone());
    // Exists only while this dialog is open.
    let mut password = use_signal(|| private::password().unwrap_or_default());
    let mut stage = use_signal(|| Stage::Asking);
    let mut busy = use_signal(|| false);
    let mut problem = use_signal(|| None::<String>);
    let mut until = use_signal(in_a_week);
    let copied = use_signal(|| None::<bool>);
    let mut warned = use_signal(|| false);
    let mut planning = use_resource(move || async move {
        let secret = password.peek().clone();
        let client = client.peek().clone();
        let input = Input {
            account_id: id,
            password: &secret,
        };
        client.plan(operation, &input).await
    });

    // The new password may be in force while only this dialog knows it.
    let at_stake = use_memo(move || stage() != Stage::Asking);
    // A reload or a closed tab would lose it as well.
    crate::kraken::use_edits((at_stake() || busy()) && copied() != Some(true), false);
    let close = move |()| {
        // No way out may lose the password without a word.
        if at_stake() && *copied.peek() != Some(true) && !*warned.peek() {
            warned.set(true);
            return;
        }
        let changed = at_stake();
        password.set(Zeroizing::default());
        on_close.call(changed);
    };
    let mut apply = move |plan: Plan| {
        if *busy.peek() || !session.connected() {
            return;
        }
        problem.set(None);
        warned.set(false);
        busy.set(true);
        spawn(async move {
            let client = client.peek().clone();
            let secret = password.peek().clone();
            let input = Input {
                account_id: id,
                password: &secret,
            };
            // The same plan again returns the first receipt, so a second try
            // after a lost answer changes nothing twice.
            let result = client
                .clone()
                .confirm(&plan.digest)
                .apply::<AccountId>(operation, &input, plan.plan_id, None)
                .await;
            match result {
                Ok(_) => {
                    until.set(works_until(&client, id).await);
                    stage.set(Stage::Done);
                }
                Err(error) if error.code == ErrorCode::Unauthorized => session.expired.call(()),
                Err(error) if uncertain(&error) => stage.set(Stage::Unsure(failure(&error))),
                Err(error) => {
                    // This plan is spent. Look again at what would happen now.
                    problem.set(Some(match error.code {
                        ErrorCode::Conflict => {
                            "Something changed, or this waited too long. Check it again.".into()
                        }
                        _ => failure(&error),
                    }));
                    stage.set(Stage::Asking);
                    planning.restart();
                }
            }
            busy.set(false);
        });
    };

    let planned = planning.read();
    let plan = planned
        .as_ref()
        .and_then(|plan| plan.as_ref().ok())
        .cloned();
    let tokens = plan
        .iter()
        .flat_map(|plan| plan.impact.changes["active_tokens"].as_array())
        .flatten()
        .filter_map(|label| label.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    // The host's answer, not the list: rights may have changed since.
    let assignments = plan
        .as_ref()
        .and_then(|plan| Vec::<Assignment>::deserialize(&plan.impact.changes["assignments"]).ok())
        .unwrap_or_else(|| person.assignments.clone());
    let done = stage() == Stage::Done;
    let title = if back {
        format!("Let {name} back in")
    } else {
        format!("New password for {name}")
    };
    let action = match (stage(), back) {
        (Stage::Unsure(_), _) => "Try again",
        (_, true) => "Enable sign-in",
        (_, false) => "Make a new password",
    };
    rsx! {
        Modal { id: "new-password", title, pending: busy(), on_dismiss: close,
            actions: rsx! {
                if done {
                    Button { id: "new-password-done", label: "Done", variant: ButtonVariant::Primary, on_press: close }
                } else if let Some(plan) = plan.clone().filter(|_| !password.read().is_empty()) {
                    Button { id: "new-password-make", label: action, variant: ButtonVariant::Primary, disabled: !session.connected(),
                        pending: busy().then(|| "Saving".to_owned()), on_press: move |_| apply(plan.clone()) }
                }
            },
            div { class: "ui-stack",
                if done {
                    h3 { "Give them this" }
                    p { role: "status",
                        if back { "{name} can sign in again." } else { "{name} has a new password." }
                    }
                    Handover { address: address_for(assignments.iter().map(|a| &a.scope)), handle: person.handle.clone(), password, copied, until }
                } else if password.read().is_empty() {
                    p { role: "alert", "This browser couldn’t make a safe password. Try another browser." }
                } else {
                    match planned.as_ref() {
                        None => rsx! { Waiting { what: "What will happen" } },
                        Some(Err(error)) => rsx! {
                            p { role: "alert", {refusal(error, &name, back)} }
                            if uncertain(error) || error.code == ErrorCode::RateLimited {
                                Button { label: "Try again", on_press: move |_| planning.restart() }
                            }
                        },
                        Some(Ok(plan)) => rsx! {
                            p { "Atoll makes a password and shows it to you once. With it, {name} signs in and chooses their own." }
                            if back {
                                if assignments.is_empty() {
                                    p { "{name} has no rights yet." }
                                } else {
                                    p { "{name} gets these rights back:" }
                                    ul {
                                        for item in &assignments {
                                            li { {rights(item, &scope_name(&item.scope, session))} }
                                        }
                                    }
                                }
                                p { "Tokens that {name} made for programs stay ended." }
                            } else {
                                p { "The old password stops working, and {name} is signed out everywhere." }
                                if !tokens.is_empty() {
                                    p {
                                        "These tokens that {name} made for programs keep working: {tokens}. {name} can end them here in Studio, under “Tokens for programs”."
                                        // Nobody can disable an owner.
                                        if !owner(&person) { " To end them all now, disable the sign-in first and then enable it again." }
                                    }
                                }
                            }
                            if let Stage::Unsure(message) = stage() {
                                p { role: "alert", "{message} The new password may work already. Trying again won’t change it a second time." }
                            }
                            Details { label: "Technical details",
                                pre { {serde_json::to_string_pretty(&json!({
                                    operation: plan.impact.changes, "digest": plan.digest,
                                })).unwrap_or_default()} }
                            }
                        },
                    }
                    if let Some(message) = problem() { p { role: "alert", "{message}" } }
                }
                if warned() && copied() != Some(true) {
                    p { role: "alert",
                        if done { "You haven’t copied the text. The password is gone once this closes. Do it again to leave without it." }
                        else { "The new password may work already, and it is gone once this closes. “Try again” finds out. Do it again to leave." }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_list_names_the_last_day_of_a_password_that_somebody_else_made() {
        let until: Timestamp = "2027-01-04T15:30:00Z".parse().unwrap();
        let before = until.checked_sub(Duration::from_secs(60)).unwrap();
        let mut person = Account {
            id: AccountId::generate(),
            display_name: "Lena".into(),
            handle: "lena".into(),
            state: "active".into(),
            last_login: None,
            assignments: vec![],
            password_expires_at: Some(until),
        };
        let line = |person: &Account, now| waiting(person, now);
        assert_eq!(
            line(&person, before),
            Some(("Invited, the password works until 4 January.".into(), false))
        );
        assert_eq!(
            line(&person, until),
            Some(("The invitation has ended.".into(), true))
        );
        person.last_login = Some(before);
        assert_eq!(
            line(&person, before).unwrap().0,
            "Has a new password that works until 4 January."
        );
        assert_eq!(
            line(&person, until).unwrap().0,
            "The new password has ended."
        );
        person.password_expires_at = None;
        assert_eq!(line(&person, until), None);
    }
}
