//! Integration settings of one network: where moderation notifications go,
//! which deliveries failed, and the Discord application that links players.
//!
//! Nothing here is secret. Reads show only scheme and host of a webhook, and
//! the application's public key is public.

#[path = "settings/mod.rs"]
pub(crate) mod settings;
use atoll_types::{NetworkId, OperationDescriptor, Timestamp};
use atoll_ui::{
    Alert, AlertTone, Button, ButtonVariant, Card, CodeBlock, DataTable, Destination, EmptyKind,
    EmptyState, Glyph, ReadState, Spinner, Status, TableCell, TableColumn, TableIntent, TableRow,
    TextField,
};
use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    Route,
    instances::{ChangeDialog, Proposal, failure, read},
    workspace::Session,
};

const LIST: &str = "webhook.list";
const HISTORY: &str = "webhook.history";
const GET: &str = "discord.get";
const CONFIGURE: &str = "discord.configure";
/// Destinations whose failures are read, and failures read of each.
const FAILING: usize = 10;
const RECENT: usize = 3;

fn offers(catalog: &[OperationDescriptor], name: &str) -> bool {
    catalog.iter().any(|op| op.name == name)
}

/// The route of this page.
pub(crate) fn route(network: Option<NetworkId>) -> Route {
    Route::IntegrationSettings {
        network: network.map(|id| id.to_string()),
    }
}

/// Add the page for sessions that may read webhooks or set up Discord.
pub(crate) fn navigation(
    network: Option<NetworkId>,
    catalog: &[OperationDescriptor],
    links: &mut Vec<Destination>,
) {
    if network.is_some() && (offers(catalog, LIST) || offers(catalog, CONFIGURE)) {
        links.push(Destination {
            name: "Integrations".into(),
            href: route(network).to_string(),
            icon: Glyph::Settings,
            count: None,
        });
    }
}

/// One destination of `webhook.list`. `url` is only scheme and host.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub(crate) struct Webhook {
    id: String,
    url: String,
    description: String,
    state: String,
    failed: u64,
    #[serde(default)]
    consecutive_failures: u64,
    #[serde(default)]
    last_failure_at: Option<Timestamp>,
    #[serde(default)]
    format: String,
}

/// One entry of `webhook.history`. The receiver's text is not read here.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub(crate) struct Delivery {
    sequence: u64,
    event: Event,
    updated_at: Timestamp,
    #[serde(default)]
    failure: Option<String>,
    #[serde(default)]
    attempts: Vec<Attempt>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
struct Event {
    #[serde(rename = "type")]
    kind: String,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
struct Attempt {
    status: Option<u16>,
    error: Option<String>,
}

/// Destinations with the last failures of those that have any.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Deliveries {
    pub(crate) webhooks: Vec<Webhook>,
    /// Destination ID and one failed delivery.
    pub(crate) failures: Vec<(String, Delivery)>,
}

fn clock(time: Timestamp) -> String {
    time.into_jiff()
        .strftime("%Y-%m-%d %H:%M:%S UTC")
        .to_string()
}

fn column(label: &str, numeric: bool, secondary: bool) -> TableColumn {
    TableColumn {
        label: label.into(),
        numeric,
        secondary,
    }
}

fn state(webhook: &Webhook) -> (Status, &'static str) {
    match webhook.state.as_str() {
        "paused" => (Status::Blocked, "Paused after failures"),
        "disabled" => (Status::Offline, "Turned off"),
        "active" => (Status::Degraded, "Last delivery failed"),
        _ => (Status::Unknown, "Unknown"),
    }
}

fn operation(network: Option<NetworkId>, name: &str) -> String {
    Route::operations(network, name.into()).to_string()
}

pub(crate) fn webhook_rows(webhooks: &[Webhook], network: Option<NetworkId>) -> Vec<TableRow> {
    webhooks
        .iter()
        .map(|webhook| {
            // The list does not say whether anything was ever delivered, so
            // an active destination is not called healthy.
            let (status, meaning) =
                if webhook.state == "active" && webhook.consecutive_failures == 0 {
                    (TableCell::Text("Active".into()), "Accepts events")
                } else {
                    let (status, meaning) = state(webhook);
                    (TableCell::Status(status), meaning)
                };
            TableRow {
                id: webhook.id.clone(),
                label: webhook.description.clone(),
                href: operation(network, "webhook.get"),
                cells: vec![
                    status,
                    TableCell::Text(meaning.into()),
                    TableCell::Number(webhook.failed as f64, webhook.failed.to_string()),
                    TableCell::Text(webhook.last_failure_at.map_or("None".into(), clock)),
                    TableCell::Text(webhook.format.clone()),
                    TableCell::Text(webhook.url.clone()),
                ],
                selected: false,
                actions: Vec::new(),
            }
        })
        .collect()
}

/// Why the last attempt failed, from fixed words and the status only.
fn reason(delivery: &Delivery) -> String {
    let last = delivery.attempts.last();
    let answer = match last {
        Some(Attempt {
            status: Some(429), ..
        }) => "Rate limited (429)".into(),
        Some(Attempt {
            status: Some(status),
            ..
        }) => format!("Answered {status}"),
        // Atoll refused the address, could not find it or could not sign.
        Some(Attempt {
            error: Some(error), ..
        }) if ["egress_denied", "dns", "signing_key"].contains(&error.as_str()) => {
            format!("Not sent ({error})")
        }
        Some(Attempt {
            error: Some(error), ..
        }) => format!("No answer ({error})"),
        _ => "Not attempted".to_owned(),
    };
    match delivery.failure.as_deref() {
        Some("attempt_limit") => format!("{answer}, all attempts used"),
        Some(failure) => format!("{answer}, {}", failure.replace('_', " ")),
        None => answer,
    }
}

pub(crate) fn failure_rows(deliveries: &Deliveries, network: Option<NetworkId>) -> Vec<TableRow> {
    deliveries
        .failures
        .iter()
        .map(|(id, delivery)| {
            let name = deliveries
                .webhooks
                .iter()
                .find(|webhook| webhook.id == *id)
                .map_or_else(|| id.clone(), |webhook| webhook.description.clone());
            TableRow {
                id: format!("{id}-{}", delivery.sequence),
                label: name,
                href: operation(network, HISTORY),
                cells: vec![
                    TableCell::Text(delivery.event.kind.clone()),
                    TableCell::Text(reason(delivery)),
                    TableCell::Number(
                        delivery.attempts.len() as f64,
                        delivery.attempts.len().to_string(),
                    ),
                    TableCell::Text(clock(delivery.updated_at)),
                ],
                selected: false,
                actions: Vec::new(),
            }
        })
        .collect()
}

async fn load(client: &atoll_client::Client) -> Result<Deliveries, atoll_types::ApiError> {
    let webhooks = read::<Vec<Webhook>>(client, LIST, &json!({})).await?;
    let mut failing: Vec<_> = webhooks.iter().filter(|hook| hook.failed > 0).collect();
    failing.sort_by_key(|hook| std::cmp::Reverse(hook.last_failure_at));
    let mut failures = Vec::new();
    for webhook in failing.into_iter().take(FAILING) {
        let input = json!({"id": webhook.id, "failed_only": true, "limit": RECENT});
        let history = read::<Vec<Delivery>>(client, HISTORY, &input).await?;
        failures.extend(history.into_iter().map(|item| (webhook.id.clone(), item)));
    }
    Ok(Deliveries { webhooks, failures })
}

/// Studio route component.
#[component]
pub(crate) fn IntegrationSettings(network: Option<String>) -> Element {
    rsx! { settings::Layout {section:settings::Section::Integrations, IntegrationContent {} } }
}

#[component]
fn IntegrationContent() -> Element {
    let session = use_context::<Session>();
    if session.network.is_none() {
        return rsx! {
            EmptyState { title: "Choose a network", kind: EmptyKind::FirstUse,
                guidance: "Select a network to see its integrations." }
        };
    }
    let (webhooks, discord) = {
        let catalog = session.catalog.read();
        (offers(&catalog, LIST), offers(&catalog, CONFIGURE))
    };
    if !webhooks && !discord {
        return rsx! {
            EmptyState { title: "Integrations", kind: EmptyKind::MissingAccess,
                guidance: "Ask an admin of this network about its integrations." }
        };
    }
    rsx! {
        div { class: "ui-stack studio-integrations",
            if webhooks { Notifications {} }
            if discord { Discord {} }
        }
    }
}

#[component]
fn Notifications() -> Element {
    let session = use_context::<Session>();
    let client = session.client;
    let mut data = use_resource(move || async move { load(&client()).await });
    let view = data.read();
    let (webhooks, failures) = match &*view {
        None => (ReadState::Loading, None),
        Some(Err(error)) => (
            ReadState::Failed {
                message: failure(error),
            },
            None,
        ),
        Some(Ok(found)) => (
            ReadState::Ready(webhook_rows(&found.webhooks, session.network)),
            Some(failure_rows(found, session.network)),
        ),
    };
    rsx! {
        DataTable { id: "integration-webhooks", title: "Notification destinations",
            primary: "Destination", rows: webhooks,
            columns: vec![
                column("State", false, false),
                column("Meaning", false, false),
                column("Open failures", true, false),
                column("Last failure", false, false),
                column("Format", false, true),
                column("Host", false, true),
            ],
            empty: rsx! {
                EmptyState { title: "No destinations", kind: EmptyKind::FirstUse, compact: true,
                    guidance: "Cases work without notifications. Add a destination with webhook.create." }
            },
            on_intent: move |intent| if matches!(intent, TableIntent::Retry) { data.restart() } }
        if let Some(rows) = failures.filter(|rows| !rows.is_empty()) {
            DataTable { id: "integration-failures", title: "Last failed deliveries",
                primary: "Destination", rows: ReadState::Ready(rows),
                columns: vec![
                    column("Event", false, false),
                    column("Reason", false, false),
                    column("Attempts", true, false),
                    column("When", false, false),
                ],
                on_intent: move |_| {} }
            p { class: "ui-caption",
                "A failed notification changes nothing about its case. Send it again with webhook.replay."
            }
        }
    }
}

/// Output of `discord.get`.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub(crate) struct Application {
    public_key: Option<String>,
    interactions_path: String,
}

/// Studio and the API share one origin, so this is the address Discord calls.
fn endpoint(path: &str) -> String {
    #[cfg(target_arch = "wasm32")]
    let origin = web_sys::window()
        .and_then(|window| window.location().origin().ok())
        .unwrap_or_default();
    #[cfg(not(target_arch = "wasm32"))]
    let origin = "https://studio.example.test";
    format!("{origin}{path}")
}

/// The typed key as input, or what is wrong with it.
pub(crate) fn key_input(typed: &str) -> Result<Value, &'static str> {
    let key = typed.trim();
    if key.len() == 64 && key.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        Ok(json!({"public_key": key.to_ascii_lowercase()}))
    } else {
        Err(
            "The public key has 64 characters, 0 to 9 and a to f. Copy it from General Information.",
        )
    }
}

#[component]
fn Discord() -> Element {
    let session = use_context::<Session>();
    let client = session.client;
    let mut data =
        use_resource(move || async move { read::<Application>(&client(), GET, &json!({})).await });
    let mut change = use_signal(|| None::<Proposal>);
    let connected = session.connected();
    let mut propose = move |title: &str, input: Value, destructive: bool| {
        let mut scope = session.scope();
        scope.target = "Discord linking".into();
        change.set(Some(Proposal {
            title: title.into(),
            operation: CONFIGURE,
            input,
            scope,
            destructive,
        }));
    };
    let view = data.read();
    rsx! {
        match &*view {
            None => rsx! { Spinner { label: "Loading Discord settings" } },
            Some(Err(error)) => rsx! {
                Alert { title: "Discord settings unavailable", tone: AlertTone::Warning, body: failure(error) }
            },
            Some(Ok(application)) => rsx! {
                DiscordForm { application: application.clone(), busy: change().is_some(),
                    on_save: move |input| propose("Save Discord application", input, false),
                    on_remove: move |_| propose("Turn Discord linking off", json!({"public_key": null}), true) }
            },
        }
        if let Some(proposal) = change() {
            ChangeDialog { client, proposal, connected,
                on_close: move |_| change.set(None),
                on_applied: move |_| data.restart() }
        }
    }
}

/// The key field and the address for Discord. Pure, for tests on the server.
#[component]
pub(crate) fn DiscordForm(
    application: Application,
    busy: bool,
    on_save: EventHandler<Value>,
    on_remove: EventHandler<()>,
) -> Element {
    let saved = application.public_key.clone();
    let mut typed = use_signal({
        let saved = saved.clone();
        move || saved.unwrap_or_default()
    });
    let mut invalid = use_signal(|| None::<&'static str>);
    let configured = saved.is_some();
    // The field follows the saved key, also when linking is turned off.
    use_effect(use_reactive((&saved,), move |(saved,)| {
        typed.set(saved.unwrap_or_default());
        invalid.set(None);
    }));
    let address = endpoint(&application.interactions_path);
    let reachable = address.starts_with("https://");
    rsx! {
        Card { title: "Discord account linking",
            div { class: "ui-stack",
                p { class: "ui-caption",
                    if configured {
                        "The key is saved. Players can link once Discord has the address below and your application has the command /link. The Discord page of the guide has both steps."
                    } else {
                        "Linking is off. Save the public key of the network's own Discord application to turn it on."
                    }
                }
                TextField { id: "integrations-discord-key", label: "Application public key", value: typed(),
                    autocomplete: "off".to_string(), disabled: busy, error: invalid().map(str::to_owned),
                    hint: "Discord Developer Portal, your application, General Information. Atoll needs no bot token.".to_string(),
                    on_edit: move |value| typed.set(value) }
                div { class: "ui-row",
                    Button { id: "integrations-discord-save", label: "Review key", disabled: busy,
                        on_press: move |_| match key_input(&typed.peek()) {
                            Ok(input) => {
                                invalid.set(None);
                                on_save.call(input);
                            }
                            Err(message) => invalid.set(Some(message)),
                        } }
                    if configured {
                        Button { id: "integrations-discord-off", label: "Turn off", disabled: busy,
                            variant: ButtonVariant::Secondary, on_press: move |_| on_remove.call(()) }
                    }
                }
                CodeBlock { code: address, filename: "Interactions Endpoint URL" }
                p { class: "ui-caption",
                    if reachable {
                        "Save the key before you enter this address in Discord as the Interactions Endpoint URL, because Discord tests it at once, so it must be reachable from the internet."
                    } else {
                        "Discord only accepts a public HTTPS address. Use the path of this address on the public address of your network."
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::route_tests::{interact, settle};

    fn deliveries() -> Deliveries {
        let webhooks = serde_json::from_value(json!([
            {"id":"a","url":"https://discord.example.test/…","description":"Moderation channel",
             "state":"paused","failed":2,"consecutive_failures":3,
             "last_failure_at":"2026-01-02T03:04:05Z","format":"discord"},
            {"id":"b","url":"https://log.example.test/…","description":"Archive",
             "state":"active","failed":0,"format":"atoll"},
        ]))
        .unwrap();
        let delivery = serde_json::from_value(json!({
            "sequence":7,"event":{"type":"case.opened"},"updated_at":"2026-01-02T03:04:05Z",
            "failure":"attempt_limit",
            "attempts":[{"status":null,"error":"timeout"},{"status":429,"error":"http"}],
        }))
        .unwrap();
        Deliveries {
            webhooks,
            failures: vec![("a".into(), delivery)],
        }
    }

    #[test]
    fn rows_name_the_state_and_the_reason_of_a_failure() {
        let found = deliveries();
        let rows = webhook_rows(&found.webhooks, None);
        assert_eq!(rows[0].cells[0], TableCell::Status(Status::Blocked));
        assert_eq!(rows[0].cells[2], TableCell::Number(2.0, "2".into()));
        assert_eq!(rows[1].cells[0], TableCell::Text("Active".into()));
        assert_eq!(rows[1].cells[3], TableCell::Text("None".into()));
        let failures = failure_rows(&found, None);
        assert_eq!(failures[0].label, "Moderation channel");
        assert_eq!(
            failures[0].cells[1],
            TableCell::Text("Rate limited (429), all attempts used".into())
        );
        let mut delivery = found.failures[0].1.clone();
        for (error, text) in [
            (
                "egress_denied",
                "Not sent (egress_denied), all attempts used",
            ),
            ("signing_key", "Not sent (signing_key), all attempts used"),
            ("timeout", "No answer (timeout), all attempts used"),
        ] {
            let attempt = json!({"status":null, "error":error});
            delivery.attempts = vec![serde_json::from_value(attempt).unwrap()];
            assert_eq!(reason(&delivery), text);
        }
    }

    #[tokio::test]
    async fn turning_linking_off_clears_the_key_field() {
        #[component]
        fn Saved() -> Element {
            let mut key = use_signal(|| Some("ab".repeat(32)));
            let application = Application {
                public_key: key(),
                interactions_path: "/v1/discord/interactions/test".into(),
            };
            rsx! {
                DiscordForm { application, busy: false, on_save: move |_| {},
                    on_remove: move |_| key.set(None) }
            }
        }
        let key = "ab".repeat(32);
        let mut dom = VirtualDom::new(Saved);
        dom.rebuild_in_place();
        let html = settle(&mut dom, "the saved key", |html| html.contains(&key)).await;
        assert!(html.contains("The key is saved"));
        interact(&mut dom, "integrations-discord-off", None);
        settle(&mut dom, "an empty field", |html| {
            html.contains("Linking is off") && !html.contains(&key)
        })
        .await;
    }

    #[test]
    fn only_a_complete_public_key_is_sent() {
        let key = "Ab".repeat(32);
        assert_eq!(
            key_input(&format!(" {key}\n")).unwrap(),
            json!({"public_key": key.to_ascii_lowercase()})
        );
        for wrong in ["", "abc", &"g".repeat(64), &"a".repeat(63)] {
            assert!(key_input(wrong).is_err(), "{wrong}");
        }
    }
}
