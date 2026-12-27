//! Fetch names only while search is in use. A result can open a page or
//! review workflow. It never issues a mutation or puts a player in a URL.
use super::*;
use atoll_types::{ApiError, GroupId, Timestamp, players::PlayerRef};
use atoll_ui::{Toast, ToastIntent, ToastKind, ToastQueue, ToastStack, page::Ago};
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

#[derive(Deserialize, Clone, PartialEq)]
pub(super) struct Player {
    reference: PlayerRef,
    name: String,
    online_since: Timestamp,
}

#[derive(Deserialize)]
struct Directory {
    players: Vec<Player>,
}

#[derive(Clone, Default, PartialEq)]
pub(super) struct Index {
    names: Vec<Command>,
    players: Vec<Player>,
    new_item: Option<Command>,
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
            let route = Route::Game {
                game_key: game.key,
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
    if allowed(session, crate::staff::DIRECTORY)
        && let Some(listing) = result(
            session,
            client
                .read::<Directory>(crate::staff::DIRECTORY, &json!({"limit":500}))
                .await,
        )
    {
        index.players = listing.output.players;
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
            .max()
    {
        let route = Route::Kraken {
            network: Some(network.to_string()),
            screen: Some("entry".into()),
            schema: Some("atoll.item".into()),
            version: Some(version.to_string()),
            environment: None,
            entry: None,
            draft: None,
        };
        index.new_item = Some(link(
            "new-item".into(),
            "New item".into(),
            "Content create add",
            Glyph::Plus,
            route,
        ));
    }
    index
}

pub(super) fn use_index(session: Session, open: Signal<bool>) -> Index {
    let data = use_resource(move || async move {
        if open()
            && let Some(network) = session.network
        {
            load(session, network).await
        } else {
            Index::default()
        }
    });
    let items = data.read();
    if open() && !data.pending() {
        items.clone().unwrap_or_default()
    } else {
        Index::default()
    }
}

impl Index {
    pub(super) fn append(&self, session: Session, commands: &mut Vec<Command>) {
        if session.network.is_some()
            && allowed(session, "sanction.issue")
            && !commands.iter().any(|item| item.label == "Ban a player")
        {
            commands.push(link(
                "ban-player".into(),
                "Ban a player".into(),
                "Moderation sanction",
                Glyph::Shield,
                Route::operations(session.network, "sanction.issue".into()),
            ));
        }
        if let Some(item) = &self.new_item
            && !commands.iter().any(|c| c.label == item.label)
        {
            commands.push(item.clone());
        }
        commands.extend(self.names.iter().cloned());
        if allowed(session, crate::staff::DIRECTORY) {
            for (i, player) in self.players.iter().enumerate() {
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
    }

    pub(super) fn player(&self, key: &str) -> Option<Player> {
        self.players
            .iter()
            .find(|player| player.reference.to_string() == key)
            .cloned()
    }
}

#[component]
pub(super) fn OnlinePlayer(player: Player, on_close: EventHandler<()>) -> Element {
    let session = use_context::<Session>();
    rsx! {
        Modal { id: "studio-search-player", title: player.name, on_dismiss: on_close,
            p { "Joined " Ago { at: player.online_since.to_string() } }
            Button { label: "Online players", href: Route::players(session.network).to_string(),
                shell_link: true, on_press: on_close }
        }
    }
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
    let mut queue = use_signal(ToastQueue::default);
    use_effect(move || {
        let message = feedback();
        if !message.is_empty() {
            let copied = message == "Copied";
            let mut queue = queue.write();
            queue.dismiss(1);
            queue.push(Toast {
                id: 1,
                kind: if copied {
                    ToastKind::Copy
                } else {
                    ToastKind::Error
                },
                summary: if copied {
                    "Join address copied.".into()
                } else {
                    "Couldn’t copy the join address.".into()
                },
                detail: (!copied).then(|| message.into()),
                action: None,
            });
        }
    });
    rsx! { ToastStack { queue: queue(), on_intent: move |intent| {
        if let ToastIntent::Dismiss(id) = intent { queue.write().dismiss(id); }
    } } }
}
