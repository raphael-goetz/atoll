//! What the page needs to know besides the entry: how many players there are,
//! which servers a publication would restart, and which drafts are open.
use atoll_client::Client;
use atoll_types::{ApiError, ErrorCode, GroupId, NetworkId, ReleaseId};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{
    entry::{Change, LIST, MOTD, Published},
    publish::{self, DOOR, ENVIRONMENT},
};
use crate::{control, instances::read, words::ServerNames};

/// The places that `atoll up` gives its first lobby.
const SEATS: u32 = 20;
const LIVE_UPDATES: &str = "content.reload";
const MAPS: &str = "map.template.get";

/// Where unpublished work on the same texts comes from.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Origin {
    /// This account made it on this page.
    Own,
    /// Another account made it on this page.
    Other,
    Content,
}

/// An open draft that changes what this page changes.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Waiting {
    pub draft: String,
    pub origin: Origin,
    pub status: String,
}

impl Waiting {
    pub(super) fn words(&self) -> &'static str {
        match (self.origin, self.status.as_str()) {
            (Origin::Content, _) => {
                "There are unpublished changes to this in Content. They stay there. When you save them again, Content combines them with what is published here."
            }
            (Origin::Own, "in_review") => "Your change waits for approval.",
            (Origin::Own, "approved") => "Your change waits to be published.",
            (Origin::Own, "changes_requested") => "Somebody asked you to rework your change.",
            (Origin::Own, _) => "Your last change was not finished.",
            (Origin::Other, "in_review") => "Somebody else’s change waits for approval.",
            (Origin::Other, "approved") => "Somebody else’s change waits to be published.",
            (Origin::Other, _) => "Somebody else’s change is not finished.",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Around {
    /// Unknown without the right to see how many people play.
    pub online: Option<u32>,
    pub seats: u32,
    /// Servers that start anew for the publication.
    pub restarts: Vec<String>,
    /// Games that start new servers and finish their rounds first.
    pub rounds: Vec<String>,
    /// This account may not see everything that decides about a restart.
    pub unknown: bool,
    /// Only the team can join, and the list says so instead of this entry.
    pub closed: bool,
    pub waiting: Vec<Waiting>,
    /// What the newest own change that players do not see yet changes.
    pub mine: Option<Change>,
    /// The own drafts that a form which starts from there takes the place of.
    pub replaces: Vec<String>,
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

/// Whether servers with a map of the library start anew for a release. A lobby
/// goes on in play with the map release that its template names. With a channel
/// a new server may get another one than those that run, and `None` says that
/// this page can't tell.
fn restarts_for_map(kind: Option<&str>, template: &Value) -> Option<bool> {
    if kind != Some("lobby") {
        return Some(true);
    }
    template["sources"]
        .as_array()?
        .iter()
        .all(|source| source["selector"]["release"].is_string())
        .then_some(false)
}

/// Whether a map keeps these servers from taking a release in play. `None`
/// also if this account may not read the maps. The catalog lists the operation
/// for everybody who reads the network, and only the call tells.
async fn starts_anew(
    client: &Client,
    network: NetworkId,
    group: &Group,
    can: &impl Fn(&str) -> bool,
) -> Result<Option<bool>, ApiError> {
    if !can(MAPS) {
        return Ok(None);
    }
    let input = json!({
        "network_id":network,"template_id":group.template_id,"revision":group.revision
    });
    match read::<Value>(client, MAPS, &input).await {
        Ok(template) => Ok(restarts_for_map(group.kind.as_deref(), &template)),
        Err(error) if error.code == ErrorCode::NotFound => Ok(Some(false)),
        Err(error) if error.code == ErrorCode::Forbidden => Ok(None),
        Err(error) => Err(error),
    }
}

async fn waiting(
    client: &Client,
    rows: &[Value],
    now: &Published,
) -> Result<Vec<Waiting>, ApiError> {
    let ids: Vec<_> = [&now.list, &now.motd]
        .into_iter()
        .flatten()
        .map(|entry| entry.id.as_str())
        .collect();
    // Another entry of the same type changes nothing while one is published.
    let first: &[&str] = match (&now.list, &now.motd) {
        (Some(_), _) => &[],
        (None, Some(_)) => &[LIST],
        (None, None) => &[LIST, MOTD],
    };
    let mut found = Vec::new();
    for row in rows {
        let touches = row["changes"].as_array().is_some_and(|changes| {
            changes.iter().any(|change| {
                first.iter().any(|schema| change["schema"] == *schema)
                    || ids.iter().any(|id| change["id"] == *id)
            })
        });
        let origin = if publish::ours(row) {
            if publish::may_close(client, row).await? {
                Origin::Own
            } else {
                Origin::Other
            }
        } else if touches {
            Origin::Content
        } else {
            continue;
        };
        found.push(Waiting {
            draft: row["draft_id"].as_str().unwrap_or_default().into(),
            origin,
            status: row["status"].as_str().unwrap_or_default().into(),
        });
    }
    Ok(found)
}

/// Everybody on the network, counted like on Home and in the real list.
/// Somebody who waits for a game is on none of the servers.
async fn online(client: &Client, can: impl Fn(&str) -> bool) -> Result<Option<u32>, ApiError> {
    let (operation, input, field) = if can("insights.activity") {
        ("insights.activity", json!({}), "online")
    } else if can("player.directory") {
        ("player.directory", json!({"limit":1}), "total")
    } else {
        return Ok(None);
    };
    let answer: Value = read(client, operation, &input).await?;
    Ok(answer[field].as_u64().and_then(|n| n.try_into().ok()))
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
    if can(DOOR) {
        around.closed = publish::closed(client).await?;
    }
    around.online = online(client, &can).await?;
    if can("kraken.draft.list") {
        let rows = publish::drafts(client).await?;
        around.waiting = waiting(client, &rows, now).await?;
        for waiting in around.waiting.iter().filter(|w| w.origin == Origin::Own) {
            let row = rows.iter().find(|row| row["draft_id"] == waiting.draft);
            let change = match row {
                Some(row) => publish::proposed(client, row, now).await?,
                None => None,
            };
            // Only replace work the form can actually carry forward.
            if let Some(change) = change
                && (change.lines.is_none() || now.text().is_ok())
            {
                around.replaces.push(waiting.draft.clone());
                around.mine = Some(change);
                break;
            }
        }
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
        let anew = if live {
            starts_anew(client, network, group, &can).await?
        } else {
            Some(true)
        };
        match anew {
            Some(true) => around.restarts.push(name),
            Some(false) => {}
            None => around.unknown = true,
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
        let servers = |names: &[String]| match names {
            [one] => format!("The server {one} starts"),
            many => format!("The servers {} start", listed(many)),
        };
        if !self.restarts.is_empty() {
            lines.push(format!(
                "{} again for this. Players there move to another lobby or have to join again.",
                servers(&self.restarts)
            ));
        }
        if !self.rounds.is_empty() {
            lines.push(format!(
                "New servers start for {}. Running rounds finish first.",
                listed(&self.rounds)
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

#[cfg(test)]
mod tests {
    use super::*;

    /// See "Which changes are live" in docs/architecture/content-delivery.md.
    #[test]
    fn only_a_lobby_goes_on_with_the_map_that_its_template_names() {
        let source = |selector: Value| json!({"map":"map_1","selector":selector});
        let fixed = json!({"sources":[source(json!({"release":"mrl_1"}))]});
        let channel = json!({"sources":[
            source(json!({"release":"mrl_1"})), source(json!({"channel":"live"}))
        ]});
        assert_eq!(restarts_for_map(Some("lobby"), &fixed), Some(false));
        assert_eq!(restarts_for_map(Some("lobby"), &channel), None);
        assert_eq!(restarts_for_map(Some("lobby"), &json!({})), None);
        for kind in [Some("dev"), Some("build"), None] {
            assert_eq!(restarts_for_map(kind, &fixed), Some(true), "{kind:?}");
        }
    }
}
