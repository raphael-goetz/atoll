//! Shared operator language. Match wire values here, never by replacing
//! substrings in a person's name, an address or a server-provided message.
use std::collections::{BTreeMap, BTreeSet};

use atoll_client::Client;
use atoll_types::{ApiError, ErrorCode, GroupId};
use atoll_ui::page::Mood;
use futures_util::{StreamExt, stream};
use serde::Deserialize;
use serde_json::json;

/// Short labels for the concepts used across pages.
pub fn term(key: &str) -> &str {
    match key {
        "group" | "server group" => "Server",
        "instance" | "replica" => "Copy",
        "scale" => "Change how many",
        "drain" => "Let players finish, then stop",
        "stop" => "Stop now",
        "queue" | "admission" => "Waiting players",
        "roster" => "In the round",
        "reconnect grace" | "reconnect_grace" => "Place kept for a lost connection",
        "deferral" => "Why players are waiting",
        "operation" => "Action",
        "plan" => "What will happen",
        "committed change" | "cursor" => "Latest changes",
        "kraken" | "Kraken CMS" => "Content",
        "schema" => "Type",
        "draft" => "Changed, not published",
        "release" => "Version",
        "consumer" => "Servers that use it",
        "node" => "Machine",
        "control" => "Atoll",
        "principal" => "Person or program",
        _ => key,
    }
}

/// Name the actual thing being edited. Unknown custom types keep their name.
pub fn entry(kind: &str) -> &str {
    match kind.strip_prefix("atoll.").unwrap_or(kind) {
        "item" => "Item",
        "block" => "Block",
        "furniture" => "Furniture",
        "mob" => "Mob",
        "sound" => "Sound",
        "scene" => "Scene",
        "font" => "Font",
        "message" => "Text",
        _ => kind,
    }
}

/// Public name of a server workload.
pub fn kind(value: &str) -> &str {
    match value {
        "lobby" => "Lobby",
        "arena" | "game" => "Game",
        "survival" => "Survival",
        "build" => "Build",
        "dev" | "development" => "Development",
        "limbo" => "Waiting room",
        "proxy" => "Proxy",
        _ => value,
    }
}

/// The world the proxy reports while a player has no server yet.
pub(crate) const WAITING_AREA: &str = "atoll:holding";

/// Where somebody is when no server name is known. A world can be an
/// internal key, and a key is never shown in place of a name.
pub(crate) fn place(world: &str) -> String {
    if world == WAITING_AREA {
        "In the waiting area".into()
    } else if world.is_empty()
        || world.contains([':', '/'])
        || world.starts_with("play-")
        || world.starts_with("game-")
    {
        "On a server".into()
    } else {
        world.into()
    }
}

/// Named release destination. Preserve custom environments.
pub fn environment(value: &str) -> &str {
    match value {
        "dev" | "development" => "Development",
        "prod" | "production" | "live" => "Live",
        _ => value,
    }
}

/// Display names for one network. Keep the actual group ID for every action.
#[derive(Default)]
pub(crate) struct ServerNames(BTreeMap<GroupId, ServedGame>);

/// The game a server runs, proven by the deployment and not by its name.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ServedGame {
    pub key: String,
    pub name: String,
    /// The copy for the team, not the one open to players.
    pub private: bool,
}

#[derive(Deserialize)]
struct Game {
    key: String,
    name: String,
    live: Option<Deployment>,
    development: Option<Deployment>,
}

#[derive(Deserialize)]
struct Deployment {
    group_id: GroupId,
}

impl ServerNames {
    /// Pass group names from group.list (or group.get) when game.get is available.
    /// A prefix suggests a game key but only its deployment proves ownership.
    pub(crate) async fn load<'a>(
        client: &Client,
        groups: impl IntoIterator<Item = &'a str>,
    ) -> Result<Self, ApiError> {
        let keys = groups
            .into_iter()
            .filter_map(|name| {
                name.strip_prefix("play-")
                    .or_else(|| name.strip_prefix("game-"))
            })
            .collect::<BTreeSet<_>>();
        let mut reads = stream::iter(keys)
            .map(|key| async move { client.read::<Game>("game.get", &json!({"key":key})).await })
            .buffer_unordered(2);
        let mut names = Self::default();
        while let Some(result) = reads.next().await {
            match result {
                Ok(response) => names.add(response.output),
                Err(error) if error.code == ErrorCode::Unauthorized => return Err(error),
                // Optional names must never prevent access to the console.
                Err(_) => {}
            }
        }
        Ok(names)
    }

    fn add(&mut self, game: Game) {
        for (deployment, private) in [(game.development, true), (game.live, false)] {
            if let Some(deployment) = deployment {
                let served = ServedGame {
                    key: game.key.clone(),
                    name: game.name.clone(),
                    private,
                };
                self.remember(deployment.group_id, served);
            }
        }
    }

    pub(crate) fn remember(&mut self, id: GroupId, game: ServedGame) {
        self.0.insert(id, game);
    }

    pub(crate) fn game(&self, id: GroupId) -> Option<&ServedGame> {
        self.0.get(&id)
    }

    pub(crate) fn server<'a>(&'a self, id: GroupId, fallback: &'a str) -> &'a str {
        self.0.get(&id).map_or(fallback, |game| game.name.as_str())
    }
}

/// Pass the running IDs of this group only (ready or allocated, intent run,
/// excluding retiring and canary copies). Order is independent of pagination,
/// table sort and the presence of stopped copies in the history.
pub(crate) fn copy_name<I: Ord>(
    server: &str,
    id: I,
    running: impl IntoIterator<Item = I>,
) -> String {
    let mut before = 0;
    let mut present = false;
    let mut several = false;
    for other in running {
        if other == id {
            present = true;
        } else {
            several = true;
            before += usize::from(other < id);
        }
    }
    if present && several {
        copy(server, before + 1)
    } else {
        server.to_owned()
    }
}

/// Format an already resolved ordinal. Use copy_name for instance lists.
pub fn copy(server: &str, ordinal: usize) -> String {
    format!("{server} {ordinal}")
}

/// Readiness against the current target.
pub fn running(count: u32, target: u32) -> String {
    format!("{count} of {target} running")
}

/// Fold replaced copies behind this disclosure.
pub fn older(count: usize) -> String {
    let noun = if count == 1 { "server" } else { "servers" };
    format!("{count} older {noun}, stopped")
}

/// State of a single copy, using the API's snake case spelling.
pub fn phase(value: &str) -> (&'static str, Mood) {
    match value {
        "pending" => ("Waiting for a machine", Mood::Idle),
        "assigned" | "preparing" => ("Getting ready", Mood::Idle),
        "starting" => ("Starting", Mood::Idle),
        "ready" => ("Ready, nobody on it", Mood::Good),
        "allocated" | "running" => ("Running", Mood::Good),
        "draining" => ("Emptying", Mood::Attention),
        "saving" => ("Saving", Mood::Idle),
        "stopped" => ("Stopped", Mood::Idle),
        "failed" => ("Failed", Mood::Bad),
        _ => ("Unknown", Mood::Idle),
    }
}

/// Short speed label. Missing or invalid measurements never imply good health.
pub fn speed(tps: f64) -> &'static str {
    if !tps.is_finite() || tps < 0. {
        "No sample"
    } else if tps > 19. {
        "Smooth"
    } else if tps >= 15. {
        "A little slow"
    } else {
        "Slow"
    }
}

/// A specific verb and the resource the person just reviewed.
pub fn action(verb: &str, target: &str) -> String {
    format!("{} {}", verb.trim(), target.trim())
        .trim()
        .to_owned()
}

/// Guidance for every shared API error. Keep the wire code in technical details.
pub fn error(code: ErrorCode) -> &'static str {
    match code {
        ErrorCode::Unauthorized => "Sign in again to continue.",
        ErrorCode::Forbidden => "Ask an administrator for access.",
        ErrorCode::RateLimited => "Too many requests. Wait a moment and try again.",
        ErrorCode::NotFound => "This could not be found. Check the link or return to the list.",
        ErrorCode::InvalidInput => "Check the highlighted fields and try again.",
        ErrorCode::Conflict => "This changed while you were working. Reload and review it again.",
        ErrorCode::Unavailable => "Check your connection and try again.",
        ErrorCode::Internal => "Atoll couldn’t finish this action. Try again or check the logs.",
    }
}

/// A non-API capacity limit needs a different remedy from a request limit.
pub fn capacity() -> &'static str {
    "There isn’t enough room. Free up space or add a machine, then try again."
}

/// Event envelopes carry only the operation name and an ordering cursor.
/// Do not invent a time, actor or target for the notification.
pub fn change(operation: &str) -> &'static str {
    match operation {
        "group.create" => "Created a server",
        "group.scale" => "Changed how many servers run",
        "instance.stop" => "Stopped a server",
        "role.create" => "Created a role",
        "role.assign" => "Changed team access",
        "network.create" => "Created a network",
        name if name.starts_with("kraken.") => "Content changed",
        name if name.starts_with("game.") => "A game changed",
        _ => "The network changed",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn running_names_use_stable_order_and_only_verified_game_deployments() {
        let live = GroupId::generate();
        let dev = GroupId::generate();
        let mut names = ServerNames::default();
        names.add(Game {
            key: "manor".into(),
            name: "Ghost House".into(),
            live: Some(Deployment { group_id: live }),
            development: Some(Deployment { group_id: dev }),
        });
        assert_eq!(names.server(dev, "game-manor"), "Ghost House");
        assert!(names.game(dev).unwrap().private && !names.game(live).unwrap().private);
        assert_eq!(names.game(live).unwrap().key, "manor");
        assert_eq!(
            names.server(GroupId::generate(), "play-manor"),
            "play-manor"
        );
        let name = names.server(live, "play-manor");
        assert_eq!(copy_name(name, 7, [7]), "Ghost House");
        assert_eq!(copy_name(name, 7, [7, 4]), "Ghost House 2");
        assert_eq!(copy_name(name, 4, [7, 4]), "Ghost House 1");
        assert_eq!(copy_name("lobby", 1, [7, 4]), "lobby");
    }

    #[test]
    fn names_refer_to_the_selected_thing_and_keep_custom_spelling() {
        assert_eq!(
            action("Restart", &copy("East gate", 2)),
            "Restart East gate 2"
        );
        assert_eq!(running(1, 2), "1 of 2 running");
        assert_eq!(older(1), "1 older server, stopped");
        assert_eq!(older(2), "2 older servers, stopped");
        assert_eq!(kind("arena"), "Game");
        assert_eq!(kind("dev"), "Development");
        assert_eq!(environment("prod"), "Live");
        assert_eq!(environment("Sandbox"), "Sandbox");
        assert_eq!(entry("atoll.item"), "Item");
        assert_eq!(entry("custom.Light"), "custom.Light");
        assert_eq!(place(WAITING_AREA), "In the waiting area");
        for key in ["", "atoll:lobby", "play-manor", "game-manor"] {
            assert_eq!(place(key), "On a server");
        }
        assert_eq!(place("Harbor"), "Harbor");
        assert_eq!(term("consumer"), "Servers that use it");
        assert_eq!(term("scale"), "Change how many");
        assert_eq!(term("cursor"), "Latest changes");
        assert_eq!(term("operation"), "Action");
    }

    #[test]
    fn health_and_guidance_do_not_rely_on_colour_or_codes() {
        assert_eq!(phase("ready"), ("Ready, nobody on it", Mood::Good));
        assert_eq!(phase("allocated"), ("Running", Mood::Good));
        assert_eq!(phase("draining"), ("Emptying", Mood::Attention));
        assert_eq!(phase("stopped"), ("Stopped", Mood::Idle));
        assert_eq!(phase("future").0, "Unknown");
        assert_eq!(speed(20.), "Smooth");
        assert_eq!(speed(19.), "A little slow");
        assert_eq!(speed(15.), "A little slow");
        assert_eq!(speed(14.99), "Slow");
        assert_eq!(speed(f64::NAN), "No sample");
        assert!(error(ErrorCode::Unauthorized).contains("Sign in"));
        assert!(capacity().contains("machine"));
    }
}
