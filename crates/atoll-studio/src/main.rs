//! Atoll Studio. The browser owns the staff cookie. Every workspace is bound
//! to one exact API scope for the lifetime of its requests and subscriptions.

pub mod actions;
mod assistant;
mod auth;
pub mod confirm;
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
mod machines;
mod map_picture;
mod maps;
mod networks;
mod overview;
mod parts;
mod passwords;
mod player;
mod players_board;
mod queues;
mod retention;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod route_tests;
mod staff;
#[cfg(test)]
mod style;
mod support;
mod theme;
pub mod words;
mod workspace;

use assistant::settings::TernSettings;
use atoll_client::Client;
use atoll_types::{NetworkId, Scope};
use atoll_ui::{Button, EmptyKind, EmptyState};
use dioxus::prelude::*;
use dioxus::router::{FromRouteSegments, ToRouteSegments};
use insights::Insights;
use integrations::{
    IntegrationSettings,
    settings::{
        AppearanceSettings, JoiningSettings, NetworkSettings, PartsSettings, Settings, TeamSettings,
    },
};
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

/// A game key or operation occupies exactly one segment. Keep unknown names
/// for the page's not-found state, but reject ambiguous paths after decoding.
#[derive(Clone, Debug, PartialEq)]
struct RouteName(String);

impl std::str::FromStr for RouteName {
    type Err = &'static str;

    fn from_str(name: &str) -> Result<Self, Self::Err> {
        if !matches!(name, "" | "." | "..")
            && !name.contains(['/', '?', '#', '\\'])
            && !name.chars().any(char::is_control)
        {
            Ok(Self(name.to_owned()))
        } else {
            Err("Invalid page address")
        }
    }
}

impl std::fmt::Display for RouteName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

/// An address that no page has, kept as it was typed. A plain list of strings
/// can't fail to parse, and the compiler then calls a part of the derived
/// router unreachable.
#[derive(Clone, Debug, PartialEq)]
struct RoutePath(Vec<String>);

impl FromRouteSegments for RoutePath {
    type Err = &'static str;

    fn from_route_segments(parts: &[&str]) -> Result<Self, Self::Err> {
        Ok(Self(parts.iter().map(ToString::to_string).collect()))
    }
}

impl ToRouteSegments for RoutePath {
    fn display_route_segments(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.display_route_segments(f)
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
    #[route("/machines?:network")]
    Machines { network: Option<String> },
    #[route("/games?:network&:game")]
    Games {
        network: Option<String>,
        game: Option<String>,
    },
    #[route("/games/:game_key?:network&:tab")]
    Game {
        game_key: RouteName,
        network: Option<String>,
        tab: Option<String>,
    },
    #[route("/reports?:network")]
    Reports { network: Option<String> },
    #[route("/support?:network&:case")]
    Support {
        network: Option<String>,
        case: Option<String>,
    },
    #[route("/players?:network")]
    PlayerStats { network: Option<String> },
    #[route("/settings?:network")]
    Settings { network: Option<String> },
    #[route("/settings/appearance?:network")]
    AppearanceSettings { network: Option<String> },
    #[route("/settings/joining?:network")]
    JoiningSettings { network: Option<String> },
    #[route("/settings/team?:network")]
    TeamSettings { network: Option<String> },
    #[route("/settings/parts?:network&:part")]
    PartsSettings {
        network: Option<String>,
        part: Option<String>,
    },
    // `open=backups` leads straight into setting up backups.
    #[route("/settings/networks?:network&:open")]
    NetworkSettings {
        network: Option<String>,
        open: Option<String>,
    },
    #[route("/settings/tern?:network")]
    TernSettings { network: Option<String> },
    #[route("/settings/integrations?:network")]
    IntegrationSettings { network: Option<String> },
    #[route("/settings/retention?:network")]
    RetentionSettings { network: Option<String> },
    #[route("/groups?:network")]
    Groups { network: Option<String> },
    #[route("/groups/:group?:network&:tab")]
    Group {
        group: instances::Ident,
        network: Option<String>,
        tab: Option<String>,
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
    #[route("/parts/:address?:network&:environment&:entry&:draft&:revision&:expected")]
    PartPage {
        address: RouteName,
        network: Option<String>,
        environment: Option<String>,
        entry: Option<String>,
        draft: Option<String>,
        revision: Option<String>,
        expected: Option<String>,
    },
    #[route("/recipes/:recipe?:network")]
    RecipeEditor {
        recipe: RouteName,
        network: Option<String>,
    },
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
        name: RouteName,
        network: Option<String>,
    },
    // Every other address. The host answers it with this page and status 404.
    #[route("/:..path?:network")]
    Missing {
        path: RoutePath,
        network: Option<String>,
    },
}

impl Route {
    fn network(&self) -> Result<Option<NetworkId>, atoll_types::ParseIdError> {
        self.clone()
            .network_field()
            .as_deref()
            .map(str::parse)
            .transpose()
    }

    // Filling in an omitted scope is different from switching networks.
    // A deep link must keep its target, filters and active tab.
    fn in_network(mut self, id: NetworkId) -> Self {
        self.network_field().get_or_insert_with(|| id.to_string());
        self
    }

    fn network_field(&mut self) -> &mut Option<String> {
        match self {
            Self::Overview { network }
            | Self::Insights { network }
            | Self::Maps { network }
            | Self::MapViewer { network, .. }
            | Self::Operations { network }
            | Self::Groups { network }
            | Self::Queues { network }
            | Self::Machines { network }
            | Self::Games { network, .. }
            | Self::Game { network, .. }
            | Self::Reports { network }
            | Self::Settings { network }
            | Self::AppearanceSettings { network }
            | Self::JoiningSettings { network }
            | Self::TeamSettings { network }
            | Self::PartsSettings { network, .. }
            | Self::PartPage { network, .. }
            | Self::RecipeEditor { network, .. }
            | Self::NetworkSettings { network, .. }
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
            | Self::Operation { network, .. }
            | Self::Missing { network, .. } => network,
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
            Self::Overview { .. } | Self::Missing { .. } => Self::overview(id),
            Self::Insights { .. } => Self::insights(id),
            Self::Queues { .. } => Self::queues(id),
            Self::Machines { .. } => Self::Machines {
                network: id.map(|id| id.to_string()),
            },
            Self::Games { .. } | Self::Game { .. } => Self::games(id, None),
            Self::Reports { .. } => Self::Reports {
                network: id.map(|id| id.to_string()),
            },
            Self::Settings { .. } => Self::Settings {
                network: id.map(|id| id.to_string()),
            },
            Self::AppearanceSettings { .. } => Self::AppearanceSettings {
                network: id.map(|id| id.to_string()),
            },
            Self::JoiningSettings { .. } => Self::JoiningSettings {
                network: id.map(|id| id.to_string()),
            },
            Self::TeamSettings { .. } => Self::TeamSettings {
                network: id.map(|id| id.to_string()),
            },
            Self::PartsSettings { .. } => Self::PartsSettings {
                network: id.map(|id| id.to_string()),
                part: None,
            },
            Self::NetworkSettings { .. } => Self::NetworkSettings {
                network: id.map(|id| id.to_string()),
                open: None,
            },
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
            Self::RetentionSettings { .. } => Self::RetentionSettings {
                network: id.map(|id| id.to_string()),
            },
            Self::Maps { .. } | Self::MapViewer { .. } => Self::maps(id),
            Self::Kraken { .. } => Self::kraken(id),
            // A selection belongs to just one network. Resolve the address
            // against the destination's permitted directory from scratch.
            Self::PartPage { address, .. } => Self::PartPage {
                address: address.clone(),
                network: id.map(|id| id.to_string()),
                environment: None,
                entry: None,
                draft: None,
                revision: None,
                expected: None,
            },
            Self::RecipeEditor { recipe, .. } => Self::RecipeEditor {
                recipe: recipe.clone(),
                network: id.map(|id| id.to_string()),
            },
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
                name: RouteName(name),
            }
        }
    }
}

#[component]
fn App() -> Element {
    theme::use_preference();
    use_context_provider(|| atoll_ui::preferences::Preferences {
        tables: &[
            "games",
            "server-groups",
            "group-instances",
            "instance-files",
            "queue-rooms",
            "queue-matches",
            "player-directory",
            "kr-entries",
            "integration-webhooks",
            "integration-failures",
            "insights-open",
        ],
        filters: &[
            ("insights-range", &["24h", "7d", "30d", "90d"]),
            (
                "kr-status",
                &[
                    "",
                    "Draft",
                    "In review",
                    "Changes requested",
                    "Approved",
                    "Published",
                ],
            ),
        ],
    });
    use_context_provider(|| Signal::new(auth::SignedIn::default()));
    rsx! { integrations::settings::Preferences {} Router::<Route> {} }
}

fn origin_client() -> Option<Client> {
    #[cfg(target_arch = "wasm32")]
    {
        let origin = web_sys::window()?.location().origin().ok()?;
        Client::new(&origin)
            .ok()
            .map(|client| client.pause_reads_while(live::hidden))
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
    use_context_provider(|| integrations::settings::InstallationClient(installation));
    let client = use_signal(|| match network {
        Some(id) => base.with_scope(Scope::Network(id)),
        None => base,
    });
    rsx! { auth::Gate { client, installation, network } }
}

#[component]
fn PartPage(
    address: RouteName,
    network: Option<String>,
    environment: Option<String>,
    entry: Option<String>,
    draft: Option<String>,
    revision: Option<String>,
    expected: Option<String>,
) -> Element {
    rsx! { parts::Open {} }
}

#[component]
fn RecipeEditor(recipe: RouteName, network: Option<String>) -> Element {
    rsx! { parts::Open {} }
}

#[component]
fn Overview(network: Option<String>) -> Element {
    rsx! { overview::OverviewScreen {} }
}

#[component]
fn Missing(path: RoutePath, network: Option<String>) -> Element {
    rsx! {
        atoll_ui::page::PageHead { title: "This page doesn’t exist",
            summary: rsx! { "Check the address or go to " Link { to: Route::Overview { network }, "Home" } "." } }
    }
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
fn Game(game_key: RouteName, network: Option<String>, tab: Option<String>) -> Element {
    rsx! { games::GamesScreen { game: Some(game_key.0) } }
}

#[component]
fn Reports(network: Option<String>) -> Element {
    rsx! { Support { network, case: None } }
}

#[component]
fn Machines(network: Option<String>) -> Element {
    rsx! { machines::MachinesScreen {} }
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
fn Group(group: instances::Ident, network: Option<String>, tab: Option<String>) -> Element {
    rsx! { instances::GroupScreen { group: group.to_string(), tab } }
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
fn Operation(name: RouteName, network: Option<String>) -> Element {
    rsx! { workspace::OperationsScreen { selected: name.0 } }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_addresses_round_trip_and_switching_networks_drops_detail_targets() {
        let network = NetworkId::generate();
        for path in [
            "/games/island",
            "/groups/harbor",
            "/machines",
            "/reports",
            "/settings",
            "/settings/appearance",
            "/settings/joining",
            "/settings/team",
            "/settings/parts",
            "/settings/networks",
            "/settings/tern",
            "/settings/integrations",
            "/settings/retention",
        ] {
            let detail = path.starts_with("/groups/") || path.starts_with("/games/");
            let query = if detail { "&tab=history" } else { "" };
            let route = format!("{path}?network={network}{query}")
                .parse::<Route>()
                .unwrap();
            assert_eq!(route.network(), Ok(Some(network)));
            assert_eq!(route.to_string().parse::<Route>().unwrap(), route);
            if detail {
                assert!(route.to_string().contains("tab=history"));
                assert!(!route.with_network(None).to_string().contains("history"));
            }
        }
        let part = "/settings/parts?part=events.lobby"
            .parse::<Route>()
            .unwrap()
            .in_network(network);
        assert_eq!(part.to_string().parse::<Route>().unwrap(), part);
        assert!(!part.with_network(None).to_string().contains("events.lobby"));
    }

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
