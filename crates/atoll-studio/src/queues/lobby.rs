//! Two switches for what the network does for players in its lobby. They stand
//! with the settings of a lobby server and change nothing else of the policy.

use atoll_types::NetworkId;
use atoll_ui::{
    Scope, Switch,
    page::{Trouble, Waiting},
};
use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::instances::{Proposal, failure, polling::use_poll, read};

const COMMANDS: &str = "player_commands";
const HINT: &str = "announce_games";

/// The whole policy as stored, with every setting this page does not know.
#[derive(Clone, PartialEq, Deserialize)]
struct Stored {
    revision: u64,
    policy: Map<String, Value>,
}

/// A missing switch is on.
fn is_on(policy: &Map<String, Value>, key: &str) -> bool {
    policy.get(key) != Some(&Value::Bool(false))
}

impl Stored {
    fn proposal(&self, network: NetworkId, key: &str, on: bool, scope: Scope) -> Proposal {
        let mut policy = self.policy.clone();
        policy.insert(key.into(), on.into());
        let title = match (key, on) {
            (COMMANDS, true) => "Let players use /play and /lobby",
            (COMMANDS, false) => "Turn off /play and /lobby",
            (_, true) => "Name the open games in the lobby",
            (_, false) => "Stop naming the open games in the lobby",
        };
        Proposal {
            title: title.into(),
            operation: "queue.settings.set",
            input: json!({"network_id":network,"expected_revision":self.revision,"policy":policy}),
            scope,
            destructive: false,
        }
    }
}

/// What a plan changes about the two switches, in words.
pub(super) fn sentences(previous: &Value, next: &Value) -> Vec<String> {
    let (Some(before), Some(after)) = (previous.as_object(), next.as_object()) else {
        return Vec::new();
    };
    let texts = [
        (
            COMMANDS,
            "Players can use /play and /lobby on every server of this network.",
            "Atoll no longer answers /play, /lobby and /hub. Your servers get these commands.",
        ),
        (
            HINT,
            "Players who reach a lobby read once which games are open.",
            "Players who reach a lobby no longer read which games are open.",
        ),
    ];
    let changed = texts
        .iter()
        .filter(|(key, ..)| is_on(before, key) != is_on(after, key));
    changed
        .map(|(key, on, off)| if is_on(after, key) { *on } else { *off }.to_owned())
        .collect()
}

#[component]
pub(crate) fn LobbyHelp(
    network: NetworkId,
    scope: Scope,
    enabled: bool,
    on_review: EventHandler<Proposal>,
) -> Element {
    let (stored, mut refresh) = use_poll(5_000, move |client| async move {
        read::<Stored>(
            &client,
            "queue.settings.get",
            &json!({"network_id":network}),
        )
        .await
    });
    let kept = stored.read();
    let body = match (&kept.value, &kept.error) {
        (Some(stored), _) => {
            let commands = is_on(&stored.policy, COMMANDS);
            let review = {
                let stored = stored.clone();
                move |key, on| {
                    on_review.call(stored.proposal(network, key, on, scope.clone()));
                }
            };
            let review_hint = review.clone();
            rsx! {
                Switch { id:"lobby-commands",label:"Players can use /play and /lobby",checked:commands,
                    disabled:!enabled,hint:"Turn this off if your servers have commands with these names.",
                    on_toggle:move |on| review(COMMANDS, on) }
                Switch { id:"lobby-hint",label:"Name the open games in the lobby",
                    checked:commands && is_on(&stored.policy, HINT),disabled:!enabled || !commands,
                    hint:"Players read one line, once, when they reach a lobby.",
                    on_toggle:move |on| review_hint(HINT, on) }
            }
        }
        (None, Some(error)) => rsx! {
            Trouble { title:"Couldn’t load the settings for players",body:failure(error),
                on_retry:move |_| refresh.restart() }
        },
        _ => rsx! { Waiting { what:"settings" } },
    };
    rsx! {
        h3 { "For players, on the whole network" }
        {body}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_switch_changes_one_value_and_keeps_the_rest_of_the_policy() {
        let policy = json!({"capacity":800,"rooms":[{"host":"play.example","later":1}],
            "announce_games":false,"unknown":{"kept":true}});
        let stored: Stored = serde_json::from_value(json!({"revision":7,"policy":policy})).unwrap();
        assert!(is_on(&stored.policy, COMMANDS) && !is_on(&stored.policy, HINT));
        let network = NetworkId::generate();
        let scope = Scope {
            network: network.to_string(),
            environment: "Preview".into(),
            target: "Lobby".into(),
        };
        let request = stored.proposal(network, COMMANDS, false, scope.clone());
        let mut expected = policy.clone();
        expected["player_commands"] = json!(false);
        assert_eq!(
            request.input,
            json!({"network_id":network,"expected_revision":7,"policy":expected})
        );
        assert_eq!(request.title, "Turn off /play and /lobby");
        assert_eq!(
            sentences(&policy, &expected),
            ["Atoll no longer answers /play, /lobby and /hub. Your servers get these commands."]
        );
        let request = stored.proposal(network, HINT, true, scope);
        assert_eq!(
            sentences(&policy, &request.input["policy"]),
            ["Players who reach a lobby read once which games are open."]
        );
        assert!(sentences(&policy, &policy).is_empty());
        // The review shows these sentences for this operation.
        let changes = json!({"previous":{"revision":7,"policy":{"rooms":[]}},
            "next":{"revision":8,"policy":{"rooms":[],"announce_games":false}}});
        assert_eq!(
            super::super::summary("queue.settings.set", &changes).unwrap(),
            ["Players who reach a lobby no longer read which games are open."]
        );
    }
}
