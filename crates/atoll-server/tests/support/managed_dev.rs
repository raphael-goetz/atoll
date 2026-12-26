//! Exercise a development session through the registry and two Java clients.
//! The node already has the server executable, as on a warm installation.

use atoll_control::{DevReport, RuntimeReport};
use atoll_types::ErrorCode;
use atoll_wire::{hud::HudPacket, player::PlayerPacket};

use super::*;

const CONTROL_PORT: u16 = 23291;
const WAIT: Duration = Duration::from_secs(60);
const POLL: Duration = Duration::from_millis(100);
const ORIGINAL: &str = "You are on team";
const REPLACEMENT: &str = "Replacement team";

/// Publish two playable builds, corrupt bytes and a guest that spends its
/// entire fuel allowance on the first tick of its trial round.
async fn publish(host: &Host, runtime: BlobId) -> Result<(Value, BlobId, BlobId)> {
    let network = host.network;
    let template = apply(
        &host.owner,
        "template.create",
        json!({"network_id":network, "name":"workshop"}),
    )
    .await?;
    let config = host.store.blobs().put(
        br#"
        [server]
        online_mode = false
        april_fools = false
        view_distance = 2
        simulation_distance = 2
        [server.arena]
        matches = 2
        pinned_radius = 1
        "#,
    )?;
    let mut component = fs::read(fixtures()?.ring)?;
    let first = host.store.blobs().put(&component)?;
    // An empty custom section changes the digest without a compiler round trip.
    component.extend(b"\0\x04\x03dev");
    let second = host.store.blobs().put(&component)?;
    let invalid = host.store.blobs().put(b"not a game component")?;
    let spinner = host.store.blobs().put(&fs::read(fixtures()?.first)?)?;
    let over_budget = manifest(
        "ring",
        &[Capability::Messages, Capability::Timers, Capability::Scores],
        &[("mode", "spin")],
    );
    let original = ring_manifest("3");
    let replacement = ring_manifest("3").with_setting("text.team", "Replacement team {team}");
    for (game, manifest) in [
        (first, &original),
        (second, &replacement),
        (invalid, &replacement),
        (spinner, &over_budget),
    ] {
        let pin = host.store.blobs().put(&serde_json::to_vec(manifest)?)?;
        apply(&host.owner, "template.publish", json!({
            "network_id":network, "template_id":template["id"],
            "manifest":{"runtime_digest":runtime, "configuration":config, "protocol":PROTOCOL_VERSION,
                "distro":"dev", "game":game, "game_manifest":pin,
                "capacity":{"players":8,"matches":2},
                "resources":{"steady":budget(1), "startup":budget(1)}}
        }))
        .await?;
    }
    let mut group = json!({
        "network_id":network, "name":"workshop", "environment":"production", "kind":"dev",
        "template_id":template["id"], "revision":1, "policy":{"fixed":{"replicas":1}}
    });
    apply(
        &host.owner,
        "environment.create",
        json!({"network_id":network, "name":"production", "production":true}),
    )
    .await?;
    let Err(refused) = host.owner.plan("group.create", &group).await else {
        bail!("production accepted the development distro");
    };
    ensure!(
        refused.code == ErrorCode::InvalidInput && refused.details["path"] == "environment",
        "production must refuse the development distro: {refused:?}"
    );
    group["environment"] = json!("dev");
    group["dev_idle_seconds"] = json!(10);
    Ok((group, first, second))
}

async fn wait_for_runtime(host: &mut Host, check: impl Fn(&RuntimeReport) -> bool) -> Result<()> {
    timeout(WAIT, async {
        loop {
            host.tick().await?;
            let instance = host.instance().await?;
            ensure!(instance.phase != Phase::Failed, "dev server failed");
            if instance
                .serving_runtime(Timestamp::now())
                .is_some_and(&check)
            {
                return anyhow::Ok(());
            }
            sleep(POLL).await;
        }
    })
    .await
    .context("waiting for the current development runtime")?
}

/// Observe the server acknowledgement, including negative acknowledgements.
/// A successful plan and apply only mean the command reached control.
async fn command(
    host: &mut Host,
    target: &Value,
    name: &str,
    fields: Value,
    accepted: bool,
) -> Result<DevReport> {
    let mut input = target.clone();
    for (key, value) in fields.as_object().context("missing command fields")? {
        input[key] = value.clone();
    }
    let receipt = apply(&host.owner, name, input).await?;
    let sequence = receipt["sequence"].as_u64().context("no sequence")?;
    wait_for_runtime(host, |runtime| {
        runtime.dev.as_ref().is_some_and(|d| d.sequence == sequence)
    })
    .await
    .with_context(|| format!("waiting for {name}"))?;
    let report = host
        .owner
        .read::<DevReport>("dev.profile.get", target)
        .await?
        .output;
    ensure!(
        report.sequence == sequence && report.accepted == accepted,
        "{name} returned {report:?}"
    );
    Ok(report)
}

async fn packet(
    host: &mut Host,
    bot: &mut Bot,
    accept: impl FnMut(&BotEvent) -> bool,
) -> Result<BotEvent> {
    let event = bot.wait_for(accept, WAIT);
    tokio::pin!(event);
    loop {
        tokio::select! {
            result = &mut event => return Ok(result?),
            _ = sleep(POLL) => host.tick().await?,
        }
    }
}

// The console accepts five lines per ten seconds. Loop until the next line
// has a place, keeping the node link current even on a fast test host.
async fn console(host: &mut Host, target: &Value, line: &str) -> Result<()> {
    timeout(WAIT, async {
        loop {
            match host.console(target, line).await {
                Err(error)
                    if error
                        .downcast_ref::<atoll_types::ApiError>()
                        .is_some_and(|e| e.code == ErrorCode::RateLimited) =>
                {
                    host.tick().await?;
                    sleep(Duration::from_millis(250)).await;
                }
                result => return result,
            }
        }
    })
    .await
    .context("waiting for console capacity")?
}

/// A later message on the same connection proves the observer actually
/// received packets during this interval, even on a slow server.
async fn barrier(host: &mut Host, target: &Value, other: &mut Bot, marker: &str) -> Result<()> {
    console(host, target, &format!("say {marker}")).await?;
    let event = packet(host, other, |event| {
        matches!(event, BotEvent::Chat { text, .. } | BotEvent::SystemMessage(text) if text.contains(marker))
            || matches!(event, BotEvent::Hud(HudPacket::ActionBar(text)) if text.starts_with("DEV "))
    })
    .await?;
    ensure!(!matches!(event, BotEvent::Hud(_)), "private overlay leaked");
    Ok(())
}

async fn diagnostics(
    host: &mut Host,
    target: &Value,
    viewer: &mut Bot,
    other: &mut Bot,
    first: BlobId,
) -> Result<()> {
    command(
        host,
        target,
        "dev.profile.start",
        json!({"seconds":60}),
        true,
    )
    .await?;
    let viewer_id = viewer.entity_id();
    let toggle = |enabled| json!({"connection":viewer_id, "enabled":enabled});
    command(host, target, "dev.overlay.set", toggle(true), true).await?;
    let hud = packet(host, viewer, |event| {
        matches!(event, BotEvent::Hud(HudPacket::ActionBar(text)) if text.starts_with("DEV "))
    })
    .await?;
    let BotEvent::Hud(HudPacket::ActionBar(text)) = hud else {
        bail!("missing diagnostic action bar");
    };
    for word in [
        "ms",
        "entities",
        "chunks",
        "release",
        &first.to_string()[..8],
    ] {
        ensure!(text.contains(word), "incomplete overlay: {text}");
    }
    barrier(host, target, other, "private overlay checked").await?;
    command(host, target, "dev.overlay.set", toggle(false), true).await?;
    let assignment = host.instance().await?.assignment;
    let instruction = host
        .instance_root(&assignment)
        .join(assignment.generation.to_string())
        .join("dev.json");
    ensure!(
        !instruction.try_exists()?,
        "acknowledged overlay still on disk"
    );
    packet(
        host,
        viewer,
        |event| matches!(event, BotEvent::Hud(HudPacket::ActionBar(text)) if text.is_empty()),
    )
    .await?;
    let profile = command(host, target, "dev.profile.stop", json!({}), true)
        .await?
        .profile
        .context("missing profile")?;
    ensure!(
        profile.valid() && !profile.active && profile.ticks > 0 && profile.max_ns > 0,
        "empty or unbounded profile: {profile:?}"
    );
    for name in ["commands", "simulation", "players", "chunks"] {
        ensure!(
            profile.systems.iter().any(|s| s.name == name),
            "missing {name}"
        );
    }
    Ok(())
}

/// Assign an explicit build or the queue default. Place the next pair of players
/// before login and wait for an ordered console message to confirm delivery.
async fn allocate(
    host: &mut Host,
    target: &Value,
    other: &mut Bot,
    names: [&str; 2],
    build: Option<BlobId>,
) -> Result<u32> {
    let id = host.arena("arena.match.create", target.clone()).await?;
    let mut assign = target.clone();
    assign["match_id"] = json!(id);
    if let Some(build) = build {
        assign["build"] = json!(build);
    }
    host.arena("arena.match.game", assign).await?;
    let [one, two] = names.map(offline_uuid);
    console(host, target, &format!("game place {id} {one} {two}")).await?;
    barrier(host, target, other, &format!("placed match {id}")).await?;
    Ok(id)
}

/// The mode in the first login that this client received.
async fn login_mode(host: &mut Host, bot: &mut Bot) -> Result<i32> {
    let login = packet(host, bot, |event| {
        matches!(event, BotEvent::Player(PlayerPacket::Login { .. }))
    })
    .await?;
    let BotEvent::Player(PlayerPacket::Login { game_mode, .. }) = login else {
        bail!("missing play login");
    };
    Ok(game_mode)
}

async fn play(
    host: &mut Host,
    assignment: &Assignment,
    id: u32,
    names: [&str; 2],
    greeting: &str,
) -> Result<Vec<Bot>> {
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, assignment.port));
    let mut players = Vec::new();
    for name in names {
        let mut bot = Bot::connect(address, BotOptions::named(name)).await?;
        let mode = login_mode(host, &mut bot).await?;
        ensure!(mode == 0, "{name} plays a match in mode {mode}");
        players.push(bot);
    }
    wait_for_runtime(host, |runtime| {
        runtime
            .arena
            .as_ref()
            .is_some_and(|arena| arena.matches.iter().any(|m| m.id == id && m.players == 2))
    })
    .await?;
    let target = host.target(assignment);
    console(host, &target, &format!("game start {id}")).await?;
    for bot in &mut players {
        host.message(bot, greeting).await?;
    }
    Ok(players)
}

pub(super) async fn session() -> Result<()> {
    let (mut host, runtime) = install_on(1, CONTROL_PORT).await?;
    let (request, first, second) = publish(&host, runtime).await?;
    let started = Instant::now();
    let group = apply(&host.owner, "group.create", request).await?;
    host.group = json!({"network_id":host.network, "group_id":group["id"]});
    host.game = Some(first);
    let assignment = host.instance().await?.assignment;
    host.ready(&assignment).await?;
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, assignment.port));
    let mut viewer = Bot::connect(address, BotOptions::named("Viewer")).await?;
    println!(
        "dev: warm group.create request to bot join took {:?}",
        started.elapsed()
    );
    ensure!(
        login_mode(&mut host, &mut viewer).await? == 1,
        "the overworld of a development server is a creative sandbox"
    );
    let mut other = Bot::connect(address, BotOptions::named("Bystander")).await?;
    let target = host.target(&assignment);
    wait_for_runtime(&mut host, |runtime| {
        runtime.connections == Some(2) && runtime.capabilities.contains("distro.dev")
    })
    .await?;
    diagnostics(&mut host, &target, &mut viewer, &mut other, first).await?;

    let names = ["LiveOne", "LiveTwo"];
    let next = command(
        &mut host,
        &target,
        "game.reload",
        json!({"revision":2}),
        true,
    )
    .await?;
    let digest = second.to_string();
    ensure!(next.build.as_ref() == Some(&digest));
    // Explicitly selecting the launch digest must still run those exact bytes.
    let id = allocate(&mut host, &target, &mut other, names, Some(first)).await?;
    let mut players = play(&mut host, &assignment, id, names, ORIGINAL).await?;
    wait_for_runtime(&mut host, |r| {
        r.dev_restart(id).is_some_and(|s| s.players == 2)
    })
    .await?;
    command(
        &mut host,
        &target,
        "game.reload",
        json!({"revision":2, "match_id":id}),
        true,
    )
    .await?;
    for bot in &mut players {
        host.message(bot, REPLACEMENT).await?;
    }
    let templates = host
        .owner
        .read::<Vec<atoll_control::Template>>("template.list", &json!({"network_id":host.network}))
        .await?
        .output;
    let template = templates
        .iter()
        .find(|t| t.id == assignment.template_id)
        .context("missing development template")?;
    let directory = host
        .instance_root(&assignment)
        .join(assignment.generation.to_string())
        .canonicalize()?;
    for revision in [3, 4] {
        let refused = command(
            &mut host,
            &target,
            "game.reload",
            json!({"revision":revision, "match_id":id}),
            false,
        )
        .await?;
        ensure!(refused.build.as_ref() == Some(&digest));
        // A transfer error also produces a refusal. Require proof the exact
        // candidate reached the generation before crediting validation.
        let pin = &template.revisions[&revision];
        atoll_node::read_game_reload(
            &directory,
            pin.game.context("missing game")?,
            pin.game_manifest.context("missing manifest")?,
        )?;
    }
    // A real new match on this generation remains joinable after the refusal.
    let names = ["NextOne", "NextTwo"];
    let id = allocate(&mut host, &target, &mut other, names, None).await?;
    players.extend(play(&mut host, &assignment, id, names, REPLACEMENT).await?);
    let Err(full) = host.owner.plan("arena.match.create", &target).await else {
        bail!("the server accepted a match beyond its two slots");
    };
    ensure!(
        full.code == ErrorCode::Conflict && full.message.contains("slots"),
        "{full:?}"
    );
    players.extend([viewer, other]);
    for bot in players {
        bot.disconnect().await?;
    }
    wait_for_runtime(&mut host, |runtime| {
        runtime.connections == Some(0)
            && runtime
                .arena
                .as_ref()
                .is_some_and(|a| a.matches.iter().all(|m| m.players == 0))
    })
    .await?;
    let expired = Timestamp::now()
        .checked_add(Duration::from_secs(11))
        .context("idle deadline")?;
    let errors = atoll_control::scaling::run_once(&host.store, expired)?;
    ensure!(errors.is_empty(), "idle expiration failed: {errors:?}");
    host.wait_stopped(&assignment).await?;
    host.tick().await?;
    let rows: Vec<StoredResult> = host
        .reader()
        .read("game.results.list", &json!({"network_id":host.network}))
        .await?
        .output;
    let last = rows
        .iter()
        .find(|row| row.record.match_id == id)
        .context("missing result at idle shutdown")?;
    ensure!(last.development);
    // Simulate a lost receipt. The next relay has no running assignment.
    let late = host
        .instance_root(&assignment)
        .join("data/results/late.json");
    fs::write(&late, serde_json::to_vec(&last.record)?)?;
    host.agent.results().await?;
    ensure!(!late.try_exists()?, "stopped instance outbox was stranded");
    Ok(())
}
