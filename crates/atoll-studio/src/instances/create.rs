//! Add a server using published, network-local inputs. Each write gets its
//! own review. A cancelled launch can resume from a reserved name or a
//! matching publication without editing another server's version.
use std::collections::BTreeMap;

use atoll_client::Client;
use atoll_types::{ApiError, GroupId, NetworkId, TemplateId};
use atoll_ui::{
    Button, ButtonVariant, Choice as OptionItem, NumberField, Scope, Select, TextField,
    page::{Choice, Steps, Trouble, Waiting},
};
use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{Proposal, ReviewedChange, failure, groups::allowed};
use crate::{Route, control, live, workspace::Session};

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub(super) struct Template {
    pub id: TemplateId,
    pub name: String,
    pub revisions: BTreeMap<u64, Value>,
}

#[derive(Clone, Deserialize, PartialEq)]
struct Environment {
    name: String,
    production: bool,
}

#[derive(Clone, PartialEq)]
struct Choices {
    templates: Vec<Template>,
    environments: Vec<Environment>,
}

async fn choices(client: &Client, network: NetworkId) -> Result<Choices, ApiError> {
    let input = json!({"network_id":network});
    let templates = control::list(client, "template.list", input.clone()).await?;
    let environments = control::list(client, "environment.list", input).await?;
    Ok(Choices {
        templates,
        environments,
    })
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    Lobby,
    Survival,
    Build,
    Development,
}

impl Kind {
    fn title(self) -> &'static str {
        match self {
            Self::Lobby => "Lobby",
            Self::Survival => "Survival",
            Self::Build => "Build",
            Self::Development => "Development",
        }
    }

    fn detail(self) -> &'static str {
        match self {
            Self::Lobby => "Welcome players to the network.",
            Self::Survival => "Keep a world and its progress.",
            Self::Build => "Build together in a saved world.",
            Self::Development => "Try changes in private.",
        }
    }

    fn key(self) -> &'static str {
        match self {
            Self::Lobby => "lobby",
            Self::Survival => "survival",
            Self::Build => "build",
            Self::Development => "dev",
        }
    }

    fn world(self) -> &'static str {
        match self {
            Self::Lobby => "read_only",
            Self::Survival | Self::Build => "writable",
            Self::Development => "copy_on_write",
        }
    }
}

/// The world of a development server is a copy that nobody saves.
const TEMPORARY: &str = "What you build here is gone when the server stops.";

/// Says it before somebody builds for an afternoon, with the way to a world
/// that stays.
#[component]
pub(super) fn Temporary(network: NetworkId) -> Element {
    let maps = allowed(&use_context::<Session>(), "map.list");
    rsx! {
        p { class: "servers-policy", "{TEMPORARY} To build something that stays, "
            if maps { Link { to: Route::maps(Some(network)), "use a map" } } else { "use a map" }
            "."
        }
    }
}

fn server_name(value: &str) -> Option<String> {
    let key = value
        .split_whitespace()
        .collect::<Vec<_>>()
        .join("-")
        .to_ascii_lowercase();
    ((1..=64).contains(&key.len())
        && key
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'-' | b'_')))
    .then_some(key)
}

#[derive(Clone, Debug, PartialEq)]
struct Launch {
    network: NetworkId,
    kind: Kind,
    name: String,
    environment: String,
    seats: u32,
}

#[derive(Clone, Debug, PartialEq)]
enum Stage {
    Reserve(Value),
    Publish(TemplateId, Value),
    Start(TemplateId, u64),
}

impl Launch {
    // Atoll up publishes one flat, unbound lobby and one development recipe.
    // Reuse only their runtime, config and budget. Never inherit a game's
    // component, service secrets, release, map or admission counters.
    fn starter(&self, templates: &[Template]) -> Option<Value> {
        let local = blake3::hash(b"atoll:local-server:v1").to_hex().to_string();
        let base = templates
            .iter()
            .find(|t| t.name == "lobby")
            .and_then(|t| t.revisions.get(&1))
            .filter(|m| {
                m["distro"] == "lobby"
                    && m["runtime_digest"] == local
                    && m["configuration"].is_string()
                    && m["resources"].is_object()
            })?;
        let required = if self.kind == Kind::Development {
            vec!["dev_debug", "hot_reload"]
        } else {
            vec![]
        };
        Some(json!({
            "runtime_digest": base["runtime_digest"], "protocol": base["protocol"],
            "configuration": base["configuration"], "resources": base["resources"],
            "distro": self.kind.key(), "world": self.kind.world(), "required_capabilities":required,
            "capacity": {"players":self.seats},
        }))
    }

    fn first(&self, templates: &[Template]) -> Result<Stage, &'static str> {
        let matching =
            |m: &Value| m["distro"] == self.kind.key() && m["capacity"]["players"] == self.seats;
        let existing = templates.iter().find(|t| t.name == self.name);
        if let Some(t) = existing
            && let Some((&revision, manifest)) = t.revisions.last_key_value()
        {
            if matching(manifest) {
                return Ok(Stage::Start(t.id, revision));
            }
            return Err("That name already has different server settings. Choose another name.");
        }
        if let Some(manifest) = self.starter(templates) {
            return Ok(match existing {
                Some(t) => Stage::Publish(t.id, manifest),
                None => Stage::Reserve(manifest),
            });
        }
        Err(
            "This network has no starter settings. Publish a matching version with this name in the developer console first.",
        )
    }

    fn proposal(&self, stage: &Stage) -> Proposal {
        let (operation, title, input) = match stage {
            Stage::Reserve(_) => (
                "template.create",
                format!("Reserve {}", self.name),
                json!({"network_id":self.network,"name":self.name}),
            ),
            Stage::Publish(id, manifest) => (
                "template.publish",
                format!("Save settings for {}", self.name),
                json!({"network_id":self.network,"template_id":id,"manifest":manifest}),
            ),
            Stage::Start(id, revision) => (
                "group.create",
                format!("Add {}", self.name),
                json!({"network_id":self.network,"name":self.name,"environment":self.environment,
                    "kind":self.kind.key(),"template_id":id,"revision":revision}),
            ),
        };
        Proposal {
            operation,
            title,
            input,
            destructive: false,
            scope: Scope {
                network: self.network.to_string(),
                environment: self.environment.clone(),
                target: self.name.clone(),
            },
        }
    }

    fn explanation(&self, stage: &Stage) -> String {
        let kind = self.kind.title();
        let seats = atoll_ui::format_quantity(self.seats as usize, "player", "players");
        let name = &self.name;
        match stage {
            Stage::Publish(..) if self.kind == Kind::Development => format!(
                "Save the settings of {name} with room for {seats}. {TEMPORARY} You can start it after the next review."
            ),
            Stage::Reserve(_) => format!(
                "Reserve the name {name} for the settings of a {kind} server for {seats}. You’ll review the settings and the server separately. If you stop here, the name stays reserved."
            ),
            Stage::Publish(..) => format!(
                "Save a flat world for {name} with room for {seats}. It uses the starter server’s processor and memory limits. You can start it after the next review."
            ),
            Stage::Start(_, revision) => {
                let action = match self.kind {
                    Kind::Build => "It stays asleep until needed.",
                    Kind::Development => {
                        "It starts now and stops after 30 minutes empty. What you build here is gone when the server stops."
                    }
                    _ => "Atoll will keep one copy running.",
                };
                format!(
                    "Add {name} as a {kind} server for {seats} using version {revision}. {action}"
                )
            }
        }
    }
}

impl Stage {
    fn next(self, receipt: &Value) -> Result<Self, &'static str> {
        let invalid =
            "Atoll saved this step but couldn’t verify the result. Reopen Add servers to continue.";
        match self {
            Self::Reserve(manifest) => {
                let id = serde_json::from_value(receipt["id"].clone()).map_err(|_| invalid)?;
                Ok(Self::Publish(id, manifest))
            }
            Self::Publish(id, _) if receipt["template_id"] == json!(id) => {
                let version = receipt["revision"]
                    .as_u64()
                    .filter(|n| *n > 0)
                    .ok_or(invalid)?;
                Ok(Self::Start(id, version))
            }
            _ => Err(invalid),
        }
    }
}

#[component]
pub(super) fn AddServers(
    network: NetworkId,
    fresh: bool,
    names: Vec<String>,
    on_cancel: EventHandler<()>,
    on_created: EventHandler<()>,
) -> Element {
    let session = use_context::<Session>();
    let client = session.client;
    let (options, retry) = live::use_kept(move || async move { choices(&client(), network).await });
    let mut step = use_signal(|| 1usize);
    let mut kind = use_signal(|| Kind::Lobby);
    let mut name = use_signal(String::new);
    let mut seats = use_signal(|| "20".to_owned());
    let mut environment = use_signal(String::new);
    let mut problem = use_signal(|| None::<String>);
    let mut review = use_signal(|| None::<(Launch, Stage)>);
    let navigator = use_navigator();
    let can_reserve = allowed(&session, "template.create");
    let can_publish = allowed(&session, "template.publish");
    if let Some((launch, stage)) = review() {
        let proposal = launch.proposal(&stage);
        let explanation = launch.explanation(&stage);
        return rsx! {
            ReviewedChange { client, proposal, connected: fresh && session.connected(),
                sentences: vec![explanation],
                on_close: move |_| { review.set(None); retry.call(()); },
                on_result: move |receipt: Value| {
                    if matches!(stage, Stage::Start(..)) {
                        on_created.call(());
                        if let Ok(id) = serde_json::from_value::<GroupId>(receipt["id"].clone()) {
                            navigator.push(Route::group(Some(network), id));
                        }
                    } else {
                        match stage.clone().next(&receipt) {
                            Ok(next) => review.set(Some((launch.clone(), next))),
                            Err(message) => { review.set(None); problem.set(Some(message.to_owned())); retry.call(()); }
                        }
                    }
                }
            }
        };
    }
    let valid_name = server_name(&name());
    let selected = kind();
    let values = options.read();
    let loaded = values.value.as_ref();
    let targets = loaded
        .into_iter()
        .flat_map(|v| &v.environments)
        .filter(|env| selected != Kind::Development || (env.name == "dev" && !env.production))
        .collect::<Vec<_>>();
    let target = targets
        .iter()
        .find(|env| env.name == environment())
        .or_else(|| targets.iter().find(|e| !e.production))
        .or_else(|| targets.first())
        .map(|e| e.name.clone())
        .unwrap_or_default();
    let next = match step() {
        1 => "Name it",
        2 => "Choose how many players",
        _ => "What will happen",
    };
    let choose = target.clone();
    let mut advance = move || -> Result<(), &'static str> {
        if step() == 1 {
            step.set(2);
            return Ok(());
        }
        let name = valid_name
            .clone()
            .ok_or("Use up to 64 letters, numbers, spaces, hyphens or underscores.")?;
        if names.contains(&name) {
            return Err("There’s already a server with this name.");
        }
        if choose.is_empty() {
            return Err("Choose an available environment first.");
        }
        if step() == 2 {
            step.set(3);
            return Ok(());
        }
        let seats = seats()
            .parse::<u32>()
            .ok()
            .filter(|n| (1..=65_535).contains(n))
            .ok_or("Enter a whole number from 1 to 65,535.")?;
        let launch = Launch {
            network,
            kind: selected,
            name,
            environment: choose.clone(),
            seats,
        };
        let values = options.peek();
        let templates = &values
            .value
            .as_ref()
            .filter(|_| values.error.is_none())
            .ok_or("Wait for the server settings to load.")?
            .templates;
        let stage = launch.first(templates)?;
        if (matches!(stage, Stage::Reserve(_)) && !can_reserve)
            || (!matches!(stage, Stage::Start(..)) && !can_publish)
        {
            return Err("Ask an administrator to publish settings for this server first.");
        }
        review.set(Some((launch, stage)));
        Ok(())
    };
    rsx! {
        Steps { title: "Add servers", step: step(), of: 3, next, disabled:!fresh || (step()>1 && (loaded.is_none() || values.error.is_some())),
            on_cancel, on_back: move |_| { problem.set(None); step.set(step().saturating_sub(1).max(1)); },
            on_next: move |_| problem.set(advance().err().map(str::to_owned)),
            if let Some(at)=values.stale_since() {
                live::RefreshNotice {last_success:at,on_retry:retry}
            } else if let Some(error)=&values.error {
                Trouble { title: "Couldn’t load server settings", body: failure(error), on_retry: retry }
            }
            if step() == 1 {
                p { "What kind of server do you need?" }
                div { class: "servers-kinds",
                    for option in [Kind::Lobby, Kind::Survival, Kind::Build, Kind::Development] {
                        Choice { title: option.title(), detail: option.detail(), selected: selected == option,
                            on_select: move |_| { kind.set(option); problem.set(None); } }
                    }
                }
                if selected == Kind::Development { Temporary { network } }
                Button { label: "Make a game in Games", variant: ButtonVariant::Quiet, shell_link: true,
                    href: Route::games(Some(network), None).to_string() }
            } else if step() == 2 {
                TextField { id: "server-name", label: "Server name", value: name(), max_length: 64, required: true,
                    autofocus: true, hint: "Atoll saves names in lowercase and replaces spaces with hyphens.",
                    on_edit: move |value| { name.set(value); problem.set(None); } }
                match loaded {
                    None if values.error.is_none() => rsx! { Waiting { what: "Server settings" } },
                    Some(_) if targets.is_empty() => rsx! { p { "Set up an environment for this kind of server first." } },
                    Some(_) if targets.len() > 1 => rsx! {
                        Select { id: "server-environment", label: "Where should it run?", value: target,
                            options: targets.iter().map(|e| OptionItem::new(e.name.clone(), if e.production { format!("{} · Live", e.name) } else { e.name.clone() })).collect::<Vec<_>>(),
                            on_select: move |value| environment.set(value) }
                    },
                    _ => rsx! {},
                }
            } else {
                NumberField { id: "server-seats", label: "How many players can join at once?", value: seats(),
                    required: true, min: 1, max: 65_535, on_edit: move |value| { seats.set(value); problem.set(None); } }
            }
            if let Some(error) = problem() { p { role: "alert", "{error}" } }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_server_uses_only_starter_settings_and_the_reviewed_receipts() {
        let launch = Launch {
            network: NetworkId::generate(),
            name: server_name("Reef Survival").unwrap(),
            kind: Kind::Survival,
            environment: "prod".into(),
            seats: 40,
        };
        assert_eq!(launch.name, "reef-survival");
        assert!(server_name("../lobby").is_none());
        let mut starter = Template {
            id: TemplateId::generate(),
            name: "lobby".into(),
            revisions: BTreeMap::new(),
        };
        assert!(launch.first(&[starter.clone()]).is_err());
        starter.revisions.insert(1,json!({"distro":"lobby","runtime_digest":blake3::hash(b"atoll:local-server:v1").to_hex().to_string(),
           "configuration":"flat","protocol":1,"resources":{"cpu_millis":500},"component":"unrelated"}));
        let reserve = launch.first(&[starter.clone()]).unwrap();
        assert_eq!(launch.proposal(&reserve).operation, "template.create");
        let id = TemplateId::generate();
        let publish = reserve.next(&json!({"id":id})).unwrap();
        let request = launch.proposal(&publish);
        assert_eq!(request.operation, "template.publish");
        let manifest = &request.input["manifest"];
        assert_eq!(manifest["distro"], "survival");
        assert_eq!(manifest["world"], "writable");
        assert_eq!(manifest["capacity"]["players"], 40);
        assert!(manifest.get("component").is_none());
        assert!(
            publish
                .clone()
                .next(&json!({"template_id":starter.id,"revision":3}))
                .is_err()
        );
        assert!(launch.explanation(&publish).contains("Save a flat world"));
        let trial = Launch {
            kind: Kind::Development,
            ..launch.clone()
        };
        for stage in [&publish, &Stage::Start(id, 1)] {
            assert!(trial.explanation(stage).contains(TEMPORARY));
            assert!(!launch.explanation(stage).contains(TEMPORARY));
        }
        let start = publish
            .next(&json!({"template_id":id,"revision":3}))
            .unwrap();
        assert_eq!(launch.proposal(&start).operation, "group.create");
        let mut existing = Template {
            id,
            name: launch.name.clone(),
            revisions: BTreeMap::new(),
        };
        assert!(matches!(
            launch.first(&[starter, existing.clone()]),
            Ok(Stage::Publish(..))
        ));
        existing.revisions.insert(3, manifest.clone());
        assert_eq!(launch.first(&[existing]).unwrap(), start);
    }
}
