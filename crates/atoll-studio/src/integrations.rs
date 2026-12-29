//! Integration settings of one network: where moderation notifications go,
//! which deliveries failed, and the Discord application that links players.
//!
//! The webhook address is write-only. Only the scheme and host may be read
//! back. A signing secret is delivered once, separately from the directory.

#[path = "settings/mod.rs"]
pub(crate) mod settings;
use atoll_types::{NetworkId, OperationDescriptor, Timestamp};
use atoll_ui::{
    Alert, AlertTone, Button, ButtonVariant, Checkbox, Choice, Destination, EmptyKind, EmptyState,
    Glyph, Select, Spinner, TextField, TextKind,
    page::{Ago, CopyField, Details, Mood, StateText, Waiting},
};
use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::{Value, json};
use settings::{
    Layout, Section,
    change::{Change, Save},
    kept::{RefreshNotice, use_kept},
};

use crate::{
    Route,
    instances::{failure, read},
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
            name: "Discord and webhooks".into(),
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
    #[serde(default)]
    events: Vec<String>,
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
    #[serde(default)]
    id: String,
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

fn state(webhook: &Webhook) -> (Mood, &'static str) {
    match webhook.state.as_str() {
        "paused" => (Mood::Attention, "Paused after failures"),
        "disabled" => (Mood::Idle, "Turned off"),
        "active" if webhook.consecutive_failures == 0 => (Mood::Good, "Active · accepts events"),
        "active" => (Mood::Attention, "Last delivery failed"),
        _ => (Mood::Idle, "Unknown"),
    }
}

/// Why the last attempt failed, from fixed words and the status only.
fn reason(delivery: &Delivery) -> String {
    let last = delivery.attempts.last();
    let answer = match last {
        Some(Attempt {
            status: Some(429), ..
        }) => "The destination received too many requests.".into(),
        Some(Attempt {
            status: Some(status),
            ..
        }) => format!("The destination returned HTTP {status}."),
        Some(Attempt {
            error: Some(error), ..
        }) => match error.as_str() {
            "egress_denied" => "Network policy blocked this address.",
            "dns" => "Atoll couldn’t find the host. Check the address.",
            "signing_key" => "Atoll couldn’t sign the notification. Check the signing key.",
            "timeout" => "The destination didn’t respond in time.",
            "redirect" => "The destination redirected the request. Enter its final address.",
            _ => "Atoll couldn’t reach the destination.",
        }
        .into(),
        _ => "Atoll hasn’t tried to send this notification.".to_owned(),
    };
    match delivery.failure.as_deref() {
        Some("attempt_limit") => format!("{answer} No attempts remain."),
        Some("age_limit") => format!("{answer} The delivery window closed."),
        _ => answer,
    }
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
    rsx! { Layout {section:Section::Integrations, IntegrationContent {} } }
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
            if discord { Discord {} }
            if webhooks { Notifications {} }
        }
    }
}

const EVENTS: &[(&str, &str)] = &[
    ("case.opened", "New report"),
    ("case.escalated", "Report escalated"),
    ("sanction.decided", "Moderation decision"),
    ("appeal.filed", "Appeal filed"),
    ("appeal.decided", "Appeal decided"),
    ("map.release.published", "Map published"),
    ("kraken.release.published", "Content published"),
    ("kraken.release.rolled_back", "Content rolled back"),
];

fn event_name(kind: &str) -> &str {
    EVENTS
        .iter()
        .find(|(code, _)| *code == kind)
        .map_or("Test delivery", |(_, label)| *label)
}

// A read deliberately returns only the receiver's host. Blank on edit
// means keep the sealed address, never submit that partial address.
fn destination_input(
    current: Option<&Webhook>,
    name: &str,
    address: &str,
    format: &str,
    events: &[String],
) -> Option<Value> {
    let name = name.trim();
    let address = address.trim();
    if name.is_empty()
        || name.len() > 512
        || name.contains(char::is_control)
        || events.is_empty()
        || !matches!(format, "discord" | "atoll")
    {
        return None;
    }
    let mut input = json!({"description":name, "format":format, "events":events});
    if let Some(hook) = current {
        input["id"] = json!(hook.id);
    }
    if current.is_none() || !address.is_empty() {
        let host = address.strip_prefix("https://")?.split('/').next()?;
        if host.is_empty()
            || host.contains('@')
            || address.contains(['?', '#', '…'])
            || address.to_ascii_lowercase().contains("%e2%80%a6")
            || address.contains(char::is_whitespace)
            || address.contains(char::is_control)
        {
            return None;
        }
        input["url"] = json!(address);
    }
    Some(input)
}

#[component]
fn DestinationForm(
    current: Option<Webhook>,
    mut request: Signal<Option<Change>>,
    on_close: EventHandler<()>,
) -> Element {
    let session = use_context::<Session>();
    let mut name = use_signal(|| {
        current
            .as_ref()
            .map(|h| h.description.clone())
            .unwrap_or_default()
    });
    let mut url = use_signal(String::new);
    let mut format = use_signal(|| {
        current
            .as_ref()
            .map_or_else(|| "discord".to_owned(), |h| h.format.clone())
    });
    let mut events = use_signal(|| {
        current
            .as_ref()
            .map(|h| h.events.clone())
            .unwrap_or_default()
    });
    let editing = current.is_some();
    let dirty = current.as_ref().map_or_else(
        || {
            !name.read().is_empty()
                || !url.read().is_empty()
                || !events.read().is_empty()
                || format() != "discord"
        },
        |h| {
            h.description != name()
                || !url.read().is_empty()
                || h.format != format()
                || h.events.len() != events.read().len()
                || h.events.iter().any(|e| !events.read().contains(e))
        },
    );
    let input = destination_input(
        current.as_ref(),
        &name.read(),
        &url.read(),
        &format.read(),
        &events.read(),
    );
    rsx! {
        div {class:"ui-stack", h4 {if editing {"Edit destination"} else {"New destination"}}
            TextField {id:"hook-name",label:"Destination name",value:name(),required:true,
                hint:"Use a channel or service name that staff can recognize.".to_owned(),on_edit:move |v|name.set(v)}
            TextField {id:"hook-address",label:if editing {"Replace webhook address"} else {"Webhook address"},
                kind:TextKind::Password,value:url(),required:!editing,
                hint:if editing {"Leave blank to keep the saved address.".to_owned()} else {"Paste the full HTTPS address without query parameters. Only its host will be visible after saving.".to_owned()},
                autocomplete:"off".to_owned(),on_edit:move |v|url.set(v)}
            Select {id:"hook-format",label:"Message format",value:format(),
                options:vec![Choice::new("discord","Discord message"),Choice::new("atoll","Signed Atoll notification")],
                on_select:move |v|format.set(v)}
            fieldset {class:"settings-fields ui-stack",legend {"Send a notification for"}
                for (i,(code,title)) in EVENTS.iter().copied().enumerate() {
                    Checkbox {id:"hook-event-{i}",label:title,checked:events.read().iter().any(|e|e==code),
                        on_toggle:move |v| {
                            let mut list=events.write();
                            list.retain(|e|e!=code);
                            if v {list.push(code.to_owned());}
                        }}
                }
            }
            if dirty {
                p {role:"status","This destination hasn’t been saved."}
                if input.is_none() {
                    p { "Check the name, enter a full HTTPS address if needed and choose at least one event." }
                }
            }
            div {class:"ui-row",
                Button {id:"hook-save",label:"Save destination",disabled:!dirty || input.is_none() || !session.connected(),on_press:move |_|{
                    let Some(input) = input.clone() else { return; };
                    url.set(String::new());
                    request.set(Some(Change { op:if editing {"webhook.update"} else {"webhook.create"},
                        action:if editing {"Update destination"} else {"Add destination"}.into(),input,destructive:false,
                        summary:format!("Send {} to {}.",events.read().iter().map(|e|event_name(e)).collect::<Vec<_>>().join(", "),name().trim()) }));
                }}
                Button {label:"Cancel",on_press:on_close}
            }
        }
    }
}

fn network_scope(session: Session, target: &str) -> atoll_ui::Scope {
    let mut scope = session.scope();
    scope.target = target.into();
    scope
}

#[component]
fn Notifications() -> Element {
    let session = use_context::<Session>();
    let client = session.client;
    let (mut data, since) = use_kept(move || async move { load(&client()).await });
    let mut adding = use_signal(|| false);
    let mut editing = use_signal(|| None::<Webhook>);
    let mut request = use_signal(|| None::<Change>);
    let mut secret = use_signal(|| None::<String>);
    let mut message = use_signal(String::new);
    // The signing secret arrives once. A failed refresh of the directory
    // must not prevent the operator from saving it.
    if let Some(value) = secret.read().as_ref() {
        return rsx! {
            section { class:"ui-stack", h3 {"Destination saved"}
                p {"Save the signing secret securely now if your receiver checks signatures. You can’t retrieve it later."}
                code {class:"settings-credential","{value}"}
                Button {label:"Done",on_press:move |_|secret.set(None)}
            }
        };
    }
    let view = data.read();
    let found = match view.as_ref() {
        None => return rsx! { Waiting {what:"Notification destinations"} },
        Some(Err(error)) => {
            return rsx! {
                p {role:"alert",{failure(error)}}
                Button {label:"Try again",on_press:move |_|data.restart()}
            };
        }
        Some(Ok(found)) => found,
    };
    let allowed = |name| offers(&session.catalog.read(), name);
    let available = !adding() && editing.read().is_none();
    rsx! {
        section {class:"ui-stack",h3 {"Notification destinations"}
            RefreshNotice { since }
            if since().is_some() { Button {label:"Try again",on_press:move |_|data.restart()} }
            if !message.read().is_empty(){p {role:"status","{message}"}}
            if adding() || editing.read().is_some() {
                DestinationForm {current:editing(),request,on_close:move |_|{adding.set(false);editing.set(None);}}
            } else {
                if found.webhooks.is_empty(){p {"Add a webhook to send notifications to Discord or another service."}}
                if allowed("webhook.create") {
                    div {class:"ui-row", Button {id:"hook-new",label:"New destination",on_press:move |_|adding.set(true)}}
                }
            }
            for hook in &found.webhooks {
                {
                    let (mood,text)=state(hook);
                    let current=hook.clone();
                    let active = hook.state == "active";
                    let op = if active {"webhook.disable"} else {"webhook.resume"};
                    let action = if active {"Turn off notifications"} else {"Resume notifications"};
                    let input = json!({"id":hook.id});
                    let summary = format!("{action} for {}.",hook.description);
                    rsx!{
                        article {key:"{hook.id}",class:"settings-person ui-stack",
                            strong {"{hook.description}"}
                            if mood != Mood::Good { StateText {mood,text} }
                            p {class:"ui-caption", if hook.format=="discord" {"Discord"} else {"Atoll"} " · {hook.url}" }
                            if !hook.events.is_empty() { p { {hook.events.iter().map(|event|event_name(event)).collect::<Vec<_>>().join(", ")} } }
                            if available {
                                div {class:"ui-row",
                                    if allowed("webhook.update"){
                                        Button {label:"Edit destination",on_press:move |_|editing.set(Some(current.clone()))}
                                    }
                                    if allowed(op) && matches!(hook.state.as_str(), "active" | "paused" | "disabled"){
                                        Button {label:action,disabled:!session.connected(),on_press:move |_|request.set(Some(Change{
                                            op,action:action.into(),summary:summary.clone(),input:input.clone(),destructive:active
                                        }))}
                                    }
                                }
                            }
                            if hook.failed>0 {
                                p { if hook.failed == 1 { "1 open failure" } else { "{hook.failed} open failures" }
                                    if let Some(at)=hook.last_failure_at {" · Last failure " Ago { at:at.to_string() }} }
                            }
                        }
                    }
                }
            }
            if !found.failures.is_empty(){
                h3 {"Last failed deliveries"}
                p {class:"ui-caption","A failed notification leaves its case unchanged. Showing up to three failures per destination for the ten most recent affected destinations."}
                for (id,delivery) in &found.failures {
                    {
                        let name=found.webhooks.iter().find(|h|h.id==*id).map_or("Destination",|h|&h.description);
                        let event=event_name(&delivery.event.kind);
                        let summary=format!("Send the {event} notification to {name} again.");
                        let input=json!({"id":id,"event_id":delivery.event.id});
                        rsx!{
                            article {key:"{id}-{delivery.sequence}",class:"settings-person ui-stack",
                                strong {"{name} · {event}"}
                                p {{reason(delivery)}}
                                p {class:"ui-caption",{atoll_ui::format_quantity(delivery.attempts.len(),"attempt","attempts")} " · " Ago {at:delivery.updated_at.to_string()}}
                                Details {label:"Delivery details", error:true,
                                    if !delivery.event.id.is_empty() {
                                        CopyField {label:"Event reference",value:delivery.event.id.clone(),compact:true}
                                    }
                                    if let Some(last) = delivery.attempts.last() {
                                        if let Some(code)=last.status { p {"HTTP {code}"} }
                                        if let Some(kind)=&last.error { p {code {"{kind}"}} }
                                    }
                                    if let Some(limit)=&delivery.failure { p {code {"{limit}"}} }
                                }
                                if available && allowed("webhook.replay") && !delivery.event.id.is_empty(){
                                    Button { label:"Send again",disabled:!session.connected(),on_press:move |_|request.set(Some(Change{
                                        op:"webhook.replay",action:"Send again".into(),summary:summary.clone(),input:input.clone(),destructive:false
                                    })) }
                                }
                            }
                        }
                    }
                }
            }
            if !found.webhooks.is_empty() {
                Details {label:"Technical details",
                    for hook in &found.webhooks {
                        div { key:"{hook.id}", class:"ui-stack",
                            strong { "{hook.description}" }
                            if state(hook).0 == Mood::Good { p { class:"ui-caption", {state(hook).1} } }
                            CopyField {label:"Destination reference",value:hook.id.clone(),compact:true}
                        }
                    }
                    div {class:"ui-row",
                        if allowed("webhook.get"){ Button {label:"Inspect destination",href:Route::operations(session.network,"webhook.get".into()).to_string(),shell_link:true}}
                        if allowed(HISTORY){ Button {label:"Delivery history",href:Route::operations(session.network,HISTORY.into()).to_string(),shell_link:true}}
                    }
                }
            }
            if request.read().is_some(){
                Save {client,request,scope:network_scope(session,"Notifications"),on_saved:move |output:Value|{
                    secret.set(output["secret"].as_str().map(str::to_owned));
                    message.set(if adding() || editing.read().is_some() {"Destination saved."} else {""}.into());
                    adding.set(false);
                    editing.set(None);
                    data.restart();
                }}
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
    let (mut data, since) =
        use_kept(move || async move { read::<Application>(&client(), GET, &json!({})).await });
    let mut change = use_signal(|| None::<Change>);
    let connected = session.connected();
    let mut propose = move |title: &str, input: Value, destructive: bool| {
        change.set(Some(Change {
            action: title.into(),
            op: CONFIGURE,
            input,
            destructive,
            summary: if destructive {
                "Players will no longer be able to link Discord accounts."
            } else {
                "Use this public key to verify requests from Discord."
            }
            .into(),
        }));
    };
    let view = data.read();
    rsx! {
        RefreshNotice { since }
        if since().is_some() { Button {label:"Try again",on_press:move |_|data.restart()} }
        match &*view {
            None => rsx! { Spinner { label: "Loading Discord settings" } },
            Some(Err(error)) => rsx! {
                Alert { title: "Discord settings unavailable", tone: AlertTone::Warning, body: failure(error) }
                Button { label:"Try again", on_press:move |_|data.restart() }
            },
            Some(Ok(application)) => rsx! {
                DiscordForm { application: application.clone(), busy: change.read().is_some() || !connected || since().is_some(),
                    on_save: move |input| propose("Save Discord application", input, false),
                    on_remove: move |_| propose("Turn Discord linking off", json!({"public_key": null}), true) }
            },
        }
        if change.read().is_some() {
            Save { client, request:change, scope:network_scope(session,"Discord linking"),
                on_saved: move |_| data.restart() }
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
    let mut editing = use_signal(|| false);
    let configured = saved.is_some();
    // The field follows the saved key, also when linking is turned off.
    use_effect(use_reactive((&saved,), move |(saved,)| {
        typed.set(saved.unwrap_or_default());
        invalid.set(None);
    }));
    if !configured && !editing() {
        return rsx! {
            div {class:"ui-row settings-heading",
                p { "Discord account linking · Off" }
                Button { id:"integrations-discord-setup",label:"Set up",on_press:move |_|{
                    // Reopening can happen before the effect for a removed key has run.
                    typed.set(String::new());
                    invalid.set(None);
                    editing.set(true);
                } }
            }
        };
    }
    let address = endpoint(&application.interactions_path);
    let reachable = address.starts_with("https://");
    rsx! {
        section { class:"settings-block ui-stack",
            h3 { "Discord account linking" }
            div { class: "ui-stack",
                p { class: "ui-caption",
                    if configured {
                        "The key is saved. Players can link once Discord has the address below and your application has the command /link. The Discord page of the guide has both steps."
                    } else {
                        "Players can link their accounts with the /link command in Discord."
                    }
                }
                TextField { id: "integrations-discord-key", label: "Application public key", value: typed(),
                    autocomplete: "off".to_string(), disabled: busy, error: invalid().map(str::to_owned),
                    hint: "Discord Developer Portal, your application, General Information. Atoll needs no bot token.".to_string(),
                    on_edit: move |value| typed.set(value) }
                if typed() != saved.clone().unwrap_or_default() { p {role:"status","You have an unsaved public key."} }
                div { class: "ui-row",
                    Button { id: "integrations-discord-save", label: "Save key", disabled: busy || saved.as_deref() == Some(typed().as_str()),
                        on_press: move |_| match key_input(&typed.peek()) {
                            Ok(input) => {
                                invalid.set(None);
                                on_save.call(input);
                            }
                            Err(message) => invalid.set(Some(message)),
                        } }
                    if configured {
                        Button { id: "integrations-discord-off", label: "Turn off", disabled: busy,
                            variant: ButtonVariant::Secondary, on_press: move |_| {editing.set(false);on_remove.call(());} }
                    } else {
                        Button {label:"Cancel",variant:ButtonVariant::Quiet,on_press:move |_|{
                            typed.set(String::new());
                            invalid.set(None);
                            editing.set(false);
                        }}
                    }
                }
                CopyField { label:"Interactions Endpoint URL",value:address, compact:false }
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
    fn editing_filters_never_submits_the_masked_destination() {
        let hook = &deliveries().webhooks[0];
        let events = vec!["case.opened".to_owned()];
        let input =
            |address: &str| destination_input(Some(hook), "Reports", address, "discord", &events);
        let edit = input("").unwrap();
        assert_eq!(edit["id"], hook.id);
        assert_eq!(edit["events"], json!(events));
        assert!(edit.get("url").is_none());
        assert!(edit.get("environments").is_none());
        assert!(input(&hook.url).is_none());
        assert!(input("https://chat.example.test/%E2%80%A6").is_none());
        assert!(input("https://chat.example.test/?query").is_none());
        assert!(input("https://chat.example.test/new").is_some());
        assert!(destination_input(None, "Reports", "", "discord", &events).is_none());
    }

    #[test]
    fn rows_name_the_state_and_the_reason_of_a_failure() {
        let found = deliveries();
        assert!(matches!(
            state(&found.webhooks[0]),
            (Mood::Attention, "Paused after failures")
        ));
        assert!(matches!(
            state(&found.webhooks[1]),
            (Mood::Good, "Active · accepts events")
        ));
        assert_eq!(
            reason(&found.failures[0].1),
            "The destination received too many requests. No attempts remain."
        );
        assert_eq!(event_name(&found.failures[0].1.event.kind), "New report");
        let mut delivery = found.failures[0].1.clone();
        for (error, text) in [
            (
                "egress_denied",
                "Network policy blocked this address. No attempts remain.",
            ),
            (
                "signing_key",
                "Atoll couldn’t sign the notification. Check the signing key. No attempts remain.",
            ),
            (
                "timeout",
                "The destination didn’t respond in time. No attempts remain.",
            ),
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
        settle(&mut dom, "the linking summary", |html| {
            html.contains("Discord account linking · Off")
                && !html.contains(&key)
                && !html.contains("integrations-discord-key")
        })
        .await;
        interact(&mut dom, "integrations-discord-setup", None);
        let html = dioxus::ssr::render(&dom);
        assert!(html.contains("integrations-discord-key") && !html.contains(&key));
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
