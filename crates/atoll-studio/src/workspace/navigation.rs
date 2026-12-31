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
            // Home is where a missing page leads.
            Route::Overview { .. } | Route::Insights { .. } | Route::Missing { .. } => Self::Home,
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
            Route::Kraken { .. } | Route::RecipeEditor { .. } | Route::PartPage { .. } => {
                Self::Content
            }
            Route::Maps { .. } | Route::MapViewer { .. } => Self::Maps,
            Route::Settings { .. }
            | Route::AppearanceSettings { .. }
            | Route::JoiningSettings { .. }
            | Route::TeamSettings { .. }
            | Route::PartsSettings { .. }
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

impl Navigation {
    /// Contributed entries live inside one of the existing seven places.
    /// A person who can only open a contributed page still gets its place.
    pub(super) fn include(
        &mut self,
        index: &crate::parts::Index,
        network: NetworkId,
        route: &Route,
    ) -> Element {
        use crate::parts::Target;
        use atoll_part::page::Area;
        use atoll_ui::page::{PageTab, PageTabs};
        let place = |target: &Target| match target {
            Target::Recipe { .. } => Place::Content,
            Target::Page { area, .. } => match area {
                Area::Home => Place::Home,
                Area::Games => Place::Games,
                Area::Servers => Place::Servers,
                Area::Players => Place::Players,
                Area::Content => Place::Content,
                Area::Maps => Place::Maps,
                Area::Settings => Place::Settings,
            },
        };
        let selected = index.find(route);
        let active = selected.map_or_else(|| Place::of(route), |item| place(&item.target));
        let mut tabs = Vec::<PageTab>::new();
        let mut recipes = None::<usize>;
        let mut current = String::new();
        for item in &index.items {
            let parent = place(&item.target);
            let mut target = item.route(network);
            // Carry the selected entry and draft from a list to its editor.
            // Keep the address of the destination and the current network.
            if let (Route::PartPage { name: address, .. }, Route::PartPage { .. }) =
                (&target, route)
            {
                let name = address.clone();
                target = route.clone();
                if let Route::PartPage { name: address, .. } = &mut target {
                    *address = name;
                }
            }
            let mut entry = page(&item.title, target, parent.icon());
            if self.pages.iter().any(|other| other.name == entry.name) {
                let id = match &item.target {
                    Target::Page { address, .. } => address,
                    Target::Recipe { recipe } => recipe,
                };
                entry.name = format!("{} · {id}", item.title);
            }
            let first = self
                .links
                .iter()
                .chain([&self.settings])
                .find(|dest| dest.name == parent.label())
                .cloned();
            if first.is_none() {
                let link = parent.destination(entry.href.clone());
                self.links.push(link.clone());
                self.pages.push(link);
            }
            if parent == active {
                if tabs.is_empty()
                    && let Some(base) = &first
                {
                    current.clone_from(&base.href);
                    tabs.push(PageTab {
                        label: base.name.clone(),
                        href: base.href.clone(),
                        waiting: 0,
                    });
                }
                if item.selected(route) {
                    self.current
                        .clone_from(first.as_ref().map_or(&entry.href, |dest| &dest.href));
                    current.clone_from(&entry.href);
                }
                if matches!(item.target, Target::Recipe { .. }) {
                    // Keep the content menu small. Every recipe still has
                    // its own search result and its own address.
                    if let Some(position) = recipes {
                        if item.selected(route) {
                            tabs[position].href.clone_from(&entry.href);
                        }
                    } else {
                        recipes = Some(tabs.len());
                        tabs.push(PageTab {
                            label: "Recipes".into(),
                            href: entry.href.clone(),
                            waiting: 0,
                        });
                    }
                } else {
                    tabs.push(PageTab {
                        label: entry.name.clone(),
                        href: entry.href.clone(),
                        waiting: 0,
                    });
                }
            }
            self.pages.push(entry);
        }
        rsx! {
            if tabs.len() > 1 {
                PageTabs { label:active.label(), current, tabs }
            }
        }
    }
}

fn page(name: &str, route: Route, icon: Glyph) -> Destination {
    Destination {
        name: name.into(),
        href: route.to_string(),
        icon,
        count: None,
    }
}

/// The panel of one player opens over the list of players.
pub(super) fn permalink(route: &Route) -> bool {
    matches!(route, Route::Support { case: Some(id), .. } if id.starts_with("pref_"))
}

// Number the pages of a place. Only the tabs of Players are remembered, as a
// number, never a URL, query, record or name.
fn tab(route: &Route) -> usize {
    match route {
        route if permalink(route) => 0,
        Route::Insights { .. } | Route::Queues { .. } | Route::AppearanceSettings { .. } => 1,
        Route::Machines { .. } | Route::Chat { .. } | Route::TeamSettings { .. } => 2,
        Route::Support { .. } | Route::Reports { .. } | Route::TernSettings { .. } => 3,
        Route::IntegrationSettings { .. } => 4,
        Route::NetworkSettings { .. } => 5,
        Route::Operations { .. } | Route::Operation { .. } => 6,
        Route::RetentionSettings { .. } => 7,
        Route::JoiningSettings { .. } => 8,
        Route::PartsSettings { .. } => 9,
        _ => 0,
    }
}

pub(super) fn use_last_tab(route: &Route) {
    let place = Place::of(route);
    let choice = tab(route);
    use_effect(use_reactive((&place, &choice), move |(place, choice)| {
        if place == Place::Players {
            atoll_ui::preferences::write("tab", place.label(), choice);
        }
    }));
}

/// The first page of a place, or the remembered tab if it is still offered.
fn preferred(pages: &[Destination], place: Place, saved: Option<usize>) -> Option<&Destination> {
    pages
        .iter()
        .filter_map(|page| {
            let route = page.href.parse::<Route>().ok()?;
            (Place::of(&route) == place).then_some((page, tab(&route)))
        })
        .min_by_key(|(_, option)| saved.is_some_and(|saved| *option != saved))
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
    if crate::integrations::settings::joining::available(network, catalog) {
        pages.push(page(
            "Joining",
            Route::JoiningSettings { network: scope() },
            Glyph::Play,
        ));
    }
    if catalog.iter().any(|op| op.name == "role.list") {
        pages.push(page(
            "Team",
            Route::TeamSettings { network: scope() },
            Glyph::Shield,
        ));
    }
    if network.is_some() && catalog.iter().any(|op| op.name == "part.list") {
        pages.push(page(
            "Parts",
            Route::PartsSettings {
                network: scope(),
                part: None,
            },
            Glyph::Box,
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
        "This installation",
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
            Ok(Route::IntegrationSettings { .. }) => page.name = "Connections".into(),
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
            // The people waiting stand on the Servers page. It has one entry.
            pages.push(page("Servers", Route::queues(network), Glyph::Clock));
        }
        if offers("node.list") {
            pages.push(page(
                "Machines",
                Route::Machines { network: scope() },
                Glyph::Servers,
            ));
        }
        if crate::staff::directory_available(catalog) {
            pages.push(page("Players", Route::players(network), Glyph::Players));
        }
        crate::support::navigation(network, catalog, &mut pages);
        if crate::staff::chat_available(catalog) {
            pages.push(page("Chat", Route::chat(network), Glyph::Chat));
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
        let Some(first) = preferred(&pages, place, None) else {
            continue;
        };
        // Search names the place, so it opens the first page. The menu comes
        // back to the last tab of Players once, and then leads there too.
        places.push(place.destination(first.href.clone()));
        let saved = (place == Place::Players && active != place)
            .then(|| atoll_ui::preferences::read("tab", place.label()))
            .flatten();
        let page = preferred(&pages, place, saved).unwrap_or(first);
        let mut link = place.destination(page.href.clone());
        if active == place && !matches!(route, Route::Missing { .. }) {
            current.clone_from(&link.href);
        }
        let count = match place {
            Place::Home => attention,
            Place::Players => waiting,
            _ => 0,
        };
        link.count = (count > 0).then(|| count.to_string());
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

/// What else people call a page. Search finds these words and shows the title.
fn words(route: &Route) -> &'static str {
    match route {
        Route::Overview { .. } => "network overview needs you first steps",
        Route::Insights { .. } => "insights statistics numbers history",
        Route::Groups { .. } | Route::Queues { .. } => {
            "waiting players queues and matches groups lobby"
        }
        Route::Machines { .. } => "machines this computer nodes capacity memory",
        Route::Players { .. } | Route::PlayerStats { .. } => "online players everyone people",
        Route::Support { .. } => "reports support tickets conversations appeals cases",
        Route::Chat { .. } => "messages filters",
        Route::Kraken { .. } => "kraken items menus releases",
        Route::AppearanceSettings { .. } => "theme dark light look",
        Route::JoiningSettings { .. } => {
            "invite friends guest list whitelist address router server list description picture"
        }
        Route::TeamSettings { .. } => "team and rights accounts roles moderators staff tokens",
        Route::PartsSettings { .. } => "install add update remove parts recipes",
        Route::PartPage { .. } => "part page",
        Route::RecipeEditor { .. } => "part recipe steps",
        Route::TernSettings { .. } => "connections assistant ai key",
        Route::IntegrationSettings { .. } => "discord and webhooks integrations",
        Route::NetworkSettings { .. } => "networks version data folder",
        Route::RetentionSettings { .. } => "how long data is kept privacy",
        Route::Operations { .. } => "operations api console",
        _ => "",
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
                match p.href.parse::<Route>() {
                    Ok(Route::PartPage { name: address, .. }) if prefix == "page" => {
                        format!("part-{}", address.0)
                    }
                    Ok(Route::RecipeEditor { name: recipe, .. }) if prefix == "page" => {
                        format!("recipe-{}", recipe.0)
                    }
                    _ => format!("{prefix}-{}", p.name.to_lowercase().replace(' ', "-")),
                }
            },
            group: "Go to".into(),
            label: p.name,
            context: p
                .href
                .parse::<Route>()
                .map_or("", |route| words(&route))
                .into(),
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

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn recipes_share_one_content_tab_but_keep_their_search_results() {
        fn menu() -> Element {
            let network = NetworkId::generate();
            let index:crate::parts::Index=serde_json::from_value(serde_json::json!({
                "generation":2,"items":[
                    {"kind":"page","part":"sky.islands","address":"islands","title":"Islands","operations":["island.list"]},
                    {"kind":"recipe","part":"sky.islands","recipe":"island.arrive","title":"Arrival"},
                    {"kind":"recipe","part":"sky.islands","recipe":"island.leave","title":"Departure"}
                ]
            })).unwrap();
            let route = index.items[2].route(network);
            let mut nav = destinations(Some(network), &[], &route, 0, 0);
            let menu = nav.include(&index, network, &route);
            assert_eq!(
                nav.links
                    .iter()
                    .filter(|link| link.name == "Content")
                    .count(),
                1
            );
            let results = commands(nav.pages, Some(network), &[], &route);
            assert!(results.iter().any(|item| item.label == "Arrival"));
            assert!(results.iter().any(|item| item.label == "Departure"));
            menu
        }
        let mut dom = VirtualDom::new(menu);
        dom.rebuild_in_place();
        let html = dioxus::ssr::render(&dom);
        assert_eq!(html.matches("Recipes").count(), 1);
        assert!(html.contains("/recipes/island.leave") && !html.contains("/recipes/island.arrive"));
    }

    #[test]
    fn a_contribution_joins_its_place_and_search_without_an_extra_rail_entry() {
        let network = NetworkId::generate();
        let index: crate::parts::Index = serde_json::from_value(serde_json::json!({
            "generation":3, "items":[{"kind":"page","part":"sky.islands","address":"arrivals",
              "title":"Arrivals","area":"home","operations":["island.list"]}]
        }))
        .unwrap();
        let route = index.items[0].route(network);
        let mut nav = destinations(Some(network), &[], &route, 0, 0);
        let _tabs = nav.include(&index, network, &route);
        assert_eq!(nav.links.len(), 1);
        assert_eq!(nav.current, Route::overview(Some(network)).to_string());
        let results = commands(nav.pages, Some(network), &[], &route);
        assert!(results.iter().any(|result| result.label == "Arrivals"
            && result.intent == CommandIntent::Navigate(route.to_string())));
    }

    #[test]
    fn settings_and_search_expose_the_same_permitted_sections() {
        let network = Some(NetworkId::generate());
        let sections = settings_pages(network, &[]);
        let names = sections
            .iter()
            .map(|section| section.name.as_str())
            .collect::<Vec<_>>();
        assert_eq!(
            names,
            ["Appearance", "This installation", "Developer console"]
        );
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
            page("Players", Route::players(network), Glyph::Players),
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
    fn a_place_leads_to_its_first_page_from_every_page() {
        let network = Some(NetworkId::generate());
        let op = |name: &str| -> OperationDescriptor {
            serde_json::from_value(serde_json::json!({
                "name": name, "version": 1, "summary": "", "description": "",
                "capability": "network.read", "risk": "read", "idempotent": true,
                "supports_plan": false, "input_schema": {}, "output_schema": {}
            }))
            .unwrap()
        };
        let catalog = [
            "group.list",
            "node.list",
            "queue.inspect",
            "reservation.inspect",
            "player.directory",
            "chat.stream",
            "support.list",
            "role.list",
        ]
        .map(op);
        let scope = || network.map(|id| id.to_string());
        for route in [
            Route::overview(network),
            Route::Machines { network: scope() },
            Route::chat(network),
            Route::Support {
                network: scope(),
                case: None,
            },
            Route::TeamSettings { network: scope() },
        ] {
            let nav = destinations(network, &catalog, &route, 0, 0);
            let href = |name: &str| {
                let link = nav.links.iter().find(|link| link.name == name);
                link.unwrap().href.clone()
            };
            assert_eq!(href("Servers"), Route::groups(network).to_string());
            assert_eq!(href("Players"), Route::players(network).to_string());
            assert_eq!(
                nav.settings.href,
                Route::Settings { network: scope() }.to_string()
            );
        }
    }

    #[test]
    fn every_page_has_one_entry_with_its_title_and_is_found_by_its_old_names() {
        let network = Some(NetworkId::generate());
        let op = |name: &str| -> OperationDescriptor {
            serde_json::from_value(serde_json::json!({
                "name": name, "version": 1, "summary": "", "description": "",
                "capability": "network.read", "risk": "read", "idempotent": true,
                "supports_plan": false, "input_schema": {}, "output_schema": {}
            }))
            .unwrap()
        };
        let catalog = [
            "group.list",
            "node.list",
            "queue.inspect",
            "reservation.inspect",
            "player.directory",
            "chat.stream",
            "support.list",
            "insights.cases",
            "webhook.list",
            "role.list",
        ]
        .map(op);
        let home = Route::overview(network);
        let pages = destinations(network, &catalog, &home, 0, 0).pages;
        let entries: Vec<_> = commands(pages, network, &catalog, &home)
            .into_iter()
            .filter(|entry| entry.group == "Go to")
            .collect();
        let mut labels: Vec<_> = entries.iter().map(|entry| &entry.label).collect();
        labels.sort();
        labels.dedup();
        assert_eq!(labels.len(), entries.len(), "{labels:?}");
        for (old, title) in [
            ("online", "Players"),
            ("reports", "Inbox"),
            ("waiting players", "Servers"),
            ("machines", "Machines"),
            ("team and rights", "Team"),
            ("discord", "Connections"),
            ("webhooks", "Connections"),
            ("networks", "This installation"),
        ] {
            assert!(
                entries
                    .iter()
                    .any(|entry| entry.label == title && entry.context.contains(old)),
                "{old} no longer finds {title}"
            );
        }
    }

    #[test]
    fn the_panel_of_a_player_belongs_to_the_first_tab() {
        let route = |path: &str| path.parse::<Route>().unwrap();
        assert_eq!(tab(&route("/support?case=pref_1")), tab(&route("/players")));
        assert_eq!(tab(&route("/support?case=abc")), tab(&route("/reports")));
        assert_ne!(tab(&route("/support")), tab(&route("/players")));
        assert_ne!(tab(&route("/chat")), tab(&route("/players")));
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
        assert!(!nav.pages.iter().any(|page| page.name == "Players"));
    }
}
