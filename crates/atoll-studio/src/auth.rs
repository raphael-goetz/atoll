//! The login and logout exchanges use the same plan and apply protocol as
//! other operations. The browser handles cookie storage, scope and expiration.

use atoll_client::Client;
use atoll_types::{ApiError, ErrorCode, NetworkId, OperationDescriptor};
use atoll_ui::{
    Button, ButtonVariant, ControlSize, EmptyKind, EmptyState, Glyph, IslandMark, ReadState,
    Skeleton, TextField, TextKind, WriteState,
};
use dioxus::prelude::*;
use serde_json::{Value, json};

use crate::{Palette, workspace::Workspace};

// The HttpOnly cookie is shared across tabs. A replacement must also drop
// the other tabs' old principal, sockets, operation reviews and private data.
#[cfg(target_arch = "wasm32")]
pub(super) fn use_session_version() -> u64 {
    use web_sys::wasm_bindgen::{JsCast, closure::Closure};
    let mut version = use_signal(|| 0u64);
    let channel = use_context_provider(|| web_sys::BroadcastChannel::new("atoll.session").ok());
    let callback = use_hook(|| {
        let channel = channel.as_ref()?;
        let listener = Closure::<dyn FnMut()>::new(move || version += 1);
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
    #[cfg(target_arch = "wasm32")]
    if let Some(channel) = consume_context::<Option<web_sys::BroadcastChannel>>() {
        // A notification carries no identity or credential.
        let _ = channel.post_message(&web_sys::wasm_bindgen::JsValue::NULL);
    }
    Ok(())
}

#[component]
pub(super) fn Gate(client: Signal<Client>, network: Option<NetworkId>) -> Element {
    let mut catalog = use_signal(Vec::<OperationDescriptor>::new);
    let mut access = use_signal(ReadState::<()>::default);
    let mut notice = use_signal(|| None::<String>);
    let mut restore = use_future(move || async move {
        match client().discover().await {
            Ok(items) => {
                catalog.set(items);
                access.set(ReadState::Ready(()));
            }
            Err(error) if error.code == ErrorCode::Unauthorized => access.set(ReadState::Empty),
            Err(_) => access.set(ReadState::Failed {
                message: "Check the API connection and retry your session.".into(),
            }),
        }
    });
    match access() {
        ReadState::Loading => rsx! {
            main { class: "studio-entry", aria_busy: "true",
                div { class: "studio-form ui-stack", h1 { "Opening Studio" } Skeleton {} Skeleton {} }
            }
        },
        ReadState::Empty => rsx! {
            SignIn { client, notice: notice(), on_success: move |_| {
                notice.set(Some("Studio couldn’t restore this session. Allow same-origin cookies and sign in again.".into()));
                access.set(ReadState::Loading);
                restore.restart();
            } }
        },
        ReadState::Failed { message } => rsx! {
            main { class: "studio-entry",
                EmptyState { title: "Studio is unavailable", guidance: message, kind: EmptyKind::Unavailable,
                    action: rsx! { Button { label: "Retry", icon: Glyph::Retry, on_press: move |_| {
                        access.set(ReadState::Loading);
                        restore.restart();
                    } } }
                }
            }
        },
        ReadState::Ready(()) | ReadState::Stale { .. } => rsx! {
            Workspace { client, network, catalog, on_expired: move |_| {
                catalog.write().clear();
                notice.set(Some("Your session has ended. Sign in to continue.".into()));
                access.set(ReadState::Empty);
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
fn SignIn(client: Signal<Client>, notice: Option<String>, on_success: EventHandler<()>) -> Element {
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
        let input = json!({
            "handle": handle().trim(), "password": password(),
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
                    on_success.call(());
                }
                Err(error) => state.set(WriteState::Failed {
                    message: correction(error.code).into(),
                }),
            }
        });
    };
    rsx! {
        main { class: "studio-entry",
            div { class: "studio-form ui-stack",
                header { class: "ui-row",
                    IslandMark { size: 36 } strong { "Atoll Studio" } Palette {}
                }
                form { class: "ui-stack", method: "post", onsubmit: submit,
                    h1 { "Sign in" }
                    if let Some(message) = notice {
                        p { role: "status", "{message}" }
                    } else { p { "Use your local staff account." } }
                    TextField { id: "handle", label: "Staff handle", autocomplete: "username", required: true,
                        autofocus: true, size: ControlSize::Large, value: handle(), disabled: pending,
                        on_edit: move |v| handle.set(v) }
                    TextField { id: "password", label: "Password", kind: TextKind::Password, required: true,
                        size: ControlSize::Large, autocomplete: "current-password", value: password(),
                        disabled: pending, on_edit: move |v| password.set(v) }
                    details {
                        summary { "Use a second factor" }
                        TextField { id: "factor", label: "Verification code", autocomplete: "one-time-code",
                            kind: TextKind::Password, value: factor(), disabled: pending, on_edit: move |v| factor.set(v) }
                    }
                    if let WriteState::Failed { message } = state() {
                        p { class: "ui-field-error", role: "alert", "{message}" }
                    }
                    Button { label: "Sign in", variant: ButtonVariant::Primary, size: ControlSize::Large,
                        submit: true, pending: pending.then(|| "Signing in".to_string()), on_press: |_| {} }
                }
                aside { class: "studio-setup",
                    h2 { class: "ui-data-heading", "First time here?" }
                    p { "If there’s no owner yet, stop the API and run "
                        code { "atoll auth bootstrap" }
                        " on the host. Restart the API, then sign in above." }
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
        let theme = use_signal(atoll_ui::Theme::default);
        use_context_provider(|| theme);
        let client = use_signal(|| Client::new("http://localhost").unwrap());
        rsx! { SignIn { client, on_success: |_| {} } }
    }

    #[test]
    fn entry_is_an_offline_setup_hint_and_a_single_login_form() {
        let html = dioxus::ssr::render_element(rsx! { LoginFixture {} });
        assert!(html.contains("atoll auth bootstrap"));
        assert!(html.contains("autocomplete=\"current-password\""));
        assert!(html.contains("type=\"submit\""));
        assert_eq!(html.matches("<form").count(), 1);
        assert!(!html.contains("account.create"));
        assert_eq!(
            correction(ErrorCode::Unauthorized),
            correction(ErrorCode::NotFound)
        );
    }
}
