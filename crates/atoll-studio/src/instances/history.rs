//! Show lifecycle chains while keeping every controller step and copy link.
use atoll_types::{InstanceId, NetworkId, Timestamp};
use atoll_ui::{
    Button, ButtonVariant, format_quantity,
    page::{Ago, CopyField},
};
use dioxus::prelude::*;

use super::{Lifetime, Replica, Transition, groups::ServerLink, summary::GroupRow};
use crate::{
    Route,
    control::Phase,
    staff::history::{day, label},
};

const RECENT: usize = 5;
/// From here on a pause was no restart, and a wait says nothing about a start.
const LONG: u64 = 300;

fn length(seconds: u64) -> String {
    let (count, one, many) = match seconds {
        0 => return "less than a second".into(),
        1..60 => (seconds, "second", "seconds"),
        60..3600 => (seconds / 60, "minute", "minutes"),
        3600..86_400 => (seconds / 3600, "hour", "hours"),
        _ => (seconds / 86_400, "day", "days"),
    };
    format_quantity(count as usize, one, many)
}

fn description(step: &Transition) -> &'static str {
    match step.phase {
        Phase::Pending => "was requested.",
        Phase::Assigned => "got a place on a machine.",
        Phase::Preparing => "started loading its files.",
        Phase::Starting => "started warming up.",
        Phase::Ready => "became ready for players.",
        Phase::Allocated => "started serving players.",
        Phase::Draining => "stopped accepting new players.",
        Phase::Saving => "started saving the world.",
        Phase::Stopped => "stopped.",
        Phase::Failed => "failed.",
    }
}

struct Event<'a> {
    copy: &'a Replica,
    steps: Vec<(&'a Replica, &'a Transition)>,
    last: &'a Transition,
    restart: bool,
}

impl Event<'_> {
    fn lifetime(&self) -> Lifetime {
        Lifetime {
            instance: self.copy.base.id,
            generation: self.last.generation,
        }
    }

    fn started(&self) -> bool {
        matches!(
            self.steps[0].1.phase,
            Phase::Pending | Phase::Assigned | Phase::Preparing | Phase::Starting
        ) && matches!(self.last.phase, Phase::Ready | Phase::Allocated)
    }

    /// Seconds between the stop and the return.
    fn off(&self) -> u64 {
        self.steps
            .iter()
            .find(|(_, step)| step.phase.terminal())
            .and_then(|(_, stop)| self.last.at.duration_since(stop.at))
            .map_or(0, |gap| gap.as_secs())
    }

    fn summary(&self, row: &GroupRow) -> String {
        let name = row.name(self.copy);
        let first = self.steps[0].1;
        let elapsed = self.last.at.duration_since(first.at).unwrap_or_default();
        let time = length(elapsed.as_secs());
        let long = elapsed.as_secs() >= LONG;
        if self.restart {
            let off = self.off();
            if off >= LONG {
                let action = if name == row.group.name {
                    "Was off".into()
                } else {
                    format!("{name} was off")
                };
                return format!("{action} for {}.", length(off));
            }
            let action = if name == row.group.name {
                "Restarted".into()
            } else {
                format!("{name} restarted")
            };
            // Players may have finished their round first. That is no measure
            // of how fast the server came back.
            return if long {
                format!("{action}.")
            } else {
                format!("{action} in {time}.")
            };
        }
        if self.started() && !long {
            return format!("{name} started, took {time}.");
        }
        if self.last.phase == Phase::Stopped && self.steps.len() > 1 {
            return format!("{name} stopped, took {time}.");
        }
        format!("{name} {}", description(self.last))
    }
}

fn chains(row: &GroupRow, copy: Option<InstanceId>) -> Vec<Event<'_>> {
    let mut result = Vec::new();
    for replica in row
        .replicas
        .iter()
        .filter(|r| copy.is_none_or(|id| r.base.id == id))
    {
        let mut rest = replica.transitions.as_slice();
        while let Some(first) = rest.first() {
            let end = match first.phase {
                Phase::Pending | Phase::Assigned | Phase::Preparing | Phase::Starting => {
                    Phase::Allocated
                }
                Phase::Draining | Phase::Saving => Phase::Stopped,
                other => other,
            };
            let mut last = first;
            let mut count = 1;
            for next in &rest[1..] {
                let failed = next.phase == Phase::Failed
                    && matches!(
                        last.phase,
                        Phase::Pending
                            | Phase::Assigned
                            | Phase::Preparing
                            | Phase::Starting
                            | Phase::Draining
                            | Phase::Saving
                    );
                if next.generation != first.generation
                    || next.node_id != first.node_id
                    || next.phase <= last.phase
                    || (next.phase > end && !failed)
                    || next.at < last.at
                    || (last.phase == Phase::Ready
                        && next
                            .at
                            .duration_since(last.at)
                            .is_some_and(|gap| gap.as_secs() > 5))
                {
                    break;
                }
                last = next;
                count += 1;
            }
            let (steps, remaining) = rest.split_at(count);
            result.push(Event {
                copy: replica,
                steps: steps.iter().map(|step| (replica, step)).collect(),
                last,
                restart: false,
            });
            rest = remaining;
        }
    }
    result.sort_by_key(|event| event.last.at);
    result
}

fn events(row: &GroupRow, copy: Option<InstanceId>) -> Vec<Event<'_>> {
    use std::collections::BTreeMap;
    let mut events = chains(row, copy);
    let stops: BTreeMap<_, _> = events
        .iter()
        .enumerate()
        .filter(|(_, e)| e.last.phase == Phase::Stopped)
        .map(|(i, e)| (e.lifetime(), i))
        .collect();
    let replacements: BTreeMap<_, _> = row
        .group
        .rollout
        .iter()
        .flat_map(|r| &r.slots)
        .filter_map(|slot| Some((slot.new?, slot.old)))
        .filter(|(new, old)| new != old)
        .collect();
    let single = copy.is_none()
        && matches!(
            row.group.policy,
            crate::control::Policy::Fixed { replicas: 1 }
        )
        && row.desired == 1
        && row.running() <= 1;
    for i in 0..events.len() {
        let start = &events[i];
        if start.steps.is_empty() || !start.started() {
            continue;
        }
        let new = start.lifetime();
        let previous = Lifetime {
            generation: new.generation.saturating_sub(1),
            ..new
        };
        // A rolling replacement can overlap the old lifetime. Without a recorded
        // pair, only join adjacent stops and starts of one fixed server or the
        // next generation of the very same copy. Never infer a scale change.
        let stop = if let Some(old) = replacements.get(&new) {
            stops.get(old).copied()
        } else if let Some(&j) = stops.get(&previous) {
            (events[j].last.at <= start.steps[0].1.at).then_some(j)
        } else {
            i.checked_sub(1).filter(|&j| {
                let prior = &events[j];
                single
                    && prior.last.phase == Phase::Stopped
                    && prior.steps.len() > 1
                    && start.steps[0]
                        .1
                        .at
                        .duration_since(prior.last.at)
                        .is_some_and(|gap| gap.as_secs() <= 60)
            })
        };
        let Some(j) = stop.filter(|&j| !events[j].steps.is_empty() && !events[j].restart) else {
            continue;
        };
        let old_steps = std::mem::take(&mut events[j].steps);
        let event = &mut events[i];
        event.restart = true;
        event.steps.extend(old_steps);
        event.steps.sort_by_key(|(_, step)| step.at);
        if let Some((_, last)) = event.steps.last() {
            event.last = last;
        }
    }
    // A round or a visit after the start is an ordinary day of that copy, not
    // an event of its own. Keep it inside the fold of the start.
    for i in 0..events.len() {
        let [(_, step)] = events[i].steps.as_slice() else {
            continue;
        };
        if events[i].restart || !matches!(step.phase, Phase::Ready | Phase::Allocated) {
            continue;
        }
        let own = (events[i].copy.base.id, step.generation);
        let begun = events.iter().position(|event| {
            event.steps.len() > 1
                && (event.restart || event.started())
                && event.steps.iter().any(|(replica, step)| {
                    (replica.base.id, step.generation) == own && !step.phase.terminal()
                })
        });
        if let Some(begun) = begun {
            let steps = std::mem::take(&mut events[i].steps);
            events[begun].steps.extend(steps);
            events[begun].steps.sort_by_key(|(_, step)| step.at);
        }
    }
    events.retain(|e| !e.steps.is_empty());
    events.reverse();
    events.sort_by_key(|event| std::cmp::Reverse(event.last.at));
    events
}

pub(super) fn clock(at: Timestamp) -> String {
    #[cfg(target_arch = "wasm32")]
    {
        let time = js_sys::Date::new(&js_sys::JsString::from(at.to_string()).into());
        format!(
            "{:02}:{:02}:{:02}",
            time.get_hours(),
            time.get_minutes(),
            time.get_seconds()
        )
    }
    #[cfg(not(target_arch = "wasm32"))]
    at.into_jiff().strftime("%H:%M:%S").to_string()
}

fn precise(at: Timestamp) -> Element {
    let text = clock(at);
    rsx! { time { datetime:at.to_string(), title:at.to_string(), "{text}" } }
}

fn recent(now: Timestamp, at: Timestamp) -> bool {
    now.duration_since(at)
        .is_none_or(|age| age.as_secs() < 86_400)
}

fn when(now: Timestamp, at: Timestamp) -> Element {
    if recent(now, at) {
        rsx! { Ago { at:at.to_string() } }
    } else {
        precise(at)
    }
}

#[component]
pub(super) fn History(
    network: NetworkId,
    row: GroupRow,
    copy: Option<InstanceId>,
    #[props(default)] expanded: bool,
) -> Element {
    let mut all = use_signal(|| expanded);
    let events = events(&row, copy);
    if events.is_empty() {
        return rsx! {};
    }
    let now = Timestamp::now();
    let mut days: Vec<(String, Vec<&Event<'_>>)> = Vec::new();
    for event in events
        .iter()
        .take(if all() { events.len() } else { RECENT })
    {
        let date = if recent(now, event.last.at) {
            String::new()
        } else {
            day(event.last.at)
        };
        if let Some((previous, group)) = days.last_mut()
            && previous == &date
        {
            group.push(event);
        } else {
            days.push((date, vec![event]));
        }
    }
    rsx! {
        section { class:"servers-events", aria_label:"Server history, newest first",
            h2 { "What happened" }
            for (date, group) in days {
                if !date.is_empty() { h3 { {label(&date,"")} } }
                ol { class:"servers-history",
                    for event in group {
                        li { key:"{event.copy.base.id}-{event.last.generation}-{event.last.phase:?}-{event.last.at}",
                            if event.steps.len() > 1 {
                                details {
                                    summary { "{event.summary(&row)}" {when(now,event.last.at)} }
                                    ol {
                                        for (replica,step) in &event.steps {
                                            li {
                                                if copy.is_none() && step.phase.terminal() {
                                                    ServerLink { label:format!("{} {}",row.name(replica),description(step)),
                                                        href:Route::instance(Some(network),row.group.id,replica.base.id,None,None,None).to_string() }
                                                } else {
                                                    "{row.name(replica)} {description(step)}"
                                                }
                                                {precise(step.at)}
                                            }
                                        }
                                    }
                                }
                            } else {
                                if copy.is_none() && event.last.phase.terminal() {
                                    ServerLink {
                                        label:event.summary(&row),
                                        href:Route::instance(Some(network),row.group.id,event.copy.base.id,None,None,None).to_string()
                                    }
                                } else {
                                    "{event.summary(&row)}"
                                }
                                {when(now,event.last.at)}
                            }
                            if event.last.phase == Phase::Failed && let Some(why) = super::failed::reason(&event.last.reason) {
                                p { "{why}" }
                            }
                        }
                    }
                }
            }
            if events.len() > RECENT {
                Button { label:if all() { "Show less" } else { "Show all" }, variant:ButtonVariant::Link,
                    id:"server-history-toggle", on_press:move |_| all.toggle() }
            }
        }
    }
}

/// Keep raw reasons, generation changes and machine IDs out of the timeline.
pub(super) fn diagnostics(row: &GroupRow, copy: Option<InstanceId>) -> Element {
    let events = events(row, copy);
    rsx! {
        if !events.is_empty() {
            h3 { "Lifecycle records" }
            for event in events {
                for (replica, step) in event.steps.iter().rev() {
                    div { class:"ui-stack",
                        p { "{row.name(replica)} {description(step)} " {precise(step.at)}
                            " · Generation {step.generation}. {step.reason.replace('_', \" \")}" }
                        CopyField { label:"Machine", value:step.node_id.to_string(), compact:true }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
#[cfg(not(target_arch = "wasm32"))]
mod tests {
    use super::*;
    use std::time::Duration;

    fn sequence(replica: &mut Replica, start: Timestamp, phases: &[Phase]) {
        replica.transitions = phases
            .iter()
            .enumerate()
            .map(|(i, &phase)| Transition {
                phase,
                at: start.checked_add(Duration::from_secs(i as u64)).unwrap(),
                generation: replica.generation,
                node_id: replica.node_id,
                reason: "step".into(),
            })
            .collect();
        replica.base.phase = *phases.last().unwrap();
    }

    #[test]
    fn restart_keeps_both_copies_and_all_the_steps_under_one_time() {
        let mut row = super::super::tests::row();
        let start = Timestamp::now();
        sequence(
            &mut row.replicas[0],
            start,
            &[Phase::Draining, Phase::Saving, Phase::Stopped],
        );
        sequence(
            &mut row.replicas[1],
            start.checked_add(Duration::from_secs(6)).unwrap(),
            &[
                Phase::Pending,
                Phase::Assigned,
                Phase::Preparing,
                Phase::Starting,
                Phase::Ready,
            ],
        );
        let old = row.replicas[0].base.id;
        let new = row.replicas[1].base.id;
        // A stop and an independent start on a multi-copy server are separate.
        assert_eq!(events(&row, None).len(), 2);
        row.group.rollout = Some(serde_json::from_value(serde_json::json!({
            "strategy":"surge", "status":"complete", "from":2,"to":3,
            "slots":[{"old":{"instance":old,"generation":2},"new":{"instance":new,"generation":2}}]
        })).unwrap());
        let list = events(&row, None);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].steps.len(), 8);
        assert_eq!(list[0].summary(&row), "Restarted in 10 seconds.");
        assert_eq!(events(&row, Some(old))[0].steps.len(), 3);
        assert_eq!(events(&row, Some(new))[0].steps.len(), 5);
        let network = NetworkId::generate();
        let html =
            dioxus::ssr::render_element(rsx! {History { network,row:row.clone(),copy:None }});
        assert_eq!(html.matches("<summary").count(), 1);
        assert!(html.contains(&old.to_string()) && html.contains("started saving the world"));
        // A rolling update can start serving before its predecessor leaves.
        sequence(
            &mut row.replicas[0],
            start.checked_add(Duration::from_secs(12)).unwrap(),
            &[Phase::Draining, Phase::Saving, Phase::Stopped],
        );
        let list = events(&row, None);
        assert_eq!(list[0].summary(&row), "Restarted in 8 seconds.");
        assert!(
            list[0]
                .steps
                .windows(2)
                .all(|pair| pair[0].1.at <= pair[1].1.at)
        );
    }

    #[test]
    fn a_night_without_the_computer_is_no_restart() {
        let mut row = super::super::tests::row();
        row.replicas.truncate(1);
        let start = Timestamp::now();
        let replica = &mut row.replicas[0];
        sequence(
            replica,
            start,
            &[Phase::Draining, Phase::Saving, Phase::Stopped],
        );
        let before = replica.transitions.clone();
        replica.generation += 1;
        sequence(
            replica,
            start.checked_add(Duration::from_secs(54_440)).unwrap(),
            &[Phase::Pending, Phase::Assigned, Phase::Ready],
        );
        let after = std::mem::replace(&mut replica.transitions, before);
        replica.transitions.extend(after.clone());
        let list = events(&row, None);
        assert_eq!(list.len(), 1);
        let line = list[0].summary(&row);
        assert!(
            line.to_lowercase().ends_with("was off for 15 hours."),
            "{line}"
        );
        // A start that waited for its computer all night was not slow.
        row.replicas[0].transitions = after;
        row.replicas[0].transitions[0].at = start;
        let line = events(&row, None)[0].summary(&row);
        assert!(line.ends_with(" became ready for players."), "{line}");
        assert_eq!(length(119), "1 minute");
        assert_eq!(length(172_800), "2 days");
    }

    #[test]
    fn only_a_prompt_successful_return_of_one_fixed_server_implies_a_restart() {
        let mut row = super::super::tests::row();
        row.desired = 1;
        row.group.policy = crate::control::Policy::Fixed { replicas: 1 };
        let start = Timestamp::now();
        sequence(
            &mut row.replicas[0],
            start,
            &[Phase::Draining, Phase::Saving, Phase::Stopped],
        );
        sequence(
            &mut row.replicas[1],
            start.checked_add(Duration::from_secs(8)).unwrap(),
            &[Phase::Pending, Phase::Assigned, Phase::Ready],
        );
        // The first visit after the return adds no line and no time.
        let returned = row.replicas[1].transitions.last().unwrap().clone();
        row.replicas[1].transitions.push(Transition {
            phase: Phase::Allocated,
            at: returned.at.checked_add(Duration::from_secs(90)).unwrap(),
            ..returned
        });
        let list = events(&row, None);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].summary(&row), "Restarted in 10 seconds.");
        assert_eq!(list[0].steps.len(), 7);
        sequence(
            &mut row.replicas[1],
            start.checked_add(Duration::from_secs(300)).unwrap(),
            &[Phase::Pending, Phase::Assigned, Phase::Ready],
        );
        let separate = events(&row, None);
        assert_eq!(separate.len(), 2);
        assert!(
            separate[1]
                .summary(&row)
                .contains("stopped, took 2 seconds.")
        );
        sequence(
            &mut row.replicas[1],
            start.checked_add(Duration::from_secs(8)).unwrap(),
            &[Phase::Pending, Phase::Assigned, Phase::Failed],
        );
        let failed = events(&row, None);
        assert_eq!(failed[0].last.phase, Phase::Failed);
        assert_eq!(failed[0].steps.len(), 3);
        assert!(!failed.iter().any(|e| e.restart));
    }

    #[test]
    fn one_start_groups_six_steps_but_later_rounds_and_restarts_stay_separate() {
        let mut row = super::super::tests::row();
        row.replicas.truncate(1);
        let replica = &mut row.replicas[0];
        let now = Timestamp::now();
        let phases = [
            Phase::Pending,
            Phase::Assigned,
            Phase::Preparing,
            Phase::Starting,
            Phase::Ready,
            Phase::Allocated,
            Phase::Ready,
            Phase::Allocated,
            Phase::Stopped,
            Phase::Pending,
            Phase::Assigned,
        ];
        replica.transitions = phases
            .into_iter()
            .enumerate()
            .map(|(i, phase)| Transition {
                phase,
                at: now
                    .checked_add(Duration::from_secs(i.saturating_sub(1) as u64))
                    .unwrap(),
                generation: if i < 9 { 1 } else { 2 },
                node_id: replica.node_id,
                reason: "step".into(),
            })
            .collect();
        let list = events(&row, None);
        assert_eq!(list.len(), 3);
        assert_eq!(list[0].steps.len(), 2);
        assert_eq!(list[1].last.phase, Phase::Stopped);
        // The two later rounds are inside the start, which keeps its time.
        assert_eq!(list[2].steps.len(), 8);
        assert_eq!(list[2].summary(&row), "Lobbies started, took 4 seconds.");
        let network = NetworkId::generate();
        let html = dioxus::ssr::render_element(rsx! { History { network, row, copy:None } });
        assert!(!html.contains("Today") && html.contains("What happened"));
        assert!(!html.contains("Technical details") && !html.contains("Generation"));
    }
}
