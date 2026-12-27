//! Shared view of a live group forecast and a frozen group.scale plan.
//! The confirmation screen only displays the impact covered by the digest.

use std::collections::BTreeMap;

use atoll_types::Impact;
use atoll_ui::{Alert, AlertTone, KeyValue, format_number, format_quantity};
use dioxus::prelude::*;
use serde::Deserialize;

/// Only an explicit policy requires fresh inventory even on a single node.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub(crate) struct PlacementPolicy {
    required_labels: Vec<String>,
    architecture: Option<String>,
    min_disk_bytes: Option<u64>,
    min_network_mbps: Option<u64>,
    distinct_domain: Option<String>,
}

impl PlacementPolicy {
    pub(super) fn render(&self) -> Element {
        let mut items = vec![(
            "Machine inventory".to_owned(),
            "Current report required".to_owned(),
        )];
        if !self.required_labels.is_empty() {
            items.push(("Required labels".into(), self.required_labels.join(", ")));
        }
        if let Some(architecture) = &self.architecture {
            items.push(("Architecture".into(), architecture.clone()));
        }
        if let Some(bytes) = self.min_disk_bytes {
            items.push((
                "Minimum free disk".into(),
                if bytes == 1 {
                    "1 byte".into()
                } else {
                    format!("{} bytes", format_number(bytes))
                },
            ));
        }
        if let Some(mbps) = self.min_network_mbps {
            items.push((
                "Minimum link speed".into(),
                format!("{} Mbps", format_number(mbps)),
            ));
        }
        if let Some(key) = &self.distinct_domain {
            items.push(("Failure domain".into(), format!("Distinct {key} per copy")));
        }
        rsx! {
            section {aria_label:"Placement requirements",
                h4 { class:"ui-data-heading", "Placement requirements" }
                KeyValue { items }
            }
        }
    }
}

#[derive(Clone, PartialEq, Deserialize)]
pub(super) struct Scaling {
    pub(super) plan: Projection,
    pub(super) forecast: Forecast,
}

#[derive(Clone, PartialEq, Deserialize)]
pub(super) struct Forecast {
    unit: String,
    occupied: u64,
    reserved: u64,
    queued: u64,
    warm_ready: u32,
    warm_target: u32,
    starting: u32,
    reasons: Vec<String>,
}

#[derive(Clone, PartialEq, Deserialize)]
pub(super) struct Projection {
    pub(super) target: u32,
    before: Totals,
    after: Totals,
    actions: Vec<Instruction>,
    #[serde(default)]
    placement: Vec<String>,
    blocked: Vec<String>,
    incremental_monthly_cents: Option<u64>,
}

#[derive(Clone, PartialEq, Deserialize)]
struct Totals {
    replicas: u32,
    capacity: BTreeMap<String, u64>,
}

#[derive(Clone, PartialEq, Deserialize)]
struct Instruction {
    action: String,
}

impl Scaling {
    pub(super) fn cost(&self) -> String {
        match self.plan.incremental_monthly_cents {
            None => "Unknown · host price missing".into(),
            Some(cents) => format!("€{}.{:02}/month", format_number(cents / 100), cents % 100),
        }
    }

    pub(super) fn render(&self) -> Element {
        let f = &self.forecast;
        let items = vec![
            (
                "Demand".to_owned(),
                format!(
                    "{} occupied · {} reserved · {} queued ({})",
                    format_number(f.occupied),
                    format_number(f.reserved),
                    format_number(f.queued),
                    f.unit
                ),
            ),
            (
                "Kept ready".to_owned(),
                format!(
                    "{} of {} ready · {} starting",
                    format_number(f.warm_ready),
                    format_number(f.warm_target),
                    format_number(f.starting)
                ),
            ),
        ];
        rsx! {
            KeyValue { items }
            for reason in &f.reasons { p { class:"ui-caption", "{reason}" } }
            {self.plan.diagnostics()}
        }
    }
}

pub(super) fn blocked(impact: &Impact) -> bool {
    impact.changes["blocked"]
        .as_array()
        .is_some_and(|items| !items.is_empty())
}

/// Present the controller's explanation verbatim. It covers the first
/// proposed start, even if a later start blocks the entire change.
impl Projection {
    fn diagnostics(&self) -> Element {
        rsx! {
            if let Some((first, rest)) = self.blocked.split_first() {
                Alert {title:"Cannot change how many run", tone:AlertTone::Warning,
                    body:format!("{}. No changes will apply. Resolve the limit and request a new plan.", first.trim_end_matches('.'))}
                {more(rest, "more blocking reason", "more blocking reasons")}
            }
            if let Some((first, rest)) = self.placement.split_first() {
                div {
                    h4 { class:"ui-data-heading",
                        if self.blocked.is_empty() { "First proposed start" } else { "First simulated start" }
                    }
                    p { "{first}" }
                    {more(rest,"other machine","other machines")}
                }
            }
        }
    }
}

fn more(entries: &[String], singular: &str, plural: &str) -> Element {
    rsx! {
        if !entries.is_empty() {
            details {class:"ui-disclosure",
                summary { {format_quantity(entries.len(),singular,plural)} }
                for entry in entries { p {class:"ui-caption", "{entry}"} }
            }
        }
    }
}

/// Explain only the facts in the signed preview. A feasible prefix of a
/// blocked simulation does not represent a partial change.
pub(super) fn sentences(operation: &str, impact: &Impact) -> Vec<String> {
    let changes = &impact.changes;
    if let Some(lines) = crate::machines::summary(operation, changes)
        .or_else(|| crate::queues::summary(operation, changes))
    {
        return lines;
    }
    let Ok(plan) = serde_json::from_value::<Projection>(changes.clone()) else {
        return vec![];
    };
    if !plan.blocked.is_empty() {
        return vec![format!(
            "Atoll cannot reach the requested count of {}. No changes will apply.",
            plan.target
        )];
    }
    let mut lines = vec![];
    if let Ok(group) = serde_json::from_value::<super::GroupInfo>(changes["group"].clone()) {
        if let Some(manual) = group.manual {
            let time = manual
                .expires_at
                .into_jiff()
                .duration_since(atoll_types::Timestamp::now().into_jiff())
                .as_secs();
            let duration = (time.max(0) as u64).div_ceil(3600);
            lines.push(format!(
                "Keep {} running for about {}.",
                format_quantity(manual.replicas as usize, "copy", "copies"),
                format_quantity(duration as usize, "hour", "hours")
            ));
        } else if operation == "group.scaling.set" {
            lines.push(super::settings::sentence(&group));
        }
    }
    let starts = plan.actions.iter().filter(|a| a.action == "start").count();
    let stops = plan.actions.iter().filter(|a| a.action == "stop").count();
    let drains = plan.actions.iter().filter(|a| a.action == "drain").count();
    if starts > 0 {
        lines.push(format!(
            "Start {}.",
            format_quantity(starts, "copy", "copies")
        ));
    }
    if stops > 0 {
        lines.push(format!(
            "Stop {} now. Players on them may lose their connection.",
            format_quantity(stops, "copy", "copies")
        ));
    }
    if drains > 0 {
        lines.push(format!(
            "Let players finish before stopping {}.",
            format_quantity(drains, "copy", "copies")
        ));
    }
    if plan.before.replicas != plan.after.replicas {
        let before = plan
            .before
            .capacity
            .get("players")
            .copied()
            .unwrap_or_default();
        let after = plan
            .after
            .capacity
            .get("players")
            .copied()
            .unwrap_or_default();
        lines.push(format!(
            "The number running will change from {} to {}, with {after} seats instead of {before}.",
            plan.before.replicas, plan.after.replicas
        ));
    } else if plan.actions.is_empty() {
        lines.push("No copies need to start or stop now.".into());
    }
    if let Some(cost) = &impact.cost {
        lines.push(format!("Additional cost · {cost}"));
    }
    lines
}
