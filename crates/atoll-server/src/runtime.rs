//! Dedicated managed-process lifecycle. Only the monitor owns the hard stop
//! deadline. Engine teardown always runs, including after a lost report.

use std::{collections::BTreeSet, io, path::Path, sync::Arc, time::Duration};

use anyhow::{Context, Result, bail, ensure};
use atoll_control::{
    ARENA_CAPABILITY, ArenaAck, ArenaAction, ArenaCommand, ArenaReport, DEV_CAPABILITY, DevAction,
    DevReport, MatchReport, RuntimeOutcome, RuntimePhase, RuntimeReport, RuntimeRequirements,
};
use atoll_game_host::HostPolicy;
use atoll_node::{ArenaMap, RuntimeLink};
use atoll_pumpkin::{
    Distro, Engine, EngineConfig, ManagedArrival, MatchId, MatchTemplate, MissingChunkPolicy,
    RunningEngine, SaveOutcome, StorageMode,
};
use tokio::time::{self, MissedTickBehavior};
use tracing::{info, warn};

use crate::{Args, Config, actors, console::Console, content, games::MatchGames, items, log_auth};

const REPORT_INTERVAL: Duration = Duration::from_millis(250);

pub(super) async fn run(
    args: Args,
    mut link: RuntimeLink,
    signal: impl Future<Output = io::Result<()>>,
) -> Result<()> {
    let mut report = RuntimeReport::default();
    let result = serve(args, &mut link, &mut report, signal).await;
    if result.is_err() && report.phase != RuntimePhase::Stopped {
        report.outcome = Some(match report.phase {
            RuntimePhase::Preparing => RuntimeOutcome::StartupFailed,
            RuntimePhase::Saving => RuntimeOutcome::SaveFailed,
            _ => RuntimeOutcome::EngineFailed,
        });
        report.phase = RuntimePhase::Failed;
        if link.report(&report).await.is_err() {
            warn!("Monitor did not acknowledge runtime failure");
        }
    }
    result
}

fn capabilities(
    config: &EngineConfig,
    required: &RuntimeRequirements,
    items_configured: bool,
) -> Result<BTreeSet<String>> {
    ensure!(
        config.bind_address.is_loopback(),
        "managed listener must use loopback"
    );
    ensure!(
        required.connection_limit == 0 || config.max_players == required.connection_limit,
        "runtime connection limit differs from assignment"
    );
    ensure!(!required.pack, "pack activation is unavailable");
    let mut names: BTreeSet<String> = config
        .enabled_capabilities()
        .into_iter()
        .map(str::to_owned)
        .collect();
    if required.development {
        names.insert(DEV_CAPABILITY.into());
        names.insert("hot_reload".into());
        if config.arena.is_some() {
            names.insert("games".into());
        }
    }
    let missing: Vec<_> = required
        .required_capabilities
        .difference(&names)
        // The registry must install successfully before we advertise this.
        .filter(|name| !items_configured || name.as_str() != items::CAPABILITY)
        .cloned()
        .collect();
    ensure!(
        missing.is_empty(),
        "required engine capabilities unavailable: {}",
        missing.join(", ")
    );
    ensure!(
        names.contains("saving") == required.writable,
        "world policy differs from assignment"
    );
    Ok(names)
}

// The node's mapless renderer gives disposable worlds a generation-local
// directory and budgets at least one worker per pool. Only translate that
// exact placeholder for static profiles. Explicit maps and other paths keep
// their normal validation, as do requests to generate or persist terrain.
fn resolve_disposable_world(config: &mut EngineConfig, required: &RuntimeRequirements) {
    // The deployment pins lighting for the life of this process. Standalone
    // servers can make the same choice in [server.capabilities].
    if config.arena.is_some()
        && required
            .required_capabilities
            .contains(atoll_control::DYNAMIC_LIGHT_CAPABILITY)
    {
        config.capabilities.dynamic_light = true;
    }
    let storage = &mut config.storage;
    if (matches!(config.distro, Some(Distro::Lobby | Distro::Arena))
        || (config.distro == Some(Distro::Dev) && config.arena.is_some()))
        && !required.writable
        && storage.mode == StorageMode::Writable
        && storage.directory.as_deref() == Some(Path::new("world"))
        && storage.source.is_none()
        && storage.writer_generation.is_none()
        && !storage.convert
        && storage.missing_chunks == MissingChunkPolicy::Empty
    {
        storage.mode = StorageMode::ReadOnly;
        storage.directory = None;
        if config.workers.generation == 1 {
            config.workers.generation = 0;
        }
    }
}

// Map fields belong to the immutable revision. Omission keeps the group's
// clock. A malformed override must never silently turn night into day.
fn mount_lobby(server: &mut EngineConfig, map: &ArenaMap) -> Result<()> {
    let lobby = server.lobby.as_mut().context("missing lobby profile")?;
    let first = map
        .arrivals
        .first()
        .context("the lobby needs a neutral player start")?;
    lobby.spawn = first.position.xyz.map(|value| value.floor() as i32);
    if let Some(time) = atoll_world::lobby_time(&map.fields)? {
        lobby.time = time;
    }
    if let Some(distance) = atoll_world::lobby_view_distance(&map.fields)? {
        server.view_distance = distance;
    }
    server.storage.source = Some(map.snapshot());
    // The map release checked ground and headroom at every start. Outside
    // the authored footprint clients may still request empty view chunks.
    server.storage.missing_chunks = MissingChunkPolicy::Empty;
    server.validate()?;
    Ok(())
}

// The optional content store opens before the engine. Resolve the already
// provisioned cache before allowing it to open a writable database.
fn check_content_location(server: &EngineConfig, data: &Path) -> Result<()> {
    if server.distro == Some(Distro::Lobby)
        && let Some(source) = &server.storage.source
    {
        let snapshot = source.canonicalize().context("missing lobby snapshot")?;
        let cache = data
            .join("kraken-cache-v1")
            .canonicalize()
            .context("missing provisioned content cache")?;
        ensure!(
            !cache.starts_with(&snapshot) && !snapshot.starts_with(&cache),
            "lobby snapshot and content cache must be disjoint"
        );
    }
    Ok(())
}

/// The time between the end of the grace and the end of this process that game results may
/// use. The rest of the three seconds that the node leaves is for the last report.
const RESULTS_RESERVE: Duration = Duration::from_secs(2);

// Keep the runtime link responsive while preparing maps or importing models.
async fn preparing<T>(
    link: &mut RuntimeLink,
    report: &RuntimeReport,
    work: impl Future<Output = Result<T>>,
) -> Result<T> {
    tokio::pin!(work);
    loop {
        tokio::select! {
            result = &mut work => return result,
            _ = time::sleep(REPORT_INTERVAL) => link.report(report).await?,
        }
    }
}

async fn serve(
    args: Args,
    link: &mut RuntimeLink,
    report: &mut RuntimeReport,
    signal: impl Future<Output = io::Result<()>>,
) -> Result<()> {
    if link.draining() {
        return Ok(());
    }
    let Config {
        mut server,
        content,
        items,
    } = args.settings()?;
    let required = link.requirements();
    ensure!(
        (server.distro == Some(Distro::Dev)) == required.development,
        "the dev distro requires an authenticated development assignment"
    );
    resolve_disposable_world(&mut server, required);
    server.validate()?;
    log_auth(&server);
    report.connection_limit = required.connection_limit;
    report.participant_limit = required.participant_limit;
    report.capabilities = capabilities(&server, required, items.is_some())?;
    if required.development {
        report.dev = Some(DevReport::default());
    }
    crate::console::announce(&mut report.capabilities);
    if let Some(distro) = server.distro {
        // The applied runtime profile, visible in the instance status.
        let name = format!("{distro:?}").to_ascii_lowercase();
        report.capabilities.insert(format!("distro.{name}"));
    }
    if server.arena.is_some() {
        report.capabilities.insert(ARENA_CAPABILITY.into());
    }
    let data = atoll_node::managed_content_dir(&server.data_dir, required.release);
    if content.is_some() {
        check_content_location(&server, &data)?;
    }
    let required_entry = content.as_ref().and_then(content::Content::required);
    let active = content::load(content, &data, &report.capabilities, required.release).await?;
    report.release = active.as_ref().map(|active| active.release);
    let pinned = active
        .as_ref()
        .map(|active| (active.view.clone(), active.release));
    let revision = required.map;
    let writable = required.writable;
    let game_required = required.game;
    let prepared = preparing(
        link,
        report,
        items::load(items, &data, items::Source::Managed(active.as_ref())),
    )
    .await?;
    let map_id = link.map();
    let map = if let Some(revision) = revision {
        ensure!(
            (server.arena.is_some() || server.lobby.is_some()) && !writable,
            "published snapshots require a lobby or disposable arena"
        );
        Some(
            preparing(link, report, async move {
                tokio::task::spawn_blocking(move || ArenaMap::restore(revision, map_id))
                    .await?
                    .context("restoring assigned map")
            })
            .await?,
        )
    } else {
        None
    };
    let lobby_map = map.as_ref().filter(|_| server.lobby.is_some());
    if let Some(map) = lobby_map {
        mount_lobby(&mut server, map)?;
    }
    // Cache recovery can outlast the launch instruction. Recheck before
    // acquiring a writer or binding the Java endpoint.
    link.report(report).await?;
    if link.draining() {
        return Ok(());
    }
    let grace = Duration::from_secs(u64::from(server.drain_grace_seconds));
    // Game builds and manifests the node agent staged from the template's pins.
    // Only match servers with a staged build need the game host and driver.
    let staged = server.data_dir.join("games");
    let games = if server.arena.is_some() && staged.is_dir() {
        let assignment = link.assignment();
        let secrets = link.take_secrets();
        let (games, activated) = preparing(link, report, async move {
            tokio::task::spawn_blocking(move || {
                let games = MatchGames::with_secrets(HostPolicy::default(), secrets)
                    .context("starting the game host")?;
                let activated = games.load_dir(&staged, assignment)?;
                Ok((games, activated))
            })
            .await?
        })
        .await?;
        info!(activated, "game builds loaded");
        (activated > 0).then_some(games)
    } else {
        None
    };
    ensure!(
        !game_required || games.is_some(),
        "the assigned game is missing from this generation"
    );
    let staff = crate::observe::Staff::default();
    let console = Console::new(server.data_dir.clone());
    let network = crate::network::Network::open(&server.data_dir, link.assignment())?;
    let engine = if server.forwarding.is_some() {
        let assignment = link.assignment();
        let staff = staff.clone();
        Engine::start_managed(
            server,
            Arc::new(move |socket, key| {
                let staff = staff.clone();
                Box::pin(async move {
                    let pending = staff.accept(socket, key, assignment).await?;
                    Ok(ManagedArrival {
                        epoch: pending.claim().member.epoch,
                        slot: pending
                            .claim()
                            .placement
                            .and_then(|m| m.slot.map(|id| (MatchId(id), m.resets))),
                        player: pending.claim().member.player,
                        spectator: pending.spectator(),
                        expires_at: pending.claim().expires_at,
                        confirm: Box::pin(pending.loaded()),
                    })
                })
            }),
        )
        .await
    } else {
        Engine::start(server).await
    }
    .context("starting server")?;
    crate::scenes::bind_map(&engine, map.as_ref(), link.reviewed_map())?;
    if let Some(map) = lobby_map {
        engine.install_lobby_arrivals(
            map.arrivals
                .iter()
                .map(|spawn| (spawn.position.xyz, spawn.yaw, spawn.pitch))
                .collect(),
        )?;
        // Opening the static world verified the bake of the delivered map.
        report.map = Some(map.revision);
    }
    let staged = prepared.as_ref().map(items::Prepared::source);
    let locale = prepared
        .as_ref()
        .map_or("en", items::Prepared::locale)
        .to_owned();
    let manifest = prepared.as_ref().map(items::Prepared::manifest);
    let mut engine = items::install(engine, prepared, Some(report)).await?;
    staff.serve(&engine);
    // Before custom blocks, so furniture sees the use of its item first.
    let furniture =
        crate::furniture::install(&engine, pinned.as_ref(), staged.as_deref(), map.as_ref())?;
    crate::blocks::install(&engine, pinned.as_ref(), staged.as_deref())?;
    let content = crate::mobs::load(pinned.as_ref(), staged.as_deref())?;
    crate::mobs::install(&engine, content.as_deref())?;
    let mut actors = actors::Commands::new(content);
    actors.hud = crate::hud::install(&engine, pinned.as_ref(), staged.as_deref())?;
    actors.menu = crate::menus::install(
        &engine,
        pinned.as_ref(),
        staged.clone(),
        games.clone(),
        network,
        crate::menus::Site {
            template: link.template(),
            map: map.as_ref(),
            furniture,
        },
    )?;
    if let Some(huds) = actors.hud.huds() {
        actors.menu.bind_player_list(huds);
    }
    // Placed sounds play while this handle lives, which includes the drain.
    let sounds = crate::sounds::install(
        &engine,
        pinned.as_ref(),
        staged.as_deref(),
        link.template(),
        map.as_ref(),
    )?;
    // A match keeps the release it started on, also on a development server.
    let reload = if let Some(sounds) = &sounds
        && !report.capabilities.contains(ARENA_CAPABILITY)
    {
        report
            .capabilities
            .insert(atoll_control::RELOAD_CAPABILITY.into());
        Some(crate::reload::Driver::new(
            locale,
            required_entry,
            manifest,
            sounds.clone(),
        ))
    } else {
        None
    };
    if let (Some(content), Some(huds)) = (actors.content(), actors.hud.huds())
        && !content.mobs.scenes.is_empty()
    {
        crate::scenes::install(
            &engine,
            content,
            huds,
            sounds.clone(),
            crate::games::scene_events(&engine, games.as_ref(), pinned.as_ref()),
        )?;
    }
    // Engine::start waits for the first complete tick. Require a second
    // completed boundary so the rate sample has an actual interval.
    let driver = games.as_ref().map(|games| games.spawn(engine.commands()));
    let mut services = Services {
        console,
        actors,
        games,
        reload,
    };
    let serving = supervise(
        &mut engine,
        link,
        report,
        signal,
        map.as_ref(),
        &mut services,
        grace,
    )
    .await;
    // Counted from the stop itself: an arena operation may have run since.
    let started = *serving.as_ref().unwrap_or(&time::Instant::now());
    engine.close_admission();
    // Poll only when the grace period ends, or immediately on a broken link.
    let finish_games = async move {
        if let Some(driver) = driver {
            driver.abort();
            let _ = driver.await;
        }
        if let Some(games) = services.games {
            save_results(&games, started + grace + RESULTS_RESERVE).await?;
        }
        anyhow::Ok(())
    };
    if let Some(sounds) = &sounds {
        let work = sounds.work();
        info!(
            started = work.started,
            stopped = work.stopped,
            "sounds played until the drain"
        );
    }
    if let Err(error) = serving {
        // A broken link leaves only the monitor's health timeout. Start the
        // final flush immediately and preserve the original engine diagnosis.
        let (settlement, shutdown) = tokio::join!(finish_games, engine.shutdown());
        if let Err(error) = settlement {
            warn!(%error, "could not save game results after server failure");
        }
        if shutdown.is_err() {
            warn!("Engine did not confirm shutdown after failure");
        }
        return Err(error);
    }

    report.phase = RuntimePhase::Draining;
    // Include the acknowledgement round trip in the grace budget. Even an
    // empty server must acknowledge the closed gate before it starts saving.
    let mut connected = sample(
        &engine,
        link,
        report,
        &mut services.console,
        &mut services.actors,
    )
    .await
    .is_ok();
    if connected {
        let leave = engine.wait_for_departures(grace.saturating_sub(started.elapsed()));
        tokio::pin!(leave);
        while connected {
            tokio::select! {
                () = &mut leave => break,
                () = time::sleep(REPORT_INTERVAL) => {
                    connected = sample(&engine, link, report, &mut services.console, &mut services.actors).await.is_ok();
                }
            }
        }
    }
    report.phase = RuntimePhase::Saving;
    let save = async {
        if connected {
            connected = link.report(report).await.is_ok();
        }
        engine
            .drain(Duration::ZERO)
            .await
            .context("final checkpoint")
    };
    let (settlement, outcome) = tokio::join!(finish_games, save);
    let outcome = outcome?;
    settlement?;
    report.phase = RuntimePhase::Stopped;
    report.outcome = Some(match outcome {
        SaveOutcome::Saved { generation, digest } => RuntimeOutcome::Saved { generation, digest },
        SaveOutcome::Discarded => RuntimeOutcome::Discarded,
    });
    report.metrics.players = 0;
    report.metrics.participants = 0;
    report.connections = Some(0);
    report.participants = Some(0);
    report.arena = None;
    ensure!(connected, "lost monitor during shutdown");
    link.report(report)
        .await
        .context("acknowledging checkpoint")?;
    info!("Server stopped");
    Ok(())
}

/// Per-server runtime parts the supervisor drives beside the engine.
struct Services {
    /// One off-tick preparation at a time for this generation.
    reload: Option<crate::reload::Driver>,
    /// Console lines, including reserved item grants.
    console: Console,
    /// Generation-local actor commands on the pinned release.
    actors: actors::Commands,
    /// The game host, when this arena has staged game builds.
    games: Option<Arc<MatchGames>>,
}

async fn supervise(
    engine: &mut RunningEngine,
    link: &mut RuntimeLink,
    report: &mut RuntimeReport,
    signal: impl Future<Output = io::Result<()>>,
    map: Option<&ArenaMap>,
    services: &mut Services,
    grace: Duration,
) -> Result<time::Instant> {
    let mut stopped = None;
    let Services {
        console,
        actors,
        games,
        reload,
    } = services;
    let games = games.as_ref();
    if let Some(map) = map
        && report.map.is_none()
    {
        let template = match_template(Some(map), 0);
        preparing(link, report, async {
            engine
                .verify_match_template(&template, &map.spawns)
                .await
                .context("verifying assigned arena spawns")
        })
        .await?;
        report.map = Some(map.revision);
    }
    crate::ready(engine)?;
    tokio::pin!(signal);
    let hurry = link.hurry();
    let mut checkpoints = crate::checkpoints::Checkpoints::new(engine);
    let mut interval = time::interval(REPORT_INTERVAL);
    interval.set_missed_tick_behavior(MissedTickBehavior::Skip);
    while !link.draining() {
        tokio::select! {
            result = engine.wait() => {
                result.context("engine shutdown")?;
                bail!("engine stopped without a drain request");
            }
            result = &mut signal => return result.map(|()| time::Instant::now()).context("listening for shutdown signal"),
            _ = interval.tick() => {
                if let Some(dev) = &mut report.dev {
                    dev.build = games.and_then(|g| g.active_build());
                    dev.rounds = games.map_or_else(Vec::new, |g| g.active_rounds());
                    dev.viewers = engine.debug_connections(atoll_control::MAX_DEV_VIEWERS);
                    dev.profile = engine.profile();
                }
                let checkpoint = checkpoints.active_or_due();
                link.set_checkpointing(checkpoint);
                {
                    let sampled = sample(engine, link, report, console, actors);
                    tokio::pin!(sampled);
                    // A late monitor may hold this report for some time. It
                    // must not hold up a stop of the host for as long.
                    tokio::select! {
                        result = &mut sampled => result?,
                        result = &mut signal => {
                            hurry();
                            if let Err(error) = sampled.await {
                                warn!(%error, "Last sample before the shutdown failed");
                            }
                            return result.map(|()| time::Instant::now()).context("listening for shutdown signal");
                        }
                    }
                }
                // A receipt waits for the next tick. While a save holds that
                // tick, the reports have to go on, so the switch comes after.
                if !checkpoint
                    && let Some(reload) = reload
                    && report.phase.accepting()
                    && !link.draining()
                {
                    reload.poll(engine, link, report, actors).await;
                }
                if checkpoint && !link.draining() && report.phase.accepting() {
                    checkpoints.poll(engine).await;
                }
                if report.dev.is_some() {
                    crate::dev::render(engine, report, map, games.map(Arc::as_ref));
                }
                if let Some(command) = link.take_dev_command()
                    && report.phase.accepting()
                    && let Some(dev) = &report.dev
                    && dev.sequence.checked_add(1) == Some(command.sequence)
                {
                    let accepted = match command.action {
                        DevAction::Overlay { connection, enabled } => engine.toggle_debug(connection, enabled),
                        DevAction::Start { seconds } => engine.start_profile(seconds),
                        DevAction::Stop => engine.stop_profile(),
                        DevAction::Reload { build, manifest, restart } => {
                            let operation = async {
                                games.context("no development game")?.reload(build, manifest, restart, engine).await
                            };
                            tokio::pin!(operation);
                            // Compilation and the trial start can span many heartbeats.
                            loop {
                                tokio::select! {
                                    result = &mut operation => break result.is_ok(),
                                    _ = interval.tick() => sample(engine, link, report, console, actors).await?,
                                }
                            }
                        }
                    };
                    if !accepted {
                        warn!(sequence = command.sequence, "Development command refused");
                    }
                    if let Some(dev) = &mut report.dev {
                        dev.sequence = command.sequence;
                        dev.accepted = accepted;
                        dev.build = games.and_then(|g| g.active_build());
                        dev.profile = engine.profile();
                    }
                }
                // A developer replaces the game of such a match instead.
                if let Some(games) = games
                    && report.dev.is_none()
                    && !link.draining()
                {
                    let closing = close_dead_matches(engine, games);
                    preparing(link, report, async {
                        closing.await;
                        Ok(())
                    })
                    .await?;
                }
                if let Some(command) = link.take_arena_command()
                    && let Some(arena) = &report.arena
                    && report.phase.accepting()
                    && arena.last_command.map_or(0, |ack| ack.sequence).checked_add(1) == Some(command.sequence)
                {
                    let operation = apply_match(engine, command, map, games);
                    tokio::pin!(operation);
                    // Opening a world may take longer than the monitor lease.
                    // Keep the link alive without starting another operation.
                    let result = loop {
                        tokio::select! {
                            result = &mut operation => break result,
                            _ = interval.tick() => sample(engine, link, report, console, actors).await?,
                        }
                        // The results of the other matches need the time after the grace.
                        if link.draining()
                            && stopped.get_or_insert_with(time::Instant::now).elapsed() >= grace
                        {
                            break Err(anyhow::anyhow!("the server stops"));
                        }
                    };
                    if result.is_err() {
                        warn!(sequence = command.sequence, "arena command refused");
                    }
                    if let Some(arena) = &mut report.arena {
                        arena.last_command = Some(ArenaAck {
                            sequence: command.sequence,
                            match_id: result.ok().map(|id| id.0),
                        });
                    }
                }
            }
        }
    }
    Ok(stopped.unwrap_or_else(time::Instant::now))
}

/// Close every round that is still open and save all results. A disk that refuses them is
/// tried again each second until `deadline`, shortly before the monitor ends this process.
async fn save_results(games: &Arc<MatchGames>, deadline: time::Instant) -> Result<()> {
    loop {
        let closing = Arc::clone(games);
        let saved = tokio::task::spawn_blocking(move || closing.close_all())
            .await
            .context("closing match games")?;
        let next = time::Instant::now() + Duration::from_secs(1);
        if saved.is_ok() || next > deadline {
            return saved;
        }
        time::sleep_until(next).await;
    }
}

/// Close the running matches whose guest stopped, so that nobody waits in a round that
/// cannot end. A proxy sends their players on.
async fn close_dead_matches(engine: &RunningEngine, games: &MatchGames) {
    for id in games.stopped() {
        if !engine
            .match_info(id)
            .is_ok_and(|info| info.state == atoll_pumpkin::MatchState::Running)
        {
            continue;
        }
        warn!(match_id = id.0, "closing a match whose game stopped");
        match engine.close_match(id).await {
            Ok(()) => games.detach(id),
            Err(error) => warn!(match_id = id.0, %error, "could not close the match"),
        }
    }
}

fn match_template(map: Option<&ArenaMap>, revision: u64) -> MatchTemplate {
    MatchTemplate {
        map: map.map_or_else(
            || "empty".to_owned(),
            |snapshot| snapshot.revision.to_string(),
        ),
        map_id: map
            .and_then(|snapshot| snapshot.id)
            .map(|id| id.to_string()),
        revision,
        snapshot: map.map(ArenaMap::snapshot),
    }
}

async fn apply_match(
    engine: &RunningEngine,
    command: ArenaCommand,
    map: Option<&ArenaMap>,
    games: Option<&Arc<MatchGames>>,
) -> Result<MatchId> {
    match command.action {
        ArenaAction::Create { revision } => {
            Ok(engine.create_match(match_template(map, revision)).await?.id)
        }
        ArenaAction::Start { match_id } => {
            MatchGames::start_match(engine, MatchId(match_id), games.map(Arc::as_ref))
        }
        ArenaAction::Reset { match_id } => {
            let (info, _) = engine.reset_match(MatchId(match_id)).await?;
            if let Some(games) = games {
                games.reset(info.id, info.resets);
            }
            Ok(info.id)
        }
        ArenaAction::Close { match_id } => {
            engine.close_match(MatchId(match_id)).await?;
            if let Some(games) = games {
                games.detach(MatchId(match_id));
            }
            Ok(MatchId(match_id))
        }
        ArenaAction::Game { match_id, .. } | ArenaAction::DefaultGame { match_id } => {
            let games = games.context("no game builds are staged on this server")?;
            let id = engine.match_info(MatchId(match_id))?.id;
            let seed = (command.generation << 32) | u64::from(match_id);
            if let ArenaAction::Game { build, .. } = command.action {
                games.assign(id, seed, &build.to_string())?;
            } else {
                games.assign_selected(id, seed, None)?;
            }
            Ok(id)
        }
    }
}

async fn sample(
    engine: &RunningEngine,
    link: &mut RuntimeLink,
    report: &mut RuntimeReport,
    console: &mut Console,
    actors: &mut actors::Commands,
) -> Result<()> {
    report.metrics = engine.sample_runtime_metrics().await?;
    let completed = report.arena.as_ref().and_then(|a| a.last_command);
    report.arena = arena_report(engine).map(|mut arena| {
        arena.last_command = completed;
        arena
    });
    report.mobs = crate::mobs::tally(engine);
    report.connections = Some(report.metrics.players);
    report.participants = Some(report.metrics.participants);
    report.phase = match report.phase {
        RuntimePhase::Draining => RuntimePhase::Draining,
        RuntimePhase::Preparing if report.metrics.tick_count < 2 => RuntimePhase::Preparing,
        RuntimePhase::Preparing => RuntimePhase::Ready,
        _ if report.metrics.players > 0 => RuntimePhase::Serving,
        _ => RuntimePhase::Ready,
    };
    link.report(report)
        .await
        .context("reporting runtime state")?;
    // Keep reporting while the list waits for a busy disk.
    let assignment = link.assignment();
    preparing(link, report, async {
        console.list_furniture(engine, assignment).await;
        Ok(())
    })
    .await?;
    let lines = link.take_commands();
    if !lines.is_empty() {
        // A large model can take longer than a monitor heartbeat. Commands
        // received during preparation stay queued until the next sample.
        let report: &RuntimeReport = report;
        preparing(link, report, async {
            console.run(engine, lines, report, assignment, actors).await;
            Ok(())
        })
        .await?;
    }
    Ok(())
}

/// Free match slots and match states of an arena, none for other profiles.
fn arena_report(engine: &RunningEngine) -> Option<ArenaReport> {
    let slots = engine.match_slots()?;
    let matches = engine.matches().ok()?;
    Some(ArenaReport {
        last_command: None,
        capacity: slots.capacity,
        matches: matches
            .into_iter()
            .map(|m| MatchReport {
                id: m.id.0,
                map: m.map,
                revision: m.revision,
                state: m.state.as_str().into(),
                resets: m.resets,
                players: u32::try_from(m.players).unwrap_or(u32::MAX),
            })
            .collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "arena")]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn arena_reports_advertise_free_match_slots() -> Result<()> {
        let root = tempfile::tempdir()?;
        let mut config = Distro::Arena.settings();
        config.data_dir = root.path().join("instance");
        config.port = 0;
        config.online_mode = false;
        let engine = Engine::start(config).await?;
        let created = engine
            .create_match(atoll_pumpkin::MatchTemplate {
                map: "duel".into(),
                map_id: None,
                revision: 2,
                snapshot: None,
            })
            .await?;
        engine.start_match(created.id)?;
        let report = RuntimeReport {
            arena: arena_report(&engine),
            ..RuntimeReport::default()
        };
        report
            .validate(&RuntimeRequirements::default())
            .map_err(|error| anyhow::anyhow!("{error:?}"))?;
        let arena = report.arena.context("arena report missing")?;
        assert_eq!((arena.capacity, arena.free_slots()), (4, 3));
        assert_eq!(
            arena.matches,
            [MatchReport {
                id: created.id.0,
                map: "duel".into(),
                revision: 2,
                state: "running".into(),
                resets: 0,
                players: 0,
            }]
        );
        engine.shutdown().await?;

        let mut lobby = Distro::Lobby.settings();
        lobby.data_dir = root.path().join("lobby");
        lobby.port = 0;
        lobby.online_mode = false;
        let engine = Engine::start(lobby).await?;
        assert_eq!(arena_report(&engine), None);
        engine.shutdown().await?;
        Ok(())
    }

    #[test]
    fn a_match_carries_the_id_and_revision_of_the_assigned_map() -> Result<()> {
        use atoll_store::{Storage, Store};
        use atoll_world::{Generator, MapId, MapStore, Position, Spawn};
        use base64::{Engine as _, engine::general_purpose::STANDARD};

        let root = tempfile::tempdir()?;
        let store = Store::open(root.path().join("store"))?;
        let maps = MapStore::new(store.clone());
        let mut manifest = maps.manifest(maps.stage_new(Generator::Void)?.id())?;
        let mut metadata = maps.metadata(maps.stage_new(Generator::Void)?.id())?;
        metadata.spawns.insert(
            "start".into(),
            Spawn {
                position: Position {
                    dimension: "minecraft:overworld".into(),
                    xyz: [3.5, 64.0, 3.5],
                },
                yaw: 0.0,
                pitch: 0.0,
                purpose: "player".into(),
                team: None,
            },
        );
        metadata
            .fields
            .insert("lobby_time".into(), atoll_world::GameField::Integer(18_000));
        let metadata = serde_json::to_vec(&metadata)?;
        // Restoring copies this file without reading it.
        let level = b"level".to_vec();
        manifest.metadata = store.blobs().put(&metadata)?;
        manifest
            .files
            .insert("level.dat".into(), store.blobs().put(&level)?);
        let manifest = serde_json::to_vec(&manifest)?;
        let revision = store.blobs().put(&manifest)?;
        // The format that the node stages beside the launch record.
        let objects = [manifest, metadata, level].map(|bytes| STANDARD.encode(bytes));
        std::fs::write(
            root.path().join("arena-map.json"),
            serde_json::to_vec(&objects)?,
        )?;

        let id = MapId::generate();
        for id in [Some(id), None] {
            let mut map = ArenaMap::load(root.path(), revision, id)?;
            let mut lobby = Distro::Lobby.settings();
            lobby.view_distance = 3;
            mount_lobby(&mut lobby, &map)?;
            assert_eq!(lobby.view_distance, 3);
            let simulation = lobby.simulation_distance;
            map.fields.insert(
                "lobby_view_distance".into(),
                atoll_world::GameField::Integer(8),
            );
            mount_lobby(&mut lobby, &map)?;
            assert_eq!(lobby.view_distance, 8);
            assert_eq!(lobby.simulation_distance, simulation);
            assert_eq!(lobby.storage.source, Some(map.snapshot()));
            let settings = lobby.lobby.context("missing lobby settings")?;
            assert_eq!((settings.spawn, settings.time), ([3, 64, 3], 18_000));
            map.fields
                .insert("lobby_time".into(), atoll_world::GameField::Integer(24_000));
            assert!(mount_lobby(&mut lobby, &map).is_err());
            let template = match_template(Some(&map), 3);
            assert_eq!(template.map_id, id.map(|id| id.to_string()));
            assert_eq!(template.map, revision.to_string());
            assert_eq!(template.revision, 3);
            assert_eq!(template.snapshot, Some(map.snapshot()));
        }
        let empty = match_template(None, 3);
        assert_eq!((empty.map.as_str(), empty.map_id), ("empty", None));
        Ok(())
    }

    #[cfg(feature = "arena")]
    async fn fixture() -> Result<std::path::PathBuf> {
        let binary = std::env::current_exe()?;
        let target = binary
            .ancestors()
            .find(|dir| dir.join(".rustc_info.json").exists())
            .context("target directory")?
            .join("tmp");
        let guests =
            tokio::task::spawn_blocking(move || atoll_game_host::testing::fixtures(&target))
                .await?
                .map_err(anyhow::Error::msg)?;
        Ok(guests.first)
    }

    #[cfg(feature = "arena")]
    async fn arena_game(
        root: &Path,
        mode: &str,
    ) -> Result<(RunningEngine, Arc<MatchGames>, MatchId)> {
        use atoll_game_host::{Capability, GameManifest};

        let games = MatchGames::new(HostPolicy::default())?;
        let manifest = GameManifest::new("fixture", "1")
            .with_capability(Capability::Blocks)
            .with_setting("mode", mode);
        games
            .host()
            .activate(manifest, &std::fs::read(fixture().await?)?)?;
        games.results().set_dir(
            root.join("results"),
            (atoll_types::InstanceId::generate(), 1),
        );
        let mut config = Distro::Arena.settings();
        config.data_dir = root.join("arena");
        config.port = 0;
        config.online_mode = false;
        let engine = Engine::start(config).await?;
        let id = engine.create_match(match_template(None, 1)).await?.id;
        games.attach(id, 1, "fixture")?;
        Ok((engine, games, id))
    }

    #[cfg(feature = "arena")]
    fn command(action: ArenaAction) -> ArenaCommand {
        ArenaCommand {
            instance_id: atoll_types::InstanceId::generate(),
            generation: 1,
            sequence: 1,
            action,
        }
    }

    #[cfg(feature = "arena")]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_failed_reset_keeps_playing_the_original_round() -> Result<()> {
        let root = tempfile::tempdir()?;
        let (engine, games, id) = arena_game(root.path(), "lifecycle").await?;
        engine.start_match(id)?;
        games.start_round(id);
        let matches = std::fs::read_dir(root.path().join("arena"))?
            .collect::<std::io::Result<Vec<_>>>()?
            .into_iter()
            .map(|entry| entry.path().join(".atoll-matches"))
            .find(|dir| dir.is_dir())
            .context("arena scratch directory")?;
        // A regular file prevents the next world from opening its storage.
        let obstacle = matches.join(format!("{id}.1"));
        std::fs::write(&obstacle, [])?;
        let reset = || command(ArenaAction::Reset { match_id: id.0 });
        assert!(
            apply_match(&engine, reset(), None, Some(&games))
                .await
                .is_err()
        );
        let info = engine.match_info(id)?;
        assert_eq!(info.state, atoll_pumpkin::MatchState::Running);
        assert_eq!(info.resets, 0);
        assert_eq!(games.with(id, |game| game.round_active()), Some(true));
        assert!(!root.path().join("results").exists());
        std::fs::remove_file(obstacle)?;
        games.signal(id, "block", "");
        apply_match(&engine, reset(), None, Some(&games)).await?;
        assert_eq!(games.with(id, |game| game.round_active()), Some(false));
        games.step(&engine.commands()).await?;
        games.step(&engine.commands()).await?;
        assert_eq!(engine.match_block(id, [3, -61, 3]).await?, 0);
        let ended = games.with(id, |game| {
            game.log()
                .iter()
                .filter(|line| line.as_str() == "round 1 ended aborted")
                .count()
        });
        assert_eq!(ended, Some(1));
        games.start_round(id);
        // A late observation of the same swap must not end the next round.
        games.reset(id, engine.match_info(id)?.resets);
        assert_eq!(games.with(id, |game| game.round_active()), Some(true));
        engine.shutdown().await?;
        Ok(())
    }

    #[cfg(feature = "arena")]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_sibling_keeps_ticking_during_a_slow_write() -> Result<()> {
        let root = tempfile::tempdir()?;
        let (engine, games, id) = arena_game(root.path(), "lifecycle").await?;
        let sibling = engine.create_match(match_template(None, 1)).await?.id;
        games.attach(sibling, 2, "fixture")?;
        games.start_round(id);
        let writing = Arc::new(tokio::sync::Notify::new());
        let (release, wait) = std::sync::mpsc::channel();
        let wait = std::sync::Mutex::new(wait);
        let started = writing.clone();
        let limit = Duration::from_secs(10);
        assert!(
            games
                .results()
                .before_write
                .set(Box::new(move || {
                    started.notify_one();
                    let _ = wait.lock().unwrap().recv_timeout(limit * 2);
                }))
                .is_ok()
        );
        let driver = games.spawn(engine.commands());
        let finisher = games.clone();
        let ended = tokio::task::spawn_blocking(move || {
            finisher.end_round(id, atoll_game_host::RoundOutcome::Finished)
        });
        time::timeout(limit, writing.notified()).await?;
        let observer = games.clone();
        let tick = tokio::task::spawn_blocking(move || {
            let ticks = || observer.with(sibling, |game| game.tick_count());
            let before = ticks();
            let deadline = std::time::Instant::now() + limit;
            while ticks() == before && std::time::Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(10));
            }
            assert_ne!(ticks(), before);
        });
        let progressed = time::timeout(limit, tick).await;
        release.send(())?;
        ended.await?;
        progressed.context("storage stopped the sibling match")??;
        games.flush_results().await?;
        assert_eq!(games.pending_results(), 0);
        driver.abort();
        engine.shutdown().await?;
        Ok(())
    }

    #[cfg(feature = "arena")]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_match_closes_when_its_game_stops_in_a_round() -> Result<()> {
        use atoll_pumpkin::MatchState;

        let root = tempfile::tempdir()?;
        let (engine, games, id) = arena_game(root.path(), "trap").await?;
        // Neither a match without a game nor a healthy one is touched.
        let plain = engine.create_match(match_template(None, 1)).await?.id;
        engine.start_match(plain)?;
        let healthy = healthy_match(&engine, &games).await?;
        for id in [id, healthy] {
            apply_match(
                &engine,
                command(ArenaAction::Start { match_id: id.0 }),
                None,
                Some(&games),
            )
            .await?;
        }
        close_dead_matches(&engine, &games).await;
        assert_eq!(engine.match_info(id)?.state, MatchState::Running);
        games.step(&engine.commands()).await?;
        close_dead_matches(&engine, &games).await;
        assert!(engine.match_info(id).is_err());
        assert_eq!(games.status(id), None);
        for id in [plain, healthy] {
            assert_eq!(engine.match_info(id)?.state, MatchState::Running);
        }
        // The aborted round is still recorded.
        assert_eq!(games.pending_results(), 1);
        engine.shutdown().await?;
        Ok(())
    }

    /// The disk works again while the server still has time.
    #[cfg(feature = "arena")]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn results_are_saved_when_the_disk_recovers_during_the_shutdown() -> Result<()> {
        let root = tempfile::tempdir()?;
        let (engine, games, id) = arena_game(root.path(), "lifecycle").await?;
        assert!(games.start_round(id));
        // A file stands where the directory of the results belongs.
        let results = root.path().join("results");
        std::fs::write(&results, [])?;
        let late = time::Instant::now();
        assert!(save_results(&games, late).await.is_err());
        assert_eq!(games.pending_results(), 1);
        let (saved, freed) = tokio::join!(
            save_results(&games, time::Instant::now() + Duration::from_secs(30)),
            async {
                time::sleep(Duration::from_millis(300)).await;
                std::fs::remove_file(&results)
            }
        );
        freed?;
        saved?;
        assert_eq!(games.pending_results(), 0);
        assert_eq!(std::fs::read_dir(&results)?.count(), 1);
        engine.shutdown().await?;
        Ok(())
    }

    /// The limit counts for the whole server. A new match hears of it before anyone
    /// is seated.
    #[cfg(feature = "arena")]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_new_match_gets_no_game_while_128_results_wait() -> Result<()> {
        use atoll_game_host::{MAX_PENDING_ROUNDS, RoundOutcome};

        let root = tempfile::tempdir()?;
        let (engine, games, id) = arena_game(root.path(), "lifecycle").await?;
        let next = engine.create_match(match_template(None, 1)).await?.id;
        let build = games
            .with(id, |game| game.build().digest())
            .context("no game")?
            .parse()?;
        let assign = || {
            command(ArenaAction::Game {
                match_id: next.0,
                build,
            })
        };
        for _ in 0..MAX_PENDING_ROUNDS {
            assert!(games.start_round(id));
            games.end_round(id, RoundOutcome::Finished);
        }
        assert_eq!(games.pending_results(), MAX_PENDING_ROUNDS);
        assert!(!games.start_round(id));
        assert!(
            apply_match(&engine, assign(), None, Some(&games))
                .await
                .is_err()
        );
        assert_eq!(games.status(next), None);
        games.flush_results().await?;
        apply_match(&engine, assign(), None, Some(&games)).await?;
        let start = command(ArenaAction::Start { match_id: next.0 });
        apply_match(&engine, start, None, Some(&games)).await?;
        assert_eq!(games.with(next, |game| game.round_active()), Some(true));
        engine.shutdown().await?;
        Ok(())
    }

    #[cfg(feature = "arena")]
    async fn healthy_match(engine: &RunningEngine, games: &MatchGames) -> Result<MatchId> {
        let id = engine.create_match(match_template(None, 1)).await?.id;
        games.host().activate(
            atoll_game_host::GameManifest::new("healthy", "1"),
            &std::fs::read(fixture().await?)?,
        )?;
        games.attach(id, 2, "healthy")?;
        Ok(id)
    }

    #[cfg(feature = "arena")]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn start_refuses_a_guest_that_trapped_before_the_round() -> Result<()> {
        let root = tempfile::tempdir()?;
        let (engine, games, id) = arena_game(root.path(), "trap").await?;
        games.step(&engine.commands()).await?;
        assert!(matches!(
            games.status(id),
            Some(atoll_game_host::MatchStatus::Ended(_))
        ));
        let start = command(ArenaAction::Start { match_id: id.0 });
        assert!(
            apply_match(&engine, start, None, Some(&games))
                .await
                .is_err()
        );
        assert_eq!(
            engine.match_info(id)?.state,
            atoll_pumpkin::MatchState::Ready
        );
        let healthy = healthy_match(&engine, &games).await?;
        let start = command(ArenaAction::Start {
            match_id: healthy.0,
        });
        apply_match(&engine, start, None, Some(&games)).await?;
        assert_eq!(
            engine.match_info(healthy)?.state,
            atoll_pumpkin::MatchState::Running
        );
        engine.shutdown().await?;
        Ok(())
    }

    fn rendered_static(distro: Distro) -> EngineConfig {
        // See crates/atoll-node/src/artifacts.rs, render().
        let mut config = distro.settings();
        config.storage.mode = StorageMode::Writable;
        config.storage.directory = Some("world".into());
        config.workers.generation = 1;
        config
    }

    #[test]
    fn managed_lobby_separates_the_content_cache_from_the_snapshot() -> Result<()> {
        let root = tempfile::tempdir()?;
        let mut server = Distro::Lobby.settings();
        server.data_dir = root.path().join("instance");
        let cache = server.data_dir.join("kraken-cache-v1");
        std::fs::create_dir_all(&cache)?;
        server.storage.source = Some(server.data_dir.clone());
        assert!(check_content_location(&server, &server.data_dir).is_err());
        let snapshot = root.path().join("published");
        std::fs::create_dir(&snapshot)?;
        server.storage.source = Some(snapshot);
        check_content_location(&server, &server.data_dir)
    }

    #[test]
    fn node_placeholders_resolve_to_disposable_static_profiles() -> Result<()> {
        let required = RuntimeRequirements::default();
        for distro in [Distro::Lobby, Distro::Arena] {
            let mut config = rendered_static(distro);
            resolve_disposable_world(&mut config, &required);
            assert_eq!(config, distro.settings());
            config.validate()?;
            let enabled = capabilities(&config, &required, false)?;
            assert!(!enabled.contains("generation") && !enabled.contains("saving"));
        }
        Ok(())
    }

    #[test]
    fn managed_arena_light_is_an_opt_in_even_without_a_game() -> Result<()> {
        let required = RuntimeRequirements {
            required_capabilities: [atoll_control::DYNAMIC_LIGHT_CAPABILITY.into()].into(),
            ..Default::default()
        };
        let mut config = rendered_static(Distro::Arena);
        assert!(!config.capabilities.dynamic_light);
        resolve_disposable_world(&mut config, &required);
        assert!(config.capabilities.dynamic_light);
        assert_eq!(config.workers.generation, 0);
        if atoll_pumpkin::compiled_capabilities().contains("dynamic_light") {
            config.validate()?;
            assert!(capabilities(&config, &required, false)?.contains("dynamic_light"));
        } else {
            let message = config.validate().unwrap_err().to_string();
            assert!(message.contains("map lighting"), "{message}");
        }
        Ok(())
    }

    #[test]
    fn node_placeholders_do_not_mask_incompatible_overrides() {
        let required = RuntimeRequirements::default();
        let base = rendered_static(Distro::Lobby);
        let mut player = base.clone();
        player.player_data = true;
        let mut terrain = base.clone();
        terrain.capabilities.chunk_saving = true;
        let mut workers = base.clone();
        workers.workers.generation = 2;
        for mut config in [player, terrain, workers] {
            resolve_disposable_world(&mut config, &required);
            assert!(config.validate().is_err());
        }
        let mut other = base.clone();
        other.storage.directory = Some("custom".into());
        let original = other.clone();
        resolve_disposable_world(&mut other, &required);
        assert_eq!(other, original);

        let mut writable = base.clone();
        resolve_disposable_world(
            &mut writable,
            &RuntimeRequirements {
                writable: true,
                ..required
            },
        );
        assert_eq!(writable, base);
    }

    #[test]
    fn reports_every_missing_profile_requirement() {
        let required = RuntimeRequirements {
            required_capabilities: BTreeSet::from(["generation".into(), "mob_ai".into()]),
            ..Default::default()
        };
        let result = capabilities(&atoll_pumpkin::Distro::Lobby.settings(), &required, false);
        assert!(result.is_err_and(|e| e.to_string().contains("generation, mob_ai")));
    }

    #[test]
    fn managed_start_refuses_incompatible_settings_and_unavailable_content() -> Result<()> {
        let config = EngineConfig::default();
        let mut required = RuntimeRequirements {
            writable: config.capabilities.chunk_saving,
            connection_limit: config.max_players,
            ..Default::default()
        };
        let available = capabilities(&config, &required, false)?;
        assert_eq!(available.contains("saving"), required.writable);
        required.writable = !required.writable;
        assert!(capabilities(&config, &required, false).is_err());
        required.writable = !required.writable;
        required.connection_limit += 1;
        assert!(capabilities(&config, &required, false).is_err());
        required.connection_limit = config.max_players;
        // Staged game builds are validated when the arena loads them.
        required.game = true;
        assert!(capabilities(&config, &required, false).is_ok());
        required.game = false;
        required.pack = true;
        assert!(capabilities(&config, &required, true).is_err());
        required.pack = false;
        required
            .required_capabilities
            .insert(items::CAPABILITY.into());
        assert!(capabilities(&config, &required, false).is_err());
        assert!(!capabilities(&config, &required, true)?.contains(items::CAPABILITY));
        required.required_capabilities.insert("missing".into());
        assert!(capabilities(&config, &required, true).is_err());
        Ok(())
    }
}
