//! The quests that come with Atoll, as the players of a network meet them on
//! the evening of the installation and on the next day. Two play on Java and
//! one on Bedrock, beside two hundred quests and a thousand other players.

use std::{collections::BTreeMap, time::Instant};

use atoll_control::settlement::{
    Pins,
    ledger::{self, Account, Owner},
    records,
};
use atoll_kraken::Kraken;
use atoll_store::Storage;
use atoll_testkit::{
    InteractionChange,
    bedrock::{Bot as Phone, BotOptions as PhoneOptions},
};
use atoll_wire::{
    figures::FigurePacket,
    menus::{ClickMode, WindowPacket, WindowStack},
};
use tokio::sync::broadcast::{Receiver, error::RecvError};

use super::{
    quest::{Exchange, Town, forget, install, open_course, publish_course, win},
    quest_lobby::button,
    *,
};

const BLOCK: &str = "parts/quests";
const TOKENS: u64 = 5;
const QUESTS: usize = 200;

const GREETED: &str = "Daily greeting is done. Collect your reward with /quests.";
const COLLECT: &str = "Click to collect your reward";
const ACCEPT: &str = "Click to accept";

/// A place on one page of the list.
type Row = (i32, i32, i16);

/// Open the list and wait until one of its rows reads like this.
async fn quests(bot: &mut Bot, name: &str, line: &str) -> Result<Row> {
    forget(bot);
    bot.command("/quests").await?;
    row(bot, name, line).await
}

async fn row(bot: &mut Bot, name: &str, line: &str) -> Result<Row> {
    let reads = |slot: &Option<WindowStack>| {
        slot.as_ref().is_some_and(|stack| {
            stack.name.as_deref() == Some(name) && stack.lines.iter().any(|shown| shown == line)
        })
    };
    timeout(WAIT, async {
        loop {
            if let BotEvent::Window(WindowPacket::Content {
                window,
                state,
                slots,
                ..
            }) = bot.events().recv().await?
                && let Some(slot) = slots.iter().position(reads)
            {
                return anyhow::Ok((window, state, i16::try_from(slot)?));
            }
        }
    })
    .await
    .with_context(|| format!("waiting for {name:?} with {line:?} in the list"))?
}

async fn press(bot: &Bot, (window, state, slot): Row) -> Result<()> {
    bot.click_window(window, state, slot, 0, ClickMode::Pickup)
        .await?;
    Ok(())
}

async fn accept(bot: &mut Bot, name: &str, line: &str) -> Result<()> {
    let new = quests(bot, name, ACCEPT).await?;
    press(bot, new).await?;
    let (window, ..) = row(bot, name, line).await?;
    bot.close_window(window).await?;
    Ok(())
}

async fn hears(bot: &mut Bot, line: &str) -> Result<()> {
    until(bot, |seen| told(seen, line))
        .await
        .with_context(|| format!("waiting for {line:?}"))?;
    Ok(())
}

/// The first event that shows this, also when it is long past.
async fn find<T>(
    wire: &mut Receiver<BotEvent>,
    what: &str,
    found: impl Fn(&BotEvent) -> Option<T>,
) -> Result<T> {
    timeout(WAIT, async {
        loop {
            match wire.recv().await {
                Ok(event) => {
                    if let Some(found) = found(&event) {
                        return Ok(found);
                    }
                }
                Err(RecvError::Closed) => anyhow::bail!("the connection ended"),
                Err(RecvError::Lagged(_)) => {}
            }
        }
    })
    .await
    .with_context(|| format!("waiting for {what}"))?
}

fn keeper(event: &BotEvent) -> Option<i32> {
    match event {
        BotEvent::Figure(FigurePacket::Data { entity, data })
            if data.name.as_deref() == Some("Keeper") =>
        {
            Some(*entity)
        }
        _ => None,
    }
}

/// Only a text that can be clicked has a box, and there is one text.
fn mill(event: &BotEvent) -> Option<i32> {
    match event {
        BotEvent::Interaction(InteractionChange::Spawned(entity, _)) => Some(*entity),
        _ => None,
    }
}

/// The daily quest from the list to its reward.
async fn greet(bot: &mut Bot) -> Result<()> {
    let keeper = find(bot.events(), "the keeper", keeper).await?;
    let own = "Daily greeting";
    accept(bot, own, "Talk to somebody: 0 of 1").await?;
    bot.look(0., 0.).await?;
    bot.interact(keeper).await?;
    hears(bot, GREETED).await?;
    let ready = quests(bot, own, COLLECT).await?;
    press(bot, ready).await?;
    hears(bot, "Reward collected: Daily greeting").await?;
    Ok(())
}

/// The same on a phone, where the list is a form and the character answers
/// with one too.
async fn greet_with_a_phone(address: SocketAddr) -> Result<()> {
    let options = PhoneOptions {
        connect_timeout: WAIT,
        ..PhoneOptions::named("Pocket")
    };
    let mut phone = Phone::connect(address, options).await?;
    let named = |seen: &atoll_testkit::bedrock::State| {
        let mut entities = seen.entities.iter();
        entities.find_map(|(id, entity)| entity.name.contains("Keeper").then_some(*id))
    };
    phone
        .wait_until(
            |seen| seen.commands.contains_key("quests") && named(seen).is_some(),
            WAIT,
        )
        .await
        .context("waiting for the command and the keeper on the phone")?;
    let keeper = named(&phone.state()).context("the keeper is gone")?;
    phone.command("/quests").await?;
    let new = button(&phone, "Daily greeting").await?;
    phone.answer_form(new, Some(&json!(0))).await?;
    let accepted = button(&phone, "Talk to somebody: 0 of 1").await?;
    phone.answer_form(accepted, None).await?;
    phone.look(0., 0.).await?;
    phone.interact(keeper).await?;
    let hears = async |line: &str| {
        phone
            .wait_until(
                |seen| seen.chat.iter().any(|told| told.contains(line)),
                WAIT,
            )
            .await
            .with_context(|| format!("waiting for {line:?} on the phone"))
    };
    hears(GREETED).await?;
    phone.command("/quests").await?;
    let ready = button(&phone, COLLECT).await?;
    phone.answer_form(ready, Some(&json!(0))).await?;
    hears("Reward collected: Daily greeting").await?;
    phone.disconnect().await?;
    Ok(())
}

/// A character and a floating text in the lobby without any action, three
/// quests about them, and so many others that the list is long.
async fn publish(staff: &Client, lobby: &Value, [x, y, z]: [f64; 3]) -> Result<String> {
    let text = |line: &str| json!({"translations": {}, "packaged": line});
    let locales = json!({"network_default": "en", "required": []});
    let place = |position: [f64; 3]| json!([{"place": {"kind": "template", "template": lobby}, "position": position, "yaw": 180}]);
    let quest = |title: &str, often: &str, steps: Value| {
        json!({"title": title, "text": "An evening in town.", "picture": "compass",
            "often": often, "steps": steps})
    };
    let prize = |_: &[Value]| json!({"grants": [{"kind": "currency", "currency": "town:tokens", "amount": TOKENS}]});
    let keeper = |_: &[Value]| {
        json!({"locales": locales, "name": text("Keeper"), "placements": place([x, y, z + 2.]),
            "dialogue": [{"id": "hello", "text": text("Good evening.")}]})
    };
    // The middle of its one line is at eye level.
    let mill = |_: &[Value]| {
        json!({"locales": locales, "lines": [text("The old mill")],
            "placements": place([x + 2., y + 1.5, z + 2.])})
    };
    let first = |ids: &[Value]| {
        let steps =
            json!([{"kind": "play", "goal": 1}, {"kind": "talk", "who": ids[1], "goal": 1}]);
        let mut first = quest("First round", "once", steps);
        first["reward"] = ids[0].clone();
        first
    };
    let daily = |ids: &[Value]| {
        let steps = json!([{"kind": "talk", "who": ids[1], "goal": 1}]);
        let mut daily = quest("Daily greeting", "day", steps);
        daily["reward"] = ids[0].clone();
        daily
    };
    let next = |ids: &[Value]| {
        let steps = json!([{"kind": "visit", "place": ids[2], "goal": 1}]);
        let mut next = quest("Old mill", "once", steps);
        next["after"] = ids[3].clone();
        next
    };
    let mut entries: Vec<(&str, &str, Payload<'_>)> = vec![
        ("town:prize", "atoll.reward", &prize),
        ("town:keeper", "atoll.npc", &keeper),
        ("town:mill", "atoll.hologram", &mill),
        ("town:first", "reef.quest", &first),
        ("town:daily", "reef.quest", &daily),
        ("town:next", "reef.quest", &next),
    ];
    let others: Vec<_> = (3..QUESTS)
        .map(|i| {
            let steps = json!([{"kind": "play", "goal": 5}, {"kind": "win", "goal": 2}]);
            let payload = quest(&format!("Quest {i:03}"), "once", steps);
            (format!("town:other_{i:03}"), move |_: &[Value]| {
                payload.clone()
            })
        })
        .collect();
    entries.extend(others.iter().map(|(key, payload)| {
        let payload: Payload<'_> = payload;
        (key.as_str(), "reef.quest", payload)
    }));
    Ok(publish_entries(staff, &entries).await?.0)
}

/// Give a stopped network the records of a thousand players, three quests
/// each, some of them finished.
fn crowd(data: &Path, network: NetworkId, release: &str) -> Result<()> {
    const PROGRESS: &str = "reef.quest_progress";
    let folder = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(BLOCK);
    let part = atoll_part::check(&folder).map_err(|_| anyhow::anyhow!("check the block"))?;
    let mut provided = part.manifest.provide.iter().map(|(_, item)| item);
    let item = provided.find(|item| item.id == PROGRESS);
    let item = item.context("the block keeps no records")?;
    let definition = &part.documents.definitions[PROGRESS];
    let state = records::State::new(network, &part.manifest.id, item, definition)?;
    let store = Store::open(data)?;
    let release = release.parse()?;
    let manifest = Kraken::new(store.clone(), network).release(release)?;
    let quests: BTreeMap<_, _> = manifest
        .content
        .iter()
        .filter(|(_, row)| row.schema == "reef.quest")
        .map(|(id, row)| {
            let pins = Pins {
                release,
                root: row.reference(),
                family: "reef.quest".into(),
            };
            (*id, pins)
        })
        .collect();
    ensure!(quests.len() == QUESTS, "{} quests", quests.len());
    store.write(|tx| {
        for i in 0..1000 {
            let player = PlayerRef::generate();
            let phase = ["finished", "running", "running"][i % 3];
            for (id, pins) in quests.iter().cycle().skip(i % QUESTS).take(3) {
                let row = state.get(tx, &json!({"player": player, "quest": id}))?;
                let value = json!({"phase": phase, "step": 0, "count": 0});
                state.change(tx, &row, Some(value), Some(pins), Timestamp::now())?;
            }
        }
        Ok(())
    })?;
    Ok(())
}

/// How long the list takes from the command to its rows, the middle one of
/// five tries.
async fn opens_in(bot: &mut Bot) -> Result<Duration> {
    let mut times = Vec::new();
    for _ in 0..5 {
        let start = Instant::now();
        // Among the first rows, because a window shows 45 of them.
        let (window, ..) = quests(bot, "Quest 003", ACCEPT).await?;
        times.push(start.elapsed());
        bot.close_window(window).await?;
    }
    times.sort();
    Ok(times[2])
}

fn player(name: &str) -> BotOptions {
    BotOptions {
        connect_timeout: WAIT,
        ..collector(name)
    }
}

#[tokio::test]
async fn three_players_finish_quests_today_and_find_the_daily_one_again_tomorrow() -> Result<()> {
    let guests = atoll_game_host::testing::fixtures(Path::new(env!("CARGO_TARGET_TMPDIR")))
        .map_err(anyhow::Error::msg)?;
    let home = tempfile::tempdir()?;
    let dir = tempfile::tempdir()?;
    let data = dir.path();
    let ports = 24_700..24_720;
    let password = bootstrap(data, true).await?;
    let (network, ready, fixture) = game_network(data, home.path(), ports.clone(), &guests).await?;
    let staff = ready
        .studio(&password)
        .await?
        .with_scope(Scope::Network(ready.network_id));
    for schemas in ["install_packs", "install_interactions", "install_gameplay"] {
        change(&staff, &format!("kraken.schema.{schemas}"), json!({})).await?;
    }
    publish_course(&staff).await?;
    install(&staff, BLOCK).await?;
    let probe = Bot::connect(ready.public, player("Probe")).await?;
    let start = probe.position();
    probe.disconnect().await?;
    let templates = json!({"network_id": ready.network_id});
    let templates = staff
        .read::<Vec<Value>>("template.list", &templates)
        .await?
        .output;
    let lobby = &template_named(&templates, "lobby")?["id"];
    let release = publish(&staff, lobby, start).await?;
    let lobby = ready.serving_release(&staff, &release).await?;
    open_course(&ready, &staff, &release).await?;
    let address = super::bedrock::enable(&staff).await?;
    greet_with_a_phone(address).await?;

    let town = Town {
        ready: &ready,
        staff: &staff,
        lobby,
    };
    let mut anna = Bot::connect(ready.public, player("Anna")).await?;
    let mut ben = Bot::connect(ready.public, player("Ben")).await?;
    anna.wait_for(|event| keeper(event).is_some(), WAIT).await?;
    town.home(2).await?;
    greet(&mut ben).await?;

    let own = "First round";
    accept(&mut anna, own, "Play rounds: 0 of 1").await?;
    let mut wire = [anna.events().resubscribe(), anna.events().resubscribe()];
    anna.command("/play course").await?;
    hears(&mut anna, "go when ready").await?;
    // A round counts once the network has heard of its start.
    town.wait_for("the start of the round", |_, queue| {
        queue["matches"][0]["phase"] == "running"
    })
    .await?;
    win(&mut anna, "First round: step 1 of 2 is done.").await?;
    town.home(2).await?;
    let [keepers, mills] = &mut wire;
    let keeper = find(keepers, "the keeper after the round", keeper).await?;
    let mill = find(mills, "the mill after the round", mill).await?;
    anna.look(0., 0.).await?;
    anna.interact(keeper).await?;
    hears(
        &mut anna,
        "First round is done. Collect your reward with /quests.",
    )
    .await?;

    // The answer to this click gets lost, so the node asks again.
    let exchange = Exchange::of(data, &town.lobby).await?;
    let collect = quests(&mut anna, own, COLLECT).await?;
    exchange.sent().await?;
    let click = async || press(&anna, collect).await;
    let click = exchange.hold(ready.node_pid, click).await?;
    hears(&mut anna, "Reward collected: First round").await?;
    exchange.repeat(click).await?;
    // The quest that opens afterwards is there now.
    accept(&mut anna, "Old mill", "Find the place: 0 of 1").await?;
    anna.look(-45., 0.).await?;
    anna.interact(mill).await?;
    hears(&mut anna, "Old mill is done. Well played!").await?;

    let evening = opens_in(&mut ben).await?;
    let mut players = Vec::new();
    for (name, days) in [("Anna", 1), ("Ben", 2), (".Pocket", 1)] {
        let named = json!({"name": name});
        let found = staff.read::<PlayerRef>("player.lookup", &named).await?;
        players.push((name, found.output, days * TOKENS));
    }
    let numbers = staff
        .read::<Value>("reef.quest_overview", &json!({}))
        .await?
        .output;
    let mut finished = numbers["quests"].as_array().context("no numbers")?.iter();
    ensure!(finished.all(|row| row["following"] == 0), "{numbers}");
    anna.disconnect().await?;
    ben.disconnect().await?;
    network.shutdown().await?;
    drop(fixture);

    // The next day, in a network that has become busy.
    crowd(data, ready.network_id, &release)?;
    let tomorrow = ["--days-ahead", "1"];
    let (network, ready, _fixture) =
        game_network_with(data, home.path(), ports, &guests, &tomorrow).await?;
    let mut ben = Bot::connect(ready.public, player("Ben")).await?;
    greet(&mut ben).await?;
    let busy = opens_in(&mut ben).await?;
    println!("The list of {QUESTS} quests opens in {evening:?}, and beside a crowd in {busy:?}");
    ensure!(busy < Duration::from_secs(5), "{busy:?}");
    ben.disconnect().await?;
    network.shutdown().await?;

    let store = Store::open(data)?;
    for (name, player, tokens) in players {
        let account = Account {
            owner: Owner::Player(player.to_string()),
            currency: "town:tokens".into(),
        };
        let paid = store.read(|tx| ledger::balance(tx, ready.network_id, &account))?;
        ensure!(paid.amount == tokens, "{name} got {}", paid.amount);
    }
    Ok(())
}
