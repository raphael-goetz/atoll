//! Guest SDK for Atoll games compiled to WebAssembly components (`wasm32-wasip2`).
//!
//! A game is a type that implements [`Game`]. Its methods are the lifecycle of
//! one match; [`export_game!`] turns the type into the component's callbacks.
//! Every method receives a [`Ctx`] with the match inputs, the current tick and
//! round, the roster and seeded randomness.
//!
//! ```ignore
//! use atoll_game_sdk::{Ctx, Game, PlayerId};
//!
//! struct Hello;
//!
//! impl Game for Hello {
//!     fn new(_ctx: &Ctx) -> Result<Self, String> {
//!         Ok(Self)
//!     }
//!
//!     fn player_joined(&mut self, ctx: &Ctx, player: PlayerId) {
//!         let name = ctx.name(player).unwrap_or("player");
//!         let _ = ctx.send(player, &format!("Welcome, {name}"));
//!     }
//! }
//!
//! atoll_game_sdk::export_game!(Hello);
//! ```
//!
//! The standard library covers the usual minigame parts. Each type keeps its
//! state in the guest and reaches the world only through host capabilities:
//!
//! | Module | Purpose | Capability |
//! | --- | --- | --- |
//! | [`teams`] | manual joins, seeded balancing with parties, friendly fire | none |
//! | [`kits`] | kits from settings, saved layouts by permanent entry ID | `kits` |
//! | [`objectives`] | scores, targets, rankings with ties, draws | `scores` |
//! | [`cooldowns`] | per-player cooldowns, pausable countdowns | none |
//! | [`progress`] | statistics and the durable round result | `stats`, `results` |
//! | [`zones`] | box regions and who stands in them | `positions` |
//! | [`play`] | player interactions, presentation and match rules | one per group |
//!
//! Timers are host timers ([`Ctx::after`]), delivered to [`Game::timer`] in
//! due-tick and insertion order. Progress is never written by the guest: the
//! host validates statistics and results and seals them into one record when
//! the round ends.
//!
//! Every capability must be requested in the game's manifest. A call to a
//! capability the manifest did not request returns [`HostError::Denied`]. The
//! raw bindings stay available as [`RawGame`] and [`export_raw_game!`].
//!
//! The crate is `MIT OR Apache-2.0` and depends only on `wit-bindgen`.

pub mod cooldowns;
mod game;
pub mod kits;
pub mod objectives;
pub mod play;
pub mod progress;
mod rng;
pub mod teams;
pub mod zones;

/// Network services receive one event with permitted snapshots and propose
/// effects. Implement [`service::Guest`] and call `service::export!(MyService)`.
/// These bindings provide no way to perform a write or assert a caller's rights.
pub mod service {
    /// Generated from the same world the service host will consume.
    #[allow(missing_docs, unreachable_pub, clippy::all)]
    pub mod bindings {
        wit_bindgen::generate!({
            path: "wit/service",
            world: "service",
            pub_export_macro: true,
            export_macro_name: "__export_service_world",
            default_bindings_module: "atoll_game_sdk::service::bindings",
            additional_derives: [PartialEq],
        });
    }

    pub use bindings::__export_service_world as export;
    pub use bindings::exports::atoll::service::handler::*;
}

/// Callable match steps with typed settings and ports declared by the part.
pub mod steps {
    /// Bindings of the match-steps world, including the match imports.
    #[allow(missing_docs, unreachable_pub, clippy::all)]
    pub mod bindings {
        wit_bindgen::generate!({
            path: "wit",
            world: "match-steps",
            pub_export_macro: true,
            export_macro_name: "__export_steps_world",
            default_bindings_module: "atoll_game_sdk::steps::bindings",
        });
    }

    pub use bindings::__export_steps_world as export;
    pub use bindings::exports::atoll::game::steps::Guest;
}

/// Generated bindings of the `interactive-game` world. Prefer the re-exports at the crate root.
#[allow(missing_docs, unreachable_pub, clippy::all)]
pub mod bindings {
    wit_bindgen::generate!({
        path: "wit",
        world: "interactive-game",
        pub_export_macro: true,
        export_macro_name: "__export_game_world",
        default_bindings_module: "atoll_game_sdk::bindings",
        additional_derives: [PartialEq],
    });
}

pub use bindings::atoll::game::types::{
    BlockPos, BlockUse, DownInfo, GameEvent, HitInfo, HostError, InputEvent, ItemUse, MatchInfo,
    Player, PlayerId, RoundOutcome, Setting, Signal, TimerFired, Vec3,
};
pub use bindings::atoll::game::{blocks, figures, host, messages, scores, teleport, timers};
pub use bindings::atoll::game::{
    condition::{Status, Vitality},
    particles::Dust,
    props::{Body as Prop, Transform as PropTransform},
    rules::{Restrictions, Weather},
    screen::{Bar, BarColor, TitleCard},
    sounds::{Category, Sound},
};
/// The raw callback interface. Implement [`Game`] instead unless you need it.
pub use bindings::exports::atoll::game::callbacks::Guest as RawGame;
/// The additional input callback available to games with the `events` grant.
pub use bindings::exports::atoll::game::events::Guest as RawEvents;
pub use game::{Ctx, Game};
pub use rng::Rng;

#[doc(hidden)]
pub mod __private {
    pub use crate::game::Runner;
}

/// WIT package version implemented by these bindings.
pub const WIT_VERSION: &str = "0.1.0";

/// A service credential. Keep its contents out of messages, logs and results.
pub struct Secret(String);

impl Secret {
    /// Access the credential for use in memory.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secret([redacted])")
    }
}

/// Read a credential declared in the game manifest and granted by the template.
/// A missing grant or name returns `HostError::Denied`.
pub fn secret(name: &str) -> Result<Secret, HostError> {
    bindings::atoll::game::secrets::read(name).map(Secret)
}

/// Export a type implementing [`Game`] as this component's callbacks. Use it
/// once per component.
#[macro_export]
macro_rules! export_game {
    ($game:ty) => {
        ::std::thread_local! {
            static __ATOLL_GAME: ::std::cell::RefCell<
                ::core::option::Option<$crate::__private::Runner<$game>>,
            > = const { ::std::cell::RefCell::new(::core::option::Option::None) };
        }

        fn __atoll_game(run: impl FnOnce(&mut $crate::__private::Runner<$game>)) {
            __ATOLL_GAME.with_borrow_mut(|runner| {
                if let ::core::option::Option::Some(runner) = runner {
                    run(runner);
                }
            });
        }

        struct __AtollGameExport;

        impl $crate::RawEvents for __AtollGameExport {
            fn on_input(input: $crate::InputEvent) {
                __atoll_game(|runner| runner.on_input(input));
            }
        }

        impl $crate::RawGame for __AtollGameExport {
            fn match_created(
                info: $crate::MatchInfo,
            ) -> ::core::result::Result<(), ::std::string::String> {
                let runner = $crate::__private::Runner::<$game>::create(info)?;
                __ATOLL_GAME.set(::core::option::Option::Some(runner));
                ::core::result::Result::Ok(())
            }
            fn round_started(round: u32) {
                __atoll_game(|runner| runner.round_started(round));
            }
            fn player_joined(player: $crate::Player) {
                __atoll_game(|runner| runner.player_joined(player));
            }
            fn player_left(player: $crate::PlayerId) {
                __atoll_game(|runner| runner.player_left(player));
            }
            fn tick(tick: u64) {
                __atoll_game(|runner| runner.tick(tick));
            }
            fn on_event(event: $crate::GameEvent) {
                __atoll_game(|runner| runner.on_event(event));
            }
            fn round_ended(round: u32, outcome: $crate::RoundOutcome) {
                __atoll_game(|runner| runner.round_ended(round, outcome));
            }
        }

        $crate::bindings::__export_game_world!(__AtollGameExport);
    };
}

/// Export a type implementing [`RawGame`] directly as this component's callbacks.
/// Use `export_raw_game!(MyGame, events)` to also implement [`RawEvents`] yourself.
#[macro_export]
macro_rules! export_raw_game {
    ($game:ident) => {
        impl $crate::RawEvents for $game {
            fn on_input(_: $crate::InputEvent) {}
        }
        $crate::export_raw_game!($game, events);
    };
    ($game:ident, events) => {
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

/// A short name for a host error, for logs and messages.
pub fn error_name(error: HostError) -> &'static str {
    match error {
        HostError::Denied => "denied",
        HostError::InvalidHandle => "invalid-handle",
        HostError::InvalidArgument => "invalid-argument",
        HostError::LimitExceeded => "limit-exceeded",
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
