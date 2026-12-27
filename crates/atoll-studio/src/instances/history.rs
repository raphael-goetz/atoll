//! Group a single process start without combining retries, later rounds or
//! simultaneous starts on different machines.
use atoll_types::{InstanceId, NetworkId, Timestamp};
use atoll_ui::{Button, ButtonVariant, format_quantity, page::CopyField};
use dioxus::prelude::*;

use super::{Replica, Transition, groups::ServerLink, summary::GroupRow};
use crate::{
    Route,
    control::Phase,
    staff::history::{day, label},
};

const RECENT: usize = 5;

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
    steps: &'a [Transition],
    last: &'a Transition,
}

impl Event<'_> {
    fn summary(&self) -> String {
        let first = &self.steps[0];
        if matches!(first.phase, Phase::Pending | Phase::Assigned)
            && matches!(self.last.phase, Phase::Ready | Phase::Allocated)
            && let Some(duration) = self.last.at.duration_since(first.at)
        {
            let time = if duration.as_secs() == 0 {
                "less than a second".into()
            } else {
                format_quantity(duration.as_secs() as usize, "second", "seconds")
            };
            return format!("started, took {time}.");
        }
        description(self.last).into()
    }
}

fn events(row: &GroupRow, copy: Option<InstanceId>) -> Vec<Event<'_>> {
    let mut result = Vec::new();
    for replica in row
        .replicas
        .iter()
        .filter(|r| copy.is_none_or(|id| r.base.id == id))
    {
        let mut rest = replica.transitions.as_slice();
        while let Some(first) = rest.first() {
            let mut count = 1;
            let mut last = first;
            if matches!(first.phase, Phase::Pending | Phase::Assigned) {
                for next in &rest[1..] {
                    if next.generation != first.generation
                        || next.node_id != first.node_id
                        || next.phase <= last.phase
                        || next.phase > Phase::Allocated
                        || next.at < last.at
                    {
                        break;
                    }
                    last = next;
                    count += 1;
                }
            }
            let (steps, remaining) = rest.split_at(count);
            result.push(Event {
                copy: replica,
                steps,
                last,
            });
            rest = remaining;
        }
    }
    // Equal controller times are common for request and assignment.
    result.reverse();
    result.sort_by_key(|event| std::cmp::Reverse(event.last.at));
    result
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

fn when(at: Timestamp) -> Element {
    let text = clock(at);
    rsx! { time { datetime:at.to_string(), "{text}" } }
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
    let today = day(Timestamp::now());
    let mut days: Vec<(String, Vec<&Event<'_>>)> = Vec::new();
    for event in events
        .iter()
        .take(if all() { events.len() } else { RECENT })
    {
        let date = day(event.last.at);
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
                h3 { key:"{date}", "{label(&date, &today)}" }
                ol { class:"servers-history",
                    for event in group {
                        li { key:"{event.copy.base.id}-{event.last.generation}-{event.last.phase:?}-{event.last.at}",
                            if event.steps.len() > 1 {
                                details {
                                    summary { "{row.name(event.copy)} {event.summary()}" {when(event.last.at)} }
                                    ol {
                                        for step in event.steps {
                                            li { "{row.name(event.copy)} {description(step)}" {when(step.at)} }
                                        }
                                    }
                                }
                            } else {
                                if copy.is_none() && event.last.phase.terminal() {
                                    ServerLink {
                                        label:format!("{} {}",row.name(event.copy),event.summary()),
                                        href:Route::instance(Some(network),row.group.id,event.copy.base.id,None,None,None).to_string()
                                    }
                                } else {
                                    "{row.name(event.copy)} {event.summary()}"
                                }
                                {when(event.last.at)}
                                if event.last.phase == Phase::Failed {
                                    p { "{event.last.reason.replace('_', \" \")}" }
                                }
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
                for step in event.steps.iter().rev() {
                    div { class:"ui-stack",
                        p { "{row.name(event.copy)} {description(step)} " {when(step.at)}
                            " · Generation {step.generation}. {step.reason.replace('_', \" \")}" }
                        CopyField { label:"Machine", value:step.node_id.to_string(), compact:true }
                    }
                }
            }
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use std::time::Duration;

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
        assert_eq!(list.len(), 5);
        assert_eq!(list[0].steps.len(), 2);
        assert_eq!(list[1].last.phase, Phase::Stopped);
        assert_eq!(list[4].steps.len(), 6);
        assert_eq!(list[4].summary(), "started, took 4 seconds.");
        let network = NetworkId::generate();
        let html = dioxus::ssr::render_element(rsx! { History { network, row, copy:None } });
        assert!(html.contains("Today") && html.contains("What happened"));
        assert!(!html.contains("Technical details") && !html.contains("Generation"));
    }
}
