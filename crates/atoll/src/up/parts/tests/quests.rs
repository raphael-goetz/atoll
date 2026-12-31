//! The quest block as it comes with Atoll, from the installation to the next
//! day. Clicks take the way of a real one. The evidence of a round has tests
//! of its own.

use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};

use atoll_control::{
    ListRow, calendar,
    settlement::{Evidence, Pins, Trigger, interaction::FIGURE_CLICKED},
};
use atoll_kraken::{
    DraftEdit, Kraken,
    builtin::{HOLOGRAM, HOLOGRAM_VERSION, REWARD},
};
use atoll_part::Pace;
use atoll_types::{ContentId, ReleaseId, Timestamp};

use super::*;

const QUEST: &str = "reef.quest";
const PROGRESS: &str = "reef.quest_progress";
const DAY: Duration = Duration::from_secs(24 * 60 * 60);

/// A quest as Studio starts it, without a word of the author.
fn first() -> Value {
    json!({
        "title": "First round", "text": "Play one round of any game.", "picture": "compass",
        "steps": [{"kind": "play", "goal": 1}], "often": "once"
    })
}

fn with(mut quest: Value, fields: Value) -> Value {
    let own = quest.as_object_mut().unwrap();
    own.extend(fields.as_object().unwrap().clone());
    quest
}

struct Town {
    host: Host,
    cms: Kraken,
    network: NetworkId,
    release: ReleaseId,
    generation: u64,
}

impl Town {
    async fn open(store: &Store) -> anyhow::Result<Self> {
        let network = NetworkId::generate();
        let files = fixture::files("parts/quests");
        let (cms, generation) = fixture::install(store, network, &files).await?;
        Ok(Self {
            host: worker(store, network).0,
            release: fixture::publish(&cms, "Nothing yet", &[])?,
            cms,
            network,
            generation,
        })
    }

    fn write(
        &self,
        key: &str,
        kind: &str,
        version: u32,
        value: Value,
    ) -> anyhow::Result<ContentId> {
        let key = format!("town:{key}").parse()?;
        Ok(self.cms.create(key, kind, version, value)?.id)
    }

    fn reward(&self, tokens: u64) -> anyhow::Result<ContentId> {
        let grant = json!({"kind":"currency","currency":"town:tokens","amount":tokens});
        self.write("tokens", REWARD, 1, json!({"grants": [grant]}))
    }

    fn publish(&mut self, entries: &[ContentId]) -> anyhow::Result<()> {
        let pin = |id: &ContentId| -> anyhow::Result<_> {
            let entry = self.cms.get(*id, None)?.unwrap();
            Ok(DraftEdit::Pin(entry.reference()))
        };
        let edits = entries
            .iter()
            .map(pin)
            .collect::<anyhow::Result<Vec<_>>>()?;
        self.release = fixture::publish(&self.cms, "Quests", &edits)?;
        Ok(())
    }

    fn quests(&mut self, quests: &[(&str, Value)]) -> anyhow::Result<Vec<ContentId>> {
        let write = |(key, quest): &(&str, Value)| self.write(key, QUEST, 1, quest.clone());
        let ids = quests
            .iter()
            .map(write)
            .collect::<anyhow::Result<Vec<_>>>()?;
        self.publish(&ids)?;
        Ok(ids)
    }

    fn pins(&self, quest: ContentId) -> anyhow::Result<Pins> {
        let manifest = self.cms.release(self.release)?;
        Ok(Pins {
            release: self.release,
            root: manifest.content[&quest].reference(),
            family: QUEST.into(),
        })
    }

    fn interaction(&self, player: PlayerRef, pins: Pins, kind: &str, body: Value) -> Interaction {
        Interaction {
            network: self.network,
            event: Trigger {
                id: OperationId::generate().to_string(),
                kind: kind.into(),
                version: 1,
                source: ContentId::generate().to_string(),
                occurred_at: fixture::at(),
                body,
                proof: None,
            },
            player,
            recipient: PlayerId(uuid::Uuid::from_u128(1)),
            pins,
            check: Arc::new(|_| Ok(())),
        }
    }

    fn word(&self, player: PlayerRef, quest: ContentId, word: &str) -> anyhow::Result<Interaction> {
        let body = json!({"entry": quest, "action": word});
        let kind = "atoll.interaction.accepted";
        Ok(self.interaction(player, self.pins(quest)?, kind, body))
    }

    /// Click on a row and say what the player reads then.
    fn click(&self, player: PlayerRef, quest: ContentId, word: &str) -> anyhow::Result<String> {
        self.told(self.host.handle(&self.word(player, quest, word)?)?)
    }

    /// The English sentence of an answer, or nothing.
    fn told(&self, messages: Vec<String>) -> anyhow::Result<String> {
        let active = self.host.active()?;
        let mut told = String::new();
        for message in &messages {
            let (part, message) = message.split_once(':').unwrap();
            let words = effects::message(active.part(part).unwrap(), message)?;
            told.push_str(words.read("en"));
        }
        Ok(told)
    }

    /// Hand a round to every entry that the player has taken up, as the
    /// worker does.
    fn round(&self, player: PlayerRef, body: &Value) -> anyhow::Result<String> {
        let store = &self.host.store;
        let arena = InstanceId::generate();
        let mut messages = Vec::new();
        for pins in store.read(|tx| records::enrolments(tx, self.network, player))? {
            let request = DeliveryRequest {
                network: self.network,
                generation: self.generation,
                consumer: "reef.quest_round".into(),
                trigger: Trigger {
                    id: format!("round/{arena}/1"),
                    kind: "atoll.round.confirmed".into(),
                    version: 1,
                    source: arena.to_string(),
                    occurred_at: fixture::at(),
                    proof: Some(Evidence {
                        kind: "atoll.round.result".into(),
                        version: 1,
                        body: json!({
                            "game":"town.game","instance":arena,"release":pins.release,
                            "match":1,"generation":1,"round":1
                        }),
                    }),
                    body: body.clone(),
                },
                caller: Caller::Part("atoll.round".into()),
                subject: Some(player),
                pins: Some(pins),
                arguments: json!({}),
            };
            messages.extend(deliver(&self.host, &request)?.messages);
        }
        self.told(messages)
    }

    /// Click on a character or a floating text that the player's quests name.
    fn figure(&self, player: PlayerRef, figure: ContentId) -> anyhow::Result<String> {
        let store = &self.host.store;
        let mut messages = Vec::new();
        for pins in store.read(|tx| records::enrolments(tx, self.network, player))? {
            let click = self.interaction(player, pins, FIGURE_CLICKED, json!({"figure": figure}));
            messages.extend(self.host.handle(&click)?);
        }
        self.told(messages)
    }

    fn list(&self, player: PlayerRef, locale: &str) -> Vec<ListRow> {
        let reading = Reading {
            network: self.network,
            player,
            release: self.release,
            list: "reef.quest_list".into(),
            locale: locale.into(),
            at: fixture::at(),
        };
        let view = self.host.read(&reading).unwrap();
        assert!(!view.title.is_empty() && view.rows.is_empty() == view.note.is_some());
        view.rows
    }

    /// The last line of every row, by the name of its quest.
    fn ends(&self, player: PlayerRef) -> Vec<(String, String)> {
        let rows = self.list(player, "en").into_iter();
        rows.map(|row| (row.name, row.lines.last().unwrap().clone()))
            .collect()
    }

    fn tokens(&self, player: PlayerRef) -> anyhow::Result<u64> {
        let account = Account {
            owner: Owner::Player(player.to_string()),
            currency: "town:tokens".into(),
        };
        let balance = |tx: &_| ledger::balance(tx, self.network, &account);
        Ok(self.host.store.read(balance)?.amount)
    }

    fn later(&self, by: Duration) -> anyhow::Result<()> {
        let store = &self.host.store;
        Ok(store.write(|tx| calendar::look_ahead(tx, self.network, by))?)
    }

    /// What one of the operations of staff answers.
    fn ask(&self, name: &str, arguments: Value) -> anyhow::Result<Value> {
        let request = DeliveryRequest {
            network: self.network,
            generation: self.generation,
            consumer: name.into(),
            trigger: Trigger {
                id: OperationId::generate().to_string(),
                kind: name.into(),
                version: 1,
                source: "atoll.operations".into(),
                occurred_at: fixture::at(),
                body: json!({}),
                proof: None,
            },
            caller: Caller::Staff("owner".into()),
            subject: None,
            pins: None,
            arguments,
        };
        Ok(self.host.prepare(&request)?.output().clone())
    }
}

fn ends(rows: &[(&str, &str)]) -> Vec<(String, String)> {
    let rows = rows.iter();
    rows.map(|(name, line)| ((*name).to_owned(), (*line).to_owned()))
        .collect()
}

fn played() -> Value {
    json!({"outcome": "loss"})
}

#[tokio::test]
async fn a_new_quest_works_as_it_is_and_pays_once_though_the_answer_is_lost() -> anyhow::Result<()>
{
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let mut town = Town::open(&store).await?;
    let player = fixture::visitor(&store, town.network)?;
    assert!(town.list(player, "en").is_empty());
    let reward = town.reward(10)?;
    let second = json!({"title": "Second round", "picture": "bow"});
    let ids = town.quests(&[
        ("first", with(first(), json!({"reward": reward}))),
        ("second", with(first(), second)),
    ])?;
    // The second one opens after the first.
    let after = with(first(), json!({"title": "Second round", "after": ids[0]}));
    town.cms.update(ids[1], 1, 1, after)?;
    town.publish(&ids)?;
    let quest = ids[0];

    let row = town.list(player, "de-AT").remove(0);
    assert_eq!(row.picture, "minecraft:compass");
    assert_eq!(
        row.lines,
        ["Play one round of any game.", "Klicke zum Annehmen"]
    );
    assert_eq!(row.click.as_deref(), Some("accept"));
    let accepted = town.click(player, quest, "accept")?;
    assert_eq!(accepted, "Quest accepted: First round");
    assert_eq!(
        town.ends(player),
        ends(&[("First round", "Play rounds: 0 of 1")])
    );
    // Nobody hears anything when nothing has changed.
    assert_eq!(town.click(player, quest, "accept")?, "");
    assert_eq!(town.round(player, &json!({"outcome": "aborted"}))?, "");
    let numbers = |town: &Town| town.ask("reef.quest_overview", json!({}));
    assert_eq!(
        numbers(&town)?,
        json!({"next_cursor": null, "quests": [{"quest": quest, "following": 1, "finished": 0}]})
    );

    let ready = town.round(player, &played())?;
    assert_eq!(
        ready,
        "First round is done. Collect your reward with /quests."
    );
    assert_eq!(
        town.ends(player),
        ends(&[("First round", "Click to collect your reward")])
    );
    let collect = town.word(player, quest, "collect")?;
    let answer = town.host.handle(&collect)?;
    // The answer got lost and the server asks again.
    assert_eq!(town.host.handle(&collect)?, answer);
    assert_eq!(town.told(answer)?, "Reward collected: First round");
    assert_eq!(town.click(player, quest, "collect")?, "");
    assert_eq!(town.tokens(player)?, 10);
    assert_eq!(
        town.ends(player),
        ends(&[("Second round", "Click to accept"), ("First round", "Done")])
    );

    // Staff let them start over. They go through it again for nothing.
    let input = json!({"player": player, "quest": quest});
    let of_player = town.ask("reef.quests_of_player", json!({"player": player}))?;
    assert_eq!(of_player["quests"][0]["state"], "Finished");
    let auth = Authenticator::new(store.clone());
    let host = Arc::new(worker(&store, town.network).0);
    let auth = auth.with_part_service(host);
    let staff = staff(
        &auth,
        format!("network:{}", town.network),
        &["reef.quests.manage"],
    );
    let registry = atoll_auth::registry()?;
    let reset = "reef.quest_reset";
    let (_, approved, call) = plan(&registry, &staff, reset, &input).await?;
    let output = registry.dispatch(&approved, reset, call).await?;
    assert_eq!(output, json!({"reset": true, "title": "First round"}));
    town.click(player, quest, "accept")?;
    town.round(player, &played())?;
    let again = town.click(player, quest, "collect")?;
    assert_eq!(again, "Reward collected: First round");
    assert_eq!(town.tokens(player)?, 10);
    Ok(())
}

#[tokio::test]
async fn a_daily_quest_is_new_after_midnight_and_a_changed_one_ends_as_accepted()
-> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let mut town = Town::open(&store).await?;
    let player = fixture::visitor(&store, town.network)?;
    let reward = town.reward(5)?;
    let words = json!({"translations": {}, "packaged": "Old mill"});
    let mill = town.write(
        "mill",
        HOLOGRAM,
        HOLOGRAM_VERSION,
        json!({
            "locales": {"network_default": "en", "required": []}, "lines": [words],
            "placements": [{"place": {"kind": "map", "map": "hub"}, "position": [0, 64, 0]}]
        }),
    )?;
    let steps = json!([
        {"kind": "visit", "place": mill, "goal": 1, "text": "Walk to the old mill."},
        {"kind": "win", "goal": 2}
    ]);
    let daily = json!({
        "title": "Daily walk", "steps": steps, "often": "day", "reward": reward
    });
    let walk = town.quests(&[("walk", with(first(), daily.clone()))])?[0];
    // Everybody who is online hears of the new day, and in their language.
    let news = town.host.news(&[Pace::Day])?;
    assert_eq!(news.len(), 1);
    assert!(news[0].read("en").starts_with("A new day has begun"));
    assert!(news[0].read("de-DE").starts_with("Ein neuer Tag"));
    assert!(town.host.news(&[Pace::Week])?.is_empty());

    let play = |town: &Town| -> anyhow::Result<()> {
        assert_eq!(
            town.click(player, walk, "accept")?,
            "Quest accepted: Daily walk"
        );
        assert_eq!(town.figure(player, ContentId::generate())?, "");
        assert_eq!(
            town.figure(player, mill)?,
            "Daily walk: step 1 of 2 is done."
        );
        town.round(player, &json!({"outcome": "win"}))?;
        assert_eq!(town.round(player, &played())?, "");
        let row = town.list(player, "en").remove(0);
        let lines = [
            "Play one round of any game.",
            "Step 2 of 2",
            "Win rounds: 1 of 2",
        ];
        assert_eq!(row.lines, lines);
        town.round(player, &json!({"outcome": "win"}))?;
        Ok(())
    };
    play(&town)?;
    town.click(player, walk, "collect")?;
    assert_eq!(town.tokens(player)?, 5);
    assert_eq!(town.ends(player), ends(&[("Daily walk", "Done for today")]));
    assert_eq!(town.click(player, walk, "accept")?, "");

    town.later(DAY)?;
    assert_eq!(
        town.ends(player),
        ends(&[("Daily walk", "Click to accept")])
    );
    play(&town)?;
    // They have done it all and forget the reward until the day after.
    town.later(DAY * 2)?;
    assert_eq!(
        town.ends(player),
        ends(&[("Daily walk", "Click to collect your reward")])
    );
    town.click(player, walk, "collect")?;
    assert_eq!(town.tokens(player)?, 10);
    assert_eq!(
        town.ends(player),
        ends(&[("Daily walk", "Click to accept")])
    );

    // The owner asks for more. Whoever has begun finishes what they accepted.
    town.click(player, walk, "accept")?;
    let mut more = daily;
    more["steps"][1]["goal"] = json!(9);
    town.cms.update(walk, 1, 1, with(first(), more))?;
    town.publish(&[walk])?;
    // Whoever begins after that gets the new version, and both are counted.
    let late = fixture::visitor(&store, town.network)?;
    town.click(late, walk, "accept")?;
    town.figure(late, mill)?;
    let goal = |player| town.list(player, "en").remove(0).lines.remove(2);
    assert_eq!(goal(late), "Win rounds: 0 of 9");
    town.figure(player, mill)?;
    assert_eq!(goal(player), "Win rounds: 0 of 2");
    let numbers = town.ask("reef.quest_overview", json!({}))?;
    assert_eq!(numbers["quests"][0]["following"], 2);
    let retired = fixture::publish(&town.cms, "No quests", &[DraftEdit::Remove(walk)])?;
    for _ in 0..2 {
        town.round(player, &json!({"outcome": "win"}))?;
    }
    let collect = town.word(player, walk, "collect")?;
    town.release = retired;
    assert_eq!(
        town.ends(player),
        ends(&[("Daily walk", "Click to collect your reward")])
    );
    town.host.handle(&collect)?;
    assert_eq!(town.tokens(player)?, 15);
    Ok(())
}

/// Put players into the records without playing: a third of them has finished
/// a quest, the others are at it.
fn crowd(town: &Town, quests: &[ContentId], players: &[PlayerRef]) -> anyhow::Result<()> {
    let active = town.host.active()?;
    let (owner, item) = active.contribution(PROGRESS).unwrap();
    let definition = &owner.documents.definitions[PROGRESS];
    let state = records::State::new(town.network, &owner.manifest.id, item, definition)?;
    let pins = quests.iter().map(|id| Ok((*id, town.pins(*id)?)));
    let pins = pins.collect::<anyhow::Result<BTreeMap<_, _>>>()?;
    let store = &town.host.store;
    Ok(store.write(|tx| {
        for (i, player) in players.iter().enumerate() {
            let phase = ["finished", "running", "running"][i % 3];
            for quest in quests.iter().cycle().skip(i).take(3) {
                let key = json!({"player": player, "quest": quest});
                let row = state.get(tx, &key)?;
                let value = json!({"phase": phase, "step": 0, "count": 0});
                let pins = Some(&pins[quest]);
                state.change(tx, &row, Some(value), pins, Timestamp::now())?;
            }
        }
        Ok(())
    })?)
}

/// The middle one of five tries.
fn typical(mut run: impl FnMut()) -> Duration {
    let mut times = [(); 5].map(|()| {
        let start = Instant::now();
        run();
        start.elapsed()
    });
    times.sort();
    times[2]
}

#[tokio::test]
async fn two_hundred_quests_open_quickly_beside_a_thousand_players() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let mut town = Town::open(&store).await?;
    let quest = |i: usize| {
        let title = format!("Quest {i:03}");
        let steps = json!([{"kind": "play", "goal": 5}, {"kind": "win", "goal": 2}]);
        let often = match i {
            198 => "week",
            199 => "day",
            _ => "once",
        };
        let quest = json!({"title": title, "steps": steps, "often": often});
        with(first(), quest)
    };
    let keys: Vec<_> = (0..200).map(|i| format!("quest_{i:03}")).collect();
    let quests = keys.iter().enumerate();
    let quests: Vec<_> = quests.map(|(i, key)| (key.as_str(), quest(i))).collect();
    let ids = town.quests(&quests)?;
    let players: Vec<_> = (0..1000).map(|_| PlayerRef::generate()).collect();
    crowd(&town, &ids, &players)?;

    let stranger = PlayerRef::generate();
    // What ends today or this week is not behind two hundred others.
    let rows = town.list(stranger, "en");
    let names = [&rows[0].name, &rows[1].name, &rows[2].name];
    assert_eq!(names, ["Quest 199", "Quest 198", "Quest 000"]);
    let open = typical(|| assert_eq!(town.list(stranger, "en").len(), 200));
    let own = typical(|| assert_eq!(town.list(players[1], "en").len(), 200));
    // One round of a hundred players, who follow three quests each.
    let round: Vec<_> = players.iter().skip(1).step_by(3).take(100).collect();
    let start = Instant::now();
    for player in &round {
        town.round(**player, &played())?;
    }
    let played = start.elapsed();
    eprintln!("A list of 200 quests: {open:?} for a new player, {own:?} for one with three");
    eprintln!("A round of 100 players with three quests each: {played:?}");
    // Generous, because a shared machine builds beside this. The player waits
    // up to eight seconds and reads a sentence after that.
    assert!(open.max(own) < Duration::from_secs(4) && played < Duration::from_secs(60));
    Ok(())
}
