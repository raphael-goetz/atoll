//! The rules without a host. A small table stands for what the host keeps:
//! the two records of one quest, the facts and the last sentence.

use atoll_game_sdk::service::{Caller, CallerKind, Definition, Fact};

use super::*;

struct Table {
    quest: Value,
    progress: (u64, Option<String>),
    numbers: (u64, Option<String>),
    runs: u64,
    before: Value,
}

struct Told {
    message: Option<String>,
    output: Value,
    paid: Vec<Payment>,
}

fn quest(steps: Value) -> Value {
    json!({
        "title": "First light", "text": "Light the tower.", "picture": "torch",
        "steps": steps, "often": "once", "reward": "tokens",
    })
}

impl Table {
    fn new(quest: Value) -> Self {
        Self {
            quest,
            progress: (0, None),
            numbers: (0, None),
            runs: 0,
            before: Value::Null,
        }
    }

    fn call(&mut self, function: &str, kind: &str, body: &Value) -> Told {
        let record = |read: &str, (version, value): &(u64, Option<String>)| Snapshot {
            handle: read.into(),
            read: read.into(),
            key: json!({"player":"mia","quest":"tower"}).to_string(),
            entry: Some("tower".into()),
            enrolment: Some("one enrolment".into()),
            kind: format!("reef.quest_{read}"),
            schema: 1,
            version: *version,
            value: value.clone(),
        };
        let pin = |id: &str, value: &Value| Definition {
            kind: QUEST.into(),
            id: id.into(),
            schema: 1,
            revision: "3".into(),
            digest: "fixture".into(),
            value: value.to_string(),
        };
        let fact = |name: &str, value: &Value| Fact {
            name: name.into(),
            value: value.to_string(),
        };
        let mut before = quest(json!([{"kind":"play","goal":1}]));
        before["title"] = json!("The way up");
        let answer = Quests::handle(Delivery {
            caller: Caller {
                kind: CallerKind::Player,
                id: "mia".into(),
            },
            accounts: vec![],
            facts: vec![
                fact("runs", &json!(self.runs)),
                fact("before", &self.before),
            ],
            function: function.into(),
            arguments: "{}".into(),
            next_cursor: None,
            trigger: Event {
                id: "event".into(),
                occurred_at: 1_800_000_000_000,
                kind: kind.into(),
                version: 1,
                subject: "mia".into(),
                source: "test".into(),
                proof: None,
                body: body.to_string(),
            },
            definitions: vec![pin("tower", &self.quest), pin("way-up", &before)],
            state: vec![
                record("progress", &self.progress),
                record("numbers", &self.numbers),
            ],
        })
        .unwrap();
        for change in &answer.changes {
            let record = match change.handle.as_str() {
                "progress" => &mut self.progress,
                _ => &mut self.numbers,
            };
            assert_eq!(change.expected, record.0, "{function}");
            *record = (record.0 + 1, change.value.clone());
        }
        let (mut message, mut paid) = (None, vec![]);
        for effect in answer.effects {
            match effect {
                Effect::Notify(id) => assert!(message.replace(id).is_none()),
                Effect::Pay(payment) => paid.push(payment),
                other => panic!("{other:?}"),
            }
        }
        Told {
            message,
            output: read(&answer.output).unwrap(),
            paid,
        }
    }

    fn word(&mut self, word: &str) -> Told {
        let body = json!({"action":word,"entry":"tower"});
        self.call(word, "atoll.interaction.accepted", &body)
    }

    fn round(&mut self, outcome: &str) -> Option<String> {
        let body = json!({"map":"hill","game":"capture","outcome":outcome});
        self.call("advance", "atoll.round.confirmed", &body).message
    }

    fn click(&mut self, figure: &str) -> Option<String> {
        let body = json!({"figure":figure});
        self.call("advance", "atoll.figure.clicked", &body).message
    }

    fn row(&mut self) -> Value {
        let told = self.call("row", "reef.quest_list", &json!({}));
        assert!(told.message.is_none());
        told.output
    }

    fn numbers(&self) -> (u64, u64) {
        let numbers: Numbers = read(self.numbers.1.as_ref().unwrap()).unwrap();
        (numbers.following, numbers.finished)
    }
}

fn says(message: Option<String>) -> String {
    message.unwrap_or_default().replace("reef.quest.", "")
}

#[test]
fn a_quest_goes_from_the_list_to_the_reward() {
    let mut table = Table::new(quest(json!([
        {"kind":"play","goal":2,"text":"Play two rounds."},
        {"kind":"talk","goal":1,"who":"keeper"},
    ])));
    let row = table.row();
    assert_eq!(
        (&row["look"], &row["name"], &row["picture"], &row["about"]),
        (
            &json!("open"),
            &json!("First light"),
            &json!("minecraft:torch"),
            &json!("Light the tower.")
        )
    );
    // Nothing counts before the player has accepted it.
    assert_eq!(says(table.round("win")), "");
    assert_eq!(table.progress.1, None);
    let accepted = table.word("accept");
    assert_eq!(says(accepted.message), "accepted");
    assert_eq!(accepted.output["title"], "First light");
    assert_eq!(table.numbers(), (1, 0));
    // A second click changes and says nothing.
    assert_eq!(says(table.word("accept").message), "");
    assert_eq!(table.numbers(), (1, 0));

    assert_eq!(says(table.round("aborted")), "");
    assert_eq!(says(table.click("keeper")), "", "that is the second step");
    assert_eq!(says(table.round("loss")), "", "one of two is no news");
    let row = table.row();
    assert_eq!(row["look"], "play_step");
    assert_eq!(row["about"], "Play two rounds.");
    assert_eq!((&row["done"], &row["of"]), (&json!(1), &json!(2)));
    assert_eq!((&row["step"], &row["steps"]), (&json!(1), &json!(2)));
    assert!(table.word("collect").paid.is_empty());
    assert_eq!(says(table.round("draw")), "step");
    assert_eq!(table.row()["about"], "Light the tower.");
    assert_eq!(says(table.click("stranger")), "");
    assert_eq!(says(table.click("keeper")), "ready");
    assert_eq!(table.numbers(), (0, 1));
    assert_eq!(table.row()["look"], "ready");
    assert_eq!(says(table.click("keeper")), "");

    let collected = table.word("collect");
    assert_eq!(says(collected.message), "collected");
    let [payment] = collected.paid.as_slice() else {
        panic!("one reward")
    };
    assert_eq!(
        (&*payment.enrolment, &*payment.reward, &*payment.slot),
        ("one enrolment", "tokens", "/reward")
    );
    assert_eq!(table.row()["look"], "finished");
    assert!(table.word("collect").paid.is_empty());
    assert_eq!(says(table.round("win")), "");
}

#[test]
fn a_step_can_ask_for_one_game_one_map_or_a_win() {
    let count = |step: Value, body: Value| {
        let mut table = Table::new(quest(json!([step])));
        table.word("accept");
        let told = table.call("advance", "atoll.round.confirmed", &body);
        says(told.message) == "ready"
    };
    let round = |outcome: &str| json!({"map":"hill","game":"capture","outcome":outcome});
    let step = |kind: &str, field: &str, id: &str| {
        let mut step = json!({"kind":kind,"goal":1});
        step[field] = json!(id);
        step
    };
    assert!(count(step("win", "game", "capture"), round("win")));
    assert!(!count(step("win", "game", "capture"), round("loss")));
    assert!(count(step("play", "game", "capture"), round("loss")));
    assert!(!count(step("play", "game", "parkour"), round("win")));
    assert!(count(step("play", "map", "hill"), round("draw")));
    assert!(!count(step("win", "map", "valley"), round("win")));
    // A round of a game without an entry names none.
    let unnamed = json!({"map":"hill","outcome":"win"});
    assert!(!count(step("play", "game", "capture"), unnamed.clone()));
    assert!(count(json!({"kind":"play","goal":1}), unnamed));
}

#[test]
fn a_quest_without_a_reward_is_done_at_once() {
    let mut own = quest(json!([{"kind":"visit","goal":2,"place":"sign"}]));
    own.as_object_mut().unwrap().remove("reward");
    own["often"] = json!("day");
    own["item"] = json!("own-lantern");
    let mut table = Table::new(own);
    let row = table.row();
    assert_eq!(
        (&row["look"], &row["picture"]),
        (&json!("open_day"), &json!("own-lantern"))
    );
    table.word("accept");
    assert_eq!(says(table.click("sign")), "");
    assert_eq!(table.row()["look"], "visit");
    assert_eq!(says(table.click("sign")), "finished");
    assert_eq!(table.row()["look"], "finished_day");
    assert!(table.word("collect").paid.is_empty());
}

#[test]
fn a_quest_that_opens_later_stays_out_of_the_list_until_then() {
    let mut own = quest(json!([{"kind":"play","goal":1}]));
    own["after"] = json!("way-up");
    let mut table = Table::new(own);
    table.before = json!(false);
    assert_eq!(table.row()["look"], "");
    let refused = table.word("accept");
    assert_eq!(says(refused.message), "closed");
    assert_eq!(refused.output["title"], "The way up");
    assert_eq!(table.progress.1, None);
    table.before = json!(true);
    assert_eq!(table.row()["look"], "open");
    assert_eq!(says(table.word("accept").message), "accepted");
    // It stays with the player when the other quest starts over.
    table.before = json!(false);
    assert_eq!(table.row()["look"], "play");
}

#[test]
fn a_player_follows_ten_quests_at_the_same_time() {
    let mut table = Table::new(quest(json!([{"kind":"play","goal":1}])));
    table.runs = 10;
    let refused = table.word("accept");
    assert_eq!(says(refused.message), "many");
    assert_eq!(refused.output["most"], 10);
    assert_eq!(table.progress.1, None);
    table.runs = 9;
    assert_eq!(says(table.word("accept").message), "accepted");
}

#[test]
fn staff_let_a_player_start_over_at_any_point() {
    let mut table = Table::new(quest(json!([{"kind":"play","goal":1}])));
    let nothing = table.call("reset", "operation", &json!({}));
    assert_eq!(nothing.output["reset"], false);
    assert!(nothing.message.is_none());
    table.word("accept");
    let reset = table.call("reset", "operation", &json!({}));
    assert_eq!(says(reset.message), "reset");
    assert_eq!(table.numbers(), (0, 0));
    table.word("accept");
    table.round("win");
    assert_eq!(table.numbers(), (0, 1));
    table.call("reset", "operation", &json!({}));
    assert_eq!(table.numbers(), (0, 0));
    assert_eq!(table.row()["look"], "open");
}

/// Everything that players can read, in every language.
#[test]
fn every_sentence_finds_its_values() {
    let list: Value = read(include_str!("../../lists/quests.json")).unwrap();
    let mut table = Table::new(quest(json!([{"kind":"play","goal":1}])));
    let row = table.row();
    let words = table.word("accept").output;
    let holes = |text: &str| -> Vec<String> {
        let parts = text.split('{').skip(1);
        parts
            .filter_map(|part| Some(part.split_once('}')?.0.to_owned()))
            .collect()
    };
    let texts = [
        include_str!("../../texts/en.json"),
        include_str!("../../texts/de.json"),
    ]
    .map(|text| read::<Value>(text).unwrap());
    let names =
        |text: &Value| -> Vec<String> { text.as_object().unwrap().keys().cloned().collect() };
    assert_eq!(names(&texts[0]), names(&texts[1]));
    for text in &texts {
        for (id, sentence) in text.as_object().unwrap() {
            let values = if id.starts_with("reef.list.") {
                &row
            } else {
                &words
            };
            for hole in holes(sentence.as_str().unwrap()) {
                assert!(!values[&hole].is_null(), "{id} needs {hole}");
            }
        }
        for look in list["looks"].as_array().unwrap() {
            for line in look["lines"].as_array().unwrap() {
                assert!(text[line.as_str().unwrap()].is_string(), "{line}");
            }
        }
    }
    let looks: Vec<_> = list["looks"].as_array().unwrap().iter().collect();
    let known = |look: &str| looks.iter().any(|own| own["id"] == look);
    for step in ["play", "win", "talk", "visit"] {
        assert!(known(step) && known(&format!("{step}_step")));
    }
    for again in ["", "_day", "_week"] {
        assert!(known(&format!("open{again}")) && known(&format!("finished{again}")));
    }
}
