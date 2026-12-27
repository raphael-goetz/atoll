//! First steps are checked against the selected network on each refresh.
//! Studio accounts and player identities have no verified link. A real visit
//! to a lobby is the strongest observation we can make without guessing.

use atoll_types::{NetworkId, Timestamp};
use atoll_ui::{Button, ButtonVariant, Glyph, Icon, page::Row};
use dioxus::prelude::*;

use super::{
    data::{Access, Facts},
    model::{Home, Priority, team_ready},
    places::CopyAddress,
};
use crate::Route;

pub(super) fn eligible(network: NetworkId, access: &Access, now: Timestamp) -> bool {
    let created = network.into_ulid().timestamp_ms();
    let now = now.into_jiff().as_millisecond().max(0) as u64;
    let new = now.saturating_sub(created) < 7 * 86_400_000;
    offered(new, preference_value(network).as_deref())
        && ["group.create", "game.scaffold"]
            .iter()
            .all(|op| access.actions.contains(*op))
        && ["group.list", "instance.list", "game.list"]
            .iter()
            .all(|op| access.reads.contains(*op))
}

#[cfg(target_arch = "wasm32")]
fn preference(id: NetworkId) -> Option<(web_sys::Storage, String)> {
    let storage = web_sys::window()?.local_storage().ok()??;
    let key = blake3::hash(id.to_string().as_bytes());
    Some((storage, format!("atoll.home.steps.{key}")))
}

// The age cutoff controls the first invitation only. An owner who got
// partway through setup can return to it later, even after the first week.
fn offered(new: bool, preference: Option<&str>) -> bool {
    match preference {
        Some("closed") => false,
        Some("started") => true,
        _ => new,
    }
}

fn preference_value(_id: NetworkId) -> Option<String> {
    #[cfg(target_arch = "wasm32")]
    if let Some((storage, key)) = preference(_id) {
        return storage.get_item(&key).ok().flatten();
    }
    None
}

pub(super) fn remember(_id: NetworkId, _closed: bool) {
    #[cfg(target_arch = "wasm32")]
    if let Some((storage, key)) = preference(_id) {
        let value = if _closed { "closed" } else { "started" };
        let _ = storage.set_item(&key, value);
    }
}

#[cfg(test)]
#[test]
fn the_first_week_only_controls_the_invitation() {
    assert!(offered(true, None));
    assert!(!offered(false, None));
    assert!(offered(false, Some("started")));
    assert!(!offered(true, Some("closed")));
}

#[derive(Clone, PartialEq)]
pub(super) struct Step {
    title: &'static str,
    pub done: bool,
    label: &'static str,
    href: String,
    address: Option<(String, bool)>,
}

impl Step {
    fn link(title: &'static str, done: bool, label: &'static str, route: Route) -> Self {
        Self {
            title,
            done,
            label,
            href: route.to_string(),
            address: None,
        }
    }
}

pub(super) fn checklist(facts: &Facts, home: &Home, id: NetworkId) -> Option<Vec<Step>> {
    // Don't obscure a waiting player or a broken server with setup advice.
    if !facts.complete
        || !facts.can_invite
        || facts.accounts.is_none()
        || home
            .needs
            .iter()
            .any(|need| need.priority != Priority::Other)
    {
        return None;
    }
    let lobby = home.open.iter().find(|p| p.lobby);
    let games = facts.games.as_ref()?;
    let open = home.games? > 0;
    let active = home.open.iter().find(|p| !p.lobby);
    let game = active
        .and_then(|place| games.iter().find(|g| g.route(id).to_string() == place.href))
        .or_else(|| games.iter().find(|g| g.tested == Some(true)))
        .or_else(|| games.first());
    let servers = Route::groups(Some(id));
    let game_list = Route::games(Some(id), None);
    let mut visit = Step::link(
        "Join the lobby in Minecraft",
        facts.visited || home.lobby_visited,
        "View servers",
        servers.clone(),
    );
    visit.address = lobby.and_then(|place| {
        place
            .address
            .clone()
            .map(|address| (address, place.local_only))
    });
    Some(vec![
        Step::link("Run a lobby", lobby.is_some(), "Servers", servers),
        visit,
        Step::link("Make a game", !games.is_empty(), "Games", game_list.clone()),
        Step::link(
            "Open a game to players",
            open,
            "View game",
            game.map_or(game_list, |game| game.route(id)),
        ),
        Step::link(
            "Give someone else access to Studio",
            team_ready(facts, id),
            "Team and rights",
            Route::TeamSettings {
                network: Some(id.to_string()),
            },
        ),
    ])
}

#[component]
pub(super) fn FirstSteps(items: Vec<Step>, on_close: EventHandler<()>) -> Element {
    rsx! {
        section { class: "home-steps",
            div { class: "home-steps-title",
                h2 { "First steps" }
                Button { id: "home-dismiss-steps", label: "Close first steps", variant: ButtonVariant::Quiet,
                    icon: Glyph::Close, on_press: on_close }
            }
            for item in items {
                Row { key: "{item.title}", title: item.title,
                    detail: matches!(item.address, Some((_, true))).then(|| "Only from this computer".to_owned()),
                    leading: rsx! {
                        span { class: "home-step", "data-done": "{item.done}",
                            Icon { glyph: if item.done { Glyph::Check } else { Glyph::Circle } }
                            span { class: "ui-sr-only", if item.done { "Done" } else { "To do" } }
                        }
                    },
                    actions: rsx! {
                        if let Some((value, _)) = item.address {
                            CopyAddress { address: value }
                        } else {
                            Button { label: item.label, shell_link: true, href: item.href }
                        }
                    },
                }
            }
        }
    }
}
