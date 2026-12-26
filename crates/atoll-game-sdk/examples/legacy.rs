//! Compatibility fixture. Build from the original SDK contract, without
//! linking the current SDK or its optional event export.

wit_bindgen::generate!({
    path: "examples/legacy",
    world: "game",
});

use atoll::game::{
    host, messages,
    types::{GameEvent, MatchInfo, Player, PlayerId, RoundOutcome},
};

struct Legacy;

impl exports::atoll::game::callbacks::Guest for Legacy {
    fn match_created(_: MatchInfo) -> Result<(), String> {
        Ok(())
    }

    fn round_started(_: u32) {}

    fn player_joined(player: Player) {
        let _ = messages::send(player.id, "Welcome");
    }

    fn player_left(_: PlayerId) {}

    fn tick(_: u64) {
        let _ = host::finish_round(RoundOutcome::Finished);
    }

    fn on_event(_: GameEvent) {}

    fn round_ended(_: u32, _: RoundOutcome) {
        host::log("legacy round ended");
    }
}

export!(Legacy);
