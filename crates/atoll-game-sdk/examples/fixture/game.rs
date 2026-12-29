// Shared body of the fixture game. The `mode` setting selects a behavior:
// `lifecycle` (default) reports every callback through `host::log`, `spin`
// loops forever on its first tick, `bomb` allocates until memory runs out,
// `leak` ends its round with a timer that still runs, `sleep` waits for a
// minute, `flood` overfills a callback with slot locks, `unanswered` leaves
// intercepted deaths to the host, `abort-pair` aborts on a hit and tries to
// finish on down, and `trap` panics.

use std::{
    cell::{Cell, RefCell},
    hint::black_box,
};

use atoll_game_sdk::{
    BlockPos, GameEvent, HostError, MatchInfo, Player, PlayerId, RawGame, RoundOutcome, Vec3,
    bindings::atoll::game::items, blocks, figures, host, messages, scores, teleport, timers,
};

thread_local! {
    static MODE: RefCell<String> = const { RefCell::new(String::new()) };
    static PLAYERS: RefCell<Vec<PlayerId>> = const { RefCell::new(Vec::new()) };
    static JOINS: Cell<i32> = const { Cell::new(0) };
}

fn mode() -> String {
    MODE.with_borrow(Clone::clone)
}

fn refused(error: HostError) -> &'static str {
    match error {
        HostError::Denied => "denied",
        HostError::InvalidHandle => "invalid-handle",
        HostError::InvalidArgument => "invalid-argument",
        HostError::LimitExceeded => "limit-exceeded",
    }
}

fn outcome(outcome: RoundOutcome) -> &'static str {
    match outcome {
        RoundOutcome::Finished => "finished",
        RoundOutcome::Aborted => "aborted",
    }
}

struct Fixture;

impl RawGame for Fixture {
    fn match_created(info: MatchInfo) -> Result<(), String> {
        let selected = info.setting("mode").unwrap_or("lifecycle").to_owned();
        if let Some(name) = info.setting("required_secret") {
            let secret = atoll_game_sdk::secret(name)
                .map_err(|error| format!("credential {}", refused(error)))?;
            if secret.expose().is_empty() || format!("{secret:?}").contains(secret.expose()) {
                return Err("missing or printable credential".into());
            }
            if selected == "reject-secret" {
                // The host must keep a guest's rejected input out of its diagnostics.
                return Err(secret.expose().into());
            }
            // Exercise the protections against accidental echoes.
            host::log(secret.expose());
            let _ = messages::broadcast(secret.expose());
            host::log("credential received");
        }
        host::log(&format!(
            "created {} {} build {VERSION} mode {selected}",
            info.game, info.version
        ));
        if selected == "setup" {
            assert!(blocks::set_block(BlockPos { x: 3, y: -61, z: 3 }, 1).is_ok());
        }
        MODE.set(selected);
        Ok(())
    }

    fn round_started(round: u32) {
        if mode() == "unanswered" {
            assert!(atoll_game_sdk::bindings::atoll::game::combat::intercept(true).is_ok());
        }
        if mode() == "finish-on-start" {
            assert!(atoll_game_sdk::progress::Outcome::winner("blue").commit().is_ok());
            let _ = host::finish_round(RoundOutcome::Finished);
        }
        if mode() == "restart-trap" && round > 1 {
            let _ = host::finish_round(RoundOutcome::Finished);
        }
        host::log(&format!("round {round} started"));
        if let Err(error) = timers::schedule(2, round) {
            host::log(&format!("timer refused: {}", refused(error)));
        }
    }

    fn player_joined(player: Player) {
        assert_ne!(mode(), "join-trap");
        host::log(&format!("joined {}", player.name));
        PLAYERS.with_borrow_mut(|players| players.push(player.id));
        if mode() == "trap" {
            let _ = items::lock(player.id, 0, true);
        }
        let joins = JOINS.get() + 1;
        JOINS.set(joins);
        let welcome = format!("welcome {} from build {VERSION}", player.name);
        if let Err(error) = messages::send(player.id, &welcome) {
            host::log(&format!("message refused: {}", refused(error)));
        }
        if let Err(error) = scores::set_score("joins", player.id, joins) {
            host::log(&format!("score refused: {}", refused(error)));
        }
    }

    fn player_left(player: PlayerId) {
        host::log(&format!("left {player}"));
        PLAYERS.with_borrow_mut(|players| players.retain(|id| *id != player));
        if mode() == "finalists" && PLAYERS.with_borrow(|players| players.len() == 1) {
            let _ = atoll_game_sdk::progress::Outcome::winner("Two").commit();
            let _ = host::finish_round(RoundOutcome::Finished);
        }
    }

    fn tick(tick: u64) {
        match mode().as_str() {
            "late-winner" => {
                let _ = atoll_game_sdk::progress::Outcome::winner("two").commit();
                let _ = host::finish_round(RoundOutcome::Finished);
            }
            "spin" => {
                let mut spins = 0_u64;
                loop {
                    spins = black_box(spins.wrapping_add(1));
                }
            }
            "bomb" => {
                let mut hoard: Vec<Vec<u8>> = Vec::new();
                loop {
                    // Not written to: that would use up the fuel first.
                    hoard.push(black_box(Vec::with_capacity(1 << 20)));
                }
            }
            "leak" => {
                let _ = timers::schedule(10_000, 1);
                let _ = host::finish_round(RoundOutcome::Finished);
            }
            "sleep" => std::thread::sleep(std::time::Duration::from_secs(60)),
            "flood" => PLAYERS.with_borrow(|players| {
                if let Some(player) = players.first() {
                    for index in 0..300 {
                        let response = items::lock(*player, 0, true);
                        if index < 64 {
                            assert!(response.is_ok());
                        } else {
                            assert_eq!(response, Err(HostError::LimitExceeded));
                        }
                    }
                }
            }),
            "trap" => {
                // This new command must be rolled back, while ownership from
                // the earlier callback must be released even though we trap.
                PLAYERS.with_borrow(|players| {
                    if let Some(player) = players.first() {
                        let _ = items::lock(*player, 1, true);
                    }
                });
                panic!("fixture trap on tick {tick}");
            }
            _ => host::log(&format!("tick {tick} build {VERSION}")),
        }
    }

    fn on_event(event: GameEvent) {
        match event {
            GameEvent::Timer(timer) => {
                host::log(&format!("timer {}", timer.tag));
                let _ = messages::broadcast(&format!("timer {} fired", timer.tag));
            }
            GameEvent::Signal(signal) => {
                assert_ne!(signal.name, "trap-on-signal");
                host::log(&format!("signal {}", signal.name));
                let first = PLAYERS.with_borrow(|players| players.first().copied());
                let result = match (signal.name.as_str(), first) {
                    ("teleport", Some(player)) => teleport::teleport(
                        player,
                        Vec3 {
                            x: 0.5,
                            y: -60.0,
                            z: 0.5,
                        },
                    ),
                    ("block", _) => blocks::set_block(BlockPos { x: 3, y: -61, z: 3 }, 1),
                    ("finish", _) => host::finish_round(RoundOutcome::Finished),
                    ("abort", _) => host::finish_round(RoundOutcome::Aborted),
                    ("show", _) => figures::show(&signal.payload),
                    ("remove", _) => figures::remove(&signal.payload),
                    ("secret", _) => atoll_game_sdk::secret(&signal.payload).map(drop),
                    ("stale", _) => messages::send(9_999, "nobody"),
                    _ => Ok(()),
                };
                let verdict = result.map_or_else(refused, |()| "ok");
                host::log(&format!("{} {verdict}", signal.name));
                let _ = messages::broadcast(&format!("{} {verdict}", signal.name));
            }
        }
    }

    fn round_ended(round: u32, ended: RoundOutcome) {
        assert_ne!(mode(), "end-trap");
        assert!(mode() != "restart-trap" || round == 1);
        if mode() == "closing-stats" {
            let player = PLAYERS.with_borrow(|players| players[0]);
            assert!(atoll_game_sdk::progress::add_stat(player, "closing", 1).is_ok());
        }
        host::log(&format!("round {round} ended {}", outcome(ended)));
    }
}

impl atoll_game_sdk::RawEvents for Fixture {
    fn on_input(input: atoll_game_sdk::InputEvent) {
        use atoll_game_sdk::InputEvent;

        if mode() != "abort-pair" {
            return;
        }
        match input {
            InputEvent::Hit(_) => {
                host::log("hit");
                let _ = host::finish_round(RoundOutcome::Aborted);
            }
            InputEvent::Down(_) => {
                host::log("down");
                let _ = host::finish_round(RoundOutcome::Finished);
            }
            _ => host::log("later input"),
        }
    }
}

atoll_game_sdk::export_raw_game!(Fixture, events);
