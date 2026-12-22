//! The provider form: turn Tern on, test it and turn it off.
//!
//! Only sessions whose role carries `assistant.manage` see the form; the
//! catalog lists `assistant.configure` for exactly those. The API key is
//! write-only: it lives in one signal until Save sends it, is cleared before
//! the request leaves, and nothing reads it back. The page only knows
//! whether a key is saved.

use atoll_types::{NetworkId, OperationDescriptor};
use atoll_ui::{
    ASSISTANT_NAME, Alert, AlertTone, Button, ButtonVariant, Card, Choice, Destination, EmptyKind,
    EmptyState, Glyph, Select, Spinner, TextField, TextKind,
};
use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{Route, instances::read, workspace::Session};

pub(crate) const CONFIGURE: &str = "assistant.configure";
const STATUS: &str = "assistant.status";
const TEST: &str = "assistant.test";

/// May this session open the provider form?
pub(crate) fn can_manage(catalog: &[OperationDescriptor]) -> bool {
    catalog.iter().any(|op| op.name == CONFIGURE)
}

/// The route of the provider form.
pub(crate) fn route(network: Option<NetworkId>) -> Route {
    Route::TernSettings {
        network: network.map(|id| id.to_string()),
    }
}

/// Add the settings destination for sessions that may manage Tern.
pub(crate) fn navigation(
    network: Option<NetworkId>,
    catalog: &[OperationDescriptor],
    links: &mut Vec<Destination>,
) {
    if network.is_some() && can_manage(catalog) {
        links.push(Destination {
            name: format!("{ASSISTANT_NAME} settings"),
            href: route(network).to_string(),
            icon: Glyph::Assistant,
            count: None,
        });
    }
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub(crate) struct Provider {
    kind: String,
    endpoint: String,
    model: String,
}

/// The parts of `assistant.status` the form needs. It never holds a key.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub(crate) struct Status {
    provider: Option<Provider>,
    key_configured: bool,
    #[serde(default)]
    pricing: Value,
    #[serde(default)]
    limits: Value,
}

/// What Save does with the key.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum KeyAction {
    /// Keep the saved key, if any.
    #[default]
    Keep,
    /// Send the newly typed key.
    Replace,
    /// Drop the saved key.
    Remove,
}

/// The editable fields. `key` is the only secret and is never prefilled.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Form {
    pub(crate) kind: String,
    pub(crate) endpoint: String,
    pub(crate) model: String,
    pub(crate) key: String,
    pub(crate) key_action: KeyAction,
    pub(crate) token_budget: String,
    pub(crate) cost_budget: String,
}

impl Form {
    pub(crate) fn from_status(status: &Status) -> Self {
        let provider = status.provider.clone().unwrap_or_else(|| Provider {
            kind: "local".into(),
            endpoint: "http://127.0.0.1:11434/v1".into(),
            model: String::new(),
        });
        let micros = status.limits["cost_budget_micros"].as_u64().unwrap_or(0);
        Self {
            kind: provider.kind,
            endpoint: provider.endpoint,
            model: provider.model,
            key: String::new(),
            key_action: KeyAction::Keep,
            token_budget: status.limits["token_budget"]
                .as_u64()
                .unwrap_or(200_000)
                .to_string(),
            cost_budget: format!("{:.2}", micros as f64 / 1_000_000.0),
        }
    }

    /// The `assistant.configure` input, or a message for the person.
    pub(crate) fn input(&self, status: &Status) -> Result<Value, String> {
        let token_budget: u64 = self
            .token_budget
            .trim()
            .parse()
            .map_err(|_| "Enter the token budget as a whole number.".to_owned())?;
        let cost: f64 = self
            .cost_budget
            .trim()
            .parse()
            .ok()
            .filter(|c: &f64| c.is_finite() && *c >= 0.0)
            .ok_or_else(|| "Enter the cost budget as a number, such as 5.00.".to_owned())?;
        if self.endpoint.trim().is_empty() || self.model.trim().is_empty() {
            return Err("Enter the base address and the model name.".into());
        }
        let mut limits = if status.limits.is_object() {
            status.limits.clone()
        } else {
            json!({"max_completion_tokens":2048,"max_prompt_bytes":32768,"cost_budget_micros":0,
                "max_rounds":12,"max_repairs":2})
        };
        limits["token_budget"] = json!(token_budget);
        limits["cost_budget_micros"] = json!((cost * 1_000_000.0).round() as u64);
        let mut input = json!({
            "provider": {"kind": self.kind, "endpoint": self.endpoint.trim(), "model": self.model.trim()},
            "limits": limits,
        });
        if status.pricing.is_object() {
            input["pricing"] = status.pricing.clone();
        }
        let remote = self.kind == "remote";
        match self.key_action {
            KeyAction::Replace if remote && !self.key.is_empty() => {
                input["api_key"] = json!(self.key);
            }
            KeyAction::Replace if remote => {
                return Err("Enter the new API key, or keep the saved one.".into());
            }
            KeyAction::Keep if remote && status.key_configured => {
                input["keep_key"] = json!(true);
            }
            KeyAction::Keep | KeyAction::Remove if remote => {
                return Err("An OpenAI-compatible endpoint needs an API key. Enter one, or choose a local endpoint.".into());
            }
            // A local endpoint takes no key; saving drops a stored one.
            _ => {}
        }
        Ok(input)
    }
}

const KINDS: [(&str, &str); 2] = [
    ("local", "Local endpoint"),
    ("remote", "OpenAI-compatible endpoint"),
];

/// Studio route component.
#[component]
pub(crate) fn TernSettings(network: Option<String>) -> Element {
    let session = use_context::<Session>();
    if session.network.is_none() {
        return rsx! {
            EmptyState { title: "Choose a network", kind: EmptyKind::FirstUse,
                guidance: "Select a network to set up {ASSISTANT_NAME}." }
        };
    }
    if !can_manage(&session.catalog.read()) {
        return rsx! {
            EmptyState { title: "{ASSISTANT_NAME} settings", kind: EmptyKind::MissingAccess,
                guidance: "Ask an admin of this network to set up {ASSISTANT_NAME}." }
        };
    }
    let client = session.client;
    let mut generation = use_signal(|| 0u64);
    let status = use_resource(move || async move {
        let _ = generation();
        read::<Status>(&client(), STATUS, &json!({})).await
    });
    let current = status.read().clone();
    match current {
        None => rsx! { Spinner { label: "Loading {ASSISTANT_NAME} settings" } },
        Some(Err(error)) => rsx! {
            Alert { title: "{ASSISTANT_NAME} settings unavailable", tone: AlertTone::Warning, body: error.message }
        },
        Some(Ok(status)) => rsx! {
            ProviderForm { key: "{generation}", status, on_saved: move |_| generation += 1 }
        },
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Notice {
    Saved(String),
    Tested { ok: bool, message: String },
    Failed(String),
}

#[component]
fn ProviderForm(status: Status, on_saved: EventHandler<()>) -> Element {
    let session = use_context::<Session>();
    let client = session.client;
    let mut form = use_signal({
        let status = status.clone();
        move || Form::from_status(&status)
    });
    let mut busy = use_signal(|| false);
    let mut notice = use_signal(|| None::<Notice>);
    let mut configure = move |input: Value, done: &'static str| {
        busy.set(true);
        notice.set(None);
        spawn(async move {
            let c = client();
            let result = async {
                let plan = c.plan(CONFIGURE, &input).await?;
                c.confirm(&plan.digest)
                    .apply::<Value>(CONFIGURE, &input, plan.plan_id, None)
                    .await
            }
            .await;
            drop(input);
            busy.set(false);
            match result {
                Ok(_) => {
                    notice.set(Some(Notice::Saved(done.into())));
                    on_saved.call(());
                }
                Err(e) => notice.set(Some(Notice::Failed(e.message))),
            }
        });
    };
    let save = {
        let status = status.clone();
        move |_| {
            if busy() {
                return;
            }
            let built = form.read().input(&status);
            // The key leaves the page state before the request is sent.
            form.write().key.clear();
            match built {
                Ok(input) => configure(input, "Saved."),
                Err(message) => notice.set(Some(Notice::Failed(message))),
            }
        }
    };
    let test = move |_| {
        if busy() {
            return;
        }
        busy.set(true);
        notice.set(None);
        spawn(async move {
            let result = read::<Value>(&client(), TEST, &json!({})).await;
            busy.set(false);
            notice.set(Some(match result {
                Ok(answer) => Notice::Tested {
                    ok: answer["outcome"] == "ok",
                    message: answer["message"].as_str().unwrap_or_default().to_owned(),
                },
                Err(e) => Notice::Failed(e.message),
            }));
        });
    };
    let turn_off = move |_| {
        if !busy() {
            form.write().key.clear();
            configure(json!({"provider": null}), "Turned off.");
        }
    };
    let f = form();
    let remote = f.kind == "remote";
    let configured = status.provider.is_some();
    let saved_key = status.key_configured;
    let typing_key = remote && (!saved_key || f.key_action == KeyAction::Replace);
    let kinds: Vec<Choice> = KINDS.iter().map(|(id, l)| Choice::new(*id, *l)).collect();
    rsx! {
        div { class: "ui-stack studio-tern-settings",
            Card { title: "{ASSISTANT_NAME} provider",
                p { class: "ui-caption",
                    if configured {
                        "{ASSISTANT_NAME} is on for this network. Changes apply to the next turn."
                    } else {
                        "{ASSISTANT_NAME} is off for this network. Choose where the model runs and save to turn it on."
                    }
                }
                Select { id: "tern-settings-kind", label: "Provider", value: f.kind.clone(), options: kinds,
                    on_select: move |kind| form.write().kind = kind }
                TextField { id: "tern-settings-endpoint", label: "Base address", value: f.endpoint.clone(),
                    required: true, autocomplete: "off".to_string(),
                    hint: "The address before /chat/completions, such as http://127.0.0.1:11434/v1.".to_string(),
                    on_edit: move |v| form.write().endpoint = v }
                TextField { id: "tern-settings-model", label: "Model name", value: f.model.clone(), required: true,
                    autocomplete: "off".to_string(), on_edit: move |v| form.write().model = v }
                if remote {
                    div { class: "ui-stack", role: "group", aria_label: "API key",
                        if saved_key {
                            p { id: "tern-settings-key-saved", class: "ui-caption", "A key is saved." }
                            div { class: "ui-row",
                                Button { id: "tern-settings-key-replace", label: "Replace key", variant: ButtonVariant::Secondary,
                                    on_press: move |_| form.write().key_action = KeyAction::Replace }
                                Button { id: "tern-settings-key-remove", label: "Remove key", variant: ButtonVariant::Ghost,
                                    on_press: move |_| { let mut f = form.write(); f.key_action = KeyAction::Remove; f.key.clear(); } }
                            }
                            if f.key_action == KeyAction::Remove {
                                p { class: "ui-caption", role: "note", "The key is removed when you save. An OpenAI-compatible endpoint needs a new key; a local endpoint needs none." }
                            }
                        }
                        if typing_key {
                            TextField { id: "tern-settings-key", label: "API key", kind: TextKind::Password,
                                value: f.key.clone(), autocomplete: "off".to_string(),
                                hint: "Stored sealed on this node. It is never shown again.".to_string(),
                                on_edit: move |v| form.write().key = v }
                        }
                    }
                    TextField { id: "tern-settings-cost", label: "Cost budget", kind: TextKind::Number,
                        value: f.cost_budget.clone(),
                        hint: "Total spending allowed. Zero keeps paid requests off.".to_string(),
                        on_edit: move |v| form.write().cost_budget = v }
                }
                TextField { id: "tern-settings-tokens", label: "Token budget", kind: TextKind::Number,
                    value: f.token_budget.clone(), unit: "tokens".to_string(),
                    on_edit: move |v| form.write().token_budget = v }
                div { class: "ui-row",
                    Button { id: "tern-settings-save", label: "Save", variant: ButtonVariant::Primary, on_press: save,
                        pending: busy().then(|| "Saving".to_string()) }
                    if configured {
                        Button { id: "tern-settings-test", label: "Test connection", variant: ButtonVariant::Secondary,
                            on_press: test, disabled: busy() }
                        Button { id: "tern-settings-off", label: "Turn off", variant: ButtonVariant::Destructive,
                            on_press: turn_off, disabled: busy() }
                    }
                }
                if !configured {
                    p { class: "ui-caption", "Save first, then test the connection." }
                }
            }
            match notice() {
                Some(Notice::Saved(text)) => rsx! { Alert { title: text, tone: AlertTone::Success, body: "" } },
                Some(Notice::Tested { ok: true, message }) => rsx! {
                    Alert { title: "Connection works", tone: AlertTone::Success, body: message }
                },
                Some(Notice::Tested { ok: false, message }) => rsx! {
                    Alert { title: "Connection failed", tone: AlertTone::Warning, body: message }
                },
                Some(Notice::Failed(message)) => rsx! {
                    Alert { title: "Not saved", tone: AlertTone::Danger, body: message }
                },
                None => rsx! {},
            }
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    fn status(key: bool) -> Status {
        Status {
            provider: Some(Provider {
                kind: "remote".into(),
                endpoint: "https://api.example.com/v1".into(),
                model: "m".into(),
            }),
            key_configured: key,
            pricing: json!({"prompt_micros_per_1k":1,"completion_micros_per_1k":2}),
            limits: json!({"max_completion_tokens":2048,"max_prompt_bytes":32768,"token_budget":200000,
                "cost_budget_micros":5000000,"max_rounds":12,"max_repairs":2}),
        }
    }

    #[test]
    fn the_form_sends_the_key_only_when_replacing_it() {
        let saved = status(true);
        let mut form = Form::from_status(&saved);
        assert_eq!(form.cost_budget, "5.00");
        assert!(form.key.is_empty());
        let kept = form.input(&saved).unwrap();
        assert_eq!(kept["keep_key"], true);
        assert!(kept.get("api_key").is_none());
        form.key_action = KeyAction::Replace;
        assert!(form.input(&saved).is_err());
        form.key = "sk-new".into();
        let replaced = form.input(&saved).unwrap();
        assert_eq!(replaced["api_key"], "sk-new");
        assert!(replaced.get("keep_key").is_none());
        form.token_budget = "1000".into();
        form.cost_budget = "0.5".into();
        let limits = &form.input(&saved).unwrap()["limits"];
        assert_eq!(limits["token_budget"], 1000);
        assert_eq!(limits["cost_budget_micros"], 500_000);
        form.key_action = KeyAction::Remove;
        let error = form.input(&saved).unwrap_err();
        assert!(!error.contains("sk-new"));
        form.kind = "local".into();
        let local = form.input(&saved).unwrap();
        assert!(local.get("api_key").is_none() && local.get("keep_key").is_none());
        form.token_budget = "lots".into();
        assert!(form.input(&saved).is_err());
    }

    #[test]
    fn a_new_network_starts_from_a_local_endpoint() {
        let form = Form::from_status(&Status::default());
        assert_eq!(form.kind, "local");
        assert_eq!(form.token_budget, "200000");
        let input = Form {
            model: "llama".into(),
            ..form
        }
        .input(&Status::default())
        .unwrap();
        assert_eq!(input["provider"]["kind"], "local");
        assert_eq!(input["limits"]["max_rounds"], 12);
    }
}
