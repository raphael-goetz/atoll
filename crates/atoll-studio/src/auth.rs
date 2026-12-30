//! The login and logout exchanges use the same plan and apply protocol as
//! other operations. The browser handles cookie storage, scope and expiration.

use atoll_client::Client;
use atoll_types::{ApiError, ErrorCode, NetworkId, OperationDescriptor};
use atoll_ui::{
    Alert, AlertTone, Button, ButtonVariant, ControlSize, Divider, EmptyKind, EmptyState, Glyph,
    ReadState, Reveal, Skeleton, StudioBrand, Tag, TagTone, TextField, TextKind, WriteState,
};
use dioxus::prelude::*;
use serde_json::{Value, json};
use zeroize::Zeroizing;

use crate::{Palette, integrations::settings::InstallationClient, passwords, workspace::Workspace};

/// The current session's handle is held only in memory.
#[derive(Clone, Default, PartialEq)]
pub(super) struct SignedIn(pub Option<String>);

/// Studio asks the same person to plan and confirm erasure. The raw API
/// catalog also includes operations that need a separate reviewer.
pub(super) fn studio_catalog(
    mut operations: Vec<OperationDescriptor>,
    can_erase: bool,
) -> Vec<OperationDescriptor> {
    if !can_erase {
        operations.retain(|op| op.name != "privacy.erase");
    }
    operations
}

// The HttpOnly cookie is shared across tabs. A replacement must also drop
// the other tabs' old principal, sockets, operation reviews and private data.
#[cfg(target_arch = "wasm32")]
pub(super) fn use_session_version() -> u64 {
    use web_sys::wasm_bindgen::{JsCast, closure::Closure};
    let mut version = use_signal(|| 0u64);
    let mut account = use_context::<Signal<SignedIn>>();
    let channel = use_context_provider(|| web_sys::BroadcastChannel::new("atoll.session").ok());
    let callback = use_hook(|| {
        let channel = channel.as_ref()?;
        let listener = Closure::<dyn FnMut()>::new(move || {
            account.set(SignedIn::default());
            version += 1;
        });
        channel.set_onmessage(Some(listener.as_ref().unchecked_ref()));
        Some(std::rc::Rc::new(listener))
    });
    use_drop(move || {
        if let Some(channel) = channel {
            channel.set_onmessage(None);
            channel.close();
        }
        drop(callback);
    });
    version()
}

pub(super) async fn exchange(
    client: &Client,
    operation: &str,
    input: Value,
) -> Result<(), ApiError> {
    let plan = client.plan(operation, &input).await?;
    client
        .apply::<serde::de::IgnoredAny>(operation, &input, plan.plan_id, None)
        .await?;
    tell_other_tabs();
    Ok(())
}

/// The other tabs of this browser share the session and have to look at it
/// again. A notification carries no identity or credential.
pub(super) fn tell_other_tabs() {
    #[cfg(target_arch = "wasm32")]
    if let Some(channel) = consume_context::<Option<web_sys::BroadcastChannel>>() {
        let _ = channel.post_message(&web_sys::wasm_bindgen::JsValue::NULL);
    }
}

fn discovery_failure(code: ErrorCode) -> (&'static str, &'static str) {
    match code {
        ErrorCode::Forbidden => (
            "Access denied",
            "Check your staff permissions and open Studio on the configured host.",
        ),
        ErrorCode::Unavailable => (
            "Cannot reach Studio",
            "Check your connection and whether the host is running, then retry.",
        ),
        ErrorCode::Internal => (
            "Couldn’t load the operation list",
            "The host returned an unexpected response. Retry or check the host logs.",
        ),
        ErrorCode::RateLimited => (
            "Waiting for a request slot",
            "Close any unused Studio tabs. Studio will retry automatically.",
        ),
        _ => (
            "Couldn’t restore your session",
            "Check the installation and network in this link, then retry.",
        ),
    }
}

#[component]
pub(super) fn Gate(
    client: Signal<Client>,
    installation: Signal<Client>,
    network: Option<NetworkId>,
) -> Element {
    let mut catalog = use_signal(Vec::<OperationDescriptor>::new);
    let mut account = use_context::<Signal<SignedIn>>();
    let mut access = use_signal(ReadState::<()>::default);
    let mut reason = use_signal(|| None::<ErrorCode>);
    let mut notice = use_signal(|| None::<String>);
    let InstallationClient(own) = use_context();
    // The host answers nothing else until this person chose a password.
    let mut choose = use_signal(|| false);
    // What was typed at sign-in a moment ago, so that nobody types it twice.
    let mut typed = use_signal(|| Zeroizing::new(String::new()));
    let unanswered = use_context_provider(|| passwords::Unanswered(Signal::new(false)));
    let mut restore = use_future(move || async move {
        let mut delay = 1_000;
        loop {
            match client().discover_session().await {
                Ok(session) => {
                    if session.handle.is_some() {
                        account.set(SignedIn(session.handle));
                    }
                    if !session.choose_password {
                        typed.set(Zeroizing::new(String::new()));
                    }
                    choose.set(session.choose_password);
                    catalog.set(studio_catalog(session.operations, session.can_erase));
                    notice.set(None);
                    access.set(ReadState::Ready(()));
                }
                Err(error) if error.code == ErrorCode::Unauthorized => {
                    account.set(SignedIn::default());
                    if let Some(text) = unanswered.notice() {
                        notice.set(Some(text));
                    }
                    access.set(ReadState::Empty);
                }
                Err(error) if error.code == ErrorCode::RateLimited => {
                    // A burst of reloads can temporarily use every request slot.
                    // Do not discard the requested route or ask for another login.
                    reason.set(Some(error.code));
                    super::live::wait(delay).await;
                    delay = (delay * 2).min(15_000);
                    continue;
                }
                Err(error) => {
                    reason.set(Some(error.code));
                    access.set(ReadState::Failed {
                        message: discovery_failure(error.code).1.into(),
                    });
                    return;
                }
            }
            reason.set(None);
            return;
        }
    });
    match access() {
        ReadState::Loading => rsx! {
            main { class: "studio-entry", aria_busy: "true",
                div { class: "studio-form ui-card",
                    StudioBrand {}
                    if let Some(ErrorCode::RateLimited) = reason() {
                        h1 { "{discovery_failure(ErrorCode::RateLimited).0}" }
                        p { role: "status", "{discovery_failure(ErrorCode::RateLimited).1}" }
                    } else { h1 { "Opening Studio" } }
                    Skeleton {} Skeleton {}
                }
            }
        },
        ReadState::Empty => rsx! {
            SignIn { client, notice: notice(), on_success: move |(name, password)| {
                account.set(SignedIn(Some(name)));
                typed.set(password);
                notice.set(Some("Studio couldn’t restore this session. Allow same-origin cookies and sign in again.".into()));
                access.set(ReadState::Loading);
                restore.restart();
            } }
        },
        ReadState::Failed { message } => rsx! {
            main { class: "studio-entry",
                EmptyState { title: discovery_failure(reason().unwrap_or(ErrorCode::Internal)).0,
                    guidance: message, kind: EmptyKind::Unavailable, illustration: true,
                    action: rsx! { Button { label: "Retry", variant: ButtonVariant::Primary, icon: Glyph::Retry, on_press: move |_| {
                        reason.set(None);
                        access.set(ReadState::Loading);
                        restore.restart();
                    } } }
                }
            }
        },
        ReadState::Ready(()) | ReadState::Stale { .. } if choose() => rsx! {
            passwords::Choose { client: own, handle: account().0, typed: typed.peek().clone(),
                on_done: move |_| {
                    typed.set(Zeroizing::new(String::new()));
                    notice.set(None);
                    access.set(ReadState::Loading);
                    restore.restart();
                },
                on_expired: move |_| {
                    typed.set(Zeroizing::new(String::new()));
                    account.set(SignedIn::default());
                    catalog.write().clear();
                    notice.set(unanswered.notice());
                    access.set(ReadState::Empty);
                } }
        },
        ReadState::Ready(()) | ReadState::Stale { .. } => rsx! {
            Workspace { client, installation, network, catalog, on_expired: move |_| {
                catalog.write().clear();
                notice.set(Some("Your session has ended. Sign in to continue.".into()));
                // Look once more before asking for a sign-in: a request that was
                // under way while the password changed used the session before it.
                access.set(ReadState::Loading);
                restore.restart();
            } }
        },
    }
}

fn correction(code: ErrorCode) -> &'static str {
    match code {
        ErrorCode::RateLimited => "Too many sign-in attempts. Wait a few minutes and try again.",
        ErrorCode::Unavailable | ErrorCode::Internal => {
            "Could not reach the API. Check the connection and try again."
        }
        ErrorCode::Forbidden => "Sign-in was blocked. Open Studio on the configured API origin.",
        _ => "Could not sign in. Check your handle, password and any required second factor.",
    }
}

#[component]
fn SignIn(
    client: Signal<Client>,
    notice: Option<String>,
    on_success: EventHandler<(String, Zeroizing<String>)>,
) -> Element {
    let mut handle = use_signal(String::new);
    let mut password = use_signal(String::new);
    let mut factor = use_signal(String::new);
    let mut state = use_signal(WriteState::default);
    let mut sequence = use_signal(|| 0u64);
    let pending = matches!(state(), WriteState::Pending { .. });
    let submit = move |event: FormEvent| {
        event.prevent_default();
        if matches!(
            *state.peek(),
            WriteState::Pending { .. } | WriteState::Succeeded
        ) {
            return;
        }
        if handle.peek().trim().is_empty() || password.peek().is_empty() {
            state.set(WriteState::Failed {
                message: "Enter a staff handle and password.".into(),
            });
            return;
        }
        let request_id = sequence() + 1;
        sequence.set(request_id);
        state.set(WriteState::Pending { request_id });
        let code = factor();
        let name = handle().trim().to_owned();
        let typed = Zeroizing::new(password());
        let input = json!({
            "handle": name, "password": typed.as_str(),
            "second_factor": (!code.is_empty()).then_some(code),
        });
        spawn(async move {
            let result = exchange(&client(), "auth.login", input).await;
            if state() != (WriteState::Pending { request_id }) {
                return;
            }
            match result {
                Ok(()) => {
                    state.set(WriteState::Succeeded);
                    on_success.call((name, typed));
                }
                Err(error) => state.set(WriteState::Failed {
                    message: correction(error.code).into(),
                }),
            }
        });
    };
    rsx! {
        main { class: "studio-entry",
            Reveal { class: "studio-form ui-stack",
                header { class: "ui-row",
                    StudioBrand {} Palette {}
                }
                form { id: "sign-in-form", class: "ui-card", method: "post", aria_labelledby: "sign-in", onsubmit: submit,
                    div { class: "ui-row", Tag { label: "Staff access", tone: TagTone::Blue } }
                    h1 { id: "sign-in", "Sign in" }
                    if let Some(message) = notice {
                        p { role: "status", "{message}" }
                    } else { p { "Use your local staff account." } }
                    TextField { id: "handle", label: "Staff handle", autocomplete: "username", required: true,
                        icon: Glyph::Players, autofocus: true, size: ControlSize::Large, value: handle(), disabled: pending,
                        on_edit: move |v| handle.set(v) }
                    TextField { id: "password", label: "Password", kind: TextKind::Password, required: true,
                        icon: Glyph::Lock, size: ControlSize::Large, autocomplete: "current-password", value: password(),
                        disabled: pending, on_edit: move |v| password.set(v) }
                    details { class: "ui-disclosure",
                        summary { "Use a second factor" }
                        TextField { id: "factor", label: "Verification code", autocomplete: "one-time-code",
                            kind: TextKind::Password, value: factor(), disabled: pending, on_edit: move |v| factor.set(v) }
                    }
                    if let WriteState::Failed { message } = state() {
                        Alert { title: "Sign-in failed", body: message, tone: AlertTone::Danger }
                    }
                    Button { label: "Sign in", icon: Glyph::ArrowRight, variant: ButtonVariant::Primary,
                        size: ControlSize::Large, full_width: true,
                        submit: true, pending: pending.then(|| "Signing in".to_string()), on_press: |_| {} }
                    details { class: "ui-disclosure",
                        summary { "I forgot my password" }
                        p { "Ask somebody who runs this network for a new one. If that is you, run "
                            code { "atoll auth reset-password" } " on the machine." }
                        p { "A password from an invitation works for 7 days." }
                    }
                    Divider { decorative: true }
                    aside { class: "studio-setup", aria_labelledby: "setup-heading",
                        h2 { class: "ui-data-heading", id: "setup-heading", "First time here?" }
                        p { "The password was chosen in the terminal when Atoll started for the first time." }
                        p { "If Atoll never asked for one, stop it and run "
                            code { "atoll auth bootstrap" } " where it runs." }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[component]
    fn LoginFixture() -> Element {
        let theme = use_signal(atoll_ui::ThemePreference::default);
        use_context_provider(|| theme);
        let client = use_signal(|| Client::new("http://localhost").unwrap());
        rsx! { SignIn { client, on_success: |_| {} } }
    }

    #[test]
    fn entry_says_where_the_password_comes_from_and_has_a_single_login_form() {
        let html = dioxus::ssr::render_element(rsx! { LoginFixture {} });
        assert_eq!(html.matches("class=\"ui-wordmark\"").count(), 1);
        assert_eq!(html.matches(">Atoll Studio</span>").count(), 1);
        assert!(html.contains("chosen in the terminal when Atoll started for the first time"));
        // The page is open to strangers, so it names no account.
        assert!(!html.contains("value=\"owner\""));
        assert!(html.contains("class=\"ui-reveal studio-form ui-stack\""));
        assert!(html.contains("aria-labelledby=\"sign-in\""));
        assert!(html.contains("data-variant=\"primary\""));
        assert!(
            html.contains(
                "<details class=\"ui-disclosure\"><summary>Use a second factor</summary>"
            )
        );
        assert!(html.contains("autocomplete=\"one-time-code\""));
        assert!(html.contains("aria-labelledby=\"setup-heading\""));
        assert!(html.contains("autocomplete=\"current-password\""));
        assert!(html.contains("type=\"submit\""));
        assert_eq!(html.matches("<form").count(), 1);
        assert!(html.contains("<summary>I forgot my password</summary>"));
        assert!(html.contains("Ask somebody who runs this network for a new one."));
        assert!(html.contains("atoll auth reset-password"));
        assert!(html.contains("atoll auth bootstrap"));
        assert!(!html.contains("account.create"));
        assert_eq!(
            correction(ErrorCode::Unauthorized),
            correction(ErrorCode::NotFound)
        );
    }
}
