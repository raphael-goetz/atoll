//! Settings keeps network grants separate from installation-wide rights.
//! A link may be opened directly, so the content checks the same permissions.
pub(crate) mod about;
mod appearance;
pub(crate) mod change;
mod day;
mod directory;
pub(crate) mod host;
pub(crate) mod joining;
pub(crate) mod kept;
mod parts;
mod pictures;
pub(crate) mod private;
mod team;

use atoll_client::Client;
use atoll_types::{ErrorCode, NetworkId, OperationDescriptor};
use atoll_ui::{
    Button, EmptyKind, EmptyState, ReadState,
    page::{BackLink, PageHead, PageTab, PageTabs, Row, Waiting},
};
use dioxus::prelude::*;

use crate::{Route, instances::read, workspace::Session};
use serde_json::{Value, json};

pub(crate) use appearance::{Appearance, Preferences};
pub(crate) use joining::door;
pub(crate) use parts::PartsSettings;

#[derive(Clone, Copy)]
pub(crate) struct InstallationClient(pub Signal<Client>);

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Section {
    Index,
    Appearance,
    Joining,
    Team,
    Parts,
    Tern,
    Integrations,
    Retention,
    Networks,
    Console,
    About,
}

impl Section {
    fn title(self) -> &'static str {
        match self {
            Self::Index => "Settings",
            Self::Appearance => "Appearance",
            Self::Joining => "Joining",
            Self::Team => "Team",
            Self::Parts => "Parts",
            Self::Tern => "Tern",
            Self::Integrations => "Discord and webhooks",
            Self::Retention => "Data retention",
            Self::Networks => "Networks",
            Self::Console => "Developer console",
            Self::About => "About this installation",
        }
    }

    fn route(self, id: Option<NetworkId>) -> Route {
        let network = id.map(|id| id.to_string());
        match self {
            Self::Appearance => Route::AppearanceSettings { network },
            Self::Joining => Route::JoiningSettings { network },
            Self::Team => Route::TeamSettings { network },
            Self::Parts => Route::PartsSettings {
                network,
                part: None,
            },
            Self::Tern => crate::assistant::settings::route(id),
            Self::Integrations => crate::integrations::route(id),
            Self::Retention => Route::RetentionSettings { network },
            Self::Networks | Self::About => Route::NetworkSettings {
                network,
                open: None,
            },
            Self::Console => Route::Operations { network },
            Self::Index => Route::Settings { network },
        }
    }
}

fn offers(catalog: &[OperationDescriptor], name: &str) -> bool {
    catalog.iter().any(|op| op.name == name)
}

fn index_query(session: Session) -> crate::live::memory::Query {
    session.query("installation access", json!({"summary":"settings"}))
}

// Home and Settings both discover installation rights. Remember only the
// navigation they describe. A section always checks its own fresh catalog.
pub(crate) async fn discover(
    session: Session,
    client: &Client,
) -> Result<Vec<OperationDescriptor>, atoll_types::ApiError> {
    let mut catalog = Vec::new();
    index_query(session)
        .run(async {
            catalog = client.discover().await?;
            Ok((
                sections(session.network, false, &session.catalog.peek(), &catalog),
                offers(&catalog, "account.list"),
            ))
        })
        .await?;
    Ok(catalog)
}

fn sections(
    network: Option<NetworkId>,
    several: bool,
    local: &[OperationDescriptor],
    installation: &[OperationDescriptor],
) -> Vec<Section> {
    let scoped = |name| network.is_some() && offers(local, name);
    let global = |name| offers(installation, name);
    let mut list = vec![];
    if joining::available(network, local) {
        list.push(Section::Joining);
    }
    if global("account.list") || global("token.list") || scoped("moderation.staff.list") {
        list.push(Section::Team);
    }
    if scoped("part.list") {
        list.push(Section::Parts);
    }
    if scoped("assistant.configure") || scoped("moderation.assist.configure") {
        list.push(Section::Tern);
    }
    if scoped("webhook.list") || scoped("discord.configure") {
        list.push(Section::Integrations);
    }
    if crate::retention::available(installation) {
        list.push(Section::Retention);
    }
    if several || global("network.create") {
        list.push(Section::Networks);
    }
    if local.iter().any(crate::console::available) {
        list.push(Section::Console);
    }
    if global("system.info") || global("backup.status") {
        list.push(Section::About);
    }
    list
}

fn team_state(active: usize) -> String {
    match active {
        0 => "No active sign-ins".into(),
        1 => "Just you".into(),
        2 => "You and 1 other".into(),
        n => format!("You and {} others", n - 1),
    }
}

fn retry_summary<T: 'static>(
    id: &'static str,
    (mut reading, since): crate::live::reads::Read<T>,
) -> Element {
    rsx! {
        if since().is_some() {
            div { class:"ui-row",
                kept::RefreshNotice { since }
                Button { id, label:"Try again", on_press:move |_| reading.restart() }
            }
        }
    }
}

#[component]
fn Index(
    client: Signal<Client>,
    accounts: bool,
    allowed: Vec<Section>,
    can_manage_pictures: bool,
) -> Element {
    let session = use_context::<Session>();
    let network = session.network;
    let local = session.client;
    let catalog = session.catalog.read();
    let connections_access = use_memo(move || {
        let grants = session.catalog.read();
        let tern = (offers(&grants, "assistant.configure")
            || offers(&grants, "moderation.assist.configure"))
            && offers(&grants, "assistant.status");
        let discord = (offers(&grants, "webhook.list") || offers(&grants, "discord.configure"))
            && offers(&grants, "discord.get");
        (network.is_some() && tern, network.is_some() && discord)
    });
    let connections = crate::live::reads::use_display(
        move || session.query("assistant.status", json!({"summary":connections_access()})),
        move || async move {
            let mut lines = Vec::new();
            let (tern, discord) = connections_access();
            crate::live::wait_until_visible().await;
            if tern {
                lines.push(
                    match read::<Value>(&local(), "assistant.status", &json!({})).await {
                        Ok(status) if status["provider"].is_object() => "Tern is on",
                        Ok(_) => "Tern is off",
                        Err(error) => return Err(error),
                    },
                );
            }
            if discord {
                crate::live::wait_until_visible().await;
                lines.push(
                    match read::<Value>(&local(), "discord.get", &json!({})).await {
                        Ok(status) if status["public_key"].is_string() => "Discord is connected",
                        Ok(_) => "Discord is not connected",
                        Err(error) => return Err(error),
                    },
                );
            }
            Ok(if lines.is_empty() {
                "Network connections".into()
            } else {
                lines.join(", ")
            })
        },
    );
    let who = crate::live::reads::use_display(
        move || session.query("network.access.get", json!({"summary":true})),
        move || async move {
            if network.is_none() || !offers(&session.catalog.read(), "network.access.get") {
                return Ok(None);
            }
            crate::live::wait_until_visible().await;
            let view =
                read::<atoll_types::access::AccessView>(&local(), "network.access.get", &json!({}))
                    .await?;
            Ok(Some(joining::words(&view, atoll_types::Timestamp::now())))
        },
    );
    let link = |section: Section| section.route(network).to_string();
    let place = session
        .live
        .read()
        .join
        .as_ref()
        .filter(|join| join.friends.is_some())
        .map(|join| (join.open, joining::state(join)));
    // While nobody else reaches this computer, that comes before who may join.
    let joining = match (place, (who.0)().and_then(Result::ok).flatten()) {
        (Some((false, place)), _) | (Some((true, place)), None) => place.to_owned(),
        (_, Some(who)) => who,
        (None, None) => "Who can join".into(),
    };
    let first = |candidates: &[Section]| candidates.iter().copied().find(|s| allowed.contains(s));
    let networks = match &*session.networks.read() {
        ReadState::Ready(list) | ReadState::Stale { data: list, .. } => {
            atoll_ui::format_quantity(list.len(), "network", "networks")
        }
        ReadState::Empty => "No networks".into(),
        _ => "Installation settings".into(),
    };
    let count = catalog
        .iter()
        .filter(|op| crate::console::available(op))
        .count();
    let can_choose_day = network.is_some() && day::available(&catalog);
    rsx! {
        nav { class:"settings-index", aria_label:"Settings",
            if allowed.contains(&Section::Joining) {
                Row { title:"Joining", href:link(Section::Joining), detail:joining }
                {retry_summary("retry-joining", who)}
            }
            if allowed.contains(&Section::Team) {
                if accounts {
                    TeamSummary { client, href:link(Section::Team) }
                } else {
                    Row { title:"Team", href:link(Section::Team), detail:"Sign-ins and rights" }
                }
            }
            if allowed.contains(&Section::Parts) {
                Row { title:"Parts", href:link(Section::Parts), detail:"What this network uses" }
            }
            if let Some(part) = first(&[Section::Tern, Section::Integrations]) {
                Row { title:"Connections", href:link(part), detail:(connections.0)().map(|r| r.unwrap_or_else(|_| "Connection status unavailable".into())).unwrap_or_default() }
                {retry_summary("retry-connections", connections)}
            }
            if let Some(part) = first(&[Section::Networks, Section::About, Section::Retention]) {
                Row { title:"This installation", href:link(part), detail:networks }
            }
            if allowed.contains(&Section::Console) {
                Row { title:"Developer console", href:link(Section::Console),
                    detail:atoll_ui::format_quantity(count, "operation", "operations") }
            }
            if allowed.is_empty() && !can_manage_pictures && !can_choose_day {
                p { "Your account has no settings to manage here. You can change the look of Studio in the account menu." }
            }
        }
        if can_choose_day {
            day::NewDay {}
        }
        if can_manage_pictures {
            pictures::Pictures { client }
        }
    }
}

#[component]
fn TeamSummary(client: Signal<Client>, href: String) -> Element {
    let session = use_context::<Session>();
    let people = crate::live::reads::use_display(
        move || session.query("account.list", json!({"summary":true})),
        move || async move {
            crate::live::wait_until_visible().await;
            let people = read::<Vec<Value>>(&client(), "account.list", &json!({})).await?;
            Ok(team_state(
                people.iter().filter(|p| p["state"] == "active").count(),
            ))
        },
    );
    rsx! {
        Row { title:"Team", href, detail:(people.0)().and_then(Result::ok).unwrap_or_default() }
        {retry_summary("retry-team", people)}
    }
}

#[component]
pub(crate) fn Layout(
    section: Section,
    #[props(default)] set_up_backups: bool,
    detail: Option<String>,
    children: Option<Element>,
) -> Element {
    let session = use_context::<Session>();
    let InstallationClient(client) = use_context::<InstallationClient>();
    // Keep the address and frame on this network. Only installation controls
    // use the unscoped catalog and client supplied by the signed-in session.
    let mut installation = use_signal(Vec::new);
    let catalog = if session.network.is_none() {
        session.catalog
    } else {
        installation
    };
    let (mut access, since) = kept::use_kept(move || async move {
        if session.network.is_none()
            || matches!(
                section,
                Section::Tern
                    | Section::Integrations
                    | Section::Appearance
                    | Section::Joining
                    | Section::Parts
            )
        {
            return Ok(());
        }
        match discover(session, &client()).await {
            Ok(items) => {
                installation.set(items);
                Ok(())
            }
            Err(error) if error.code == ErrorCode::Forbidden => {
                installation.set(Vec::new());
                Ok(())
            }
            Err(error) => Err(error),
        }
    });
    let permissions = access.read();
    let granted = catalog.read();
    let global = granted.as_slice();
    let directory = session.networks.read();
    let several = crate::networks::multiple(&directory);
    let local = session.catalog.read();
    let pending = permissions.is_none() && session.network.is_some();
    let remembered = use_hook(|| {
        if section == Section::Index && pending {
            index_query(session).last::<(Vec<Section>, bool)>().value
        } else {
            None
        }
    });
    let remembered = remembered.filter(|_| section == Section::Index && pending);
    let waiting = pending && section != Section::Joining && remembered.is_none();
    let (allowed, accounts) = if let Some((mut links, accounts)) = remembered {
        if several && !links.contains(&Section::Networks) {
            links.push(Section::Networks);
        }
        (links, accounts)
    } else {
        (
            sections(session.network, several, &local, global),
            offers(global, "account.list"),
        )
    };
    // Even without installation grants, a second visible network adds a row.
    let waiting = waiting
        || (section == Section::Index
            && matches!(*directory, ReadState::Loading)
            && !allowed
                .iter()
                .any(|s| matches!(s, Section::Networks | Section::About | Section::Retention)));
    let links = |section: Section| section.route(session.network).to_string();
    let (title, parts): (&str, &[Section]) = match section {
        Section::Tern | Section::Integrations => {
            ("Connections", &[Section::Tern, Section::Integrations])
        }
        Section::Networks | Section::Retention => (
            "This installation",
            &[Section::Networks, Section::Retention],
        ),
        _ => (section.title(), &[]),
    };
    let tabs = parts
        .iter()
        .filter(|s| {
            allowed.contains(s) || (**s == Section::Networks && allowed.contains(&Section::About))
        })
        .map(|part| PageTab {
            label: if *part == Section::Networks && allowed.contains(&Section::About) {
                "Overview".into()
            } else {
                part.title().into()
            },
            href: links(*part),
            waiting: 0,
        })
        .collect::<Vec<_>>();
    let parent = if detail.is_some() {
        section
    } else {
        Section::Index
    };
    let back = (section != Section::Index).then(|| BackLink {
        label: parent.title().into(),
        href: links(parent),
    });
    let title = detail.as_deref().unwrap_or(title);
    let system = offers(global, "system.info");
    let backups = offers(global, "backup.status");
    let create = offers(global, "backup.create");
    rsx! {
        section { class: "studio-settings ui-stack",
            PageHead { title, back }
            if tabs.len() > 1 {
                PageTabs { label:title, current:links(section), tabs }
            }
            div { class:"settings-body ui-stack",
                kept::RefreshNotice { since }
                if since().is_some() { Button { label:"Try again", on_press:move |_|access.restart() } }
                if matches!(section, Section::Tern | Section::Integrations)
                    || (section == Section::Parts && allowed.contains(&section)) {
                    {children}
                } else if section == Section::Appearance {
                    Appearance {}
                } else if waiting {
                    Waiting { what:"Your settings" }
                } else if matches!(permissions.as_ref(), Some(Err(_))) {
                    p { role:"alert", "Couldn’t check installation permissions." }
                    Button { label:"Try again", on_press:move |_|access.restart() }
                } else if section == Section::Index {
                    Index { client, accounts, allowed,
                        can_manage_pictures: pictures::available(global) }
                } else if section == Section::Networks && (allowed.contains(&section) || system || backups) {
                    if allowed.contains(&Section::Networks) {
                        h2 { "Networks" }
                        directory::Networks { client, create:offers(global,"network.create") }
                    }
                    if system || backups {
                        about::Installation { client, catalog, system, backups, create, set_up:set_up_backups }
                    }
                } else if !allowed.contains(&section) {
                    EmptyState { kind:EmptyKind::MissingAccess, title:"These settings aren’t available",
                        guidance:"Check your network and permissions with an administrator." }
                } else if section == Section::Joining {
                    joining::Joining {}
                } else if section == Section::Team {
                    team::Team { client, accounts:offers(global,"account.list"), tokens:offers(global,"token.list"),
                        staff:session.network.is_some() && offers(&local,"moderation.staff.list") }
                } else if section == Section::Retention {
                    crate::retention::Settings { client, can_change:offers(global,crate::retention::CHANGE) }
                }
            }
        }
    }
}

#[component]
pub(crate) fn Settings(network: Option<String>) -> Element {
    rsx! { Layout { section: Section::Index } }
}

#[component]
pub(crate) fn AppearanceSettings(network: Option<String>) -> Element {
    rsx! { Layout { section: Section::Appearance } }
}

#[component]
pub(crate) fn JoiningSettings(network: Option<String>) -> Element {
    rsx! { Layout { section: Section::Joining } }
}

#[component]
pub(crate) fn TeamSettings(network: Option<String>) -> Element {
    rsx! { Layout { section: Section::Team } }
}

#[component]
pub(crate) fn NetworkSettings(network: Option<String>, open: Option<String>) -> Element {
    rsx! { Layout { section: Section::Networks, set_up_backups: open.as_deref() == Some("backups") } }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn catalog(names: &[&str]) -> Vec<OperationDescriptor> {
        names
            .iter()
            .map(|name| {
                serde_json::from_value(serde_json::json!({
                    "name":name, "version":1, "summary":"", "description":"",
                    "capability":"system.read", "risk":"read", "idempotent":true,
                    "supports_plan":false, "input_schema":{}, "output_schema":{}
                }))
                .unwrap()
            })
            .collect()
    }

    #[test]
    fn a_network_grant_cannot_expose_an_installation_setting() {
        let network = Some(NetworkId::generate());
        let local = catalog(&[
            "network.create",
            "account.list",
            "backup.status",
            "privacy.retention.preview",
        ]);
        let limited = sections(network, false, &local, &[]);
        assert!(limited == [Section::Console]);
        let global = sections(network, false, &local, &local);
        for section in [
            Section::Team,
            Section::Retention,
            Section::Networks,
            Section::About,
        ] {
            assert!(global.contains(&section));
        }
        assert!(sections(network, true, &[], &[]).contains(&Section::Networks));
    }

    #[test]
    fn network_tools_require_a_network_and_preserve_it_in_deep_links() {
        let local = catalog(&[
            "network.access.get",
            "part.list",
            "moderation.staff.list",
            "moderation.assist.configure",
            "webhook.list",
        ]);
        let id = NetworkId::generate();
        let unscoped = sections(None, false, &local, &[]);
        let allowed = sections(Some(id), false, &local, &[]);
        for section in [
            Section::Joining,
            Section::Parts,
            Section::Team,
            Section::Tern,
            Section::Integrations,
        ] {
            assert!(!unscoped.contains(&section));
            assert!(allowed.contains(&section));
            let route = section.route(Some(id));
            assert_eq!(
                route
                    .to_string()
                    .parse::<Route>()
                    .unwrap()
                    .network()
                    .unwrap(),
                Some(id)
            );
        }
        assert_eq!(
            Section::Retention.route(Some(id)).network().unwrap(),
            Some(id)
        );
    }
}
