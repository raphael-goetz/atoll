//! Quests. A quest is a row of steps, and each step asks for one thing a
//! number of times. The host decides which version of a quest counts for a
//! player, when it starts over and that every reward is paid once. This
//! service only says what an event changes.

use atoll_game_sdk::service::{
    Change, Delivery, Effect, Event, Guest, Payment, Proposal, Snapshot,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

/// Entry point of the recipes, the list and the three operations of the staff.
pub struct Quests;

#[cfg(target_arch = "wasm32")]
atoll_game_sdk::service::export!(Quests);

const QUEST: &str = "reef.quest";
/// Quests that a player can follow at the same time.
const MOST: u64 = 10;

type Answer<T = Proposal> = Result<T, String>;

#[derive(Deserialize)]
struct Quest {
    title: String,
    text: String,
    picture: String,
    item: Option<String>,
    steps: Vec<Step>,
    often: Often,
    after: Option<String>,
    reward: Option<String>,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Often {
    Once,
    Day,
    Week,
}

#[derive(Deserialize)]
struct Step {
    goal: u64,
    /// What players read in this step instead of the text of the quest.
    text: Option<String>,
    #[serde(flatten)]
    task: Task,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Task {
    Play {
        game: Option<String>,
        map: Option<String>,
    },
    Win {
        game: Option<String>,
        map: Option<String>,
    },
    Talk {
        who: String,
    },
    Visit {
        place: String,
    },
}

/// How far one player is. After the last step `step` is the number of steps.
#[derive(Deserialize, Serialize)]
struct Progress {
    phase: Phase,
    step: usize,
    count: u64,
}

#[derive(Clone, Copy, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Phase {
    Running,
    /// Every step is done and the reward is still there.
    Waiting,
    Finished,
}

/// How many players are at a quest. A quest for every day counts from its
/// start, because the host lets this record end with the day as well.
#[derive(Default, Deserialize, Serialize)]
struct Numbers {
    following: u64,
    finished: u64,
}

fn read<T: DeserializeOwned>(text: &str) -> Answer<T> {
    serde_json::from_str(text).map_err(|_| "Check the quest, the event and the progress".into())
}

fn record<'a>(input: &'a Delivery, name: &str) -> Answer<&'a Snapshot> {
    let mut records = input.state.iter();
    records
        .find(|record| record.read == name && record.schema == 1)
        .ok_or_else(|| format!("Supply the record {name}"))
}

fn saved<T: DeserializeOwned>(record: &Snapshot) -> Answer<Option<T>> {
    record.value.as_deref().map(read).transpose()
}

fn entry(record: &Snapshot) -> Answer<&str> {
    record.entry.as_deref().ok_or("Name the quest".into())
}

/// A fact about the player. A quest that opens after no other has none.
fn fact(input: &Delivery, name: &str) -> Answer<Value> {
    let fact = input.facts.iter().find(|fact| fact.name == name);
    read(&fact.ok_or_else(|| format!("Supply the fact {name}"))?.value)
}

impl Quest {
    fn get(input: &Delivery, id: &str) -> Answer<Self> {
        let mut pinned = input.definitions.iter();
        let quest = pinned.find(|own| own.kind == QUEST && own.id == id && own.schema == 1);
        read(
            &quest
                .ok_or("Supply the quest that the player accepted")?
                .value,
        )
    }

    /// The quest that has to be finished first, while it is not.
    fn closed(&self, input: &Delivery) -> Answer<Option<Self>> {
        match &self.after {
            Some(before) if fact(input, "before")? != true => Self::get(input, before).map(Some),
            _ => Ok(None),
        }
    }

    /// What the sentences for players can name, always with every value.
    fn answer(&self, step: usize) -> Proposal {
        answer(json!({
            "result": null, "title": self.title,
            "step": step, "steps": self.steps.len(), "most": MOST,
        }))
    }

    /// Say one sentence. It takes its values from the output.
    fn say(&self, message: &str, step: usize) -> Proposal {
        let mut proposal = self.answer(step);
        proposal.effects.push(Effect::Notify(message.into()));
        proposal
    }
}

impl Task {
    /// Whether this event is one of the things that the step asks for.
    fn counts(&self, event: &Event) -> Answer<bool> {
        let body: Value = read(&event.body)?;
        let round = event.kind == "atoll.round.confirmed" && event.version == 1;
        let click = event.kind == "atoll.figure.clicked" && event.version == 1;
        let fits = |name: &str, wanted: &Option<String>| {
            wanted.as_ref().is_none_or(|id| body[name] == id.as_str())
        };
        Ok(match self {
            Self::Play { game, map } => {
                round && body["outcome"] != "aborted" && fits("game", game) && fits("map", map)
            }
            Self::Win { game, map } => {
                round && body["outcome"] == "win" && fits("game", game) && fits("map", map)
            }
            Self::Talk { who: figure } | Self::Visit { place: figure } => {
                click && body["figure"] == figure.as_str()
            }
        })
    }

    fn look(&self) -> &'static str {
        match self {
            Self::Play { .. } => "play",
            Self::Win { .. } => "win",
            Self::Talk { .. } => "talk",
            Self::Visit { .. } => "visit",
        }
    }
}

fn answer(output: Value) -> Proposal {
    Proposal {
        output: output.to_string(),
        changes: vec![],
        effects: vec![],
    }
}

impl Progress {
    fn save(&self, record: &Snapshot, proposal: &mut Proposal) {
        change(record, Some(json!(self)), proposal);
    }
}

fn change(record: &Snapshot, value: Option<Value>, proposal: &mut Proposal) {
    proposal.changes.push(Change {
        handle: record.handle.clone(),
        expected: record.version,
        value: value.map(|value| value.to_string()),
    });
}

fn count(input: &Delivery, proposal: &mut Proposal, edit: impl FnOnce(&mut Numbers)) -> Answer<()> {
    let record = record(input, "numbers")?;
    let mut numbers = saved(record)?.unwrap_or_default();
    edit(&mut numbers);
    change(record, Some(json!(numbers)), proposal);
    Ok(())
}

fn accept(input: &Delivery) -> Answer {
    let record = record(input, "progress")?;
    let quest = Quest::get(input, entry(record)?)?;
    if record.value.is_some() {
        return Ok(quest.answer(0));
    }
    if let Some(before) = quest.closed(input)? {
        return Ok(before.say("reef.quest.closed", 0));
    }
    if fact(input, "runs")?.as_u64().unwrap_or_default() >= MOST {
        return Ok(quest.say("reef.quest.many", 0));
    }
    let mut proposal = quest.say("reef.quest.accepted", 1);
    let start = Progress {
        phase: Phase::Running,
        step: 0,
        count: 0,
    };
    start.save(record, &mut proposal);
    count(input, &mut proposal, |numbers| numbers.following += 1)?;
    Ok(proposal)
}

fn advance(input: &Delivery) -> Answer {
    let record = record(input, "progress")?;
    let quest = Quest::get(input, entry(record)?)?;
    let progress: Option<Progress> = saved(record)?;
    let Some(mut progress) = progress.filter(|own| own.phase == Phase::Running) else {
        return Ok(quest.answer(0));
    };
    let step = quest.steps.get(progress.step);
    let step = step.ok_or("Find the step of the player in the quest")?;
    if !step.task.counts(&input.trigger)? {
        return Ok(quest.answer(progress.step + 1));
    }
    progress.count += 1;
    if progress.count < step.goal {
        // The list shows it. A sentence for every round would be too much.
        let mut proposal = quest.answer(progress.step + 1);
        progress.save(record, &mut proposal);
        return Ok(proposal);
    }
    progress.count = 0;
    progress.step += 1;
    let done = progress.step == quest.steps.len();
    let message = match (done, &quest.reward) {
        (false, _) => "reef.quest.step",
        (true, Some(_)) => {
            progress.phase = Phase::Waiting;
            "reef.quest.ready"
        }
        (true, None) => {
            progress.phase = Phase::Finished;
            "reef.quest.finished"
        }
    };
    let mut proposal = quest.say(message, progress.step);
    progress.save(record, &mut proposal);
    if done {
        count(input, &mut proposal, |numbers| {
            numbers.following = numbers.following.saturating_sub(1);
            numbers.finished += 1;
        })?;
    }
    Ok(proposal)
}

fn collect(input: &Delivery) -> Answer {
    let record = record(input, "progress")?;
    let quest = Quest::get(input, entry(record)?)?;
    let progress: Option<Progress> = saved(record)?;
    let Some(mut progress) = progress.filter(|own| own.phase == Phase::Waiting) else {
        return Ok(quest.answer(0));
    };
    let mut proposal = quest.say("reef.quest.collected", progress.step);
    progress.phase = Phase::Finished;
    progress.save(record, &mut proposal);
    proposal.effects.push(Effect::Pay(Payment {
        enrolment: record.enrolment.clone().ok_or("Supply the enrolment")?,
        reward: quest.reward.ok_or("Name the reward of this quest")?,
        slot: "/reward".into(),
    }));
    Ok(proposal)
}

/// One quest as this player sees it. An empty look leaves it out.
fn row(input: &Delivery) -> Answer {
    let record = record(input, "progress")?;
    let quest = Quest::get(input, entry(record)?)?;
    let progress: Option<Progress> = saved(record)?;
    let again = match quest.often {
        Often::Once => "",
        Often::Day => "_day",
        Often::Week => "_week",
    };
    let step = progress
        .as_ref()
        .filter(|own| own.phase == Phase::Running)
        .and_then(|own| quest.steps.get(own.step));
    let look = match (&progress, step) {
        (None, _) if quest.closed(input)?.is_some() => String::new(),
        (None, _) => format!("open{again}"),
        (Some(_), Some(step)) if quest.steps.len() > 1 => format!("{}_step", step.task.look()),
        (Some(_), Some(step)) => step.task.look().into(),
        (Some(own), None) if own.phase == Phase::Waiting => "ready".into(),
        (Some(_), None) => format!("finished{again}"),
    };
    let steps = quest.steps.len();
    let at = progress.as_ref().map_or(0, |own| own.step);
    Ok(answer(json!({
        "look": look,
        "name": quest.title,
        "picture": quest.item.unwrap_or_else(|| format!("minecraft:{}", quest.picture)),
        "about": step.and_then(|step| step.text.as_ref()).unwrap_or(&quest.text),
        "done": step.and(progress.as_ref()).map_or(0, |own| own.count),
        "of": step.map_or(0, |step| step.goal),
        "step": (at + 1).min(steps),
        "steps": steps,
    })))
}

fn numbers(input: &Delivery) -> Answer {
    let quests = input.state.iter().map(|record| {
        let numbers: Numbers = saved(record)?.unwrap_or_default();
        Ok(json!({
            "quest": entry(record)?, "following": numbers.following, "finished": numbers.finished,
        }))
    });
    let quests = quests.collect::<Answer<Vec<_>>>()?;
    Ok(answer(
        json!({"quests": quests, "next_cursor": input.next_cursor}),
    ))
}

fn of_player(input: &Delivery) -> Answer {
    let mut quests = Vec::new();
    for record in &input.state {
        let Some(progress) = saved::<Progress>(record)? else {
            continue;
        };
        let (state, step) = match progress.phase {
            Phase::Running => ("Under way", progress.step + 1),
            Phase::Waiting => ("Can collect the reward", progress.step),
            Phase::Finished => ("Finished", progress.step),
        };
        quests.push(json!({
            "quest": entry(record)?, "state": state, "step": step, "count": progress.count,
        }));
    }
    Ok(answer(
        json!({"quests": quests, "next_cursor": input.next_cursor}),
    ))
}

/// Staff let one player start over. The host pays a reward only once, even
/// when the player goes through the quest again.
fn reset(input: &Delivery) -> Answer {
    let record = record(input, "progress")?;
    let title = Quest::get(input, entry(record)?)?.title;
    let Some(progress) = saved::<Progress>(record)? else {
        return Ok(answer(json!({"reset": false, "title": title})));
    };
    let mut proposal = answer(json!({"reset": true, "title": title}));
    let message = Effect::Notify("reef.quest.reset".into());
    proposal.effects.push(message);
    change(record, None, &mut proposal);
    count(input, &mut proposal, |numbers| {
        let own = match progress.phase {
            Phase::Running => &mut numbers.following,
            Phase::Waiting | Phase::Finished => &mut numbers.finished,
        };
        *own = own.saturating_sub(1);
    })?;
    Ok(proposal)
}

impl Guest for Quests {
    fn handle(input: Delivery) -> Result<Proposal, String> {
        match input.function.as_str() {
            "accept" => accept(&input),
            "advance" => advance(&input),
            "collect" => collect(&input),
            "row" => row(&input),
            "numbers" => numbers(&input),
            "of_player" => of_player(&input),
            "reset" => reset(&input),
            _ => Err("Choose a function of the quests".into()),
        }
    }
}

#[cfg(test)]
mod tests;
