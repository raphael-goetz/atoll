//! "Give it to a player": hand the published item of an entry to an online
//! player through `item.deliver`, on a server that follows an environment
//! whose release contains the entry. Without such a server the editor names
//! the missing step. A block travels as the item that places it.

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;

use std::collections::{BTreeMap, BTreeSet};

use atoll_client::Client;
use atoll_types::{ApiError, ErrorCode, NetworkId, PlayerId};
use atoll_ui::{Button, ButtonVariant, Choice, Glyph, NumberField, Select, TextField};
use dioxus::prelude::*;
use serde_json::{Value, json};

use crate::{Route, control, kraken::environment_label, live, workspace::Session};

const NEEDED: [&str; 4] = ["item.deliver", "item.get", "group.list", "instance.list"];

/// A running server whose verified release contains the item.
#[derive(Clone, Debug, PartialEq)]
struct Server {
    label: String,
    /// The fields of `item.deliver` that name the running generation.
    deployment: Value,
    item: String,
    limit: u8,
}

impl Server {
    fn instance(&self) -> String {
        text(&self.deployment["instance_id"])
    }
}

/// The server with this instance ID, or the first one of the list.
fn chosen<'a>(servers: &'a [Server], instance: &str) -> Option<&'a Server> {
    let known = servers.iter().find(|s| s.instance() == instance);
    known.or_else(|| servers.first())
}

/// Why one group does not run the release with the entry.
#[derive(Clone, Debug, PartialEq)]
struct Blocked {
    group: String,
    environment: String,
    message: String,
    retrying: bool,
}

/// Where the published entry can be tried, or the step before that.
#[derive(Clone, Debug, PartialEq)]
enum Found {
    Servers(Vec<Server>),
    NoGroup,
    /// Environments that server groups follow, none with this entry.
    Unpublished(BTreeSet<String>),
    /// Published, but no server of these groups runs it yet.
    Waiting(String),
    /// Published, but the host could not move these groups to that release.
    Blocked(Vec<Blocked>),
    /// A published block that no item places.
    NoItem,
}

/// What one published release holds for an entry.
#[derive(Clone)]
enum Published {
    Absent,
    NoItem,
    Item(String, u8),
}

fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_owned()
}

async fn read(client: &Client, name: &str, input: Value) -> Result<Option<Value>, ApiError> {
    match client.read::<Value>(name, &input).await {
        Ok(response) => Ok(Some(response.output)),
        Err(error) if error.code == ErrorCode::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

async fn published(
    client: &Client,
    release: &str,
    block: bool,
    id: &str,
) -> Result<Published, ApiError> {
    let mut item = id.to_owned();
    if block {
        let input = json!({"release": release, "id": id});
        let Some(row) = read(client, "block.get", input).await? else {
            return Ok(Published::Absent);
        };
        match row["block"]["item"].as_str() {
            Some(id) => item = id.to_owned(),
            None => return Ok(Published::NoItem),
        }
    }
    let input = json!({"release": release, "id": item});
    let Some(row) = read(client, "item.get", input).await? else {
        return Ok(Published::Absent);
    };
    let limit = row["patch"]["max_stack_size"].as_u64().unwrap_or(1);
    Ok(Published::Item(item, u8::try_from(limit).unwrap_or(99)))
}

async fn find(
    client: &Client,
    network: NetworkId,
    block: bool,
    id: &str,
) -> Result<Found, ApiError> {
    let scope = json!({"network_id": network});
    let groups: Vec<Value> = control::list(client, "group.list", scope.clone()).await?;
    let groups: BTreeMap<String, Value> = groups
        .into_iter()
        .filter(|group| group["content"]["follow"].is_string())
        .map(|group| (text(&group["id"]), group))
        .collect();
    if groups.is_empty() {
        return Ok(Found::NoGroup);
    }
    let instances: Vec<Value> = control::list(client, "instance.list", scope).await?;
    let mut releases = BTreeMap::new();
    let mut servers = Vec::new();
    let mut copies = BTreeMap::<String, usize>::new();
    let mut without_item = false;
    for instance in &instances {
        let (Some(group), Some(release)) = (
            groups.get(&text(&instance["group_id"])),
            instance["runtime"]["release"].as_str(),
        ) else {
            continue;
        };
        if instance["intent"] != "run" || instance["retiring"] == true {
            continue;
        }
        let copy = copies.entry(text(&instance["group_id"])).or_default();
        *copy += 1;
        if !releases.contains_key(release) {
            let row = published(client, release, block, id).await?;
            releases.insert(release.to_owned(), row);
        }
        match releases.get(release) {
            Some(Published::Item(item, limit)) => servers.push(Server {
                label: crate::words::copy(&text(&group["name"]), *copy),
                deployment: json!({
                    "network_id": network, "group_id": instance["group_id"],
                    "instance_id": instance["id"], "generation": instance["generation"],
                    "release": release,
                }),
                item: item.clone(),
                limit: *limit,
            }),
            Some(Published::NoItem) => without_item = true,
            _ => {}
        }
    }
    if !servers.is_empty() {
        return Ok(Found::Servers(servers));
    }
    if without_item {
        return Ok(Found::NoItem);
    }
    // No running server has it. Is it published where a group would get it?
    let environments: BTreeSet<String> = groups
        .values()
        .map(|group| text(&group["content"]["follow"]))
        .collect();
    let mut containing = BTreeMap::new();
    for name in &environments {
        let input = json!({"environment": name});
        let Some(environment) = read(client, "kraken.environment.get", input).await? else {
            continue;
        };
        let Some(active) = environment["active"].as_str() else {
            continue;
        };
        let input = json!({"release_id": active});
        let release = read(client, "kraken.release.get", input).await?;
        let row = release.map(|release| release["content"][id].clone());
        if row.is_some_and(|row| row.is_object() && row["tombstone"] != true) {
            containing.insert(name.clone(), active.to_owned());
        }
    }
    if containing.is_empty() {
        return Ok(Found::Unpublished(environments));
    }
    let (blocked, waiting) = blocked(groups.values(), &containing);
    Ok(if blocked.is_empty() {
        Found::Waiting(waiting.join(", "))
    } else {
        Found::Blocked(blocked)
    })
}

/// Groups that cannot get the active release of their environment, and the
/// names of all groups that should get it. A reason counts only if it is
/// about that release.
fn blocked<'a>(
    groups: impl Iterator<Item = &'a Value>,
    active: &BTreeMap<String, String>,
) -> (Vec<Blocked>, Vec<String>) {
    let mut blocked = Vec::new();
    let mut names = Vec::new();
    for group in groups {
        let environment = text(&group["content"]["follow"]);
        let Some(release) = active.get(&environment) else {
            continue;
        };
        let name = text(&group["name"]);
        names.push(name.clone());
        let reason = &group["content"]["blocked"];
        if reason["release"] == json!(release) {
            blocked.push(Blocked {
                group: name,
                environment,
                message: text(&reason["message"]),
                retrying: reason["retrying"] == true,
            });
        }
    }
    (blocked, names)
}

/// The input of `item.deliver` for one stack.
fn request(server: &Server, player: PlayerId, count: u8) -> Value {
    let mut input = server.deployment.clone();
    input["player"] = json!(player);
    input["id"] = json!(server.item);
    input["count"] = json!(count);
    input
}

/// The amount if one stack of the item can hold it.
fn amount(value: &str, limit: u8) -> Option<u8> {
    let count = value.trim().parse::<u8>().ok()?;
    (1..=limit).contains(&count).then_some(count)
}

/// Resolve the name, then plan and apply the delivery. Returns its receipt.
async fn deliver(
    client: &Client,
    server: &Server,
    name: &str,
    count: u8,
) -> Result<Value, ApiError> {
    let name = name.trim();
    let player = if let Ok(player) = name.parse::<PlayerId>() {
        player
    } else {
        let Some(row) = read(client, "player.resolve", json!({"name": name})).await? else {
            return Err(ApiError::new(
                ErrorCode::NotFound,
                format!("No player named {name} has joined this network."),
            ));
        };
        serde_json::from_value(row["player"].clone())
            .map_err(|_| ApiError::new(ErrorCode::Internal, "The host sent no player ID."))?
    };
    let input = request(server, player, count);
    let plan = client.plan("item.deliver", &input).await?;
    let answer = client
        .clone()
        .confirm(&plan.digest)
        .apply::<Value>("item.deliver", &input, plan.plan_id, None)
        .await;
    answer.map(|r| r.output).map_err(uncertain)
}

/// Whether the outcome of an apply is open: no answer came back, or none that
/// can be read. Every other code is a refusal that queued nothing.
pub(crate) fn is_open(error: &ApiError) -> bool {
    matches!(error.code, ErrorCode::Unavailable | ErrorCode::Internal)
}

/// The message of an error with one more sentence.
pub(crate) fn followed_by(error: &ApiError, sentence: &str) -> String {
    format!("{}. {sentence}", error.message.trim_end_matches('.'))
}

/// Name an apply whose outcome is open. The item may be on its way then, and
/// another press would hand out another stack.
fn uncertain(mut error: ApiError) -> ApiError {
    if is_open(&error) {
        error.message = followed_by(
            &error,
            "The item may have been given. Look in the player's inventory before you give it again.",
        );
    }
    error
}

/// What the server reported for a delivery, absent while it is pending.
fn outcome(status: &str) -> Option<Answer> {
    Some(match status {
        "delivered" => {
            Answer::Good("Delivered. The stack is in the first empty inventory slot.".into())
        }
        "offline" => Answer::Refused(
            "Not delivered. The player is not on this server or is still joining it.".into(),
        ),
        "inventory_full" => {
            Answer::Refused("Not delivered. The player has no empty inventory slot.".into())
        }
        "rejected" => Answer::Refused("Not delivered. The server could not use this item.".into()),
        "unavailable" => {
            Answer::Refused("Not delivered. The server stopped accepting work.".into())
        }
        _ => return None,
    })
}

#[derive(Clone, Debug, PartialEq)]
enum Answer {
    Good(String),
    Refused(String),
}

const QUEUED: &str = "Accepted and queued. Waiting for the server's answer…";
const SILENT: &str = "Accepted and queued, but the server has not answered yet. Look in the player's inventory before you give it again.";

/// The form under the preview of an item or a block.
#[component]
pub(crate) fn GiveToPlayer(schema: String, id: String, environment: String) -> Element {
    // Load eligible servers only when asked. Hiding the form must preserve
    // the in-flight delivery and its result, including an uncertain answer.
    let mut shown = use_signal(|| None::<bool>);
    let open = shown() == Some(true);
    rsx! {
        div { class:"kr-stack",
            div { class:"ui-row",
                Button { id:"ce-give", label:"Give it to me in the game", expanded:open, controls:"ce-give-form",
                    on_press:move |_|shown.set(Some(!open)) }
            }
            div { id:"ce-give-form", hidden:!open,
                if shown().is_some() {
                    Delivery { schema, id, environment }
                }
            }
        }
    }
}

#[component]
fn Delivery(schema: String, id: String, environment: String) -> Element {
    let session = use_context::<Session>();
    let block = schema == "atoll.block";
    let noun = if block { "block" } else { "item" };
    let allowed = {
        let catalog = session.catalog.read();
        NEEDED
            .iter()
            .all(|name| catalog.iter().any(|op| op.name == *name))
    };
    // Another check would replace the form that waits for its answer.
    let pending = use_signal(|| false);
    let mut found = use_resource(use_reactive(
        (&block, &id, &allowed),
        move |(block, id, allowed)| async move {
            let network = session.network?;
            if id.is_empty() || !allowed {
                return None;
            }
            Some(find(&(session.client)(), network, block, &id).await)
        },
    ));
    let body = if !allowed {
        rsx! { p { class: "ui-field-help", "Ask an administrator for permission to view servers and give published items." } }
    } else if id.is_empty() {
        rsx! { Publish { text: format!("Save this {noun}, then publish it to try it in the game."), environment } }
    } else {
        match found.read().clone().flatten() {
            None => rsx! { p { aria_busy: "true", "Looking for a server with this {noun}…" } },
            Some(Err(error)) => {
                rsx! { p { class: "ui-field-error", role: "alert", "{error.message}" } }
            }
            Some(Ok(Found::Servers(servers))) => rsx! { Form { servers, noun, pending } },
            Some(Ok(Found::NoGroup)) => rsx! {
                p { "No server follows your content yet. Choose a server to receive updates, then publish this {noun} there." }
                Button { label: "Choose a server", shell_link: true, icon: Glyph::ArrowRight,
                    href: Route::operations(session.network, "group.content.set".into()).to_string() }
            },
            Some(Ok(Found::Unpublished(environments))) => {
                let first = if environments.contains(&environment) {
                    environment
                } else {
                    environments.first().cloned().unwrap_or_default()
                };
                rsx! { Publish { text: format!("Publish this {noun} to {} so a server can use it.",environment_label(&first)), environment: first } }
            }
            Some(Ok(Found::Waiting(groups))) => rsx! {
                p { "This {noun} is published. {groups} has not loaded this version yet." }
            },
            Some(Ok(Found::Blocked(groups))) => rsx! {
                Reasons { groups, noun, network: session.network }
            },
            Some(Ok(Found::NoItem)) => rsx! {
                p { "Choose an item that places this block, then publish both. Players receive the item in their inventory." }
            },
        }
    };
    rsx! {
        section { class: "ce-preview", aria_labelledby: "ce-give-title",
            h3 { id: "ce-give-title", "Try it in the game" }
            {body}
            if allowed && !id.is_empty() {
                div { class: "ui-row",
                    Button { id: "ce-give-refresh", label: "Check servers again", icon: Glyph::Retry,
                        variant: ButtonVariant::Ghost, disabled: pending(), on_press: move |_| found.restart() }
                }
            }
        }
    }
}

/// The host's own reason per group. Only some reasons are about the pack.
#[component]
fn Reasons(
    groups: Vec<Blocked>,
    noun: &'static str,
    #[props(!optional)] network: Option<NetworkId>,
) -> Element {
    let environments: BTreeSet<_> = groups.iter().map(|g| g.environment.clone()).collect();
    rsx! {
        for (index, blocked) in groups.into_iter().enumerate() {
            div { key: "{index}",
                p { "This {noun} is published, but {blocked.group} cannot load this version." }
                p { class: "ui-field-error", role: "alert", "{blocked.message}" }
                if blocked.retrying { p { "The host tries again by itself." } }
            }
        }
        p { "If the message is about the pack, check which files need attention." }
        for environment in environments {
            Button { key: "{environment}", label:format!("Check the pack in {}",environment_label(&environment)), shell_link: true, icon: Glyph::ArrowRight,
                href: screen(network, environment.clone(), "packs") }
        }
    }
}

/// A Kraken page of the network in one environment.
fn screen(network: Option<NetworkId>, environment: String, name: &str) -> String {
    Route::Kraken {
        network: network.map(|id| id.to_string()),
        environment: (environment != "dev").then_some(environment),
        screen: Some(name.into()),
        schema: None,
        version: None,
        entry: None,
        draft: None,
    }
    .to_string()
}

/// A missing publication with the way to the publish page.
#[component]
fn Publish(text: String, environment: String) -> Element {
    let session = use_context::<Session>();
    let href = screen(session.network, environment, "review");
    rsx! {
        p { "{text}" }
        Button { label: "Open the publish page", href, shell_link: true, icon: Glyph::ArrowRight }
    }
}

#[component]
fn Form(servers: Vec<Server>, noun: &'static str, pending: Signal<bool>) -> Element {
    let session = use_context::<Session>();
    // An instance ID. The list can change order after "Check servers again".
    let mut selected = use_signal(String::new);
    let mut player = use_signal(String::new);
    let mut count = use_signal(|| "1".to_owned());
    let mut pending = pending;
    let mut answer = use_signal(|| None::<Answer>);
    let Some(server) = chosen(&servers, &selected.read()).cloned() else {
        return rsx! {};
    };
    let instance = server.instance();
    let limit = server.limit;
    let valid = amount(&count(), limit);
    let options = servers
        .iter()
        .map(|server| Choice::new(server.instance(), server.label.clone()))
        .collect::<Vec<_>>();
    let give = move |_| {
        let (Some(count), false) = (valid, pending()) else {
            return;
        };
        let server = server.clone();
        // Every press is a delivery of its own, so the button stays inactive
        // until this one has an outcome or the waiting ends.
        pending.set(true);
        answer.set(None);
        spawn(async move {
            let client = (session.client)();
            let result = deliver(&client, &server, &player(), count).await;
            let receipt = match result {
                Ok(receipt) => receipt,
                Err(error) => {
                    if error.code == ErrorCode::Unauthorized {
                        session.expired.call(());
                    }
                    answer.set(Some(Answer::Refused(error.message)));
                    pending.set(false);
                    return;
                }
            };
            answer.set(Some(Answer::Good(QUEUED.into())));
            let mut lookup = server.deployment.clone();
            if let Some(fields) = lookup.as_object_mut() {
                fields.remove("release");
            }
            lookup["request"] = receipt["request"].clone();
            let mut known = None;
            for _ in 0..5 {
                live::wait(1_000).await;
                let status = client.read::<Value>("item.delivery.get", &lookup).await;
                known = status.ok().and_then(|r| outcome(&text(&r.output)));
                if known.is_some() {
                    break;
                }
            }
            answer.set(Some(known.unwrap_or(Answer::Good(SILENT.into()))));
            pending.set(false);
        });
    };
    rsx! {
        p { class: "ui-field-help", "Enter your name or another player’s. You’ll get the published {noun}, without changes waiting here." }
        div { class: "ce-target",
            if options.len() > 1 {
                Select { id: "ce-give-server", label: "Server", value: instance, options, disabled: pending(),
                    on_select: move |value| selected.set(value) }
            } else if let Some(server) = options.first() {
                p { "Server · {server.label}" }
            }
            TextField { id: "ce-give-player", label: "Player name", value: player(), required: true, disabled: pending(),
                hint: "Must be online on this server. A UUID works too.",
                on_edit: move |value| player.set(value) }
            NumberField { id: "ce-give-count", label: "Amount", value: count(), min: 1, max: i32::from(limit), required: true, disabled: pending(),
                hint: format!("One stack holds up to {limit}."),
                error: valid.is_none().then(|| format!("Enter a whole number from 1 to {limit}.")),
                on_edit: move |value| count.set(value) }
        }
        div { class: "ui-row",
            Button { id: "ce-give-send", label: "Give to player", variant: ButtonVariant::Primary, loading: pending(),
                disabled: valid.is_none() || player.read().trim().is_empty(), on_press: give }
        }
        match answer() {
            Some(Answer::Good(message)) => rsx! { p { role: "status", "{message}" } },
            Some(Answer::Refused(message)) => rsx! { p { class: "ui-field-error", role: "alert", "{message}" } },
            None => rsx! {},
        }
    }
}
