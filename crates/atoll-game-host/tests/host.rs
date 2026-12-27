//! The game host with real guest components built from the SDK fixtures.

use std::{collections::BTreeSet, error::Error, fs, path::Path, sync::Arc};

use atoll_game_host::{
    Budget, BuildError, Capability, Effect, EndReason, GameHost, GameManifest, HostPolicy,
    MatchStatus, ReloadPolicy, RoundOutcome, SecretSource, testing,
};
use uuid::Uuid;

type Result<T = ()> = std::result::Result<T, Box<dyn Error>>;

fn fixtures() -> Result<testing::Fixtures> {
    Ok(testing::fixtures(Path::new(env!("CARGO_TARGET_TMPDIR")))?)
}

fn manifest(game: &str, version: &str) -> GameManifest {
    GameManifest::new(game, version)
        .with_capability(Capability::Messages)
        .with_capability(Capability::Timers)
        .with_capability(Capability::Scores)
}

fn host() -> Result<GameHost> {
    Ok(GameHost::new(HostPolicy::default())?)
}

struct Credentials;

impl SecretSource for Credentials {
    fn expose(&self, name: &str) -> Option<&str> {
        match name {
            "signing" => Some("synthetic-value-for-this-test"),
            "another" => Some("another-test-value"),
            _ => None,
        }
    }
}

#[test]
fn a_build_reads_only_names_both_it_and_the_template_grant() -> Result {
    let bytes = fs::read(fixtures()?.first)?;
    let requested = manifest("fixture", "1")
        .with_setting("required_secret", "signing")
        .with_secret("signing");
    let offline = host()?;
    let denied = offline.activate(requested.clone(), &bytes).unwrap_err();
    assert!(matches!(denied, BuildError::Trial(ref s) if s.contains("credential denied")));

    let host = host()?.with_secrets(Arc::new(Credentials));
    host.activate(requested.clone(), &bytes)?;
    let mut game = host.create_match(1, 0, "fixture")?;
    assert_eq!(&game.log()[..2], ["[redacted]", "credential received"]);
    assert!(game.take_effects().is_empty());
    game.signal("secret", "another");
    game.signal("secret", "missing");
    game.signal("secret", "signing");
    assert_eq!(game.refusals().len(), 2);
    assert!(
        game.refusals()
            .iter()
            .all(|r| r.capability == Capability::Secrets)
    );
    assert_eq!(game.log().last().map(String::as_str), Some("secret ok"));

    let rejected = host
        .activate(requested.with_setting("mode", "reject-secret"), &bytes)
        .unwrap_err();
    assert!(matches!(rejected, BuildError::Trial(ref s) if s.contains("[redacted]")));

    // A replacement loses the grant even when the old instance had it.
    let (replacement, _) = host.activate(manifest("fixture", "2"), &bytes)?;
    game.assign(replacement);
    game.signal("secret", "signing");
    assert_eq!(game.log().last().map(String::as_str), Some("secret denied"));
    Ok(())
}

#[test]
fn invalid_secret_requests_are_rejected_before_loading_the_component() -> Result {
    let host = host()?;
    let valid = manifest("fixture", "1").with_secret("signing");
    let mut no_capability = valid.clone();
    no_capability.capabilities.remove(&Capability::Secrets);
    for bad in [
        no_capability,
        valid.clone().with_secret("signing"),
        valid.clone().with_secret("../another"),
        valid.with_secret(""),
    ] {
        assert!(matches!(host.load(bad, &[]), Err(BuildError::Manifest(_))));
    }
    let mut policy = HostPolicy::default();
    policy.permitted.remove(&Capability::Secrets);
    let strict = GameHost::new(policy)?;
    assert!(matches!(
        strict.load(manifest("fixture", "1").with_secret("signing"), &[]),
        Err(BuildError::NotPermitted(Capability::Secrets))
    ));
    Ok(())
}

#[test]
fn lifecycle_callbacks_arrive_in_order() -> Result {
    let bytes = fs::read(fixtures()?.first)?;
    let host = host()?;
    host.activate(manifest("fixture", "1"), &bytes)?;
    let mut game = host.create_match(7, 42, "fixture")?;
    let alpha = Uuid::from_u128(1);
    let handle = game.player_joined(alpha, "Alpha").ok_or("no handle")?;
    assert_eq!(game.player_joined(alpha, "Alpha"), None, "joined twice");
    game.start_round();
    for _ in 0..3 {
        game.tick();
    }
    game.signal("finish", "");
    assert_eq!(game.scores().get(&("joins".into(), alpha)), Some(&1));
    game.player_left(alpha);
    assert_eq!(game.status(), &MatchStatus::Running);
    assert_eq!(
        game.log(),
        [
            "created fixture 1 build first mode lifecycle",
            "joined Alpha",
            "round 1 started",
            "tick 1 build first",
            "tick 2 build first",
            "timer 1",
            "tick 3 build first",
            "signal finish",
            "finish ok",
            "round 1 ended finished",
            &format!("left {handle}"),
        ]
    );
    assert_eq!(
        game.take_effects(),
        [
            Effect::Message {
                player: alpha,
                text: "welcome Alpha from build first".into()
            },
            Effect::Score {
                objective: "joins".into(),
                player: alpha,
                value: 1
            },
            Effect::Broadcast {
                text: "timer 1 fired".into()
            },
            Effect::Broadcast {
                text: "finish ok".into()
            },
        ]
    );
    assert!(game.take_effects().is_empty());
    assert!(!game.round_active());
    assert!(game.refusals().is_empty());
    assert!(
        game.scores().is_empty(),
        "the departing session freed its scores"
    );
    game.close();
    assert_eq!(game.status(), &MatchStatus::Ended(EndReason::Closed));
    Ok(())
}

#[test]
fn a_game_shows_and_removes_figures_by_content_id() -> Result {
    let bytes = fs::read(fixtures()?.first)?;
    let host = host()?;
    let manifest = GameManifest::new("fixture", "1").with_capability(Capability::Figures);
    host.activate(manifest, &bytes)?;
    let mut game = host.create_match(1, 0, "fixture")?;
    let entry = "cnt_01J00000000000000000000001";
    game.signal("show", entry);
    game.signal("remove", entry);
    game.signal("show", "../guide");
    let figure = |shown| Effect::Figure {
        entry: entry.into(),
        shown,
    };
    let effects: Vec<_> = game
        .take_effects()
        .into_iter()
        .filter(|effect| matches!(effect, Effect::Figure { .. }))
        .collect();
    assert_eq!(effects, [figure(true), figure(false)]);
    assert!(
        game.log()
            .iter()
            .any(|line| line == "show invalid-argument")
    );
    Ok(())
}

#[test]
fn a_capability_the_manifest_did_not_request_is_refused() -> Result {
    let bytes = fs::read(fixtures()?.first)?;
    let host = host()?;
    // Messages only: teleport, blocks, timers and scores are imported but not requested.
    let only_messages = GameManifest::new("fixture", "1").with_capability(Capability::Messages);
    let (build, _) = host.activate(only_messages, &bytes)?;
    let play = host.load(GameManifest::new("play", "1"), &fs::read(fixtures()?.play)?)?;
    assert!(play.ungranted_imports().contains(&Capability::Sounds));
    assert!(play.ungranted_imports().contains(&Capability::Props));
    assert!(build.ungranted_imports().contains(&Capability::Teleport));
    assert!(!build.ungranted_imports().contains(&Capability::Messages));
    let mut game = host.create_match(1, 0, "fixture")?;
    let alpha = Uuid::from_u128(1);
    game.player_joined(alpha, "Alpha");
    game.start_round();
    game.signal("teleport", "");
    game.signal("block", "");
    game.signal("stale", "");
    game.signal("show", "cnt_01J00000000000000000000001");
    let log = game.log();
    for line in [
        "score refused: denied",
        "timer refused: denied",
        "teleport denied",
        "block denied",
        "show denied",
        "stale invalid-handle",
    ] {
        assert!(
            log.iter().any(|entry| entry == line),
            "missing {line:?} in {log:?}"
        );
    }
    assert!(log.iter().any(|line| line.starts_with("Denied teleport")));
    assert_eq!(game.take_log(), log);
    assert!(game.take_log().is_empty());
    let refused: BTreeSet<_> = game.refusals().iter().map(|r| r.capability).collect();
    assert_eq!(
        refused,
        BTreeSet::from([
            Capability::Teleport,
            Capability::Blocks,
            Capability::Timers,
            Capability::Scores,
            Capability::Figures
        ])
    );
    let effects = game.take_effects();
    assert!(
        !effects.iter().any(|e| matches!(
            e,
            Effect::Teleport { .. } | Effect::SetBlock { .. } | Effect::Score { .. }
        )),
        "a refused call queued an effect: {effects:?}"
    );
    assert!(effects.contains(&Effect::Broadcast {
        text: "teleport denied".into()
    }));
    assert!(game.scores().is_empty());
    assert_eq!(game.status(), &MatchStatus::Running);
    Ok(())
}

#[test]
fn an_infinite_loop_ends_only_its_match() -> Result {
    let bytes = fs::read(fixtures()?.first)?;
    let host = host()?;
    host.activate(
        manifest("spinner", "1").with_setting("mode", "spin"),
        &bytes,
    )?;
    host.activate(manifest("fixture", "1"), &bytes)?;
    let mut spinning = host.create_match(1, 0, "spinner")?;
    let mut healthy = host.create_match(2, 0, "fixture")?;
    healthy.start_round();
    spinning.start_round();
    spinning.tick();
    assert_eq!(
        spinning.status(),
        &MatchStatus::Ended(EndReason::FuelExhausted { callback: "tick" })
    );
    assert_eq!(spinning.pending_timers(), 0, "timers are released");
    // The ended match takes no further callbacks. The other keeps ticking.
    spinning.tick();
    assert_eq!(spinning.tick_count(), 1);
    for _ in 0..3 {
        healthy.tick();
    }
    assert_eq!(healthy.status(), &MatchStatus::Running);
    assert!(healthy.log().contains(&"tick 3 build first".to_owned()));
    assert!(healthy.log().contains(&"timer 1".to_owned()));
    Ok(())
}

#[test]
fn a_guest_flood_cannot_consume_sibling_output_or_its_own_cleanup() -> Result {
    let bytes = fs::read(fixtures()?.first)?;
    let host = host()?;
    host.activate(
        manifest("busy", "1")
            .with_setting("mode", "flood")
            .with_capability(Capability::Items),
        &bytes,
    )?;
    host.activate(manifest("quiet", "1"), &bytes)?;
    let mut busy = host.create_match(1, 0, "busy")?;
    let mut quiet = host.create_match(2, 0, "quiet")?;
    let player = Uuid::from_u128(1);
    busy.player_joined(player, "Runner");
    busy.start_round();
    busy.take_effects();
    quiet.start_round();
    busy.tick();
    let effects = busy.take_effects();
    assert_eq!(effects.len(), 64, "{:?}", busy.status());
    assert!(effects.iter().all(|effect| matches!(
        effect, Effect::Player(atoll_game_host::PlayerAction::Lock { player: id, slot: 0, locked: true }) if *id == player
    )));
    quiet.tick();
    quiet.tick();
    quiet.signal("finish", "");
    assert!(!quiet.round_active());
    assert!(quiet.take_effects().iter().any(|effect| matches!(
        effect, Effect::Broadcast { text } if text == "timer 1 fired"
    )));
    busy.end_round(RoundOutcome::Aborted);
    assert_eq!(busy.status(), &MatchStatus::Running);
    assert_eq!(busy.take_effects(), [Effect::Clear(None)]);
    Ok(())
}

#[test]
fn a_memory_bomb_hits_its_limit() -> Result {
    let bytes = fs::read(fixtures()?.first)?;
    let limit = 16 << 20;
    let host = GameHost::new(HostPolicy {
        budget: Budget {
            memory_bytes: limit,
            ..Budget::default()
        },
        ..HostPolicy::default()
    })?;
    host.activate(manifest("bomb", "1").with_setting("mode", "bomb"), &bytes)?;
    host.activate(manifest("fixture", "1"), &bytes)?;
    let mut bomb = host.create_match(1, 0, "bomb")?;
    let mut other = host.create_match(2, 0, "fixture")?;
    bomb.tick();
    assert_eq!(
        bomb.status(),
        &MatchStatus::Ended(EndReason::MemoryLimit {
            callback: "tick",
            limit
        })
    );
    other.tick();
    assert_eq!(other.status(), &MatchStatus::Running);
    Ok(())
}

#[test]
fn a_trap_ends_the_match_with_its_reason() -> Result {
    let bytes = fs::read(fixtures()?.first)?;
    let host = host()?;
    host.activate(
        manifest("trap", "1")
            .with_setting("mode", "trap")
            .with_capability(Capability::Items),
        &bytes,
    )?;
    let mut game = host.create_match(1, 0, "trap")?;
    let player = Uuid::from_u128(1);
    game.player_joined(player, "Runner");
    game.start_round();
    assert!(
        game.take_effects()
            .contains(&Effect::Player(atoll_game_host::PlayerAction::Lock {
                player,
                slot: 0,
                locked: true
            }))
    );
    game.tick();
    assert!(
        matches!(
            game.status(),
            MatchStatus::Ended(EndReason::Trap {
                callback: "tick",
                ..
            })
        ),
        "{:?}",
        game.status()
    );
    game.close();
    game.tick();
    assert_eq!(game.take_effects(), [Effect::Clear(None)]);
    Ok(())
}

#[test]
fn displayed_trap_identifies_the_callback_without_guest_text() {
    let reason = EndReason::Trap {
        callback: "player-joined",
        message: "private input".into(),
    };
    assert_eq!(reason.to_string(), "trap in player-joined");
}

#[test]
fn a_callback_that_sleeps_ends_the_match_at_once() -> Result {
    let bytes = fs::read(fixtures()?.first)?;
    let host = host()?;
    host.activate(
        manifest("sleeper", "1").with_setting("mode", "sleep"),
        &bytes,
    )?;
    let mut game = host.create_match(1, 0, "sleeper")?;
    let before = std::time::Instant::now();
    game.tick();
    assert!(before.elapsed() < std::time::Duration::from_secs(30));
    let MatchStatus::Ended(EndReason::Trap { callback, message }) = game.status() else {
        panic!("{:?}", game.status());
    };
    assert_eq!(*callback, "tick");
    assert!(message.contains("must not sleep"), "{message}");
    Ok(())
}

#[test]
fn a_hot_reload_takes_effect_at_the_next_safe_point() -> Result {
    let fixtures = fixtures()?;
    let (first, next) = (fs::read(&fixtures.first)?, fs::read(&fixtures.next)?);
    let host = host()?;
    let (v1, _) = host.activate(manifest("fixture", "1"), &first)?;
    let mut running = host.create_match(1, 0, "fixture")?;
    let alpha = Uuid::from_u128(1);
    running.player_joined(alpha, "Alpha");
    running.start_round();
    running.tick();

    // Activation does not touch the running round.
    let replacement = manifest("fixture", "2").with_reload(ReloadPolicy::BetweenRounds);
    let (v2, previous) = host.activate(replacement, &next)?;
    assert_eq!(previous.map(|b| b.digest()), Some(v1.digest()));
    assert_ne!(v1.digest(), v2.digest());
    running.tick();
    assert!(running.log().contains(&"tick 2 build first".to_owned()));
    assert_eq!(running.build().manifest().version, "1");

    // A new match starts on the replacement at once.
    let fresh = host.create_match(2, 0, "fixture")?;
    assert_eq!(fresh.log(), ["created fixture 2 build next mode lifecycle"]);

    // The round end is the safe point. The roster is replayed to the new build.
    running.take_effects();
    running.end_round(RoundOutcome::Aborted);
    assert_eq!(running.build().manifest().version, "2");
    assert_eq!(running.reloads(), 1);
    assert_eq!(running.players(), [alpha]);
    let log = running.log();
    let tail: Vec<_> = log.iter().rev().take(3).rev().map(String::as_str).collect();
    assert_eq!(
        tail,
        [
            "round 1 ended aborted",
            "created fixture 2 build next mode lifecycle",
            "joined Alpha"
        ]
    );
    assert_eq!(
        running.take_effects().first(),
        Some(&Effect::Message {
            player: alpha,
            text: "welcome Alpha from build next".into()
        })
    );
    running.start_round();
    running.tick();
    assert_eq!(
        running.log().last().map(String::as_str),
        Some("tick 3 build next")
    );

    // A build that only targets new matches leaves running ones pinned.
    host.activate(manifest("fixture", "3"), &first)?;
    running.end_round(RoundOutcome::Finished);
    assert_eq!(running.build().manifest().version, "2");
    Ok(())
}

#[test]
fn dev_reload_keeps_live_matches_and_new_joins_on_valid_builds() -> Result {
    let fixtures = fixtures()?;
    let (first, next) = (fs::read(&fixtures.first)?, fs::read(&fixtures.next)?);
    let host = host()?;
    let (initial, _) = host.activate(manifest("fixture", "1"), &first)?;
    let mut matches = (1..=8)
        .map(|id| host.create_match(id, 88, "fixture"))
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let player = Uuid::from_u128(1);
    for game in &mut matches {
        game.player_joined(player, "Alpha");
        game.start_round();
        game.tick();
        game.take_effects();
    }

    let candidate = manifest("fixture", "2").with_reload(ReloadPolicy::BetweenRounds);
    for mode in ["join-trap", "end-trap"] {
        assert!(matches!(
            host.stage_reload(candidate.clone().with_setting("mode", mode), &next),
            Err(BuildError::Trial(_))
        ));
    }
    let fails_on_restart = host.stage_reload(
        candidate.clone().with_setting("mode", "restart-trap"),
        &next,
    )?;
    assert!(matches!(
        fails_on_restart.activate(Some(&mut matches[0])),
        Err(BuildError::Trial(_))
    ));
    assert_eq!(matches[0].build().digest(), initial.digest());
    assert_eq!(matches[0].round(), 1);
    assert!(matches[0].round_active());
    assert_eq!(matches[0].players(), [player]);
    assert!(matches[0].unsettled().next().is_none());
    assert!(matches[0].take_effects().is_empty());
    let staged = host.stage_reload(candidate.clone(), &next)?;
    assert_eq!(
        host.create_match(9, 0, "fixture")?.build().digest(),
        initial.digest()
    );
    let (active, _) = staged.activate(Some(&mut matches[0]))?;
    assert_ne!(active.digest(), initial.digest());
    assert_eq!(matches[0].build().digest(), active.digest());
    assert_eq!(matches[0].players(), [player]);
    assert_eq!(matches[0].round(), 2);
    assert!(matches[0].round_active());
    let record = matches[0].unsettled().next().ok_or("lost old round")?;
    assert_eq!(record.outcome, RoundOutcome::Aborted);
    assert_eq!(record.digest, initial.digest());
    assert!(matches[0].take_effects().contains(&Effect::Message {
        player,
        text: "welcome Alpha from build next".into()
    }));

    // Both corrupt bytes and a well-formed guest that traps on its first
    // tick are rejected. A rejected request cannot steal a live timer.
    assert!(host.stage_reload(candidate, b"broken").is_err());
    assert!(matches!(
        host.stage_reload(
            manifest("fixture", "3").with_setting("mode", "trap"),
            &first
        ),
        Err(BuildError::Trial(_))
    ));
    assert!(matches!(
        host.stage_reload(manifest("fixture", "4").with_setting("mode", "spin"), &first),
        Err(BuildError::Trial(ref why)) if why.contains("fuel budget exhausted in tick")
    ));
    let wrong = host.stage_reload(manifest("other", "1"), &first)?;
    assert!(wrong.activate(Some(&mut matches[1])).is_err());
    assert!(host.active("other").is_none());
    for game in &mut matches[1..] {
        game.tick();
        assert!(game.log().iter().any(|line| line == "timer 1"));
        game.end_round(RoundOutcome::Finished);
        assert_eq!(game.build().digest(), initial.digest());
    }
    // Compilation finished after the reviewed round had already ended.
    let late = host.stage_reload(manifest("fixture", "5"), &first)?;
    assert!(late.activate(Some(&mut matches[1])).is_err());
    assert_eq!(matches[1].round(), 1);
    assert!(!matches[1].round_active());
    let mut fresh = host.create_match(10, 0, "fixture")?;
    assert_eq!(fresh.build().digest(), active.digest());
    assert!(fresh.player_joined(player, "Late").is_some());
    assert_eq!(fresh.status(), &MatchStatus::Running);
    Ok(())
}

#[test]
fn invalid_builds_fail_before_play_and_keep_the_previous_build() -> Result {
    let bytes = fs::read(fixtures()?.first)?;
    let host = host()?;
    let (good, _) = host.activate(manifest("fixture", "1"), &bytes)?;

    let garbage = host.activate(manifest("fixture", "2"), b"not a component");
    assert!(
        matches!(garbage, Err(BuildError::Component(_))),
        "{garbage:?}"
    );
    let rejected = host.activate(
        manifest("fixture", "3").with_setting("mode", "trap"),
        b"\0asm",
    );
    assert!(rejected.is_err());
    let bad_name = host.activate(GameManifest::new("Bad Name", "1"), &bytes);
    assert!(
        matches!(bad_name, Err(BuildError::Manifest(_))),
        "{bad_name:?}"
    );
    assert_eq!(
        host.active("fixture").map(|b| b.digest()),
        Some(good.digest())
    );

    // A host that does not permit teleport rejects a component importing it,
    // and a manifest requesting it.
    let strict = GameHost::new(HostPolicy {
        permitted: BTreeSet::from([
            Capability::Messages,
            Capability::Timers,
            Capability::Scores,
            Capability::Items,
        ]),
        ..HostPolicy::default()
    })?;
    let imported = strict.activate(manifest("fixture", "1"), &bytes);
    assert!(
        matches!(
            imported,
            Err(BuildError::NotPermitted(
                Capability::Teleport | Capability::Blocks | Capability::Secrets
            ))
        ),
        "{imported:?}"
    );
    let requested = strict.load(
        GameManifest::new("fixture", "1").with_capability(Capability::Teleport),
        &bytes,
    );
    assert!(matches!(
        requested,
        Err(BuildError::NotPermitted(Capability::Teleport))
    ));
    assert!(strict.active("fixture").is_none());
    Ok(())
}

#[test]
fn an_assigned_build_replaces_the_pinned_one_at_the_next_safe_point() -> Result {
    let fixtures = fixtures()?;
    let (first, next) = (fs::read(&fixtures.first)?, fs::read(&fixtures.next)?);
    let host = host()?;
    let (v1, _) = host.activate(manifest("fixture", "1"), &first)?;
    let mut game = host.create_match(1, 0, "fixture")?;
    // The default policy keeps running matches pinned to version 1.
    let (v2, _) = host.activate(manifest("fixture", "2"), &next)?;
    game.start_round();
    game.assign(Arc::clone(&v2));
    assert_eq!(game.build().manifest().version, "1", "applied mid-round");
    game.end_round(RoundOutcome::Finished);
    assert_eq!(game.build().manifest().version, "2");
    // Between rounds an assignment applies at once. A replaced build stays
    // assignable by digest.
    let pinned = host.find(&v1.digest()).ok_or("replaced build not found")?;
    game.assign(pinned);
    assert_eq!(game.build().manifest().version, "1");
    assert_eq!(game.reloads(), 2);
    assert!(host.find(&"0".repeat(64)).is_none());
    Ok(())
}

#[test]
fn original_contract_runs_without_the_optional_input_export() -> Result {
    let host = host()?;
    host.activate(
        manifest("legacy", "1").with_capability(Capability::Events),
        &fs::read(fixtures()?.legacy)?,
    )?;
    let mut game = host.create_match(1, 0, "legacy")?;
    let player = Uuid::from_u128(1);
    game.player_joined(player, "Runner");
    game.start_round();
    assert!(!game.accepts_input());
    game.tick();
    assert_eq!(
        game.take_effects(),
        [Effect::Message {
            player,
            text: "Welcome".into()
        }]
    );
    assert_eq!(game.log(), ["legacy round ended"]);
    assert!(!game.round_active());
    Ok(())
}

#[test]
fn only_unanswered_interceptions_become_watchers_at_tick_one_hundred() -> Result {
    use atoll_game_host::{MatchInput, PlayerAction};
    let host = host()?;
    let spec = manifest("waiting", "1")
        .with_setting("mode", "unanswered")
        .with_capability(Capability::Combat)
        .with_capability(Capability::Watching)
        .with_capability(Capability::Events);
    host.activate(spec, &fs::read(fixtures()?.first)?)?;
    let mut game = host.create_match(1, 0, "waiting")?;
    let [held, dead, gone, returned] = [1, 2, 3, 4].map(Uuid::from_u128);
    for (id, name) in [
        (held, "Held"),
        (dead, "Dead"),
        (gone, "Left"),
        (returned, "Back"),
    ] {
        game.player_joined(id, name);
    }
    game.start_round();
    assert!(
        game.take_effects()
            .contains(&Effect::Player(PlayerAction::Intercept { enabled: true }))
    );
    for player in [held, dead, gone, returned] {
        game.set_condition(
            player,
            [0., 0., 1.],
            if player == dead { 0. } else { 1. },
            20.,
        );
        game.set_downed(player, player != dead);
        assert!(game.input(MatchInput::Down {
            player,
            attacker: None
        }));
    }
    game.player_left(gone);
    game.player_joined(gone, "Rejoined");
    game.set_downed(returned, false);
    for _ in 0..99 {
        game.set_downed(held, true);
        game.tick();
    }
    let watch = Effect::Player(PlayerAction::Watch {
        player: held,
        enabled: true,
    });
    assert!(
        !game
            .take_effects()
            .iter()
            .any(|e| matches!(e, Effect::Player(PlayerAction::Watch { .. })))
    );
    game.tick();
    assert_eq!(game.take_effects(), [watch]);
    assert_eq!(
        game.log()
            .iter()
            .filter(|line| line.contains("No answer to a down"))
            .count(),
        1
    );
    assert!(!game.input(MatchInput::BlockUsed {
        player: held,
        pos: [0; 3]
    }));
    game.set_downed(returned, true);
    game.end_round(RoundOutcome::Aborted);
    game.start_round();
    for _ in 0..101 {
        game.tick();
    }
    assert!(
        !game
            .take_effects()
            .iter()
            .any(|e| matches!(e, Effect::Player(PlayerAction::Watch { .. })))
    );
    Ok(())
}

#[test]
fn closing_cues_outlive_the_round_but_not_the_build() -> Result {
    use atoll_game_host::Presentation;
    let host = host()?;
    let mut manifest = GameManifest::new("closing", "1");
    manifest.capabilities.extend(Capability::ALL);
    host.activate(manifest, &fs::read(fixtures()?.play)?)?;
    let mut game = host.create_match(1, 0, "closing")?;
    let runner = Uuid::from_u128(1);
    game.player_joined(runner, "Runner");
    game.start_round();
    game.take_effects();
    game.end_round(RoundOutcome::Finished);
    let effects = game.take_effects();
    assert!(
        matches!(effects.as_slice(),
            [Effect::Present(Presentation::Title { viewer: None, card: Some(card) }), Effect::RoundEnded]
                if card.text == "Round over"
        ),
        "{effects:?}"
    );
    game.player_left(runner);
    assert_eq!(game.take_effects(), [Effect::Clear(Some(runner))]);
    game.close();
    game.close();
    assert_eq!(game.take_effects(), [Effect::Clear(None)]);
    Ok(())
}

#[test]
fn interactions_are_scoped_to_roster_grant_round_and_build() -> Result {
    use atoll_game_host::{MatchInput, PlayerAction, Presentation};
    let host = host()?;
    let bytes = fs::read(fixtures()?.play)?;
    let mut manifest = GameManifest::new("chase", "1").with_setting("round_ticks", "3");
    manifest.capabilities.extend(Capability::ALL);
    host.activate(manifest.clone(), &bytes)?;
    let mut game = host.create_match(1, 0, "chase")?;
    for _ in 0..4 {
        game.tick();
    }
    let runner = Uuid::from_u128(1);
    let pursuer = Uuid::from_u128(2);
    assert!(game.accepts_input());
    let click = MatchInput::ItemUsed {
        player: runner,
        item: "minecraft:stick".into(),
        slot: 0,
    };
    assert!(!game.input(click.clone()));
    game.start_round();
    let spawn = [8.5, 65.0, 0.5];
    game.player_joined_at(runner, "Runner", spawn, [0.0, 0.0, 1.0], [15.0, 20.0]);
    game.player_joined(pursuer, "Pursuer");
    let effects = game.take_effects();
    assert!(
        effects
            .iter()
            .any(|e| matches!(e, Effect::Present(Presentation::Dust {
        viewer: Some(player), start, ..
    }) if *player == runner && *start == spawn))
    );
    assert!(
        effects.iter().any(
            |e| matches!(e, Effect::Present(Presentation::Play { viewer: Some(u), .. }) if *u == runner)
        ),
        "{effects:?}"
    );
    assert!(
        effects
            .iter()
            .any(|e| matches!(e, Effect::Present(Presentation::Prop {
        slot: 0, viewer: Some(player),
        change: atoll_game_host::play::PropChange::Glide {to, ticks: 40, ..}
    }) if *player == runner && *to == [12.5, 66., 0.5]))
    );
    assert!(!game.input(MatchInput::ItemUsed {
        player: runner,
        item: "minecraft:stick".into(),
        slot: 30,
    }));
    assert!(!game.input(MatchInput::BlockUsed {
        player: runner,
        pos: [0, i32::MAX, 0],
    }));
    let hit = MatchInput::Hit {
        player: runner,
        attacker: Some(pursuer),
        damage: 1.0,
    };
    for _ in 0..16 {
        assert!(game.input(hit.clone()));
    }
    assert!(!game.input(hit));
    game.tick();
    assert!(game.input(click.clone()));
    let effects = game.take_effects();
    assert!(
        effects.contains(&Effect::Player(PlayerAction::Glow {
            player: runner,
            viewer: pursuer,
            glowing: true
        })),
        "{effects:?}"
    );
    game.signal("cue", "Pursuer");
    assert!(game.input(click.clone()));
    game.player_left(pursuer);
    game.player_joined(pursuer, "Pursuer");
    let queued = game.take_effects();
    // The guest reserves the original seat. A new handle is a late join
    // and may receive only its own watcher assignment, after teardown.
    let (fresh, previous) = queued.split_last().expect("new watcher assignment");
    assert_eq!(
        fresh,
        &Effect::Player(PlayerAction::Watch {
            player: pursuer,
            enabled: true,
        })
    );
    assert_eq!(previous.last(), Some(&Effect::Clear(Some(pursuer))));
    assert!(
        previous
            .iter()
            .all(|effect| effect.targets_current(|id| id != pursuer)),
        "{queued:?}"
    );
    assert!(
        queued
            .iter()
            .any(|effect| matches!(effect, Effect::Message { player, .. } if *player == runner))
    );
    assert!(game.input(MatchInput::Down {
        player: runner,
        attacker: Some(pursuer)
    }));
    assert!(!game.input(click.clone()));
    game.player_left(runner);
    assert!(!game.input(click.clone()));
    assert_eq!(
        game.take_effects().last(),
        Some(&Effect::Clear(Some(runner)))
    );
    manifest.version = "2".into();
    manifest.capabilities.remove(&Capability::Events);
    host.stage_reload(manifest, &bytes)?
        .activate(Some(&mut game))?;
    assert!(!game.accepts_input());
    let after = game.take_effects();
    game.tick();
    assert!(
        game.round_active(),
        "a replacement should get its full round"
    );
    assert_eq!(after.first(), Some(&Effect::Clear(None)));
    assert_eq!(
        after
            .iter()
            .filter(|e| matches!(e, Effect::Clear(None)))
            .count(),
        1
    );
    game.end_round(RoundOutcome::Finished);
    game.close();
    assert_eq!(
        game.take_effects()
            .iter()
            .filter(|e| matches!(e, Effect::Clear(None)))
            .count(),
        1
    );
    Ok(())
}
