//! Beacon Quests. Decisions use only the delivery and pinned records.
//! Settlement, version checks and enrolment identity belong to the host.

use std::collections::{BTreeMap, BTreeSet};

use atoll_game_sdk::service::{
    Change, Delivery, Effect, Guest, Payment, Proposal, Publication, Snapshot,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// Entry point for the quest recipes and participation read.
pub struct Quests;

#[cfg(target_arch = "wasm32")]
atoll_game_sdk::service::export!(Quests);

#[derive(Deserialize)]
struct Quest {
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

fn participation(input: &Delivery) -> Result<Proposal, String> {
    let mut by_step = BTreeMap::<String, (usize, usize)>::new();
    let mut completed = 0;
    for state in &input.state {
        if let Some(value) = &state.value {
            let progress: Progress = read(value)?;
            match progress.status {
                Status::Completed => completed += 1,
                Status::Active => by_step.entry(progress.step).or_default().0 += 1,
                Status::Abandoned => by_step.entry(progress.step).or_default().1 += 1,
            }
        }
    }
    let steps: Vec<_> = by_step
        .iter()
        .map(|(id, (waiting, abandoned))| json!({"step":id, "waiting":waiting, "abandoned":abandoned}))
        .collect();
    let active: usize = by_step.values().map(|(waiting, _)| waiting).sum();
    Ok(output(
        json!({"active": active, "completed": completed, "steps": steps}),
    ))
}

impl Guest for Quests {
    fn handle(input: Delivery) -> Result<Proposal, String> {
        if input
            .state
            .iter()
            .any(|s| s.kind != "trail.progress" || s.schema != 1)
        {
            return Err("Supply quest progress version 1".into());
        }
        if input.function == "trail.participation" {
            return participation(&input);
        }
        let [state] = input.state.as_slice() else {
            return Err("Select one enrolment".into());
        };
        let trigger = &input.trigger;
        if trigger.subject.is_empty() || trigger.version != 1 {
            return Err("Supply the player and a supported event".into());
        }
        let entry = input
            .definitions
            .iter()
            .find(|d| d.kind == "trail.quest")
            .ok_or("Pin the quest")?;
        let quest: Quest = read(&entry.value)?;
        let Some((last, wins)) = quest.steps.split_last() else {
            return Err("Add quest steps".into());
        };
        let mut ids = BTreeSet::new();
        if last.condition != "return"
            || last.place.is_none()
            || wins.is_empty()
            || wins.iter().any(|s| s.condition != "win")
            || quest.steps.iter().any(|s| !ids.insert(&s.id))
        {
            return Err("Use distinct steps with one or more wins and a final return".into());
        }
        if !input
            .definitions
            .iter()
            .any(|d| d.kind == "atoll.reward" && d.id == quest.reward)
        {
            return Err("Pin the approved reward".into());
        }
        let place = input
            .definitions
            .iter()
            .find(|d| d.kind == "trail.place" && Some(&d.id) == last.place.as_ref())
            .ok_or("Pin the return place")?;
        if read::<Value>(&place.value)?["map"] != last.map {
            return Err("Choose a return place on the final map".into());
        }
        let body: Value = read(&trigger.body)?;
        let interaction = trigger.kind == "atoll.interaction.accepted" && body["quest"] == entry.id;
        let progress = state.value.as_deref().map(read::<Progress>).transpose()?;
        let current = progress
            .as_ref()
            .filter(|p| matches!(p.status, Status::Active))
            .and_then(|p| quest.steps.iter().position(|s| s.id == p.step));
        let confirmed = trigger.kind == "atoll.round.confirmed"
            && trigger
                .proof
                .as_ref()
                .is_some_and(|p| !p.instance.is_empty() && !p.release.is_empty());
        match input.function.as_str() {
            "accept"
                if interaction
                    && body["action"] == "accept"
                    && state.version == 0
                    && progress.is_none() =>
            {
                Ok(save(state, &wins[0], Status::Active, "trail.accepted"))
            }
            "abandon" if interaction && body["action"] == "abandon" => Ok(current.map_or_else(
                || output(Value::Null),
                |i| save(state, &quest.steps[i], Status::Abandoned, "trail.abandoned"),
            )),
            "qualify" => {
                let won = confirmed
                    && body["outcome"] == "win"
                    && current
                        .and_then(|i| wins.get(i))
                        .is_some_and(|s| body["map"] == s.map);
                Ok(output(json!({"eligible":won})))
            }
            "advance" if confirmed && read::<Value>(&input.arguments)?["eligible"] == true => {
                let next = current.and_then(|i| quest.steps.get(i + 1));
                Ok(next.map_or_else(
                    || output(Value::Null),
                    |s| save(state, s, Status::Active, "trail.advanced"),
                ))
            }
            "turn-in"
                if interaction
                    && body["action"] == "turn-in"
                    && current == Some(wins.len())
                    && body["map"] == last.map
                    && body["place"].as_str() == last.place.as_deref() =>
            {
                let mut proposal = save(state, last, Status::Completed, "trail.completed");
                proposal.effects.push(Effect::Pay(Payment {
                    reward: quest.reward,
                    slot: "completion".into(),
                }));
                proposal.effects.push(Effect::Publish(Publication {
                    kind: "trail.completed".into(),
                    version: 1,
                    body: json!({"outcome":"completed"}).to_string(),
                }));
                Ok(proposal)
            }
            "accept" | "abandon" | "advance" | "turn-in" => Ok(output(Value::Null)),
            _ => Err("Choose a quest function".into()),
        }
    }
}

#[cfg(test)]
mod tests;
