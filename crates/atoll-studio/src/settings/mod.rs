//! Settings keeps network grants separate from installation-wide rights.
//! A link may be opened directly, so the content checks the same permissions.
mod about;
mod appearance;
pub(crate) mod change;
mod directory;
mod team;

use atoll_types::{NetworkId, OperationDescriptor};
use atoll_ui::{
    Button, EmptyKind, EmptyState, ReadState,
    page::{PageHead, PageTab, PageTabs, Waiting},
};
use dioxus::prelude::*;

use crate::{Route, workspace::Session};

pub(crate) use appearance::Preferences;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Section {
    Appearance,
    Team,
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
            Self::Appearance => "Appearance",
            Self::Team => "Team and rights",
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
            Self::Team => Route::TeamSettings { network },
            Self::Tern => crate::assistant::settings::route(id),
            Self::Integrations => crate::integrations::route(id),
            Self::Retention => crate::retention::route(),
            Self::Networks => Route::NetworkSettings { network },
            Self::Console => Route::Operations { network },
            Self::About => Route::Settings { network },
        }
    }
}

fn offers(catalog: &[OperationDescriptor], name: &str) -> bool {
    catalog.iter().any(|op| op.name == name)
}

fn sections(
    network: Option<NetworkId>,
    several: bool,
    local: &[OperationDescriptor],
    installation: &[OperationDescriptor],
) -> Vec<Section> {
    let scoped = |name| network.is_some() && offers(local, name);
    let global = |name| offers(installation, name);
    let mut list = vec![Section::Appearance];
    if global("account.list") || global("token.list") || scoped("moderation.staff.list") {
        list.push(Section::Team);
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

#[component]
pub(crate) fn Layout(section: Section, children: Option<Element>) -> Element {
    let session = use_context::<Session>();
    // The browser session owns both clients. Never use a network's catalog
    // to decide whether someone may make an installation-wide change.
    let Some(origin) = use_hook(crate::origin_client) else {
        return rsx! { p { role: "alert", "Reload Studio to reconnect to this installation." } };
    };
    let client = use_signal(|| origin);
    let mut access = use_resource(move || async move {
        if session.network.is_none() {
            Ok((session.catalog)())
        } else {
            client().discover().await
        }
    });
    let permissions = access.read();
    let global = permissions
        .as_ref()
        .and_then(|r| r.as_ref().ok())
        .map(Vec::as_slice)
        .unwrap_or_default();
    let several = match &*(session.networks).read() {
        ReadState::Ready(n) | ReadState::Stale { data: n, .. } => n.len() > 1,
        _ => false,
    };
    let allowed = sections(session.network, several, &session.catalog.read(), global);
    let active =
        if section == Section::About && !allowed.contains(&section) && permissions.is_some() {
            Section::Appearance
        } else {
            section
        };
    let current = active.route(session.network).to_string();
    let tabs = allowed
        .iter()
        .map(|section| PageTab {
            label: section.title().into(),
            href: section.route(session.network).to_string(),
            waiting: 0,
        })
        .collect::<Vec<_>>();
    rsx! {
        section { class: "studio-settings ui-stack",
            Preferences {}
            PageHead { title: "Settings" }
            div { class: "settings-layout",
                PageTabs { label: "Settings", current, tabs }
                div { class: "ui-stack settings-body",
                    if active != Section::About || !offers(global, "system.info") {
                        h2 { "{active.title()}" }
                    }
                    if matches!(permissions.as_ref(), Some(Err(_))) {
                        p { role: "alert", "Couldn’t check installation permissions." }
                        Button { label: "Try again", on_press: move |_| access.restart() }
                    }
                    if matches!(active, Section::Tern | Section::Integrations | Section::Retention) {
                        {children}
                    } else if active == Section::Appearance {
                        appearance::Appearance {}
                    } else if permissions.is_none() {
                        Waiting { what: "Your settings" }
                    } else if !allowed.contains(&active) {
                        EmptyState { kind: EmptyKind::MissingAccess, title: "These settings aren’t available",
                            guidance: "Check your network and permissions with an administrator." }
                    } else if active == Section::Team {
                        team::Team { client, accounts: offers(global, "account.list"), tokens: offers(global, "token.list"),
                            staff: session.network.is_some() && offers(&session.catalog.read(), "moderation.staff.list") }
                    } else if active == Section::Networks {
                        directory::Networks { client, create: offers(global, "network.create") }
                    } else if active == Section::About {
                        about::Installation { client, system: offers(global,"system.info"), backups: offers(global,"backup.status"),
                            create: offers(global,"backup.create") }
                    }
                }
            }
        }
    }
}

#[component]
pub(crate) fn Settings(network: Option<String>) -> Element {
    rsx! { Layout { section: Section::About } }
}

#[component]
pub(crate) fn AppearanceSettings(network: Option<String>) -> Element {
    rsx! { Layout { section: Section::Appearance } }
}

#[component]
pub(crate) fn TeamSettings(network: Option<String>) -> Element {
    rsx! { Layout { section: Section::Team } }
}

#[component]
pub(crate) fn NetworkSettings(network: Option<String>) -> Element {
    rsx! { Layout { section: Section::Networks } }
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
        assert!(limited == [Section::Appearance, Section::Console]);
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
            "moderation.staff.list",
            "moderation.assist.configure",
            "webhook.list",
        ]);
        let id = NetworkId::generate();
        let unscoped = sections(None, false, &local, &[]);
        let allowed = sections(Some(id), false, &local, &[]);
        for section in [Section::Team, Section::Tern, Section::Integrations] {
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
        assert!(
            Section::Retention
                .route(Some(id))
                .network()
                .unwrap()
                .is_none()
        );
    }
}
