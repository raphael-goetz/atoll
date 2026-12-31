//! `/lobby`, and `/hub` for people who know it by that name. The proxy chooses
//! the lobby as for a player whose server closed. If none takes them, they
//! stay where they are.

use std::time::Instant;

use atoll_wire::limbo::Piece;

use super::{
    Play,
    games::{TOO_FAST, say, verb},
};
use crate::{SwitchError, waiting::Waiting};

pub(super) const VERB: &str = "lobby";
/// Works, but stands in no list of commands.
const ALIAS: &str = "hub";

/// Recognize the command. Nothing after its name matters.
pub(super) fn asked(command: &str) -> bool {
    let (verb, _) = verb(command);
    verb.eq_ignore_ascii_case(VERB) || verb.eq_ignore_ascii_case(ALIAS)
}

/// What a player in a round reads before they leave it.
pub(super) fn question(german: bool) -> Vec<Piece> {
    let (text, label) = if german {
        (
            "Du bist in einer Runde. Wenn du gehst, ist sie für dich vorbei, und du kannst erst ein anderes Spiel betreten, wenn sie zu Ende ist. ",
            "[Runde verlassen]",
        )
    } else {
        (
            "You are in a round. If you leave, it is over for you, and you can join another game when it has ended. ",
            "[Leave the round]",
        )
    };
    vec![
        say(text),
        Piece::Run {
            label: label.into(),
            command: format!("/{VERB}"),
        },
    ]
}

pub(super) fn on_the_way(german: bool) -> &'static str {
    if german {
        "Du bist schon auf dem Weg."
    } else {
        "You are already on your way."
    }
}

/// What to say about a move that did not start.
fn refused(error: SwitchError, german: bool) -> Option<&'static str> {
    Some(match (error, german) {
        // The player has read the decision itself, or has moved on.
        (SwitchError::Denied | SwitchError::Stale | SwitchError::Offline, _) => return None,
        (SwitchError::Busy, _) => on_the_way(german),
        (SwitchError::Full, false) => "The lobby is full right now. You stay here.",
        (SwitchError::Full, true) => "Die Lobby ist gerade voll. Du bleibst hier.",
        (SwitchError::Unavailable, false) => "No lobby can take you right now. You stay here.",
        (SwitchError::Unavailable, true) => {
            "Gerade kann dich keine Lobby aufnehmen. Du bleibst hier."
        }
    })
}

impl Play<'_> {
    pub(super) fn lobby(&mut self) -> Vec<Piece> {
        let german = self.german();
        let now = Instant::now();
        let text = |english: &str, other: &str| vec![say(if german { other } else { english })];
        if !self.games.allow(now) {
            return text(TOO_FAST.0, TOO_FAST.1);
        }
        if self.target.server.is_none() {
            let Some(waiting) = &mut self.waiting else {
                return vec![say(on_the_way(german))];
            };
            if waiting.menu() {
                // The same as `/cancel`, which says the rest.
                waiting.request_return();
                return Vec::new();
            }
            return if self.waiting.as_ref().is_some_and(Waiting::addressed) {
                text(
                    "You are waiting for players at this game's own address. Join the network's address to reach the lobby.",
                    "Du wartest an der eigenen Adresse dieses Spiels auf Spieler. Verbinde dich mit der Adresse des Netzwerks, um in die Lobby zu kommen.",
                )
            } else {
                text(
                    "You are already waiting for a place in the lobby.",
                    "Du wartest schon auf einen Platz in der Lobby.",
                )
            };
        }
        if self.in_lobby() {
            return text(
                "You are already in the lobby.",
                "Du bist schon in der Lobby.",
            );
        }
        if self.place().round && !self.games.insists(now) {
            return question(german);
        }
        let switches = self.proxy.switches();
        let id = self.id;
        match switches.enter_lobby(id) {
            Ok(result) => {
                // This relay carries the move out, so another task waits.
                tokio::spawn(async move {
                    if let Ok(Err(error)) = result.await
                        && switches.settled(id)
                        && let Some(text) = refused(error, german)
                    {
                        switches.tell(id, text.to_owned());
                    }
                });
                Vec::new()
            }
            Err(error) => refused(error, german).map(say).into_iter().collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_names_lead_to_the_lobby() {
        for command in ["lobby", "/Lobby", "hub", "/HUB ", "lobby please"] {
            assert!(asked(command), "{command}");
        }
        for command in ["lobbyist", "server lobby", "play hub", ""] {
            assert!(!asked(command), "{command}");
        }
    }

    #[test]
    fn a_move_that_never_started_leaves_one_sentence() {
        for german in [false, true] {
            for error in [
                SwitchError::Full,
                SwitchError::Unavailable,
                SwitchError::Busy,
            ] {
                assert!(refused(error, german).is_some());
            }
            assert_eq!(refused(SwitchError::Denied, german), None);
        }
    }
}
