//! Beacon Quests. The host checks every read and commits each delivery once per recipe and record.

use std::collections::{BTreeMap, BTreeSet};

use atoll_game_sdk::service::{
    CallerKind, Change, Delivery, Effect, Event, Guest, Payment, Proposal, Publication, Snapshot,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// Entry point for the quest recipes, the list of players and the two
/// operations of the staff.
pub struct Quests;

#[cfg(target_arch = "wasm32")]
atoll_game_sdk::service::export!(Quests);

#[derive(Deserialize)]
struct Quest {
    title: String,
    steps: Vec<Step>,
    reward: String,
}

#[derive(Deserialize)]
struct Step {
    id: String,
    condition: String,
    map: String,
    place: Option<String>,
}

#[derive(Deserialize)]
struct Progress {
    step: String,
    status: Status,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Status {
    Active,
    Abandoned,
    Completed,
}

fn read<T: serde::de::DeserializeOwned>(s: &str) -> Result<T, String> {
    serde_json::from_str(s).map_err(|_| "Check the quest, event and progress data".into())
}

fn output(value: Value) -> Proposal {
    Proposal {
        output: value.to_string(),
        changes: vec![],
        effects: vec![],
    }
}

fn save(state: &Snapshot, step: &Step, status: Status, message: &str) -> Proposal {
    Proposal {
        output: "null".into(),
        changes: vec![Change {
            handle: state.handle.clone(),
            expected: state.version,
            value: Some(json!({"step": step.id, "status": status}).to_string()),
        }],
        effects: vec![Effect::Notify(message.into())],
    }
}

fn confirmed(event: &Event) -> bool {
    let Some(proof) = &event.proof else {
        return false;
    };
    if event.kind != "atoll.round.confirmed"
        || proof.kind != "atoll.round.result"
        || proof.version != 1
    {
        return false;
    }
    let Ok(data) = read::<Value>(&proof.body) else {
        return false;
    };
    ["game", "instance", "release"]
        .into_iter()
        .all(|key| data[key].as_str().is_some_and(|s| !s.is_empty()))
        && data["match"].as_u64().is_some()
        && ["generation", "round"]
            .into_iter()
            .all(|key| data[key].as_u64().is_some_and(|n| n > 0))
}

fn pin<'a>(input: &'a Delivery, kind: &str, id: &str) -> Result<&'a str, String> {
    input
        .definitions
        .iter()
        .find(|d| d.kind == kind && d.id == id && d.schema == 1)
        .map(|d| d.value.as_str())
        .ok_or_else(|| format!("Pin {kind} with schema version 1"))
}

/// One quest in the list of the player who opened it. An empty look leaves
/// the quest out.
fn overview(input: &Delivery) -> Result<Proposal, String> {
    let [state] = input.state.as_slice() else {
        return Err("Select one quest".into());
    };
    let entry = state.entry.as_deref().ok_or("Select one quest")?;
    let quest: Quest = read(pin(input, "trail.quest", entry)?)?;
    let steps = quest.steps.len();
    let (look, done) = match state.value.as_deref().map(read::<Progress>).transpose()? {
        None => ("open", 0),
        Some(progress) => match progress.status {
            Status::Completed => ("done", steps),
            Status::Abandoned => ("", 0),
            Status::Active => {
                let done = quest
                    .steps
                    .iter()
                    .position(|step| step.id == progress.step)
                    .ok_or("Find the player's step in the quest")?;
                (if done + 1 == steps { "ready" } else { "active" }, done)
            }
        },
    };
    Ok(output(
        json!({"look":look,"name":quest.title,"done":done,"of":steps}),
    ))
}

const PAGE_LIMIT: usize = 128;

fn participation(input: &Delivery) -> Result<Proposal, String> {
    let args: Value = read(&input.arguments)?;
    let quest = args["quest"]
        .as_str()
        .filter(|id| !id.is_empty())
        .ok_or("Select a quest")?;
    if input.state.len() > PAGE_LIMIT {
        return Err("Supply one page of quest progress".into());
    }
    let mut by_step = BTreeMap::<String, (usize, usize)>::new();
    let mut completed = 0;
    for state in &input.state {
        if state.entry.as_deref() != Some(quest) || read::<Value>(&state.key)?["quest"] != quest {
            return Err("Supply progress for the selected quest only".into());
        }
        let Some(value) = &state.value else { continue };
        let progress: Progress = read(value)?;
        match progress.status {
            Status::Completed => completed += 1,
            Status::Active => by_step.entry(progress.step).or_default().0 += 1,
            Status::Abandoned => by_step.entry(progress.step).or_default().1 += 1,
        }
    }
    let active: usize = by_step.values().map(|(waiting, _)| waiting).sum();
    let steps: Vec<_> = by_step.into_iter()
        .map(|(step, (waiting, abandoned))| json!({"step":step,"waiting":waiting,"abandoned":abandoned}))
        .collect();
    Ok(output(json!({
        "active":active, "completed":completed, "steps":steps, "next_cursor":input.next_cursor,
    })))
}

/// Staff let one player start over. A finished quest stays, because the host
/// pays its reward only once.
fn reset(input: &Delivery) -> Result<Proposal, String> {
    let [state] = input.state.as_slice() else {
        return Err("Select one player's quest".into());
    };
    let progress = state.value.as_deref().map(read::<Progress>).transpose()?;
    let started = progress.is_some_and(|p| !matches!(p.status, Status::Completed));
    let mut proposal = output(json!({"reset":started}));
    if started {
        proposal.changes.push(Change {
            handle: state.handle.clone(),
            expected: state.version,
            value: None,
        });
        proposal.effects.push(Effect::Notify("trail.reset".into()));
    }
    Ok(proposal)
}

impl Guest for Quests {
    fn handle(input: Delivery) -> Result<Proposal, String> {
        for s in &input.state {
            if s.read != "progress" || s.kind != "trail.progress" || s.schema != 1 {
                return Err("Supply quest progress version 1".into());
            }
        }
        match input.function.as_str() {
            "participation" => return participation(&input),
            "overview" => return overview(&input),
            "reset" => return reset(&input),
            _ => {}
        }
        let [state] = input.state.as_slice() else {
            return Err("Select one enrolment".into());
        };
        let enrolment = state
            .enrolment
            .as_ref()
            .filter(|s| !s.is_empty())
            .ok_or("Supply the enrolment handle")?;
        let entry = state.entry.as_deref().ok_or("Select the enrolled quest")?;
        let event = &input.trigger;
        let key: Value = read(&state.key)?;
        if event.version != 1
            || event.subject.is_empty()
            || key["player"] != event.subject
            || key["quest"] != entry
        {
            return Err("Supply progress for this player and quest".into());
        }

        let quest: Quest = read(pin(&input, "trail.quest", entry)?)?;
        let (last, wins) = quest.steps.split_last().ok_or("Add quest steps")?;
        let mut ids = BTreeSet::new();
        if last.condition != "return"
            || wins.is_empty()
            || wins.iter().any(|s| s.condition != "win")
            || quest.steps.iter().any(|s| !ids.insert(&s.id))
        {
            return Err("Use distinct steps with one or more wins and a final return".into());
        }
        pin(&input, "atoll.reward", &quest.reward)?;
        let place = last.place.as_deref().ok_or("Choose a return place")?;
        if read::<Value>(pin(&input, "trail.place", place)?)?["map"] != last.map {
            return Err("Choose a return place on the final map".into());
        }

        let body: Value = read(&event.body)?;
        let interaction = event.kind == "atoll.interaction.accepted"
            && matches!(input.caller.kind, CallerKind::Player)
            && input.caller.id == event.subject
            && body["entry"] == entry;
        let progress = state.value.as_deref().map(read::<Progress>).transpose()?;
        let current = progress
            .as_ref()
            .filter(|p| matches!(p.status, Status::Active))
            .and_then(|p| quest.steps.iter().position(|s| s.id == p.step));
        Ok(match (input.function.as_str(), current) {
            ("accept", None) if interaction && progress.is_none() => {
                save(state, &wins[0], Status::Active, "trail.accepted")
            }
            ("abandon", Some(i)) if interaction => {
                save(state, &quest.steps[i], Status::Abandoned, "trail.abandoned")
            }
            ("qualify", _) => {
                let won = confirmed(event)
                    && body["outcome"] == "win"
                    && current
                        .and_then(|i| wins.get(i))
                        .is_some_and(|s| body["map"] == s.map);
                output(json!({"eligible":won}))
            }
            ("advance", Some(i))
                if i < wins.len()
                    && confirmed(event)
                    && read::<Value>(&input.arguments)?["eligible"] == true =>
            {
                save(state, &quest.steps[i + 1], Status::Active, "trail.advanced")
            }
            ("turn_in", Some(i))
                if interaction
                    && i == wins.len()
                    && body["map"] == last.map
                    && body["place"] == place =>
            {
                let mut proposal = save(state, last, Status::Completed, "trail.completed");
                proposal.effects.push(Effect::Pay(Payment {
                    enrolment: enrolment.clone(),
                    reward: quest.reward,
                    slot: "completion".into(),
                }));
                proposal.effects.push(Effect::Publish(Publication {
                    kind: "trail.completed".into(),
                    version: 1,
                    body: json!({"outcome":"completed"}).to_string(),
                }));
                proposal
            }
            ("accept" | "abandon" | "advance" | "turn_in", _) => output(Value::Null),
            _ => return Err("Choose a quest function".into()),
        })
    }
}

#[cfg(test)]
mod tests;
