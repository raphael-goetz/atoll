//! Atoll Studio. The browser owns the staff cookie. Every workspace is bound
//! to one exact API scope for the lifetime of its requests and subscriptions.

pub mod actions;
mod assistant;
mod auth;
mod console;
mod content;
mod control;
mod games;
mod insights;
mod instances;
mod integrations;
mod kraken;
mod library;
mod live;
mod maps;
mod networks;
mod overview;
mod player;
mod players_board;
mod queues;
mod retention;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod route_tests;
mod staff;
mod support;
mod theme;
mod workspace;

use assistant::settings::TernSettings;
use atoll_client::Client;
use atoll_types::{NetworkId, Scope};
use atoll_ui::{Button, EmptyKind, EmptyState};
use dioxus::prelude::*;
use insights::Insights;
use integrations::IntegrationSettings;
use kraken::Kraken;
use maps::{MapViewer, Maps};
use players_board::PlayerStats;
use retention::RetentionSettings;
use support::Support;
use theme::Palette;

fn main() {
    if cfg!(target_arch = "wasm32") {
        dioxus::launch(App);
    } else if std::env::args_os().skip(1).eq(["--version"]) {
        println!("{} {}", env!("CARGO_PKG_NAME"), env!("CARGO_PKG_VERSION"));
    } else {
        eprintln!("Build the browser app with cargo xtask studio, then run atoll api serve.");
    }
}

/// Preserve an unknown segment for the console's not-found state. Only a
/// descriptor from the authorized catalog can become an actual request.
#[derive(Clone, Debug, PartialEq)]
struct OperationName(String);

impl std::str::FromStr for OperationName {
    type Err = &'static str;

    fn from_str(name: &str) -> Result<Self, Self::Err> {
        if !matches!(name, "" | "." | "..")
            && !name.contains(['/', '?', '#', '\\'])
            && !name.chars().any(char::is_control)
        {
            Ok(Self(name.to_owned()))
        } else {
            Err("Invalid operation name")
        }
    }
}

impl std::fmt::Display for OperationName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

#[derive(Clone, Debug, PartialEq, Routable)]
enum Route {
    #[layout(Installation)]
    #[redirect("/?:network", |network: Option<String>| Route::Overview { network })]
    #[redirect("/index.html?:network", |network: Option<String>| Route::Overview { network })]
    #[route("/overview?:network")]
    Overview { network: Option<String> },
    #[route("/insights?:network")]
    Insights { network: Option<String> },
    #[route("/maps?:network")]
    Maps { network: Option<String> },
    #[route("/maps/:map/:branch/:revision?:network&:camera")]
    MapViewer {
        map: maps::Segment,
        branch: maps::Segment,
        revision: maps::Segment,
        network: Option<String>,
        camera: Option<String>,
    },
    #[route("/queues?:network")]
    Queues { network: Option<String> },
    #[route("/games?:network&:game")]
    Games {
        network: Option<String>,
        game: Option<String>,
    },
    #[route("/support?:network&:case")]
    Support {
        network: Option<String>,
        case: Option<String>,
    },
    #[route("/players?:network")]
    PlayerStats { network: Option<String> },
    #[route("/settings/tern?:network")]
    TernSettings { network: Option<String> },
    #[route("/settings/integrations?:network")]
    IntegrationSettings { network: Option<String> },
    #[route("/settings/retention?:network")]
    RetentionSettings { network: Option<String> },
    #[route("/groups?:network")]
    Groups { network: Option<String> },
    #[route("/groups/:group?:network")]
    Group {
        group: instances::Ident,
        network: Option<String>,
    },
    #[route("/groups/:group/instances/:instance?:network&:view&:path&:file")]
    Instance {
        group: instances::Ident,
        instance: instances::Ident,
        network: Option<String>,
        view: Option<String>,
        path: Option<String>,
        file: Option<String>,
    },
    #[route("/players/live?:network")]
    Players { network: Option<String> },
    #[route("/chat?:network")]
    Chat { network: Option<String> },
    #[route("/operations?:network")]
    Operations { network: Option<String> },
    // The host serves named operation workspaces directly, including on reload.
    #[route("/operations/kraken?:network&:environment&:screen&:schema&:version&:entry&:draft")]
    Kraken {
        network: Option<String>,
        environment: Option<String>,
        screen: Option<String>,
        schema: Option<String>,
        version: Option<String>,
        entry: Option<String>,
        draft: Option<String>,
    },
    #[route("/operations/:name?:network")]
    Operation {
        name: OperationName,
        network: Option<String>,
    },
}

impl Route {
    fn network(&self) -> Result<Option<NetworkId>, atoll_types::ParseIdError> {
        match self {
            Self::Overview { network }
            | Self::Insights { network }
            | Self::Maps { network }
            | Self::MapViewer { network, .. }
            | Self::Operations { network }
            | Self::Groups { network }
            | Self::Queues { network }
            | Self::Games { network, .. }
            | Self::Players { network }
            | Self::Chat { network }
            | Self::Support { network, .. }
            | Self::PlayerStats { network }
            | Self::TernSettings { network }
            | Self::IntegrationSettings { network }
            | Self::RetentionSettings { network }
            | Self::Group { network, .. }
            | Self::Instance { network, .. }
            | Self::Kraken { network, .. }
            | Self::Operation { network, .. } => network.as_deref().map(str::parse).transpose(),
        }
    }

    fn overview(id: Option<NetworkId>) -> Self {
        Self::Overview {
            network: id.map(|id| id.to_string()),
        }
    }

    fn players(id: Option<NetworkId>) -> Self {
        Self::Players {
            network: id.map(|id| id.to_string()),
        }
    }

    fn chat(id: Option<NetworkId>) -> Self {
        Self::Chat {
            network: id.map(|id| id.to_string()),
        }
    }

    fn queues(id: Option<NetworkId>) -> Self {
        Self::Queues {
            network: id.map(|id| id.to_string()),
        }
    }

    fn with_network(&self, id: Option<NetworkId>) -> Self {
        match self {
            Self::Overview { .. } => Self::overview(id),
            Self::Insights { .. } => Self::insights(id),
            Self::Queues { .. } => Self::queues(id),
            Self::Games { .. } => Self::games(id, None),
            Self::Players { .. } => Self::players(id),
            Self::Chat { .. } => Self::chat(id),
            Self::Support { .. } => Self::Support {
                network: id.map(|id| id.to_string()),
                case: None,
            },
            Self::PlayerStats { .. } => Self::PlayerStats {
                network: id.map(|id| id.to_string()),
            },
            Self::TernSettings { .. } => assistant::settings::route(id),
            Self::IntegrationSettings { .. } => integrations::route(id),
            Self::RetentionSettings { .. } => match id {
                Some(_) => Self::overview(id),
                None => retention::route(),
            },
            Self::Maps { .. } | Self::MapViewer { .. } => Self::maps(id),
            Self::Kraken { .. } => Self::kraken(id),
            Self::Groups { .. } | Self::Group { .. } | Self::Instance { .. } => Self::groups(id),
            Self::Operations { .. } => Self::operations(id, String::new()),
            Self::Operation { name, .. } => Self::operations(id, name.0.clone()),
        }
    }

    fn operations(id: Option<NetworkId>, name: String) -> Self {
        let network = id.map(|id| id.to_string());
        if name.is_empty() {
            Self::Operations { network }
        } else {
            Self::Operation {
                network,
                name: OperationName(name),
            }
        }
    }
}

#[component]
fn App() -> Element {
    theme::use_preference();
    rsx! { Router::<Route> {} }
}

fn origin_client() -> Option<Client> {
    #[cfg(target_arch = "wasm32")]
    {
        let origin = web_sys::window()?.location().origin().ok()?;
        Client::new(&origin).ok()
    }
    #[cfg(all(test, not(target_arch = "wasm32")))]
    {
        try_consume_context::<Client>()
    }
    #[cfg(all(not(test), not(target_arch = "wasm32")))]
    None
}

#[component]
fn Installation() -> Element {
    let route = use_route::<Route>();
    let nav = use_navigator();
    #[cfg(target_arch = "wasm32")]
    let version = auth::use_session_version();
    #[cfg(not(target_arch = "wasm32"))]
    let version = 0;
    let Ok(network) = route.network() else {
        // An invalid scope must never quietly become global administration.
        return rsx! {
            main { class: "studio-entry",
                EmptyState { title: "Unknown network ID", kind: EmptyKind::Unavailable,
                    guidance: "Check the link or open the installation to select a network.",
                    action: rsx! { Button { label: "Open installation", on_press: move |_| {
                        nav.replace(Route::overview(None));
                    } } }
                }
            }
        };
    };
    let key = network.map(|id| id.to_string()).unwrap_or_default();
    // A keyed fragment remounts every scope-owned hook, including draft
    // state, the client's immutable scope, outstanding reads and sockets.
    rsx! { for network in [network] { Session { key: "{version}/{key}", network } } }
}

#[component]
fn Session(network: Option<NetworkId>) -> Element {
    let Some(base) = use_hook(origin_client) else {
        return rsx! { main { class: "studio-entry",
            EmptyState { kind: EmptyKind::Unavailable, title: "Cannot connect to Studio",
                guidance: "Open Studio on the API’s HTTPS origin or on localhost." }
        } };
    };
    let installation = use_signal(|| base.clone());
    let client = use_signal(|| match network {
        Some(id) => base.with_scope(Scope::Network(id)),
        None => base,
    });
    rsx! { auth::Gate { client, installation, network } }
}

#[component]
fn Overview(network: Option<String>) -> Element {
    rsx! { overview::OverviewScreen {} }
}

#[component]
fn Queues(network: Option<String>) -> Element {
    rsx! { queues::QueuesScreen {} }
}

#[component]
fn Games(network: Option<String>, game: Option<String>) -> Element {
    rsx! { games::GamesScreen { game } }
}

#[component]
fn Players(network: Option<String>) -> Element {
    rsx! { staff::PlayersScreen {} }
}

#[component]
fn Chat(network: Option<String>) -> Element {
    rsx! { staff::ChatScreen {} }
}

#[component]
fn Groups(network: Option<String>) -> Element {
    rsx! { instances::GroupsScreen {} }
}

#[component]
fn Group(group: instances::Ident, network: Option<String>) -> Element {
    rsx! { instances::GroupScreen { group: group.to_string() } }
}

#[component]
fn Instance(
    group: instances::Ident,
    instance: instances::Ident,
    network: Option<String>,
    view: Option<String>,
    path: Option<String>,
    file: Option<String>,
) -> Element {
    rsx! {
        instances::InstanceScreen {
            group: group.to_string(), instance: instance.to_string(), view, path, file
        }
    }
}

#[component]
fn Operations(network: Option<String>) -> Element {
    rsx! { workspace::OperationsScreen { selected: String::new() } }
}

#[component]
fn Operation(name: OperationName, network: Option<String>) -> Element {
    rsx! { workspace::OperationsScreen { selected: name.0 } }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routes_preserve_the_exact_scope_and_fail_closed_on_invalid_ids() {
        let id = NetworkId::generate();
        for route in [
            Route::overview(Some(id)),
            Route::insights(Some(id)),
            Route::operations(Some(id), "player.lookup".into()),
            Route::operations(None, String::new()),
        ] {
            let parsed = route.to_string().parse::<Route>().unwrap();
            assert_eq!(parsed, route);
        }
        assert!(
            "/operations/role.assign?network=invalid"
                .parse::<Route>()
                .unwrap()
                .network()
                .is_err()
        );
        assert_eq!("/".parse::<Route>().unwrap(), Route::overview(None));
        assert_eq!(
            format!("/?network={id}").parse::<Route>().unwrap(),
            Route::overview(Some(id))
        );
    }
}
