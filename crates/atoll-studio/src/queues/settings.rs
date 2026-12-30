//! queue.settings.set replaces a whole policy. Keep the revision and the full
//! policy seen on open, including other games and any custom matchmaking rules.

use std::collections::{BTreeMap, BTreeSet};

use atoll_client::Client;
use atoll_types::{GroupId, NetworkId};
use atoll_ui::{
    Button, ButtonVariant, Choice, NumberField, Scope, Select, TextField, format_quantity,
    page::SidePanel,
};
use dioxus::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    Route,
    instances::{ChangeDialog, Proposal, read},
    workspace::Session,
};

#[derive(Clone, PartialEq, Deserialize)]
pub(super) struct Settings {
    revision: u64,
    pub(super) policy: Policy,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub(super) struct Policy {
    pub(super) rooms: Vec<Rule>,
    #[serde(flatten)]
    other: BTreeMap<String, Value>,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub(super) struct Rule {
    group: GroupId,
    pub(super) host: String,
    pub(super) minimum: u32,
    capacity: u32,
    shorten_at: u32,
    countdown_seconds: u32,
    short_seconds: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    matchmaking: Option<Matchmaking>,
    #[serde(flatten)]
    other: BTreeMap<String, Value>,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
struct Matchmaking {
    teams: u32,
    team_size: u32,
    revision: u64,
    #[serde(flatten)]
    other: BTreeMap<String, Value>,
}

impl Settings {
    pub(super) fn room(&self, group: GroupId) -> Option<&Rule> {
        self.policy.rooms.iter().find(|room| room.group == group)
    }

    fn proposal(
        &self,
        network: NetworkId,
        name: String,
        next: Rule,
        scope: Scope,
    ) -> Option<Proposal> {
        let mut policy = self.policy.clone();
        let previous = policy
            .rooms
            .iter_mut()
            .find(|rule| rule.group == next.group)?;
        if *previous == next {
            return None;
        }
        *previous = next;
        Some(Proposal {
            title: format!("Save settings for {name}"),
            operation: "queue.settings.set",
            input: json!({"network_id":network,"expected_revision":self.revision,"policy":policy}),
            scope: Scope {
                target: name,
                ..scope
            },
            destructive: false,
        })
    }
}

/// Render only facts from the plan, even when another settings read finishes
/// between opening the dialog and confirming it.
pub(crate) fn summary(operation: &str, changes: &Value) -> Option<Vec<String>> {
    if operation != "queue.settings.set" {
        return None;
    }
    let before: Settings = serde_json::from_value(changes.get("previous")?.clone()).ok()?;
    let after: Settings = serde_json::from_value(changes.get("next")?.clone()).ok()?;
    if before.policy.rooms == after.policy.rooms {
        let lines =
            super::lobby::sentences(&changes["previous"]["policy"], &changes["next"]["policy"]);
        return (!lines.is_empty()).then_some(lines);
    }
    let mut changed = after
        .policy
        .rooms
        .iter()
        .filter(|room| before.room(room.group) != Some(*room));
    let room = changed.next()?;
    if changed.next().is_some() {
        return None;
    }
    let places = format_quantity(room.capacity as usize, "place", "places");
    let mut lines = vec![format!("Players joining {} will have {places}.", room.host)];
    lines.extend(
        room.example()
            .split_inclusive('.')
            .map(|s| s.trim().to_owned()),
    );
    Some(lines)
}

impl Rule {
    fn name(&self, names: &BTreeMap<GroupId, String>) -> String {
        names.get(&self.group).unwrap_or(&self.host).clone()
    }

    // Games launched by Studio use a single team that fills the round.
    // Custom team shapes stay intact, including a separate waiting-room limit.
    fn single_team(&self) -> bool {
        self.matchmaking
            .as_ref()
            .is_some_and(|rules| rules.teams == 1 && rules.team_size == self.capacity)
    }

    fn limit(&self) -> u32 {
        if self.single_team() { 16 } else { 4096 }
    }

    fn example(&self) -> String {
        let players = format_quantity(self.minimum as usize, "player", "players");
        let (seconds, threshold) = if self.minimum == self.shorten_at {
            (self.short_seconds, None)
        } else {
            (self.countdown_seconds, Some(self.shorten_at))
        };
        if seconds == 0 {
            return format!("A round starts at once with {players}.");
        }
        let delay = format_quantity(seconds as usize, "second", "seconds");
        let mut sentence = format!("A round starts with {players} after {delay}");
        if let Some(at) = threshold {
            if self.short_seconds == 0 {
                sentence.push_str(&format!(", or at once with {at}"));
            } else if self.short_seconds < seconds {
                let left = format_quantity(self.short_seconds as usize, "second", "seconds");
                sentence.push_str(&format!(
                    ". With {at} players, the wait drops to at most {left}"
                ));
            }
        }
        format!("{sentence}.")
    }
}

#[derive(Clone, PartialEq)]
struct Draft {
    minimum: String,
    capacity: String,
    countdown: String,
}

impl From<&Rule> for Draft {
    fn from(rule: &Rule) -> Self {
        Self {
            minimum: rule.minimum.to_string(),
            capacity: rule.capacity.to_string(),
            countdown: rule.countdown_seconds.to_string(),
        }
    }
}

impl Draft {
    fn change(&self, previous: &Rule) -> Result<Rule, String> {
        let mut next = previous.clone();
        let number = |value: &str, label: &str, min: u32, max: u32| {
            value
                .parse::<u32>()
                .ok()
                .filter(|n| (min..=max).contains(n))
                .ok_or_else(|| format!("{label} must be a whole number from {min} to {max}."))
        };
        next.minimum = number(&self.minimum, "Players needed", 1, previous.limit())?;
        next.capacity = number(&self.capacity, "Places", 1, previous.limit())?;
        next.countdown_seconds = crate::games::seconds(&self.countdown)
            .filter(|seconds| *seconds <= 3600)
            .ok_or("Choose a wait from 0 s to 60 min, like 45 s.")?;
        if next.minimum > next.capacity {
            return Err("Choose at least as many places as players needed.".into());
        }
        if previous.shorten_at == previous.capacity {
            next.shorten_at = next.capacity;
        }
        if !(next.minimum..=next.capacity).contains(&next.shorten_at) {
            return Err(format!(
                "This game shortens the countdown at {} players. Keep that number within the player range.",
                next.shorten_at
            ));
        }
        if next.short_seconds > next.countdown_seconds {
            return Err(format!(
                "Keep the countdown at least as long as the shorter wait of {} seconds.",
                next.short_seconds
            ));
        }
        if let Some(rules) = &mut next.matchmaking {
            if previous.single_team() && next.capacity != previous.capacity {
                rules.team_size = next.capacity;
                rules.revision = rules
                    .revision
                    .checked_add(1)
                    .ok_or("This game has no more versions available.")?;
            }
            let seats = rules.teams.saturating_mul(rules.team_size);
            if seats > next.capacity || (rules.teams > 1 && seats > next.minimum) {
                return Err(format!(
                    "The teams in this game need at least {seats} players and places."
                ));
            }
        }
        Ok(next)
    }
}

#[component]
fn Fields(rule: Rule, edit: bool, disabled: bool, on_review: EventHandler<Rule>) -> Element {
    let mut draft = use_signal(|| Draft::from(&rule));
    let view = draft.read();
    let next = view.change(&rule);
    let unchanged = next.as_ref().is_ok_and(|value| value == &rule);
    rsx! {
        div { class: "ui-stack",
            NumberField { id: "queue-minimum", label: "Players needed", value: view.minimum.clone(),
                min: 1, max: rule.limit() as i32, read_only: !edit, required: true,
                on_edit: move |value| draft.write().minimum = value }
            NumberField { id: "queue-places", label: "Places", value: view.capacity.clone(),
                min: 1, max: rule.limit() as i32, read_only: !edit, required: true,
                on_edit: move |value| draft.write().capacity = value }
            NumberField { id: "queue-countdown", label: "Countdown in seconds", value: view.countdown.clone(),
                min: 0, max: 3600, read_only: !edit, required: true,
                on_edit: move |value| draft.write().countdown = value }
            p { role: "status",
                match &next {
                    Ok(rule) => rsx! { "{rule.example()}" },
                    Err(error) => rsx! { "{error}" },
                }
            }
            if edit {
                Button { id: "queue-review", label: "Review changes", disabled: disabled || next.is_err() || unchanged,
                    on_press: move |_| {
                        if !disabled && !unchanged && let Ok(rule) = &next {
                            on_review.call(rule.clone());
                        }
                    } }
            } else {
                p { class: "ui-caption", "Ask an administrator for permission to change these settings." }
            }
        }
    }
}

/// Players needed and the wait of an open game, on the page with its rules.
/// The places belong to the version of the game, so this only shows what they
/// mean for the start.
#[component]
pub(crate) fn GameWaiting(network: NetworkId, group: GroupId, name: String, edit: bool) -> Element {
    let session = use_context::<Session>();
    let client = session.client;
    let mut loaded = use_resource(move || async move {
        let input = json!({"network_id":network});
        read::<Settings>(&client(), "queue.settings.get", &input).await
    });
    let mut draft = use_signal(|| None::<Draft>);
    let mut review = use_signal(|| None::<Proposal>);
    let status = loaded.read();
    let settings = match &*status {
        None => {
            return rsx! { p { class: "games-note ui-loading", role: "status", "Loading the wait" } };
        }
        Some(Err(error)) => {
            return rsx! {
                p { role: "alert", "Couldn’t load how long players wait. {crate::instances::failure(error)}" }
                Button { label: "Try again", on_press: move |_| loaded.restart() }
            };
        }
        Some(Ok(settings)) => settings,
    };
    let Some(rule) = settings.room(group).cloned() else {
        return rsx! {};
    };
    let shown = Draft {
        countdown: crate::games::clock(rule.countdown_seconds),
        ..Draft::from(&rule)
    };
    let view = draft().unwrap_or_else(|| shown.clone());
    let next = view.change(&rule);
    let unchanged = next.as_ref().is_ok_and(|value| value == &rule);
    let ready = session.connected() && !unchanged && next.is_ok();
    let proposal = next
        .clone()
        .ok()
        .and_then(|next| settings.proposal(network, name.clone(), next, session.scope()));
    let (fewer, wait) = (view.clone(), view.clone());
    rsx! {
        div { class: "games-fields",
            NumberField { id: "game-wait-minimum", label: "Players needed", value: view.minimum.clone(),
                min: 1, max: rule.capacity as i32, read_only: !edit, required: true,
                on_edit: move |minimum| draft.set(Some(Draft { minimum, ..fewer.clone() })) }
            TextField { id: "game-wait-time", label: "Wait for more players", value: view.countdown.clone(),
                read_only: !edit, required: true,
                on_edit: move |countdown| draft.set(Some(Draft { countdown, ..wait.clone() })) }
        }
        p { role: "status",
            match &next {
                Ok(rule) => rsx! { "{rule.example()}" },
                Err(error) => rsx! { "{error}" },
            }
        }
        if edit && !unchanged {
            div { class: "ui-row",
                Button { id: "game-wait-save", label: "Save the wait", disabled: !ready,
                    on_press: move |_| review.set(proposal.clone()) }
                span { class: "games-note", "New rounds use it at once." }
            }
        }
        if let Some(proposal) = review() {
            ChangeDialog { client, proposal, connected: session.connected() && edit,
                on_applied: move |_| { draft.set(None); loaded.restart(); },
                on_close: move |_| review.set(None) }
        }
    }
}

/// The game behind an open room.
#[derive(Clone, PartialEq, Deserialize)]
struct Game {
    key: String,
    name: String,
    live: Option<Open>,
}

#[derive(Clone, PartialEq, Deserialize)]
struct Open {
    group_id: GroupId,
}

/// The games that hold these numbers in their rules. Only the page of a game
/// knows its servers. Without access to games every room keeps its form.
async fn games(client: &Client) -> BTreeMap<GroupId, Game> {
    #[derive(Deserialize)]
    struct Key {
        key: String,
    }
    let keys = crate::control::list::<Key>(client, "game.list", json!({})).await;
    let keys = keys.unwrap_or_default();
    let details = keys.iter().map(|game| async move {
        let input = json!({"key":game.key});
        read::<Game>(client, "game.get", &input).await.ok()
    });
    futures_util::future::join_all(details)
        .await
        .into_iter()
        .flatten()
        .filter_map(|game| Some((game.live.as_ref()?.group_id, game)))
        .collect()
}

#[component]
pub(super) fn Panel(
    network: NetworkId,
    settings: Settings,
    names: BTreeMap<GroupId, String>,
    busy: BTreeSet<GroupId>,
    edit: bool,
    stale: bool,
    on_close: EventHandler<()>,
    on_applied: EventHandler<()>,
) -> Element {
    let session = use_context::<Session>();
    let original = use_signal(|| settings.clone());
    let mut selected = use_signal(|| 0_usize);
    let mut review = use_signal(|| None::<Proposal>);
    let client = session.client;
    let games = use_resource(move || async move { games(&client()).await });
    let base = original.read();
    let changed = base.revision != settings.revision;
    let known = games.read();
    let Some(games) = &*known else {
        return rsx! {
            SidePanel { title: "Rules for waiting", on_close,
                p { class: "ui-loading", role: "status", "Loading the games" }
            }
        };
    };
    let (played, rooms): (Vec<_>, Vec<_>) = base
        .policy
        .rooms
        .iter()
        .partition(|rule| games.contains_key(&rule.group));
    let played: Vec<_> = played
        .into_iter()
        .filter_map(|rule| Some((games.get(&rule.group)?, rule.example())))
        .collect();
    let empty = played.is_empty() && rooms.is_empty();
    let blocked = changed || stale || !session.connected();
    rsx! {
        SidePanel { title: "Rules for waiting", on_close,
            div { class: "ui-stack",
                if changed {
                    p { role: "alert", "Someone changed the settings. Close this panel and open it again to see the new numbers." }
                }
                if !played.is_empty() {
                    p { "Each game keeps these numbers in its rules." }
                }
                for (game, example) in played {
                    div { key: "{game.key}",
                        Button { label: game.name.clone(), variant: ButtonVariant::Link, shell_link: true,
                            href: crate::games::game_route(Some(network), &game.key, "rules").to_string() }
                        p { class: "ui-caption", "{example}" }
                    }
                }
                if let Some(&rule) = rooms.get(selected()) {
                    if rooms.len() > 1 {
                        Select { id: "queue-game", label: "Game", value: selected().to_string(),
                            options: rooms.iter().enumerate().map(|(i, r)| Choice::new(i.to_string(), r.name(&names))).collect(),
                            on_select: move |value: String| {
                                if let Ok(index) = value.parse::<usize>() { selected.set(index); }
                            } }
                    } else {
                        h2 { "{rule.name(&names)}" }
                    }
                    if edit && busy.contains(&rule.group) {
                        p { "You can try new numbers now. Wait until everyone in line has joined or left before saving." }
                    }
                    for target in [rule] {
                        Fields { key: "{target.group}", rule: target.clone(), edit, disabled: blocked || busy.contains(&target.group),
                            on_review: {
                                let names = names.clone();
                                move |next: Rule| {
                                    let name = next.name(&names);
                                    review.set(original.read().proposal(network, name, next, session.scope()));
                                }
                            } }
                    }
                } else if empty {
                    p { "Open a game to players to set up its waiting room." }
                    Button { label: "Go to Games", variant: ButtonVariant::Link, shell_link: true,
                        href: Route::games(Some(network), None).to_string() }
                }
            }
        }
        if let Some(proposal) = review() {
            ChangeDialog { client: session.client, proposal, connected: !blocked && edit && rooms.get(selected()).is_some_and(|rule| !busy.contains(&rule.group)),
                on_applied, on_close: move |_| review.set(None) }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_review_pins_the_original_revision_and_changes_only_the_selected_room() {
        let group = GroupId::generate();
        let other = GroupId::generate();
        let network = NetworkId::generate();
        let policy = json!({
            "capacity":800, "priorities":{"staff":3}, "aging_seconds":60, "grace_seconds":5,
            "rooms":[
                {"group":other,"host":"another.example","minimum":2,"capacity":10,"shorten_at":8,
                    "countdown_seconds":20,"short_seconds":3},
                {"group":group,"host":"play.example","minimum":2,"capacity":8,"shorten_at":8,
                    "countdown_seconds":30,"short_seconds":0,
                    "matchmaking":{"revision":5,"teams":1,"team_size":8,"seed":123,"friendly_fire":true}}
            ]
        });
        let settings: Settings =
            serde_json::from_value(json!({"revision":9,"policy":policy})).unwrap();
        let selected = settings.room(group).unwrap();
        let mut draft = Draft::from(selected);
        draft.capacity = "16".into();
        let scope = Scope {
            network: network.to_string(),
            environment: "Preview".into(),
            target: String::new(),
        };
        let request = settings
            .proposal(
                network,
                "Harbor".into(),
                draft.change(selected).unwrap(),
                scope,
            )
            .unwrap();
        assert_eq!(request.operation, "queue.settings.set");
        let mut expected = policy.clone();
        expected["rooms"][1]["capacity"] = json!(16);
        expected["rooms"][1]["shorten_at"] = json!(16);
        expected["rooms"][1]["matchmaking"]["team_size"] = json!(16);
        expected["rooms"][1]["matchmaking"]["revision"] = json!(6);
        assert_eq!(
            request.input,
            json!({"network_id":network,"expected_revision":9,"policy":expected})
        );
        let changes = json!({
            "previous":{"revision":9,"policy":policy},
            "next":{"revision":10,"policy":expected}
        });
        assert_eq!(
            summary(request.operation, &changes).unwrap(),
            [
                "Players joining play.example will have 16 places.",
                "A round starts with 2 players after 30 seconds, or at once with 16."
            ]
        );
        assert!(summary("network.resources.set", &changes).is_none());
        assert_eq!(serde_json::to_value(settings.policy).unwrap(), policy);
    }

    #[test]
    fn custom_shorter_countdowns_and_team_sizes_are_preserved() {
        let rule: Rule = serde_json::from_value(json!({
            "group":GroupId::generate(),"host":"play.example","minimum":4,"capacity":12,
            "shorten_at":8,"countdown_seconds":30,"short_seconds":5,
            "matchmaking":{"revision":5,"teams":2,"team_size":2}
        }))
        .unwrap();
        let mut draft = Draft::from(&rule);
        draft.minimum = "3".into();
        assert!(draft.change(&rule).is_err());
        draft.minimum = "4".into();
        draft.capacity = "7".into();
        assert!(draft.change(&rule).is_err());
        draft.capacity = "10".into();
        draft.countdown = "4".into();
        assert!(draft.change(&rule).is_err());
        draft.countdown = "2 h".into();
        assert!(draft.change(&rule).is_err());
        draft.countdown = "0 min 25 s".into();
        let next = draft.change(&rule).unwrap();
        assert_eq!(next.shorten_at, 8);
        assert_eq!(next.matchmaking.as_ref().unwrap().revision, 5);
        assert!(
            next.example()
                .contains("With 8 players, the wait drops to at most 5 seconds.")
        );
    }
}
