//! Choosing one's own password: once after signing in with a password that
//! somebody else made, and later from the account menu. Both passwords live
//! in `Zeroizing` values of the open form and go with it. The answer replaces
//! this browser's session, so whoever copied the old one is out.
use atoll_client::Client;
use atoll_types::{ApiError, ErrorCode, Plan};
use atoll_ui::{
    Button, ButtonVariant, Modal, ModalKind, PasswordField, Reveal, StudioBrand, WriteState,
};
use dioxus::prelude::*;
use serde::{Serialize, de::IgnoredAny};
use zeroize::Zeroizing;

use crate::{Palette, auth};

const CHANGE: &str = "account.password.change";
const FORM: &str = "password-form";
const SHORTEST: usize = 12;

/// Set while the host has not answered a change of the password. Without the
/// answer this browser keeps a session that may be over.
#[derive(Clone, Copy)]
pub(super) struct Unanswered(pub Signal<bool>);

impl Unanswered {
    /// Why somebody whose session is over has to sign in, if it is this.
    pub(super) fn notice(mut self) -> Option<String> {
        self.0.replace(false).then(|| {
            "Your password has probably changed. Sign in with the new one. If that doesn’t work, use the old one.".into()
        })
    }
}

/// Serialized straight into the request. Never keep it as a JSON value, which
/// could not be wiped.
#[derive(Serialize)]
struct Input<'a> {
    current_password: &'a str,
    new_password: &'a str,
}

fn check(old: &str, new: &str) -> Result<(), &'static str> {
    if old.is_empty() {
        Err("Enter your old password.")
    } else if new.chars().count() < SHORTEST {
        Err("Use at least 12 characters for the new password.")
    } else if new.len() > 1024 {
        Err("This password is too long. Use up to 1,024 characters.")
    } else if new == old {
        Err("The new password is the same as the old one. Choose another one.")
    } else {
        Ok(())
    }
}

fn uncertain(error: &ApiError) -> bool {
    error.retryable && !matches!(error.code, ErrorCode::Conflict | ErrorCode::RateLimited)
}

fn refusal(error: &ApiError) -> String {
    match error.code {
        // The session itself was fine a moment ago, so only the old password
        // is left to refuse.
        ErrorCode::Forbidden => "The old password is not right. Enter it again.".into(),
        ErrorCode::RateLimited => "Too many tries. Wait a minute and try again.".into(),
        ErrorCode::Conflict => {
            "Your password was changed somewhere else in the meantime. Try again.".into()
        }
        ErrorCode::Unavailable | ErrorCode::Internal => {
            "Atoll didn’t answer. Nothing has changed. Try again.".into()
        }
        _ => format!("{}.", error.message.trim_end_matches('.')),
    }
}

/// Keep the plan while its outcome is open: applying the same plan again
/// finds out whether it was carried out. Returns what the person should know.
async fn send(
    client: &Client,
    old: &str,
    new: &str,
    mut kept: Signal<Option<Plan>>,
) -> Result<String, ApiError> {
    let input = Input {
        current_password: old,
        new_password: new,
    };
    let earlier = kept.peek().clone();
    let plan = match earlier {
        Some(plan) => plan,
        None => {
            let plan = client.plan(CHANGE, &input).await?;
            kept.set(Some(plan.clone()));
            plan
        }
    };
    let result = client
        .clone()
        .confirm(&plan.digest)
        .apply::<IgnoredAny>(CHANGE, &input, plan.plan_id, None)
        .await;
    match result {
        Err(error) if uncertain(&error) || error.code == ErrorCode::RateLimited => Err(error),
        // This plan is spent.
        other => {
            kept.set(None);
            other.map(|_| plan.impact.warnings.join(" "))
        }
    }
}

/// The button of the form. It names the form, so that it also works in the
/// footer of a dialog. Enter presses it from any field.
#[component]
fn Save(
    label: String,
    variant: ButtonVariant,
    busy: Signal<bool>,
    unsure: Signal<bool>,
) -> Element {
    rsx! {
        Button { id: "password-save", label: if unsure() { "Try again".to_owned() } else { label },
            variant, submit: true, form: FORM, pending: busy().then(|| "Saving".to_owned()) }
    }
}

#[component]
fn Form(
    client: Signal<Client>,
    /// The old password when it was typed a moment ago. Otherwise empty.
    typed: Zeroizing<String>,
    old_label: String,
    mut busy: Signal<bool>,
    /// With the outcome open, only the same request can settle it.
    mut unsure: Signal<bool>,
    /// With what the person should know now, or an empty text.
    on_done: EventHandler<String>,
    on_expired: EventHandler<()>,
    handle: Option<String>,
) -> Element {
    let Unanswered(mut unanswered) = use_context();
    let mut ask = use_signal(|| typed.is_empty());
    let mut old = use_signal(|| typed);
    let mut new = use_signal(|| Zeroizing::new(String::new()));
    let mut problem = use_signal(|| None::<String>);
    let mut kept = use_signal(|| None::<Plan>);
    let save = move |event: FormEvent| {
        event.prevent_default();
        if *busy.peek() {
            return;
        }
        if let Err(message) = check(&old.peek(), &new.peek()) {
            problem.set(Some(message.into()));
            return;
        }
        problem.set(None);
        busy.set(true);
        unanswered.set(true);
        spawn(async move {
            let client = client.peek().clone();
            let (current, next) = (old.peek().clone(), new.peek().clone());
            let result = send(&client, &current, &next, kept).await;
            busy.set(false);
            let was_unsure = unsure.replace(false);
            // A refused session leaves it open whether the first try arrived.
            let refused = matches!(&result, Err(e) if e.code == ErrorCode::Unauthorized);
            unanswered.set(kept.peek().is_some() || was_unsure && refused);
            match result {
                Ok(warnings) => on_done.call(warnings),
                Err(error) if error.code == ErrorCode::Unauthorized => on_expired.call(()),
                Err(error) if error.code == ErrorCode::RateLimited => {
                    if was_unsure {
                        unsure.set(true);
                    } else {
                        kept.set(None);
                    }
                    problem.set(Some(refusal(&error)));
                }
                Err(_) if kept.peek().is_some() => {
                    unsure.set(true);
                    problem.set(Some("Atoll didn’t answer, so your password may have changed already. Try again to find out.".into()));
                }
                Err(_) if was_unsure => {
                    ask.set(true);
                    old.set(Zeroizing::new(String::new()));
                    problem.set(Some("Atoll restarted before it could answer. Enter the password that you use now. It may be the new one already.".into()));
                }
                Err(error) => {
                    if error.code == ErrorCode::Forbidden {
                        ask.set(true);
                        old.set(Zeroizing::new(String::new()));
                    }
                    problem.set(Some(refusal(&error)));
                }
            }
        });
    };
    let locked = busy() || unsure();
    rsx! {
        form { id: FORM, class: "ui-stack", method: "post", onsubmit: save,
            if ask() {
                PasswordField { id: "password-old", label: old_label, required: true, autofocus: true,
                    autocomplete: "current-password", value: old.read().to_string(), disabled: locked,
                    on_edit: move |v| { old.set(Zeroizing::new(v)); problem.set(None); } }
            }
            PasswordField { id: "password-new", label: "New password", required: true, autofocus: !ask(),
                autocomplete: "new-password", hint: "At least 12 characters.", value: new.read().to_string(), disabled: locked,
                on_edit: move |v| { new.set(Zeroizing::new(v)); problem.set(None); } }
            if let Some(message) = problem() { p { role: "alert", "{message}" } }
            // A password manager needs the name to update the right entry. It
            // stands last, because a dialog focuses its first field.
            if let Some(handle) = handle {
                input { r#type: "text", name: "username", autocomplete: "username", value: handle, readonly: true, hidden: true }
            }
        }
    }
}

/// The only page of a session that began with a temporary password. The host
/// refuses everything else to such a session, whatever Studio shows.
#[component]
pub(super) fn Choose(
    client: Signal<Client>,
    handle: Option<String>,
    typed: Zeroizing<String>,
    on_done: EventHandler<()>,
    on_expired: EventHandler<()>,
) -> Element {
    let busy = use_signal(|| false);
    let unsure = use_signal(|| false);
    let mut leaving = use_signal(WriteState::default);
    let done = move |_: String| {
        auth::tell_other_tabs();
        on_done.call(());
    };
    let sign_out = move |_| {
        if matches!(*leaving.peek(), WriteState::Pending { .. }) {
            return;
        }
        leaving.set(WriteState::Pending { request_id: 1 });
        spawn(async move {
            let client = client.peek().clone();
            match auth::exchange(&client, "auth.logout", serde_json::json!({})).await {
                Err(error) if error.code != ErrorCode::Unauthorized => {
                    leaving.set(WriteState::Failed {
                        message: "Couldn’t sign you out. Check your connection and try again."
                            .into(),
                    });
                }
                _ => on_expired.call(()),
            }
        });
    };
    rsx! {
        main { class: "studio-entry",
            Reveal { class: "studio-form ui-stack",
                header { class: "ui-row", StudioBrand {} Palette {} }
                section { class: "ui-card ui-stack", aria_labelledby: "choose-password",
                    h1 { id: "choose-password", "Choose your own password" }
                    p { "Somebody else made the password you signed in with. From now on, only you should know it." }
                    Form { client, typed, handle, old_label: "Password you signed in with",
                        busy, unsure, on_done: done, on_expired }
                    Save { label: "Save and open Studio", variant: ButtonVariant::Primary, busy, unsure }
                    if let WriteState::Failed { message } = leaving() { p { role: "alert", "{message}" } }
                    Button { id: "choose-sign-out", label: "Sign out", variant: ButtonVariant::Quiet, disabled: busy(),
                        pending: matches!(leaving(), WriteState::Pending { .. }).then(|| "Signing out".to_owned()),
                        on_press: sign_out }
                }
            }
        }
    }
}

/// Change a password from the account menu.
#[component]
pub(super) fn ChangeOwn(
    client: Signal<Client>,
    handle: Option<String>,
    on_close: EventHandler<()>,
    on_done: EventHandler<String>,
    on_expired: EventHandler<()>,
) -> Element {
    let busy = use_signal(|| false);
    let unsure = use_signal(|| false);
    rsx! {
        Modal { id: "studio-password", title: "Change password", kind: ModalKind::Form, pending: busy(), on_dismiss: on_close,
            actions: rsx! { Save { label: "Change password", variant: ButtonVariant::Game, busy, unsure } },
            p { "This signs you out everywhere else. You stay signed in here." }
            Form { client, typed: Zeroizing::new(String::new()), handle, old_label: "Old password",
                busy, unsure, on_done, on_expired }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_password_is_long_enough_and_new() {
        let old = "an older password";
        assert!(check(old, "another password").is_ok());
        assert!(check("", "another password").unwrap_err().contains("old"));
        assert!(check(old, "short").unwrap_err().contains("12"));
        assert!(check(old, old).unwrap_err().contains("same"));
        assert!(
            check(old, &"x".repeat(1025))
                .unwrap_err()
                .contains("too long")
        );
    }

    #[test]
    fn a_wrong_old_password_does_not_read_like_missing_rights() {
        let error = ApiError::new(ErrorCode::Forbidden, "The old password is not right");
        assert!(refusal(&error).starts_with("The old password is not right."));
        assert!(!uncertain(&error));
    }
}
