//! First steps are checked against the selected network on each refresh.
//! Studio accounts and player identities have no verified link. A real visit
//! to a lobby is the strongest observation we can make without guessing.

use atoll_types::{NetworkId, Timestamp};
use atoll_ui::{Button, ButtonVariant, Glyph, Icon, page::Row, use_copy};
use dioxus::prelude::*;

use super::{
    data::{Access, Facts},
    model::{Home, Priority, team_ready},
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
    /// What stands in the way while the step is open.
    detail: Option<&'static str>,
    pub done: bool,
    /// Something can be done about it now, even before the steps above it.
    ready: bool,
    label: &'static str,
    href: String,
    address: Option<(String, bool)>,
    /// Opens the New game dialog on the page it leads to.
    creates: bool,
}

impl Step {
    fn link(title: &'static str, done: bool, label: &'static str, route: Route) -> Self {
        Self {
            title,
            detail: None,
            done,
            ready: true,
            label,
            href: route.to_string(),
            address: None,
            creates: false,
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
    visit.ready = lobby.is_some();
    visit.address = lobby.and_then(|place| {
        place
            .address
            .clone()
            .map(|address| (address, place.local_only))
    });
    let address = visit.address.as_ref();
    // Without an address, players join this lobby through something Atoll knows
    // nothing about, and the step could never be done.
    let friends = (lobby.is_none() || address.is_some()).then(|| Step {
        title: "Let friends join",
        detail: address.map(|_| "So far the address works only on this computer."),
        done: address.is_some_and(|(_, local_only)| !local_only),
        ready: address.is_some(),
        label: "Show me how",
        href: Route::JoiningSettings {
            network: Some(id.to_string()),
        }
        .to_string(),
        address: None,
        creates: false,
    });
    let mut make = Step::link(
        "Make a game",
        !games.is_empty(),
        "Make a game",
        game_list.clone(),
    );
    make.creates = true;
    let mut publish = Step::link(
        "Open a game to players",
        open,
        "View game",
        game.map_or(game_list, |game| game.route(id)),
    );
    publish.ready = game.is_some();
    let mut steps = vec![
        Step::link("Run a lobby", lobby.is_some(), "View servers", servers),
        visit,
    ];
    steps.extend(friends);
    steps.extend([
        make,
        publish,
        Step::link(
            "Give someone else access to Studio",
            team_ready(facts, id),
            "Invite somebody",
            Route::TeamSettings {
                network: Some(id.to_string()),
            },
        ),
    ]);
    Some(steps)
}

#[component]
pub(super) fn FirstSteps(items: Vec<Step>, on_close: EventHandler<()>) -> Element {
    let next = items.iter().position(|item| !item.done);
    rsx! {
        section { class: "home-steps",
            div { class: "home-steps-title",
                h2 { "First steps" }
                Button { id: "home-dismiss-steps", label: "Close first steps", variant: ButtonVariant::Quiet,
                    icon: Glyph::Close, icon_only: true, on_press: on_close }
            }
            for (index, item) in items.into_iter().enumerate() {
                Row { key: "{item.title}", title: item.title,
                    detail: item.detail.filter(|_| !item.done).map(str::to_owned),
                    leading: rsx! {
                        span { class: "home-step", "data-done": "{item.done}",
                            Icon { glyph: if item.done { Glyph::Check } else { Glyph::Circle } }
                            span { class: "ui-sr-only", if item.done { "Done" } else { "To do" } }
                        }
                    },
                    actions: (!item.done && item.ready).then(|| rsx! {
                        StepAction { item, next: next == Some(index) }
                    }),
                }
            }
        }
    }
}

/// The next open step has the blue button. The others wait quietly.
#[component]
fn StepAction(item: Step, next: bool) -> Element {
    let start = try_use_context::<crate::games::StartGame>();
    let address = item.address.map(|(address, _)| address).unwrap_or_default();
    let (copy, feedback) = use_copy(address.clone());
    let variant = if next {
        ButtonVariant::Game
    } else {
        ButtonVariant::Quiet
    };
    if !address.is_empty() {
        let copied = feedback() == "Copied";
        return rsx! {
            span { role: "status", class: "home-copy",
                if copied {
                    span { class: "ui-sr-only", "Address copied" }
                } else if !feedback().is_empty() {
                    "{feedback()} " code { "{address}" }
                }
            }
            Button { label: if copied { "Copied" } else { "Copy address" }, variant, on_press: copy }
        };
    }
    let creates = item.creates;
    rsx! {
        Button { id: creates.then(|| "home-step-game".to_owned()), label: item.label, variant, shell_link: true, href: item.href,
            on_press: move |_| if creates && let Some(mut start) = start { start.0.set(true); } }
    }
}
