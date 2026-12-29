//! Compatibility fixture. Generate all types and component metadata from
//! the frozen original contract. Only the original callbacks are exported.

#[allow(missing_docs, unreachable_pub, clippy::all)]
mod original {
    wit_bindgen::generate!({
        path: "examples/legacy",
        world: "game",
    });
}

use original::atoll::game::{
    host, messages,
    types::{GameEvent, MatchInfo, Player, PlayerId, RoundOutcome},
};

struct Legacy;

impl original::exports::atoll::game::callbacks::Guest for Legacy {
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

// Use the SDK's generated C ABI shim for this one unchanged interface.
// The world export macro would also require the new events interface.
atoll_game_sdk::bindings::exports::atoll::game::callbacks::__export_atoll_game_callbacks_0_1_0_cabi!(
    Legacy with_types_in original::exports::atoll::game::callbacks
);
