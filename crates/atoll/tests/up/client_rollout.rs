//! A release with a pack reaches players whose client needs time for the
//! pack and for the next world, as a Minecraft client does.

use std::sync::{Arc, Mutex, PoisonError};

use atoll_testkit::PackStore;
use atoll_types::ReleaseId;
use tokio::{sync::broadcast::error::RecvError, task::JoinHandle};

use super::*;

/// Download and reload of a pack, and the loading screen of a world.
const PACK: Duration = Duration::from_secs(5);
const WORLD: Duration = Duration::from_secs(6);
/// How long the players must stay after the last old lobby has stopped.
const AFTER: Duration = Duration::from_secs(10);

/// What one player's client went through, drained from the socket task so a
/// long wait cannot overflow its event queue.
struct Player {
    bot: Bot,
    seen: Arc<Mutex<Vec<(Duration, BotEvent)>>>,
    reader: JoinHandle<()>,
}

impl Player {
    async fn join(ready: &Ready, name: &str, store: &PackStore, started: Instant) -> Result<Self> {
        let options = BotOptions {
            connect_timeout: WAIT,
            pack_delay: PACK,
            load_delay: WORLD,
            pack_store: Some(store.clone()),
            ..collector(name)
        };
        let mut bot = Bot::connect(ready.public, options)
            .await
            .with_context(|| format!("{name} joins"))?;
        let rest = bot.events().resubscribe();
        let mut events = std::mem::replace(bot.events(), rest);
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = seen.clone();
        let name = name.to_owned();
        let reader = tokio::spawn(async move {
            loop {
                match events.recv().await {
                    Ok(
                        event @ (BotEvent::PackPush { .. }
                        | BotEvent::PackPop { .. }
                        | BotEvent::PackDownload { .. }
                        | BotEvent::Reconfigured { .. }
                        | BotEvent::Disconnect { .. }),
                    ) => {
                        let at = started.elapsed();
                        println!("{at:?} {name} {event:?}");
                        log.lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .push((at, event));
                    }
                    Err(RecvError::Closed) => return,
                    _ => {}
                }
            }
        });
        Ok(Self { bot, seen, reader })
    }

    fn count(&self, wanted: impl Fn(&BotEvent) -> bool) -> usize {
        self.seen
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .filter(|(_, event)| wanted(event))
            .count()
    }

    fn connected(&self) -> Result<()> {
        ensure!(
            self.count(|event| matches!(event, BotEvent::Disconnect { .. })) == 0,
            "a player lost the connection during the rollout"
        );
        Ok(())
    }

    async fn leave(self) -> Result<()> {
        self.bot.disconnect().await?;
        self.reader.await?;
        Ok(())
    }
}

/// Wait until this many players have a confirmed seat and nobody is moving.
pub(super) async fn seated(ready: &Ready, staff: &Client, players: u64) -> Result<Vec<Value>> {
    let input = json!({"network_id": ready.network_id});
    let started = Instant::now();
    loop {
        let snapshot = staff
            .read::<Value>("reservation.inspect", &input)
            .await?
            .output;
        if snapshot["occupied"] == players && snapshot["held"] == 0 {
            return Ok(snapshot["reservations"]
                .as_array()
                .context("missing seat list")?
                .clone());
        }
        ensure!(started.elapsed() < WAIT, "seats: {snapshot}");
        sleep(Duration::from_millis(1000)).await;
    }
}

/// Two ready lobbies on one network, with room for a replacement.
struct Lobbies {
    network: Network,
    ready: Ready,
    staff: Client,
    started: Instant,
    /// Instances and generations from before the release.
    old: Vec<(Value, Value)>,
    _data: tempfile::TempDir,
}

fn lifetime(row: &Value) -> (Value, Value) {
    (row["id"].clone(), row["generation"].clone())
}

impl Lobbies {
    async fn start(ports: std::ops::Range<u16>) -> Result<Self> {
        let data = tempfile::tempdir()?;
        let password = bootstrap(data.path(), true).await?;
        // Two lobbies and the replacement of one of them run side by side.
        let range = free_ports(ports)?;
        let (network, ready) =
            Network::start_with_args(data.path(), true, &["--game-ports", &range]).await?;
        let staff = ready
            .studio(&password)
            .await?
            .with_scope(Scope::Network(ready.network_id));
        ready.scale(&staff, 2).await?;
        let started = Instant::now();
        let old = loop {
            let rows = ready.instances(&staff).await?;
            if rows.len() == 2 && rows.iter().all(|row| row["phase"] == "ready") {
                break rows.iter().map(lifetime).collect();
            }
            ensure!(started.elapsed() < WAIT, "second lobby: {rows:?}");
            sleep(Duration::from_millis(1000)).await;
        };
        Ok(Self {
            network,
            ready,
            staff,
            started,
            old,
            _data: data,
        })
    }

    async fn join(&self, name: &str, store: &PackStore) -> Result<Player> {
        Player::join(&self.ready, name, store, self.started).await
    }

    /// Publish a release with a pack and wait until the last old lobby has
    /// stopped and some time has passed. Every player must stay connected,
    /// move once and end on the release with its pack. Also returns the
    /// lifetime that was replaced first.
    async fn release(&self, players: &[&Player]) -> Result<(String, (Value, Value))> {
        let (ready, staff) = (&self.ready, &self.staff);
        let release = publish_font(staff).await?;
        println!("{:?} published {release}", self.started.elapsed());
        let deadline = Instant::now() + Duration::from_secs(240);
        let mut last = Value::Null;
        let mut leaving = None;
        loop {
            let rows = ready.instances(staff).await?;
            let state: Vec<_> = rows
                .iter()
                .map(|row| {
                    json!([
                        row["id"],
                        row["generation"],
                        row["phase"],
                        row["retiring"],
                        row["runtime"]["connections"],
                        row["runtime"]["release"].is_string(),
                    ])
                })
                .collect();
            let state = Value::from(state);
            if state != last {
                println!("{:?} {state}", self.started.elapsed());
                last = state.clone();
            }
            // The lobbies are replaced one after the other.
            if leaving.is_none() {
                leaving = rows
                    .iter()
                    .find(|row| {
                        self.old.contains(&lifetime(row))
                            && (row["retiring"] == true
                                || ["draining", "saving", "stopped"]
                                    .iter()
                                    .any(|phase| row["phase"] == *phase))
                    })
                    .map(lifetime);
            }
            for player in players {
                player.connected()?;
            }
            let stopped = self.old.iter().all(|old| {
                !rows
                    .iter()
                    .any(|row| lifetime(row) == *old && row["phase"] != "stopped")
            });
            if stopped {
                break;
            }
            if Instant::now() > deadline {
                let group = staff
                    .read::<Value>("group.get", &ready.group())
                    .await?
                    .output;
                anyhow::bail!("old lobbies remain: {state}, {group}");
            }
            sleep(Duration::from_millis(1000)).await;
        }
        println!("{:?} the last old lobby stopped", self.started.elapsed());
        ready.serving_release(staff, &release).await?;
        sleep(AFTER).await;

        let seats = seated(ready, staff, players.len() as u64).await?;
        let rows = ready.instances(staff).await?;
        for seat in &seats {
            let target = &seat["target"];
            ensure!(
                rows.iter().any(|row| row["id"] == target["replica"]
                    && row["generation"] == target["generation"]
                    && row["runtime"]["release"] == release.as_str()),
                "a player is not on the release: {target}, {rows:?}"
            );
        }
        let offers = self.offers(&release).await?;
        ensure!(
            offers.len() == players.len() && offers.iter().all(|row| row["outcome"] == "Loaded"),
            "{offers:?}"
        );
        for player in players {
            player.connected()?;
            ensure!(player.count(|e| matches!(e, BotEvent::PackDownload { .. })) == 1);
            ensure!(player.count(|e| matches!(e, BotEvent::PackPop { .. })) == 0);
            let moves = player.count(|e| matches!(e, BotEvent::Reconfigured { .. }));
            ensure!(moves == 1, "{moves} moves instead of one");
            player.bot.chat("still here").await?;
        }
        Ok((release, leaving.context("no old lobby was seen leaving")?))
    }

    /// What the proxy recorded about pushes of this release.
    async fn offers(&self, release: &str) -> Result<Vec<Value>> {
        let selection = json!({"release": release.parse::<ReleaseId>()?});
        let reports = self
            .staff
            .read::<Value>("pack.sessions", &selection)
            .await?
            .output;
        Ok(reports["rows"].as_array().context("pack reports")?.clone())
    }
}

/// The other old lobby is empty, so it is the emptiest place to leave to.
#[tokio::test]
async fn a_slow_client_skips_an_empty_lobby_that_is_replaced_next() -> Result<()> {
    let lobbies = Lobbies::start(21_650..21_690).await?;
    let player = lobbies.join("Solo", &PackStore::default()).await?;
    let seats = seated(&lobbies.ready, &lobbies.staff, 1).await?;
    let target = &seats[0]["target"];
    let joined = (target["replica"].clone(), target["generation"].clone());
    let (_, first) = lobbies.release(&[&player]).await?;
    // On the lobby that is replaced last there is nothing to skip.
    ensure!(
        joined == first,
        "Solo joined {joined:?}, but {first:?} was replaced first"
    );
    player.leave().await?;
    lobbies.network.shutdown().await
}

#[tokio::test]
async fn slow_clients_on_both_lobbies_move_once_and_stay_through_a_pack_rollout() -> Result<()> {
    let lobbies = Lobbies::start(21_610..21_650).await?;
    let (ready, staff) = (&lobbies.ready, &lobbies.staff);
    let stores = [PackStore::default(), PackStore::default()];
    let first = lobbies.join("Alpha", &stores[0]).await?;
    seated(ready, staff, 1).await?;
    let second = lobbies.join("Beta", &stores[1]).await?;
    let seats = seated(ready, staff, 2).await?;
    // The scenario needs one player on each lobby that is replaced.
    ensure!(
        seats[0]["target"]["replica"] != seats[1]["target"]["replica"],
        "{seats:?}"
    );
    let (release, _) = lobbies.release(&[&first, &second]).await?;

    // A player who comes back has the pack already. The proxy's records
    // still tell the two pushes apart, by connection.
    first.leave().await?;
    left(ready, staff).await?;
    let back = lobbies.join("Alpha", &stores[0]).await?;
    seated(ready, staff, 2).await?;
    ensure!(back.count(|e| matches!(e, BotEvent::PackPush { .. })) == 1);
    ensure!(
        back.count(|e| matches!(e, BotEvent::PackDownload { .. })) == 0,
        "the same pack was downloaded again"
    );
    let offers = lobbies.offers(&release).await?;
    ensure!(
        offers.len() == 3
            && offers
                .iter()
                .all(|row| row["outcome"] == "Loaded" && row["push"] == offers[0]["push"]),
        "{offers:?}"
    );
    let sessions: std::collections::BTreeSet<_> =
        offers.iter().map(|row| row["session"].as_str()).collect();
    ensure!(sessions.len() == 3, "{offers:?}");
    back.leave().await?;
    second.leave().await?;
    lobbies.network.shutdown().await
}

/// The player who left keeps a seat for a short time to reconnect.
async fn left(ready: &Ready, staff: &Client) -> Result<()> {
    let input = json!({"network_id": ready.network_id});
    let started = Instant::now();
    loop {
        let snapshot = staff
            .read::<Value>("reservation.inspect", &input)
            .await?
            .output;
        if snapshot["occupied"] == 1 {
            return Ok(());
        }
        ensure!(started.elapsed() < WAIT, "seats: {snapshot}");
        sleep(Duration::from_millis(500)).await;
    }
}
