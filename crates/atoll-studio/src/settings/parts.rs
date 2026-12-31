//! Network-scoped parts. Staging a source and confirming the change are
//! separate actions. The review describes the exact version on the host.
mod source;

use atoll_types::NetworkId;
use atoll_ui::{
    Alert, AlertTone, Button, ButtonVariant, Checkbox, Switch,
    page::{Details, Mood, PageLink, Row, StateText, Waiting},
};
use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{
    Layout, Section,
    change::{Change, Save, refusal},
    kept::{RefreshNotice, use_kept},
    offers,
};
use crate::{Route, RouteName, instances::read, parts::Rows, workspace::Session};

#[derive(Clone, Deserialize)]
struct List {
    items: Vec<Part>,
}

#[derive(Clone, PartialEq, Deserialize)]
struct Part {
    id: String,
    version: String,
    enabled: bool,
    summary: String,
    problem: Option<String>,
}

#[derive(Clone, PartialEq, Deserialize)]
struct Description {
    #[serde(flatten)]
    part: Part,
    #[serde(default)]
    dismissible: bool,
    rights: Vec<String>,
    #[serde(default)]
    defines: Vec<String>,
    requires: Vec<String>,
    contributions: Vec<Contribution>,
    replacements: Vec<Replacement>,
    #[serde(default)]
    own_recipes: Vec<String>,
    #[serde(default)]
    lists: Vec<Rows>,
}

#[derive(Clone, PartialEq, Deserialize)]
struct Contribution {
    id: String,
    kind: String,
}

#[derive(Clone, PartialEq, Deserialize)]
struct Replacement {
    recipe: String,
    step: String,
    with: String,
}

const COMMAND: &str = "part.command.set";
pub(super) const RESET: &str = "part.recipe.reset";
pub(super) const DISMISS: &str = "part.problem.dismiss";

fn route(network: Option<NetworkId>, part: Option<String>) -> Route {
    Route::PartsSettings {
        network: network.map(|id| id.to_string()),
        part,
    }
}

// A part has no separate display title. Show its full name alongside
// this short label to distinguish two parts with the same last segment.
fn title(id: &str) -> String {
    let mut name = id.rsplit('.').next().unwrap_or(id).replace('_', " ");
    if let Some(first) = name.get_mut(..1) {
        first.make_ascii_uppercase();
    }
    name
}

fn status(part: &Part) -> Element {
    let (mood, text) = match part.enabled {
        true if part.problem.is_some() => (Mood::Attention, "Has a problem"),
        true => (Mood::Good, "On"),
        false => (Mood::Idle, "Off"),
    };
    rsx! { StateText { mood, text } }
}

#[component]
pub(crate) fn PartsSettings(network: Option<String>, part: Option<String>) -> Element {
    let session = use_context::<Session>();
    let detail = part.as_deref().map(|id| match id {
        "add" => "Add a part".into(),
        id => title(id),
    });
    let allowed = |op| offers(&session.catalog.read(), op);
    rsx! {
        Layout { section: Section::Parts, detail,
            match part.as_deref() {
                None => rsx! { Installed {} },
                Some("add") if allowed("part.install") => rsx! { Add {} },
                Some("add") => rsx! { p { "You don’t have permission to add a part." } },
                Some(id) if allowed("part.inspect") => rsx! { Inspect { key:"{id}", id } },
                Some(_) => rsx! { p { "You don’t have permission to see this part." } },
            }
        }
    }
}

#[component]
fn Installed() -> Element {
    let session = use_context::<Session>();
    let client = session.client;
    let (mut data, since) = crate::live::reads::use_display(
        move || session.query("part.list", json!({})),
        move || async move {
            crate::live::wait_until_visible().await;
            read::<List>(&client(), "part.list", &json!({})).await
        },
    );
    let link = |id| route(session.network, Some(id)).to_string();
    let result = data.read();
    rsx! {
        RefreshNotice { since }
        if since().is_some() { Button { label:"Try again", on_press:move |_|data.restart() } }
        match result.as_ref() {
            None => rsx! { Waiting { what:"Parts" } },
            Some(Err(error)) => rsx! {
                p { role:"alert", {refusal(error)} }
                Button { label:"Try again", on_press:move |_|data.restart() }
            },
            Some(Ok(list)) => rsx! {
                if list.items.is_empty() {
                    p { "This network has no parts yet." }
                } else {
                    nav { class:"settings-index", aria_label:"Installed parts",
                        for item in &list.items {
                            Row { key:"{item.id}",
                                title:format!("{} · {}", title(&item.id), item.version),
                                detail:format!("{} · {}", item.id, item.problem.as_ref().unwrap_or(&item.summary)),
                                href:link(item.id.clone()), actions:status(item) }
                        }
                    }
                }
                if offers(&session.catalog.read(), "part.install") {
                    Button { label:"Add a part", id:"part-add", variant:ButtonVariant::Game,
                        href:link("add".into()), shell_link:true }
                }
            },
        }
    }
}

#[component]
fn Add() -> Element {
    let request = use_signal(|| None::<Change>);
    let sending = use_signal(|| false);
    rsx! {
        source::Source { request, sending }
        if request.read().is_some() {
            Review { request, on_changed:move |_|{} }
        }
    }
}

#[component]
fn Inspect(id: String) -> Element {
    let session = use_context::<Session>();
    let client = session.client;
    let (mut data, since) = use_kept(move || {
        let input = json!({"id":id});
        async move { read::<Description>(&client(), "part.inspect", &input).await }
    });
    let result = data.read();
    rsx! {
        RefreshNotice { since }
        if since().is_some() { Button { label:"Try again", on_press:move |_|data.restart() } }
        match result.as_ref() {
            None => rsx! { Waiting { what:"Part" } },
            Some(Err(error)) => rsx! {
                p { role:"alert", {refusal(error)} }
                Button { label:"Try again", on_press:move |_|data.restart() }
            },
            Some(Ok(description)) => rsx! {
                PartPage { key:"{description.part.version}-{description.part.enabled}",
                    description:description.clone(), stale:since().is_some(), on_changed:move |_|data.restart() }
            },
        }
    }
}

#[component]
fn PartPage(description: Description, stale: bool, on_changed: EventHandler<()>) -> Element {
    let session = use_context::<Session>();
    let mut request = use_signal(|| None::<Change>);
    let sending = use_signal(|| false);
    let mut keep = use_signal(|| false);
    let allowed = |op| offers(&session.catalog.read(), op);
    let part = description.part;
    let (op, action) = if part.enabled {
        ("part.disable", "Turn off")
    } else {
        ("part.enable", "Turn on")
    };
    let toggle = json!({"id":part.id});
    let reset = toggle.clone();
    let seen = toggle.clone();
    let removal = json!({"id":part.id, "data":"keep"});
    let disabled = stale || !session.connected() || sending() || request.read().is_some();
    rsx! {
        div { class:"ui-row",
            {status(&part)}
            span { "{part.id} · Version {part.version}" }
            if allowed(op) {
                Button { id:"part-toggle", label:action, disabled, on_press:move |_| {
                    request.set(Some(Change { op, action:action.into(), input:toggle.clone(),
                        summary:String::new(), destructive:false }));
                } }
            }
        }
        if let Some(problem) = &part.problem {
            Alert { title:"This part has a problem", tone:AlertTone::Warning, body:problem.clone() }
            if description.dismissible && allowed(DISMISS) {
                Button { id:"part-seen", label:"I have seen this", disabled, on_press:move |_| {
                    request.set(Some(Change { op:DISMISS, action:"I have seen this".into(), input:seen.clone(),
                        summary:String::new(), destructive:false }));
                } }
            }
        }
        section { class:"ui-stack", h2 { "What it brings" }
            if !description.requires.is_empty() {
                p { "Needs " {description.requires.join(", ")} "." }
            }
            if description.contributions.is_empty() { p { "No contributions." } }
            for item in &description.contributions {
                Row { key:"{item.id}", title:title(&item.id), detail:format!("{} · {}", item.kind, item.id) }
            }
        }
        if part.enabled && !description.lists.is_empty() {
            section { class:"settings-block ui-stack", h2 { "For players" }
                p { "Menus, characters, floating text and items can open these lists. Choose the list when you make a menu in Content." }
                for row in &description.lists {
                    div { key:"{row.list}", class:"ui-stack",
                        strong { "{row.title}" }
                        if let Some(command) = &row.command {
                            Switch { id:"part-command-{command}", label:"Players can type /{command}", checked:row.on,
                                disabled:disabled || !allowed(COMMAND),
                                on_toggle:{
                                    let input = json!({"id":part.id, "list":row.list, "on":!row.on});
                                    let action = if row.on { "Turn off the command" } else { "Turn on the command" };
                                    move |_| request.set(Some(Change { op:COMMAND, action:action.into(), input:input.clone(),
                                        summary:String::new(), destructive:false }))
                                } }
                        }
                    }
                }
            }
        }
        if !description.replacements.is_empty() || !description.own_recipes.is_empty() {
            section { class:"settings-block ui-stack", h2 { "Recipe changes" }
                for recipe in &description.own_recipes {
                    p { "{recipe} runs in your own version. "
                        PageLink { href:Route::RecipeEditor { name:RouteName(recipe.clone()),
                            network:session.network.map(|id| id.to_string()) }.to_string(), "Open recipe" }
                    }
                }
                for change in &description.replacements {
                    p { "{change.recipe} uses {change.with} for the step {change.step}." }
                }
                if allowed(RESET) {
                    Button { id:"part-recipes", label:"Bring back the original recipes", disabled, on_press:move |_| {
                        request.set(Some(Change { op:RESET, action:"Bring back".into(), input:reset.clone(),
                            summary:String::new(), destructive:true }));
                    } }
                }
            }
        }
        section { class:"settings-block ui-stack", h2 { "Requested rights" }
            if description.rights.is_empty() { p { "No rights requested." } }
            else { p { {description.rights.join(", ")} } }
            if !description.defines.is_empty() {
                p { "This part defines " {description.defines.join(", ")} ". Owners and administrators hold these rights and can give them to others." }
            }
        }
        if allowed("part.update") && !stale {
            Details { label:"Update this part",
                source::Source { id:part.id.clone(), request, sending }
            }
        }
        if allowed("part.remove") {
            Details { label:"Remove this part",
                Checkbox { id:"part-keep", label:"Keep entries and saved progress after removal",
                    hint:"Removing a part cannot erase its data.", checked:keep(),
                    disabled, on_toggle:move |value|keep.set(value) }
                Button { id:"part-remove", label:"Remove", disabled:disabled || !keep(),
                    on_press:move |_|request.set(Some(Change { op:"part.remove", action:"Remove".into(),
                        input:removal.clone(), summary:String::new(), destructive:true })) }
            }
        }
        if request.read().is_some() {
            Review { request, on_changed }
        }
    }
}

#[component]
fn Review(request: Signal<Option<Change>>, on_changed: EventHandler<()>) -> Element {
    let mut session = use_context::<Session>();
    let nav = use_navigator();
    let Some(op) = request.read().as_ref().map(|change| change.op) else {
        return rsx! {};
    };
    if !offers(&session.catalog.read(), op) {
        return rsx! { p { role:"alert", "Your access changed. Open Parts again." } };
    }
    rsx! {
        Save { client:session.client, scope:session.scope(), request,
            on_saved:move |_| {
                session.query("part.list", json!({})).forget();
                session.refresh.restart();
                if matches!(op, "part.install" | "part.remove") {
                    nav.replace(route(session.network, None));
                } else {
                    on_changed.call(());
                }
            }
        }
    }
}

// The shared review displays five lines. Keep every changed name, every
// missing right and every affected user of the part within those lines.
pub(super) fn review(op: &str, changes: &Value) -> Vec<String> {
    let part = &changes["part"];
    let id = part["id"].as_str().unwrap_or("this part");
    let version = part["version"].as_str().unwrap_or_default();
    if op == DISMISS {
        let problem = changes["problem"].as_str().unwrap_or_default();
        return vec![format!("Take this away from {id}."), problem.to_owned()];
    }
    let verb = match op {
        "part.install" => "Install",
        "part.update" => "Update",
        "part.enable" => "Turn on",
        "part.disable" => "Turn off",
        COMMAND => "Change the commands of",
        RESET => "Bring back the original recipes of",
        _ => "Remove",
    };
    let mut lines = vec![match changes["previous_version"].as_str() {
        Some(old) if op == "part.update" && old != version => {
            format!("Update {id} from {old} to {version}.")
        }
        _ => format!("{verb} {id} · {version}."),
    }];
    let group = |keys: &[(&str, &str)]| crate::parts::lists(changes, keys);
    if let Some(network) = changes["network"].as_str() {
        lines[0].push_str(&format!(" Network {network}."));
    }
    if let Some(origin) = changes["origin"].as_str() {
        lines[0].push_str(&format!(" {origin}."));
    }
    let needs = group(&[("dependencies", "Needs")]);
    if !needs.is_empty() {
        lines[0].push(' ');
        lines[0].push_str(&needs);
    }
    for member in changes["coordinated"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
    {
        lines[0].push(' ');
        lines[0].push_str(member);
    }
    if matches!(op, "part.remove" | "part.disable") {
        lines.push("Entries and saved progress stay on this network.".into());
    } else {
        lines.push(group(&[
            ("rights", "Requested rights include"),
            ("defines", "Owners and administrators hold"),
            ("denied", "You can’t grant"),
        ]));
    }
    lines.push(group(&[
        ("added", "Adds"),
        ("changed", "Changes"),
        ("removed", "Removes"),
    ]));
    let notes = [
        crate::parts::notices(changes),
        group(&[("affected", "This affects")]),
    ];
    lines.push(notes.join(" ").trim().to_owned());
    lines.push(group(&[("blocked", "Cannot continue.")]));
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_review_keeps_every_change_and_blocker_above_technical_details() {
        let changes = json!({
            "network":"hub","origin":"Verified folder with lock digest abc","dependencies":["events.base 1.2.3 (pin)"],
            "coordinated":["Update the lock of events.client 1.0.0 using its installed files."],
            "part":{"id":"events.lobby","version":"2.0.0"},"previous_version":"1.0.0",
            "rights":["content.read"],"defines":["events.lobby.read"],"denied":["rewards.settle"],
            "added":["new page"],"changed":["rules"],"removed":["old table"],
            "affected":["lobby game"],"blocked":["remove the reference first"],
            "notices":["An earlier part left 2 records."],
            "digest":"not part of the summary"
        });
        let lines = review("part.update", &changes);
        assert!(lines.len() <= 5);
        let text = lines.join(" ");
        for phrase in [
            "Update events.lobby from 1.0.0 to 2.0.0",
            "Network hub",
            "Verified folder with lock digest abc",
            "Needs events.base 1.2.3 (pin)",
            "Update the lock of events.client 1.0.0",
            "content.read",
            "Owners and administrators hold events.lobby.read",
            "You can’t grant rewards.settle",
            "new page",
            "rules",
            "old table",
            "An earlier part left 2 records. This affects lobby game.",
            "remove the reference first",
        ] {
            assert!(text.contains(phrase), "{text}");
        }
        assert!(!text.contains("not part of the summary"));
    }

    #[test]
    fn a_command_is_named_in_its_own_review() {
        let changes = json!({"part":{"id":"trail.beacon_quests","version":"1.0.0"},
            "changed":["the command /quests to off"]});
        let text = review(COMMAND, &changes).join(" ");
        assert!(
            text.contains("Change the commands of trail.beacon_quests"),
            "{text}"
        );
        assert!(
            text.contains("Changes the command /quests to off."),
            "{text}"
        );
        assert!(!text.contains("Remove"), "{text}");
    }
}
