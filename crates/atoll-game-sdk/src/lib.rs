//! Guest SDK for Atoll games compiled to WebAssembly components (`wasm32-wasip2`).
//!
//! This is the minimum binding layer for roadmap step 91: the generated WIT
//! bindings of the `atoll:game@0.1.0` world in `wit/game.wit` and the
//! [`export_game!`] macro. The macros and standard library of step 92 build on
//! it. The crate is permissively licensed and depends only on `wit-bindgen`.
//!
//! A game implements [`Game`] and exports it:
//!
//! ```ignore
//! use atoll_game_sdk::{Game, MatchInfo, Player, PlayerId, messages};
//!
//! struct Hello;
//!
//! impl Game for Hello {
//!     fn match_created(_: MatchInfo) -> Result<(), String> { Ok(()) }
//!     fn player_joined(player: Player) {
//!         let _ = messages::send(player.id, &format!("Welcome, {}", player.name));
//!     }
//!     // ...the remaining callbacks...
//! #   fn round_started(_: u32) {}
//! #   fn player_left(_: PlayerId) {}
//! #   fn tick(_: u64) {}
//! #   fn on_event(_: atoll_game_sdk::GameEvent) {}
//! #   fn round_ended(_: u32, _: atoll_game_sdk::RoundOutcome) {}
//! }
//!
//! atoll_game_sdk::export_game!(Hello);
//! ```
//!
//! Every capability interface (`messages`, `teleport`, `blocks`, `timers`,
//! `scores`) must be requested in the game's manifest. A call to a capability
//! the manifest did not request returns [`HostError::Denied`].

/// Generated bindings of the `game` world. Prefer the re-exports at the crate root.
#[allow(missing_docs, unreachable_pub, clippy::all)]
pub mod bindings {
    wit_bindgen::generate!({
        path: "wit",
        world: "game",
        pub_export_macro: true,
        export_macro_name: "__export_game_world",
        default_bindings_module: "atoll_game_sdk::bindings",
    });
}

pub use bindings::atoll::game::types::{
    BlockPos, GameEvent, HostError, MatchInfo, Player, PlayerId, RoundOutcome, Setting, Signal,
    TimerFired, Vec3,
};
pub use bindings::atoll::game::{blocks, host, messages, scores, teleport, timers};
pub use bindings::exports::atoll::game::callbacks::Guest as Game;

/// WIT package version implemented by these bindings.
pub const WIT_VERSION: &str = "0.1.0";

/// Export a type implementing [`Game`] as this component's callbacks.
#[macro_export]
macro_rules! export_game {
    ($game:ident) => {
        $crate::bindings::__export_game_world!($game);
    };
}

impl MatchInfo {
    /// The value of a setting from the game definition, if present.
    pub fn setting(&self, key: &str) -> Option<&str> {
        self.settings
            .iter()
            .find(|setting| setting.key == key)
            .map(|setting| setting.value.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_are_looked_up_by_key() {
        let info = MatchInfo {
            match_id: 1,
            seed: 7,
            game: "duel".into(),
            version: "1".into(),
            settings: vec![Setting {
                key: "mode".into(),
                value: "spin".into(),
            }],
        };
        assert_eq!(info.setting("mode"), Some("spin"));
        assert_eq!(info.setting("missing"), None);
    }
}
