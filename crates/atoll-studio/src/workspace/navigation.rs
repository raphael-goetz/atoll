//! One permission-filtered list serves both the rail and the command palette.
use super::*;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Place {
    Home,
    Games,
    Servers,
    Players,
    Content,
    Maps,
    Settings,
}

impl Place {
    fn label(self) -> &'static str {
        match self {
            Self::Home => "Home",
            Self::Games => "Games",
            Self::Servers => "Servers",
            Self::Players => "Players",
            Self::Content => "Content",
            Self::Maps => "Maps",
            Self::Settings => "Settings",
        }
    }

    fn icon(self) -> Glyph {
        match self {
            Self::Home => Glyph::Home,
            Self::Games => Glyph::Play,
            Self::Servers => Glyph::Servers,
            Self::Players => Glyph::Players,
            Self::Content => Glyph::Box,
            Self::Maps => Glyph::Map,
            Self::Settings => Glyph::Settings,
        }
    }

    fn destination(self, href: String) -> Destination {
        Destination {
            name: self.label().into(),
            href,
            icon: self.icon(),
            count: None,
        }
    }

    pub(super) fn of(route: &Route) -> Self {
        match route {
            Route::Overview { .. } | Route::Insights { .. } => Self::Home,
            Route::Games { .. } | Route::Game { .. } => Self::Games,
            Route::Groups { .. }
            | Route::Group { .. }
            | Route::Instance { .. }
            | Route::Queues { .. }
            | Route::Machines { .. } => Self::Servers,
            Route::Players { .. }
            | Route::PlayerStats { .. }
            | Route::Chat { .. }
            | Route::Support { .. }
            | Route::Reports { .. } => Self::Players,
            Route::Kraken { .. } => Self::Content,
            Route::Maps { .. } | Route::MapViewer { .. } => Self::Maps,
            Route::Settings { .. }
            | Route::AppearanceSettings { .. }
            | Route::JoiningSettings { .. }
            | Route::TeamSettings { .. }
            | Route::NetworkSettings { .. }
            | Route::TernSettings { .. }
            | Route::IntegrationSettings { .. }
            | Route::RetentionSettings { .. }
            | Route::Operations { .. }
            | Route::Operation { .. } => Self::Settings,
        }
    }
}

pub(super) struct Navigation {
    pub links: Vec<Destination>,
    pub settings: Destination,
    pub current: String,
    pub pages: Vec<Destination>,
}

fn page(name: &str, route: Route, icon: Glyph) -> Destination {
    Destination {
        name: name.into(),
        href: route.to_string(),
        icon,
        count: None,
    }
}

// Persist a tab number within its place, never a URL, query, record or name.
fn tab(route: &Route) -> usize {
    match route {
        Route::Insights { .. }
        | Route::Queues { .. }
        | Route::PlayerStats { .. }
        | Route::AppearanceSettings { .. } => 1,
        Route::Machines { .. } | Route::Chat { .. } | Route::TeamSettings { .. } => 2,
        Route::Support { .. } | Route::TernSettings { .. } => 3,
        Route::Reports { .. } | Route::IntegrationSettings { .. } => 4,
        Route::NetworkSettings { .. } => 5,
        Route::Operations { .. } | Route::Operation { .. } => 6,
        Route::RetentionSettings { .. } => 7,
        Route::JoiningSettings { .. } => 8,
        _ => 0,
    }
}

pub(super) fn use_last_tab(route: &Route) {
    let place = Place::of(route);
    let choice = tab(route);
    use_effect(use_reactive((&place, &choice), move |(place, choice)| {
        atoll_ui::preferences::write("tab", place.label(), choice);
    }));
}

fn preferred(pages: &[Destination], place: Place, saved: Option<usize>) -> Option<&Destination> {
    pages
        .iter()
        .filter_map(|page| {
            let route = page.href.parse::<Route>().ok()?;
            (Place::of(&route) == place).then_some((page, tab(&route)))
        })
        .min_by_key(|(_, option)| Some(*option) != saved)
        .map(|(page, _)| page)
}

pub(crate) fn settings_pages(
    network: Option<NetworkId>,
    catalog: &[OperationDescriptor],
) -> Vec<Destination> {
    let scope = || network.map(|id| id.to_string());
    let mut pages = Vec::new();
    pages.push(page(
        "Appearance",
        Route::AppearanceSettings { network: scope() },
        Glyph::Sun,
    ));
    if network.is_some() && catalog.iter().any(|op| op.name == "network.access.get") {
        pages.push(page(
            "Who can join",
            Route::JoiningSettings { network: scope() },
            Glyph::Lock,
        ));
    }
    if catalog.iter().any(|op| op.name == "role.list") {
        pages.push(page(
            "Team and rights",
            Route::TeamSettings { network: scope() },
            Glyph::Shield,
        ));
    }
    crate::assistant::settings::navigation(network, catalog, &mut pages);
    crate::integrations::navigation(network, catalog, &mut pages);
    if crate::retention::available(catalog) {
        pages.push(page(
            "Data retention",
            crate::retention::route(),
            Glyph::Clock,
        ));
    }
    pages.push(page(
        "Networks",
        Route::NetworkSettings {
            network: scope(),
            open: None,
        },
        Glyph::Servers,
    ));
    pages.push(page(
        "Developer console",
        Route::operations(network, String::new()),
        Glyph::Terminal,
    ));
    for page in &mut pages {
        match page.href.parse::<Route>() {
            Ok(Route::TernSettings { .. }) => page.name = ASSISTANT_NAME.into(),
            Ok(Route::IntegrationSettings { .. }) => page.name = "Discord and webhooks".into(),
            _ => {}
        }
    }
    pages
}

pub(super) fn destinations(
    network: Option<NetworkId>,
    catalog: &[OperationDescriptor],
    route: &Route,
    attention: u64,
    waiting: u64,
) -> Navigation {
    let scope = || network.map(|id| id.to_string());
    let offers = |name| catalog.iter().any(|op| op.name == name);
    let mut pages = vec![page("Home", Route::overview(network), Glyph::Home)];
    if network.is_some() {
        if crate::insights::available(catalog) {
            pages.push(page("Trends", Route::insights(network), Glyph::Activity));
        }
        if crate::games::available(catalog) {
            pages.push(page("Games", Route::games(network, None), Glyph::Play));
        }
        if offers("group.list") {
            pages.push(page("Servers", Route::groups(network), Glyph::Servers));
        }
        if crate::queues::available(catalog) {
            pages.push(page(
                "Waiting players",
                Route::queues(network),
                Glyph::Clock,
            ));
        }
        if offers("node.list") {
            pages.push(page(
                "Machines",
                Route::Machines { network: scope() },
                Glyph::Servers,
            ));
        }
        if crate::staff::directory_available(catalog) {
            pages.push(page("Online", Route::players(network), Glyph::Players));
        }
        let mut players = Vec::new();
        crate::support::navigation(network, catalog, &mut players);
        for mut link in players {
            if link.name == "Players" {
                link.name = "Everyone".into();
            }
            pages.push(link);
        }
        if crate::staff::chat_available(catalog) {
            pages.push(page("Chat", Route::chat(network), Glyph::Chat));
        }
        if offers(crate::support::SUMMARY) {
            pages.push(page(
                "Reports",
                Route::Reports { network: scope() },
                Glyph::Shield,
            ));
        }
    }
    if offers("kraken.schema.list") {
        pages.push(page("Content", Route::kraken(network), Glyph::Box));
    }
    if offers("map.list") {
        pages.push(page("Maps", Route::maps(network), Glyph::Map));
    }
    let mut settings =
        Place::Settings.destination(Route::Settings { network: scope() }.to_string());
    pages.push(settings.clone());
    pages.extend(settings_pages(network, catalog));

    let mut links = Vec::new();
    let mut places = Vec::new();
    let mut current = String::new();
    let active = Place::of(route);
    for place in [
        Place::Home,
        Place::Games,
        Place::Servers,
        Place::Players,
        Place::Content,
        Place::Maps,
        Place::Settings,
    ] {
        let saved = if place == Place::Home {
            None
        } else if place == active {
            Some(tab(route))
        } else {
            atoll_ui::preferences::read("tab", place.label())
        };
        let Some(first) = preferred(&pages, place, saved) else {
            continue;
        };
        let mut link = place.destination(first.href.clone());
        if active == place {
            current.clone_from(&link.href);
        }
        let count = match place {
            Place::Home => attention,
            Place::Players => waiting,
            _ => 0,
        };
        link.count = (count > 0).then(|| count.to_string());
        places.push(link.clone());
        if place == Place::Settings {
            settings = link;
        } else {
            links.push(link);
        }
    }

    // Keep the compact menu and the full directory in the same permission
    // order, with exactly one result per name. Subpages appear on typing.
    pages.retain(|page| !places.iter().any(|place| place.name == page.name));
    places.extend(pages);
    Navigation {
        links,
        settings,
        current,
        pages: places,
    }
}

/// Project the catalog into search results only while the palette is open.
pub(super) fn commands(
    pages: Vec<Destination>,
    network: Option<NetworkId>,
    catalog: &[OperationDescriptor],
    route: &Route,
) -> Vec<Command> {
    let mut commands: Vec<_> = pages
        .into_iter()
        .map(|p| Command {
            id: {
                let prefix = match p.name.as_str() {
                    "Home" | "Games" | "Servers" | "Players" | "Content" | "Maps" | "Settings" => {
                        "place"
                    }
                    _ => "page",
                };
                format!("{prefix}-{}", p.name.to_lowercase().replace(' ', "-"))
            },
            group: "Go to".into(),
            label: p.name,
            context: String::new(),
            icon: p.icon,
            shortcut: None,
            intent: CommandIntent::Navigate(p.href),
        })
        .collect();
    let console_open = matches!(route, Route::Operations { .. } | Route::Operation { .. });
    commands.extend(
        catalog
            .iter()
            .filter(|op| console::available(op))
            .map(|op| Command {
                id: op.name.clone(),
                label: op.name.clone(),
                icon: Glyph::Terminal,
                group: if console_open {
                    "Developer console"
                } else {
                    "Operations"
                }
                .into(),
                context: op.summary.clone(),
                shortcut: None,
                intent: CommandIntent::Navigate(
                    Route::operations(network, op.name.clone()).to_string(),
                ),
            }),
    );
    commands
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_and_search_expose_the_same_permitted_sections() {
        let network = Some(NetworkId::generate());
        let sections = settings_pages(network, &[]);
        let names = sections
            .iter()
            .map(|section| section.name.as_str())
            .collect::<Vec<_>>();
        assert_eq!(names, ["Appearance", "Networks", "Developer console"]);
        let nav = destinations(network, &[], &Route::overview(network), 0, 0);
        let results = commands(nav.pages, network, &[], &Route::overview(network));
        for section in sections {
            assert!(results.iter().any(|command| command.label == section.name
                && command.intent == CommandIntent::Navigate(section.href.clone())));
        }
    }

    #[test]
    fn a_tab_preference_uses_the_current_network_and_respects_revoked_access() {
        let network = Some(NetworkId::generate());
        let pages = [
            page("Online", Route::players(network), Glyph::Players),
            page("Chat", Route::chat(network), Glyph::Chat),
        ];
        let saved = Some(tab(&Route::chat(None)));
        assert_eq!(preferred(&pages, Place::Players, saved), Some(&pages[1]));
        assert_eq!(
            preferred(&pages[..1], Place::Players, saved),
            Some(&pages[0])
        );
        assert!(preferred(&pages, Place::Games, saved).is_none());
    }

    #[test]
    fn returning_to_data_retention_keeps_its_installation_scope() {
        let settings = Route::Settings {
            network: Some(NetworkId::generate().to_string()),
        };
        let retention = crate::retention::route();
        let saved = Some(tab(&retention));
        let pages = [
            page("Settings", settings, Glyph::Settings),
            page("Data retention", retention, Glyph::Clock),
        ];
        assert_eq!(preferred(&pages, Place::Settings, saved), Some(&pages[1]));
        assert_eq!(
            preferred(&pages[..1], Place::Settings, saved),
            Some(&pages[0])
        );
    }

    #[test]
    fn detail_and_legacy_addresses_select_one_parent_place() {
        for (path, place) in [
            ("/insights", Place::Home),
            ("/games/example?tab=map", Place::Games),
            ("/groups/a/instances/b", Place::Servers),
            ("/machines", Place::Servers),
            ("/reports", Place::Players),
            ("/players/live", Place::Players),
            ("/operations/kraken", Place::Content),
            ("/maps/a/b/c", Place::Maps),
            ("/operations/system.info", Place::Settings),
            ("/settings/tern", Place::Settings),
        ] {
            assert_eq!(Place::of(&path.parse().unwrap()), place, "{path}");
        }
    }

    #[test]
    fn missing_permissions_hide_places_and_their_counts() {
        let nav = destinations(
            Some(NetworkId::generate()),
            &[],
            &Route::overview(None),
            0,
            8,
        );
        assert_eq!(nav.links.len(), 1);
        assert_eq!(nav.links[0].name, "Home");
        assert_eq!(nav.settings.name, "Settings");
        assert!(nav.links[0].count.is_none());
        assert!(!nav.pages.iter().any(|page| page.name == "Online"));
    }
}
