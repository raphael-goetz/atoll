//! Fetch names only while search is in use. A result can open a page or
//! review workflow. It never issues a mutation or puts a name in a URL.
use std::rc::Rc;

use super::*;
use atoll_types::{ApiError, GroupId, players::PlayerRef};
use serde::Deserialize;
use serde_json::json;

#[derive(Deserialize)]
struct Game {
    key: String,
    name: String,
}

#[derive(Deserialize)]
struct Server {
    id: GroupId,
    name: String,
}

#[derive(Deserialize, PartialEq)]
struct Player {
    reference: PlayerRef,
    name: String,
}

#[derive(Deserialize, PartialEq)]
struct Directory {
    players: Vec<Player>,
    total: u32,
}

impl Directory {
    fn capped(&self) -> bool {
        self.total as usize > self.players.len()
    }
}

#[derive(Clone, Default, PartialEq)]
pub(super) struct Index {
    names: Vec<Command>,
    directory: Option<Rc<Directory>>,
    /// The title of the page about the machines.
    machine: Option<String>,
    new_item: Option<Command>,
}

/// What the search box asks the search on Players to do. The text can be a
/// name, so it travels here and never in the address.
#[derive(Clone, Copy)]
pub(crate) struct Lookup(pub Signal<Option<String>>);

/// The result for the page about the machines, whatever its title is.
const MACHINES: &str = "page-machines";
const FIND: &str = "Find a player";
const RESTRICT: &str = "Kick, mute or ban a player";

/// Both open Players with the cursor in its search. What to do with somebody
/// is in their panel.
pub(super) fn player_actions(
    session: Session,
    find: EventHandler<()>,
) -> Vec<crate::actions::Action> {
    use crate::actions::Action;
    let mut actions = Vec::new();
    if session.network.is_some() && allowed(session, "player.lookup") {
        actions.push(Action::callback(
            FIND,
            "look up a player session last visit player name",
            Glyph::Players,
            find,
        ));
        if allowed(session, "sanction.issue") {
            actions.push(Action::callback(
                RESTRICT,
                "ban a player moderation sanction warn confine punish",
                Glyph::Shield,
                find,
            ));
        }
    }
    actions
}

/// If somebody could be called this. Studio looks up nothing else.
fn could_be_a_name(text: &str) -> bool {
    let name = text.strip_prefix('.').unwrap_or(text);
    (1..=16).contains(&name.chars().count())
        && name.chars().all(|c| c.is_alphanumeric() || c == '_')
}

fn link(id: String, label: String, context: &str, icon: Glyph, route: Route) -> Command {
    Command {
        id,
        group: "Do".into(),
        label,
        context: context.into(),
        icon,
        shortcut: None,
        intent: CommandIntent::Navigate(route.to_string()),
    }
}

/// Parts of a settings page that people look for by their own name.
pub(super) fn sections(
    network: Option<NetworkId>,
    catalog: &[OperationDescriptor],
    backups: bool,
) -> Vec<Command> {
    let section = |id: &str, group: &str, label: &str, words: &str, icon, address| Command {
        id: id.into(),
        group: group.into(),
        label: label.into(),
        context: words.into(),
        icon,
        shortcut: None,
        intent: CommandIntent::Navigate(address),
    };
    let mut commands = Vec::new();
    if backups {
        let page = Route::NetworkSettings {
            network: network.map(|id| id.to_string()),
            open: None,
        };
        // The fragment keeps this apart from the page itself among the
        // recent choices.
        commands.push(section(
            "page-backups",
            "Go to",
            "Backups",
            "backup restore save copy",
            Glyph::Box,
            format!("{page}#backups"),
        ));
    }
    if network.is_some() {
        let page = Route::JoiningSettings {
            network: network.map(|id| id.to_string()),
        };
        if catalog.iter().any(|op| op.capability == "network.write") {
            commands.push(section(
                "let-friends-join",
                "Do",
                "Let friends join",
                "invite address router port forward join",
                Glyph::Players,
                format!("{page}#friends"),
            ));
        }
        if catalog.iter().any(|op| op.name == "network.access.get") {
            commands.push(section(
                "page-who-can-join",
                "Go to",
                "Who can join",
                "guest list whitelist closed door password",
                Glyph::Lock,
                format!("{page}#who"),
            ));
        }
    }
    commands
}

fn allowed(session: Session, name: &str) -> bool {
    session.catalog.read().iter().any(|op| op.name == name)
}

// A missing directory must not prevent use of the other results.
fn result<T>(session: Session, response: Result<T, ApiError>) -> Option<T> {
    match response {
        Ok(value) => Some(value),
        Err(error) => {
            if error.code == ErrorCode::Unauthorized {
                session.expired.call(());
            }
            None
        }
    }
}

async fn online(session: Session, query: &str) -> Option<Rc<Directory>> {
    let mut input = json!({"limit":500});
    if !query.is_empty() {
        input["query"] = json!(query);
    }
    let answer = crate::instances::read(&(session.client)(), crate::staff::DIRECTORY, &input).await;
    session.checked("search.players", &answer);
    answer.ok().map(Rc::new)
}

async fn load(session: Session, network: NetworkId) -> Index {
    let client = (session.client)();
    let mut index = Index::default();
    let games_available = crate::games::available(&session.catalog.read());
    if games_available
        && let Some(games) = result(
            session,
            client.read::<Vec<Game>>("game.list", &json!({})).await,
        )
    {
        for (i, game) in games.output.into_iter().enumerate() {
            let Ok(game_key) = game.key.parse() else {
                continue;
            };
            let route = Route::Game {
                game_key,
                network: Some(network.to_string()),
                tab: None,
            };
            index.names.push(link(
                format!("game-{i}"),
                format!("Open {}", game.name),
                "Games",
                Glyph::Play,
                route,
            ));
        }
    }
    if allowed(session, "group.list")
        && allowed(session, "group.get")
        && let Some(servers) = result(
            session,
            control::list::<Server>(&client, "group.list", json!({"network_id":network})).await,
        )
    {
        for (i, server) in servers.into_iter().enumerate() {
            index.names.push(link(
                format!("server-{i}"),
                format!("Open {}", server.name),
                "Servers",
                Glyph::Servers,
                Route::group(Some(network), server.id),
            ));
        }
    }
    if allowed(session, crate::staff::DIRECTORY) {
        index.directory = online(session, "").await;
    }
    if allowed(session, "node.list") {
        index.machine = Some(
            result(session, crate::machines::title(&client, network).await)
                .unwrap_or_else(|| "Machines".into()),
        );
    }
    if allowed(session, "kraken.schema.list")
        && allowed(session, "kraken.draft.create")
        && allowed(session, "kraken.draft.add")
        && let Some(rows) = result(
            session,
            crate::kraken::collect(&client, "kraken.schema.list", json!({})).await,
        )
        && let Some(version) = rows
            .iter()
            .filter(|row| row["schema"] == "atoll.item")
            .filter_map(|row| row["version"].as_u64())
            .filter_map(|version| u32::try_from(version).ok())
            .max()
    {
        index.new_item = Some(link(
            "new-item".into(),
            "New item".into(),
            "Content create add",
            Glyph::Plus,
            Route::new_item(network, version),
        ));
    }
    index
}

pub(super) fn use_index(
    session: Session,
    open: Signal<bool>,
    mut query: Signal<String>,
) -> (Index, Option<String>) {
    use_effect(move || {
        if !open() && !query.peek().is_empty() {
            query.set(String::new());
        }
    });
    let data = use_resource(move || async move {
        if open()
            && let Some(network) = session.network
        {
            load(session, network).await
        } else {
            Index::default()
        }
    });
    let name = use_memo(move || {
        if !open() || session.network.is_none() || !allowed(session, crate::staff::DIRECTORY) {
            return None;
        }
        let text = query.read();
        let text = text.trim();
        could_be_a_name(text).then(|| text.to_lowercase())
    });
    // Keep page and action discovery independent of typing. The directory
    // filters names before applying its limit, including every prefix match.
    let narrowed = use_resource(move || async move {
        let prefix = name()?;
        if !data.read().as_ref()?.directory.as_ref()?.capped() {
            return None;
        }
        #[cfg(target_arch = "wasm32")]
        live::wait(225).await;
        let directory = online(session, &prefix).await;
        Some((prefix, directory))
    });
    let items = data.read();
    let mut index = if open() && !data.pending() {
        items.clone().unwrap_or_default()
    } else {
        Index::default()
    };
    let Some(prefix) = name() else {
        return (index, None);
    };
    let checking = "Checking online players…";
    if data.pending() {
        return (index, Some(checking.into()));
    }
    if index.directory.as_deref().is_some_and(Directory::capped) {
        // Hide partial or stale choices until this prefix has its own answer.
        index.directory = None;
        let results = narrowed.read();
        let Some((_, directory)) = results
            .as_ref()
            .and_then(Option::as_ref)
            .filter(|(key, _)| *key == prefix && !narrowed.pending())
        else {
            return (index, Some(checking.into()));
        };
        index.directory.clone_from(directory);
    }
    let status = match &index.directory {
        None => Some("Couldn’t check online players. Try again.".into()),
        Some(list) if list.capped() => {
            Some("More players may match. Type more of the name.".into())
        }
        Some(_) => None,
    };
    (index, status)
}

impl Index {
    pub(super) fn commands(
        &self,
        session: Session,
        mut commands: Vec<Command>,
        pages: Vec<Command>,
    ) -> Vec<Command> {
        // The open panel offers the same thing for its player.
        let named = commands
            .iter()
            .any(|item| item.label.starts_with("Kick, mute or ban ") && item.label != RESTRICT);
        commands.retain(|item| !(named && item.label == RESTRICT));
        for item in &mut commands {
            let (id, group) = match item.label.as_str() {
                "Show technical details" | "Hide technical details" => {
                    ("technical-details", "Account")
                }
                "Latest changes" => ("latest-changes", "Account"),
                FIND => ("find-player", "Do"),
                RESTRICT => ("restrict-player", "Do"),
                _ => continue,
            };
            item.id = id.into();
            item.group = group.into();
        }
        // What the open page offers comes before what every page offers.
        commands.sort_by_key(|item| matches!(item.label.as_str(), FIND | RESTRICT));
        if let Some(machine) = &self.machine {
            commands.push(link(
                "how-full".into(),
                if machine == "Machines" {
                    "See how full the machines are".into()
                } else {
                    "See how full the machine is".into()
                },
                "check server capacity running copies groups memory",
                Glyph::Servers,
                Route::Machines {
                    network: session.network.map(|id| id.to_string()),
                },
            ));
        }
        if let Some(item) = &self.new_item
            && !commands.iter().any(|c| c.label == item.label)
        {
            commands.push(item.clone());
        }
        commands.extend(self.names.iter().cloned());
        commands.extend(pages.into_iter().filter_map(|mut item| {
            if item.id == MACHINES {
                item.label.clone_from(self.machine.as_ref()?);
            }
            Some(item)
        }));
        if allowed(session, crate::staff::DIRECTORY)
            && let Some(list) = &self.directory
        {
            for (i, player) in list.players.iter().enumerate() {
                commands.push(Command {
                    id: format!("online-{i}"),
                    group: "Players".into(),
                    label: player.name.clone(),
                    context: "Online".into(),
                    icon: Glyph::Players,
                    shortcut: None,
                    intent: CommandIntent::Inspect(player.reference.to_string()),
                });
            }
        }
        commands
    }

    /// The last line of a search that nobody online answers.
    pub(super) fn earlier(&self, session: Session, text: String) -> Option<Command> {
        let start = text.to_lowercase();
        let list = self.directory.as_ref()?;
        let known = list
            .players
            .iter()
            .any(|player| player.name.to_lowercase().starts_with(&start));
        let offered = !list.capped()
            && !known
            && could_be_a_name(&text)
            && ["player.list", "player.lookup"]
                .iter()
                .all(|name| allowed(session, name));
        offered.then(|| Command {
            id: "earlier-players".into(),
            group: "Players".into(),
            label: format!("Look for “{text}” among earlier players"),
            context: String::new(),
            icon: Glyph::Search,
            shortcut: None,
            intent: CommandIntent::Find(text),
        })
    }
}

/// Where the panel of a player opens. Chat and the Inbox stay as they are
/// behind it, with everything somebody typed there.
pub(super) fn panel(address: &str, network: Option<NetworkId>, reference: &str) -> Option<String> {
    let player: PlayerRef = reference.parse().ok()?;
    let page = address.split('#').next()?;
    let route: Route = page.parse().ok()?;
    if navigation::Place::of(&route) == navigation::Place::Players && !navigation::permalink(&route)
    {
        return Some(format!("{page}#player={player}"));
    }
    network.map(|network| crate::player::permalink(network, player))
}

#[component]
pub(super) fn CopyAddress(value: String) -> Element {
    let (copy, feedback) = atoll_ui::use_copy(value);
    crate::actions::use_actions(vec![crate::actions::Action::callback(
        "Copy the join address",
        "players server connect",
        Glyph::Copy,
        copy,
    )]);
    let receipts = use_context::<crate::actions::Feedback>();
    use_effect(move || {
        let message = feedback();
        if !message.is_empty() {
            receipts.copied(message);
        }
    });
    rsx! {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backups_need_access_and_joining_needs_its_page() {
        let network = Some(NetworkId::generate());
        assert!(
            sections(network, &[], false)
                .iter()
                .all(|c| c.label != "Backups")
        );
        let found = sections(network, &[], true);
        let entry = found.iter().find(|c| c.label == "Backups").unwrap();
        let CommandIntent::Navigate(address) = &entry.intent else {
            panic!("{entry:?}");
        };
        let route: Route = address.parse().unwrap();
        assert_eq!(route.network(), Ok(network));
        assert!(matches!(route, Route::NetworkSettings { .. }));
        // The page about joining belongs to one network.
        let access: OperationDescriptor = serde_json::from_value(json!({
            "name": "network.access.get", "version": 1, "summary": "", "description": "",
            "capability": "network.read", "risk": "read", "idempotent": true,
            "supports_plan": false, "input_schema": {}, "output_schema": {}
        }))
        .unwrap();
        let labels = |network| {
            sections(network, std::slice::from_ref(&access), false)
                .into_iter()
                .map(|entry| entry.label)
                .collect::<Vec<_>>()
        };
        assert_eq!(labels(network), ["Who can join"]);
        assert!(labels(None).is_empty());
    }

    #[test]
    fn only_a_possible_name_is_looked_up() {
        for name in ["Lena", "l", ".Lena_2", "a_name_of_16char"] {
            assert!(could_be_a_name(name), "{name}");
        }
        for text in ["", ".", "group.", "how full", "seventeen_letters"] {
            assert!(!could_be_a_name(text), "{text}");
        }
    }

    #[test]
    fn a_panel_opens_in_place_on_players_pages_and_as_a_page_elsewhere() {
        let network = NetworkId::generate();
        let player = PlayerRef::generate();
        let open = |address: &str| panel(address, Some(network), &player.to_string());
        let page = crate::player::permalink(network, player);
        for address in ["/chat", "/players", "/support?ticket=a", "/reports"] {
            let place = format!("{address}#player={player}");
            assert_eq!(open(address).as_deref(), Some(&*place));
            // Another panel is replaced and never stacked.
            assert_eq!(open(&format!("{address}#player=other")), open(address));
        }
        for address in ["/overview", "/groups", "/maps", &page] {
            assert_eq!(open(address).as_ref(), Some(&page), "{address}");
        }
        assert_eq!(panel("/overview", None, &player.to_string()), None);
        assert_eq!(panel("/overview", Some(network), "somebody"), None);
    }
}
