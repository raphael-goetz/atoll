//! Arena matches running guest components, observed by test bots.

use std::{error::Error, fs, path::Path, sync::Arc, time::Duration};

use atoll_game_host::{Capability, EndReason, GameManifest, HostPolicy, MatchStatus, testing};
use atoll_pumpkin::{Distro, Engine, EngineConfig, MatchTemplate};
use atoll_server::games::MatchGames;
use atoll_testkit::{Bot, BotEvent, BotOptions};
use uuid::Uuid;

type Result<T = ()> = std::result::Result<T, Box<dyn Error>>;
const WAIT: Duration = Duration::from_secs(15);

fn offline_uuid(name: &str) -> Uuid {
    uuid::Builder::from_md5_bytes(md5::compute(format!("OfflinePlayer:{name}")).0).into_uuid()
}

fn arena(data_dir: &Path) -> EngineConfig {
    let mut config = Distro::Arena.settings();
    config.data_dir = data_dir.to_owned();
    config.port = 0;
    config.online_mode = false;
    config.april_fools = false;
    config.view_distance = 2;
    config.simulation_distance = 2;
    config
}

fn manifest(game: &str) -> GameManifest {
    GameManifest::new(game, "1")
        .with_capability(Capability::Messages)
        .with_capability(Capability::Timers)
        .with_capability(Capability::Scores)
}

fn system(text: &'static str) -> impl Fn(&BotEvent) -> bool {
    move |event| matches!(event, BotEvent::SystemMessage(body) if body.contains(text))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_bot_in_an_arena_match_sees_its_guest_and_survives_a_spinning_sibling() -> Result {
    let guests = testing::fixtures(Path::new(env!("CARGO_TARGET_TMPDIR")))?;
    let bytes = fs::read(&guests.first)?;
    let root = tempfile::tempdir()?;
    let server = Engine::start(arena(&root.path().join("arena"))).await?;
    let games = MatchGames::new(HostPolicy::default())?;
    games.host().activate(manifest("fixture"), &bytes)?;
    games
        .host()
        .activate(manifest("spinner").with_setting("mode", "spin"), &bytes)?;
    let template = MatchTemplate {
        map: "duel".into(),
        map_id: None,
        revision: 1,
        snapshot: None,
    };
    let played = server.create_match(template.clone()).await?.id;
    let spinning = server.create_match(template).await?.id;
    games.attach(played, 1, "fixture")?;
    games.attach(spinning, 2, "spinner")?;
    let driver = games.spawn(server.commands());

    server.place_player(offline_uuid("Alpha"), played)?;
    let mut alpha = Bot::connect(server.local_addr(), BotOptions::named("Alpha")).await?;
    alpha
        .wait_for(system("welcome Alpha from build first"), WAIT)
        .await?;

    // The sibling exhausted its fuel on its first tick. This match goes on:
    // its round timer still reaches the bot.
    assert_eq!(
        games.status(spinning),
        Some(MatchStatus::Ended(EndReason::FuelExhausted {
            callback: "tick"
        }))
    );
    games.start_round(played);
    alpha.wait_for(system("timer 1 fired"), WAIT).await?;
    assert_eq!(games.status(played), Some(MatchStatus::Running));
    let joins = games.with(played, |game| {
        game.scores().get(&("joins".into(), alpha.uuid())).copied()
    });
    assert_eq!(joins, Some(Some(1)));

    driver.abort();
    games.detach(played);
    games.detach(spinning);
    drop(Arc::clone(&games));
    server.shutdown().await?;
    Ok(())
}
