//! What the page needs to know besides the entry: how many players there are,
//! which servers a publication would restart, and which drafts are open.
use atoll_client::Client;
use atoll_types::{ApiError, ErrorCode, GroupId, NetworkId, ReleaseId};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{
    entry::{LIST, MOTD, Published},
    publish::{self, ENVIRONMENT, NAME},
};
use crate::{control, instances::read, words::ServerNames};

/// The places that `atoll up` gives its first lobby.
const SEATS: u32 = 20;
const LIVE_UPDATES: &str = "content.reload";

/// An open draft that changes what this page changes.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Waiting {
    pub draft: String,
    /// It was made here.
    pub ours: bool,
    pub in_review: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Around {
    /// Unknown without the right to see the servers.
    pub online: Option<u32>,
    pub seats: u32,
    /// Servers that start anew for the publication.
    pub restarts: Vec<String>,
    /// Games that start new servers and finish their rounds first.
    pub rounds: Vec<String>,
    /// This account may not see which servers follow.
    pub unknown: bool,
    pub waiting: Vec<Waiting>,
}

#[derive(Deserialize)]
struct Group {
    id: GroupId,
    name: String,
    kind: Option<String>,
    template_id: String,
    revision: u64,
    #[serde(default)]
    capacity: Seats,
    content: Option<Follow>,
}

#[derive(Default, Deserialize)]
struct Seats {
    #[serde(default)]
    players: u32,
    #[serde(default)]
    matches: u32,
}

#[derive(Deserialize)]
struct Follow {
    follow: String,
}

#[derive(Deserialize)]
struct Server {
    group_id: GroupId,
    phase: control::Phase,
    runtime: Option<Runtime>,
}

#[derive(Deserialize)]
struct Runtime {
    connections: Option<u32>,
    release: Option<ReleaseId>,
    #[serde(default)]
    capabilities: Vec<String>,
}

impl Server {
    /// A server takes a new release in play only from the current one.
    fn updates_live(&self, release: &str) -> bool {
        self.runtime.as_ref().is_some_and(|runtime| {
            runtime.release.is_some_and(|id| id.to_string() == release)
                && runtime.capabilities.iter().any(|name| name == LIVE_UPDATES)
        })
    }
}

/// A group with a map of the library is replaced for each release.
async fn has_map(
    client: &Client,
    network: NetworkId,
    group: &Group,
    can: &impl Fn(&str) -> bool,
) -> Result<bool, ApiError> {
    if !can("template.get") {
        return Ok(true);
    }
    let input = json!({
        "network_id":network,"template_id":group.template_id,"revision":group.revision
    });
    match read::<Value>(client, "template.get", &input).await {
        Ok(_) => Ok(true),
        Err(error) if error.code == ErrorCode::NotFound => Ok(false),
        Err(error) if error.code == ErrorCode::Forbidden => Ok(true),
        Err(error) => Err(error),
    }
}

fn waiting(rows: &[Value], now: &Published) -> Vec<Waiting> {
    let ids: Vec<_> = [&now.list, &now.motd]
        .into_iter()
        .flatten()
        .map(|entry| entry.id.as_str())
        .collect();
    rows.iter()
        .filter_map(|row| {
            let ours = row["name"] == NAME;
            let touches = row["changes"].as_array().is_some_and(|changes| {
                changes.iter().any(|change| {
                    [LIST, MOTD]
                        .iter()
                        .any(|schema| change["schema"] == *schema)
                        || ids.iter().any(|id| change["id"] == *id)
                })
            });
            (ours || touches).then(|| Waiting {
                draft: row["draft_id"].as_str().unwrap_or_default().into(),
                ours,
                in_review: row["status"] == "in_review",
            })
        })
        .collect()
}

pub(super) async fn load(
    client: &Client,
    network: NetworkId,
    now: &Published,
    can: impl Fn(&str) -> bool,
) -> Result<Around, ApiError> {
    let mut around = Around {
        seats: SEATS,
        unknown: true,
        ..Around::default()
    };
    if can("kraken.draft.list") {
        around.waiting = waiting(&publish::drafts(client).await?, now);
    }
    if !can("group.list") || !can("instance.list") {
        return Ok(around);
    }
    let input = json!({"network_id":network});
    let groups = control::list::<Group>(client, "group.list", input.clone()).await?;
    let servers = control::list::<Server>(client, "instance.list", input).await?;
    around.unknown = false;
    let lobby = groups
        .iter()
        .filter(|group| group.kind.as_deref() == Some("lobby") && group.capacity.players > 0)
        .min_by_key(|group| (group.name != "lobby", group.name.clone()));
    if let Some(lobby) = lobby {
        around.seats = lobby.capacity.players;
    }
    around.online = Some(
        servers
            .iter()
            .filter_map(|server| server.runtime.as_ref()?.connections)
            .sum(),
    );
    let names = if can("game.get") {
        ServerNames::load(client, groups.iter().map(|group| group.name.as_str())).await?
    } else {
        ServerNames::default()
    };
    for group in &groups {
        if group.content.as_ref().map(|c| c.follow.as_str()) != Some(ENVIRONMENT) {
            continue;
        }
        let mut running = servers
            .iter()
            .filter(|server| server.group_id == group.id && !server.phase.terminal())
            .peekable();
        if running.peek().is_none() {
            continue;
        }
        let name = names.server(group.id, &group.name).to_owned();
        let hosts_rounds = match group.kind.as_deref() {
            Some("game" | "arena") => true,
            Some("dev") => group.capacity.matches > 0,
            _ => false,
        };
        if hosts_rounds {
            around.rounds.push(name);
            continue;
        }
        let live = now
            .release
            .as_deref()
            .is_some_and(|release| running.all(|server| server.updates_live(release)));
        if !live || has_map(client, network, group, &can).await? {
            around.restarts.push(name);
        }
    }
    Ok(around)
}

fn listed(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [one] => one.clone(),
        [first @ .., last] => format!("{} and {last}", first.join(", ")),
    }
}

impl Around {
    /// What players on the servers notice. Nothing if every server goes on.
    pub(super) fn notice(&self) -> Vec<String> {
        let mut lines = Vec::new();
        let verb = |names: &[String]| if names.len() == 1 { "starts" } else { "start" };
        if !self.restarts.is_empty() {
            lines.push(format!(
                "{} {} again for this. Players there move to another lobby or have to join again.",
                listed(&self.restarts),
                verb(&self.restarts)
            ));
        }
        if !self.rounds.is_empty() {
            lines.push(format!(
                "{} {} on new servers. Running rounds finish first.",
                listed(&self.rounds),
                verb(&self.rounds)
            ));
        }
        if self.unknown {
            lines.push(
                "Servers may start again for this. Players there may have to join again.".into(),
            );
        }
        lines
    }
}
