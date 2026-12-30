//! The provider form: turn Tern on, test it and turn it off.
//!
//! Only sessions whose role carries `assistant.manage` see the form; the
//! catalog lists `assistant.configure` for exactly those. The API key is
//! write-only: it lives in one signal until Save sends it, is cleared before
//! the request leaves, and nothing reads it back. Until the person confirms
//! the reviewed change, the request itself waits in memory and is never
//! rendered. The page only knows whether a key is saved.

use atoll_types::{NetworkId, OperationDescriptor, Plan};
use atoll_ui::{
    ASSISTANT_NAME, Alert, AlertTone, Button, ButtonVariant, Checkbox, Choice, Destination,
    EmptyKind, EmptyState, Glyph, Select, Spinner, TextField, TextKind,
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
    if network.is_some()
        && (can_manage(catalog)
            || catalog
                .iter()
                .any(|op| op.name == "moderation.assist.configure"))
    {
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
    share_library: bool,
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
#[derive(Clone, Default, PartialEq)]
pub(crate) struct Form {
    pub(crate) kind: String,
    pub(crate) endpoint: String,
    pub(crate) model: String,
    pub(crate) key: String,
    pub(crate) key_action: KeyAction,
    /// Name library files to a remote provider.
    pub(crate) share_library: bool,
    pub(crate) token_budget: String,
    pub(crate) cost_budget: String,
    /// Prices per million tokens, in the currency of the cost budget.
    pub(crate) prompt_price: String,
    pub(crate) completion_price: String,
}

/// Costs are stored in millionths.
const COST_SCALE: f64 = 1_000_000.0;
/// Prices are typed per million tokens and stored in millionths per 1,000.
const PRICE_SCALE: f64 = 1000.0;

/// A stored whole number in the unit the person types. Exact, so saving an
/// untouched field stores the same number again.
fn amount_text(stored: &Value, scale: f64) -> String {
    (stored.as_u64().unwrap_or(0) as f64 / scale).to_string()
}

/// An amount typed by the person, scaled to the stored whole number.
fn amount(text: &str, scale: f64, what: &str) -> Result<u64, String> {
    text.trim()
        .parse()
        .ok()
        .filter(|value: &f64| value.is_finite() && *value >= 0.0)
        .map(|value| (value * scale).round() as u64)
        .ok_or_else(|| format!("Enter the {what} as a number, such as 5.00."))
}

/// Scheme, host and port of an address, without the default port.
fn origin(address: &str) -> String {
    let address = address.trim().to_ascii_lowercase();
    let Some((scheme, rest)) = address.split_once("://") else {
        return address;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let default = match scheme {
        "https" => ":443",
        "http" => ":80",
        _ => "",
    };
    let host = authority.strip_suffix(default).unwrap_or(authority);
    format!("{scheme}://{host}")
}

impl Form {
    /// Does the saved key belong to another scheme, host or port than the
    /// typed address? The operation refuses to keep it then.
    fn key_moved(&self, status: &Status) -> bool {
        status.key_configured
            && status
                .provider
                .as_ref()
                .is_some_and(|saved| origin(&saved.endpoint) != origin(&self.endpoint))
    }

    /// Whether the page asks for a key.
    fn needs_key(&self, status: &Status) -> bool {
        self.kind == "remote"
            && (!status.key_configured
                || self.key_action == KeyAction::Replace
                || self.key_moved(status))
    }

    pub(crate) fn from_status(status: &Status) -> Self {
        let provider = status.provider.clone().unwrap_or_else(|| Provider {
            kind: "local".into(),
            endpoint: "http://127.0.0.1:11434/v1".into(),
            model: String::new(),
        });
        Self {
            kind: provider.kind,
            endpoint: provider.endpoint,
            model: provider.model,
            key: String::new(),
            key_action: KeyAction::Keep,
            share_library: status.share_library,
            token_budget: status.limits["token_budget"]
                .as_u64()
                .unwrap_or(200_000)
                .to_string(),
            cost_budget: amount_text(&status.limits["cost_budget_micros"], COST_SCALE),
            prompt_price: amount_text(&status.pricing["prompt_micros_per_1k"], PRICE_SCALE),
            completion_price: amount_text(&status.pricing["completion_micros_per_1k"], PRICE_SCALE),
        }
    }

    /// The `assistant.configure` input, or a message for the person.
    pub(crate) fn input(&self, status: &Status) -> Result<Value, String> {
        let token_budget: u64 = self
            .token_budget
            .trim()
            .parse()
            .map_err(|_| "Enter the token budget as a whole number.".to_owned())?;
        let cost = amount(&self.cost_budget, COST_SCALE, "cost budget")?;
        let prompt = amount(&self.prompt_price, PRICE_SCALE, "price for prompt tokens")?;
        let completion = amount(
            &self.completion_price,
            PRICE_SCALE,
            "price for answer tokens",
        )?;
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
        limits["cost_budget_micros"] = json!(cost);
        let mut input = json!({
            "provider": {"kind": self.kind, "endpoint": self.endpoint.trim(), "model": self.model.trim()},
            "limits": limits,
            "pricing": {"prompt_micros_per_1k": prompt, "completion_micros_per_1k": completion},
        });
        let remote = self.kind == "remote";
        if remote {
            input["share_library"] = json!(self.share_library);
        }
        let moved = self.key_moved(status);
        if remote && moved && self.key.is_empty() {
            return Err("Enter the key for the new address.".into());
        }
        // The first key, and the key of a new address, are typed without
        // pressing Replace.
        let action = match self.key_action {
            _ if moved && !self.key.is_empty() => KeyAction::Replace,
            KeyAction::Keep if !status.key_configured && !self.key.is_empty() => KeyAction::Replace,
            action => action,
        };
        match action {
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
    use crate::integrations::settings::{Layout, Section};
    rsx! { Layout { section:Section::Tern, SettingsContent {} } }
}

#[component]
fn SettingsContent() -> Element {
    let session = use_context::<Session>();
    if session.network.is_none() {
        return rsx! {
            EmptyState { title: "Choose a network", kind: EmptyKind::FirstUse,
                guidance: "Select a network to set up {ASSISTANT_NAME}." }
        };
    }
    if !can_manage(&session.catalog.read()) {
        if session
            .catalog
            .read()
            .iter()
            .any(|op| op.name == "moderation.assist.configure")
        {
            return rsx! { super::moderation::Helper {provider:None} };
        }
        return rsx! {
            EmptyState { title: "{ASSISTANT_NAME} settings", kind: EmptyKind::MissingAccess,
                guidance: "Ask an admin of this network to set up {ASSISTANT_NAME}." }
        };
    }
    let client = session.client;
    let mut generation = use_signal(|| 0u64);
    // The notice outlives the form, which starts over after every change.
    let notice = use_signal(|| None::<Notice>);
    let (mut status, since) = crate::integrations::settings::kept::use_kept(move || async move {
        let generation = generation();
        read::<Status>(&client(), STATUS, &json!({}))
            .await
            .map(|status| (generation, status))
    });
    let current = status.read().clone();
    match current {
        None => rsx! { Spinner { label: "Loading {ASSISTANT_NAME} settings" } },
        Some(Err(error)) => rsx! {
            Alert { title: "{ASSISTANT_NAME} settings unavailable", tone: AlertTone::Warning, body: error.message }
            Button { label: "Try again", on_press: move |_| generation += 1 }
        },
        // The key belongs to the loaded status, not to the reload in flight:
        // a form keyed by the latter would start from the old status.
        Some(Ok((loaded, settings))) => rsx! {
            crate::integrations::settings::kept::RefreshNotice { since }
            if since().is_some() {Button {label:"Try again",on_press:move |_|status.restart()}}
            for loaded in [loaded] {
                ProviderForm { key: "{loaded}", status: settings.clone(), notice, on_saved: move |_| generation += 1 }
                super::moderation::Helper { provider: settings.provider.as_ref().map(|p| p.kind.clone()) }
            }
        },
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Notice {
    Saved(String),
    Tested { ok: bool, message: String },
    NotTested(String),
    Failed(String),
}

/// A planned change that waits for the person. `input` may hold a typed key,
/// so this type has no debug output. Only render the server's public impact.
#[derive(Clone)]
struct Review {
    input: Value,
    plan: Plan,
    done: &'static str,
}

#[component]
fn ProviderForm(
    status: Status,
    notice: Signal<Option<Notice>>,
    on_saved: EventHandler<()>,
) -> Element {
    let session = use_context::<Session>();
    let feedback = try_consume_context::<crate::actions::Feedback>();
    let client = session.client;
    let mut form = use_signal({
        let status = status.clone();
        move || Form::from_status(&status)
    });
    let mut busy = use_signal(|| false);
    let mut notice = notice;
    let mut review = use_signal(|| None::<Review>);
    // Nothing is applied before its effects were shown.
    let mut configure = move |input: Value, done: &'static str| {
        if !session.connected() || *busy.peek() || review.peek().is_some() {
            return;
        }
        busy.set(true);
        notice.set(None);
        spawn(async move {
            let result = client().plan(CONFIGURE, &input).await;
            busy.set(false);
            match result {
                Ok(plan) => review.set(Some(Review { input, plan, done })),
                Err(e) => notice.set(Some(Notice::Failed(e.message))),
            }
        });
    };
    let confirm = move |approved: Plan| {
        if busy() || !session.connected() {
            return;
        }
        let Some(Review { input, plan, done }) = review() else {
            return;
        };
        if plan.plan_id != approved.plan_id || plan.digest != approved.digest {
            return;
        }
        busy.set(true);
        notice.set(None);
        spawn(async move {
            let result = client()
                .confirm(&approved.digest)
                .apply::<Value>(CONFIGURE, &input, approved.plan_id, None)
                .await;
            drop(input);
            busy.set(false);
            match result {
                Ok(_) => {
                    review.set(None);
                    if let Some(feedback) = feedback {
                        feedback.saved(done, route(session.network));
                    }
                    notice.set(Some(Notice::Saved(done.into())));
                    on_saved.call(());
                }
                Err(e) => {
                    if !e.retryable || e.code == atoll_types::ErrorCode::Conflict {
                        review.set(None);
                    }
                    notice.set(Some(Notice::Failed(e.message)));
                }
            }
        });
    };
    let save = {
        let status = status.clone();
        move |_| {
            if busy() || review.read().is_some() {
                return;
            }
            let built = form.read().input(&status);
            match built {
                Ok(input) => {
                    // The key leaves the page state before the request is sent.
                    form.write().key.clear();
                    configure(input, "Saved.");
                }
                // Nothing was sent, so the person can correct the form.
                Err(message) => notice.set(Some(Notice::Failed(message))),
            }
        }
    };
    let test = move |_| {
        if busy() || review.read().is_some() {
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
                Err(e) => Notice::NotTested(e.message),
            }));
        });
    };
    let turn_off = move |_| {
        if !busy() && review.read().is_none() {
            form.write().key.clear();
            configure(json!({"provider": null}), "Turned off.");
        }
    };
    let reviewing = review.read().is_some();
    let f = form();
    let changed = f != Form::from_status(&status);
    let locked = busy() || reviewing || !session.connected();
    let remote = f.kind == "remote";
    let configured = status.provider.is_some();
    let mut setup = use_signal(|| configured);
    let saved_key = status.key_configured;
    let moved = f.key_moved(&status);
    let typing_key = f.needs_key(&status);
    let address_hint = if remote {
        "Enter the provider’s address up to /chat/completions, excluding that last part."
    } else {
        "Only an installation owner can save a private or loopback address."
    };
    let kinds: Vec<Choice> = KINDS.iter().map(|(id, l)| Choice::new(*id, *l)).collect();
    rsx! {
        div { class: "ui-stack studio-tern-settings",
            if !setup() {
                p { "Tern answers questions about your network and drafts changes for you to review." }
                Button { id:"tern-settings-start", label:"Turn Tern on", variant:ButtonVariant::Game,
                    disabled:locked, on_press:move |_|setup.set(true) }
            } else {
              fieldset { class: "ui-stack settings-fields", aria_label:"Tern settings", disabled: busy() || reviewing,
                Select { id: "tern-settings-kind", label: "Provider", value: f.kind.clone(), options: kinds,
                    on_select: move |kind| form.write().kind = kind }
                TextField { id: "tern-settings-endpoint", label: "Base address", value: f.endpoint.clone(),
                    required: true, autocomplete: "off".to_string(),
                    hint: address_hint.to_string(),
                    on_edit: move |v| form.write().endpoint = v }
                TextField { id: "tern-settings-model", label: "Model name", value: f.model.clone(), required: true,
                    autocomplete: "off".to_string(), on_edit: move |v| form.write().model = v }
                if remote {
                    div { class: "ui-stack", role: "group", aria_label: "API key",
                        if saved_key {
                            p { id: "tern-settings-key-saved", class: "ui-caption",
                                if moved {
                                    "The saved key belongs to the old address and is not sent to another one. Enter the key for the new address."
                                } else {
                                    "A key is saved."
                                }
                            }
                            div { class: "ui-row",
                                Button { id: "tern-settings-key-replace", label: "Replace key", variant: ButtonVariant::Secondary,
                                    on_press: move |_| form.write().key_action = KeyAction::Replace }
                                Button { id: "tern-settings-key-remove", label: "Remove key", variant: ButtonVariant::Ghost,
                                    on_press: move |_| { let mut f = form.write(); f.key_action = KeyAction::Remove; f.key.clear(); } }
                            }
                            if f.key_action == KeyAction::Remove {
                                p { class: "ui-caption", role: "note", "Saving removes the key. To continue, choose a local provider or enter a new key." }
                            }
                        }
                        if typing_key {
                            TextField { id: "tern-settings-key", label: "API key", kind: TextKind::Password,
                                value: f.key.clone(), autocomplete: "off".to_string(),
                                hint: "Atoll encrypts the key and never shows it again.".to_string(),
                                on_edit: move |v| form.write().key = v }
                        }
                    }
                } else if saved_key {
                    p { id: "tern-settings-key-dropped", class: "ui-caption", role: "note",
                        "A local endpoint takes no key. Saving removes the saved key." }
                }
                atoll_ui::page::Details { label:if remote {"Budget and sharing"} else {"Token budget"},
                  div { class:"ui-stack",
                   if remote {
                    Checkbox { id: "tern-settings-library", label: "Send names of library files", checked: f.share_library,
                        hint: "Lets drafts use your models. Sends names, hashes and kinds of up to 40 files of the asset library to this provider, never their contents, and the name of the model entry of a mob draft. The IDs of the items you choose as drops are sent either way.".to_string(),
                        on_toggle: move |on| form.write().share_library = on }
                    TextField { id: "tern-settings-cost", label: "Cost budget", kind: TextKind::Number,
                        value: f.cost_budget.clone(),
                        hint: "Tern checks estimated costs before each request. Provider charges can exceed this budget. Zero blocks remote requests.".to_string(),
                        on_edit: move |v| form.write().cost_budget = v }
                    TextField { id: "tern-settings-prompt-price", label: "Price per million prompt tokens", kind: TextKind::Number,
                        value: f.prompt_price.clone(),
                        hint: "From the provider's price list, in the currency of the cost budget. While both prices are zero, only the token budget limits use.".to_string(),
                        on_edit: move |v| form.write().prompt_price = v }
                    TextField { id: "tern-settings-completion-price", label: "Price per million answer tokens", kind: TextKind::Number,
                        value: f.completion_price.clone(),
                        on_edit: move |v| form.write().completion_price = v }
                   }
                TextField { id: "tern-settings-tokens", label: "Token budget", kind: TextKind::Number,
                    value: f.token_budget.clone(), unit: "tokens".to_string(),
                    hint: "Tern and the moderation helper share this budget. Actual token counts can exceed the estimate.".to_string(),
                    on_edit: move |v| form.write().token_budget = v }
                  }
                }
                if changed || reviewing { p { role: "status", "You have unsaved changes." } }
                div { class: "ui-row",
                    if changed || !configured {
                        Button { id: "tern-settings-save", label: "Save", variant: if changed {ButtonVariant::Game} else {ButtonVariant::Secondary}, on_press: save, disabled: locked || !changed }
                    }
                    if configured {
                        if session.catalog.read().iter().any(|op| op.name == TEST) {
                            Button { id: "tern-settings-test", label: "Try it", variant: ButtonVariant::Secondary,
                                on_press: test, disabled: locked || changed }
                        }
                        Button { id: "tern-settings-off", label: "Turn off", variant: ButtonVariant::Destructive,
                            on_press: turn_off, disabled: locked }
                    } else {
                        Button { label:"Cancel", disabled: locked, on_press:move |_| {
                            form.set(Form::from_status(&status));
                            notice.set(None);
                            setup.set(false);
                        } }
                    }
                }
                if busy() { p { role: "status", "Waiting for Atoll…" } }
                if configured && changed { p { class:"ui-caption", "Changes apply to the next turn. Save to test the connection." } }
              }
            }
            if let Some(item) = review.read().as_ref() {
                {
                    let disabling = item.input["provider"].is_null();
                    let mut scope = session.scope();
                    scope.target = ASSISTANT_NAME.into();
                    let lines = vec![if disabling {
                        "Turn off Tern and remove any saved key.".to_owned()
                    } else {
                        format!("Use {} for new requests with a budget of {} tokens.", f.model, f.token_budget)
                    }];
                    rsx! {
                        if let Some(Notice::Failed(message)) = notice() {
                            crate::console::RetryReview {
                                message, on_review: move |_| notice.set(None), on_cancel: move |_| review.set(None) }
                        } else {
                            crate::confirm::Confirm {
                                plan: item.plan.clone(), scope, sentences: lines,
                                action: if disabling { "Turn off Tern" } else { "Save Tern settings" },
                                destructive: disabling, pending: busy().then(|| "Saving".to_string()),
                                connected: session.connected(), on_confirm: confirm, on_cancel: move |_| review.set(None),
                            }
                        }
                    }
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
                Some(Notice::NotTested(message)) => rsx! {
                    Alert { title: "Not tested", tone: AlertTone::Warning, body: message }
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
            share_library: false,
            pricing: json!({"prompt_micros_per_1k":1,"completion_micros_per_1k":2}),
            limits: json!({"max_completion_tokens":2048,"max_prompt_bytes":32768,"token_budget":200000,
                "cost_budget_micros":5000000,"max_rounds":12,"max_repairs":2}),
        }
    }

    #[test]
    fn the_form_sends_the_key_only_when_replacing_it() {
        let saved = status(true);
        let mut form = Form::from_status(&saved);
        assert_eq!(form.cost_budget, "5");
        assert_eq!(form.prompt_price, "0.001");
        assert!(form.key.is_empty());
        let kept = form.input(&saved).unwrap();
        assert_eq!(kept["keep_key"], true);
        assert!(kept.get("api_key").is_none());
        // Naming library files is a choice the person makes.
        assert_eq!(kept["share_library"], false);
        form.share_library = true;
        assert_eq!(form.input(&saved).unwrap()["share_library"], true);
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
        // An untouched price is sent back exactly as stored.
        assert_eq!(kept["pricing"], saved.pricing);
        form.prompt_price = "2.50".into();
        form.completion_price = "10".into();
        let pricing = &form.input(&saved).unwrap()["pricing"];
        assert_eq!(pricing["prompt_micros_per_1k"], 2500);
        assert_eq!(pricing["completion_micros_per_1k"], 10_000);
        form.prompt_price = "-1".into();
        assert!(form.input(&saved).is_err());
        form.prompt_price = "0".into();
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
    fn the_first_key_needs_no_replace_step() {
        let fresh = status(false);
        let mut form = Form::from_status(&fresh);
        assert!(form.input(&fresh).is_err(), "a remote provider needs a key");
        form.key = "sk-first".into();
        assert_eq!(form.input(&fresh).unwrap()["api_key"], "sk-first");
    }

    #[test]
    fn a_changed_address_asks_for_its_own_key() {
        let saved = status(true);
        let mut form = Form::from_status(&saved);
        // Another path or the spelled-out default port is the same address.
        for same in [
            "https://api.example.com/v2",
            "https://API.example.com:443/v1",
        ] {
            form.endpoint = same.into();
            assert!(!form.needs_key(&saved), "{same}");
            assert_eq!(form.input(&saved).unwrap()["keep_key"], true, "{same}");
        }
        for other in [
            "https://other.example.com/v1",
            "https://api.example.com:8443/v1",
            "http://api.example.com/v1",
            "https://api.example.com.other.test/v1",
        ] {
            form.endpoint = other.into();
            form.key.clear();
            assert!(form.needs_key(&saved), "{other}");
            let error = form.input(&saved).unwrap_err();
            assert_eq!(error, "Enter the key for the new address.");
            form.key = "sk-SYNTHETIC-other".into();
            let input = form.input(&saved).unwrap();
            assert_eq!(input["api_key"], "sk-SYNTHETIC-other");
            assert!(input.get("keep_key").is_none());
        }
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
