//! Shared view of a live group forecast and a frozen group.scale plan.
//! The confirmation screen only displays the impact covered by the digest.

use std::collections::BTreeMap;

use atoll_types::{Impact, InstanceId};
use atoll_ui::{Alert, AlertTone, KeyValue, format_number, format_quantity};
use dioxus::prelude::*;
use serde::Deserialize;

use super::short;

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
            "Node inventory".to_owned(),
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
            items.push((
                "Failure domain".into(),
                format!("Distinct {key} per replica"),
            ));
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
    id: InstanceId,
    generation: u64,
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
                "Warm pool".to_owned(),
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
                Alert {title:"Scaling blocked", tone:AlertTone::Warning,
                    body:format!("{}. No changes will apply. Resolve the limit and request a new plan.", first.trim_end_matches('.'))}
                {more(rest, "more blocking reason", "more blocking reasons")}
            }
            if let Some((first, rest)) = self.placement.split_first() {
                div {
                    h4 { class:"ui-data-heading",
                        if self.blocked.is_empty() { "First proposed start" } else { "First simulated start" }
                    }
                    p { "{first}" }
                    {more(rest,"other node","other nodes")}
                }
            }
        }
    }

    fn summary(&self) -> String {
        if self.actions.is_empty() {
            return "No instances change".to_owned();
        }
        let mut actions = self
            .actions
            .iter()
            .take(8)
            .map(|a| {
                format!(
                    "{} {} · generation {}",
                    a.action,
                    short(&a.id.to_string()),
                    a.generation
                )
            })
            .collect::<Vec<_>>();
        if self.actions.len() > actions.len() {
            actions.push(format!(
                "{} more",
                format_number(self.actions.len() - actions.len())
            ));
        }
        actions.join(", ")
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

pub(super) fn review(impact: &Impact) -> Element {
    let mut items = Vec::new();
    let mut reasons = Vec::new();
    let projection = serde_json::from_value::<Projection>(impact.changes.clone()).ok();
    if let Some(plan) = &projection {
        let simulated = !plan.blocked.is_empty();
        if simulated {
            // The after totals include feasible placements up to the first
            // rejected start. None of those actions can be applied.
            items.push(("Requested replicas".into(), format_number(plan.target)));
            items.push((
                "Current replicas".into(),
                format_number(plan.before.replicas),
            ));
            items.push(("Changes to apply".into(), "0".into()));
        } else {
            items.push(("Affected instances".into(), plan.summary()));
            items.push(("Target replicas".into(), format_number(plan.target)));
            items.push((
                "Current → proposed".into(),
                format!(
                    "{} → {}",
                    format_number(plan.before.replicas),
                    format_quantity(plan.after.replicas as usize, "replica", "replicas")
                ),
            ));
            for (unit, before) in &plan.before.capacity {
                if let Some(after) = plan.after.capacity.get(unit)
                    && (*before != 0 || *after != 0)
                {
                    items.push((
                        format!("Capacity · {unit}"),
                        format!("{} → {}", format_number(before), format_number(after)),
                    ));
                }
            }
        }
        if let Ok(forecast) = serde_json::from_value::<Forecast>(impact.changes["forecast"].clone())
        {
            reasons = forecast.reasons;
        }
    } else {
        let resources = impact
            .resources
            .iter()
            .filter_map(|id| id.parse::<InstanceId>().ok())
            .map(|id| short(&id.to_string()))
            .collect::<Vec<_>>();
        items.push((
            "Affected instances".into(),
            if resources.is_empty() {
                "No instances change".into()
            } else {
                resources.join(", ")
            },
        ));
    }
    let cost = impact.cost.clone().unwrap_or_else(|| "Unknown".into());
    let mut simulation = Vec::new();
    if let Some(plan) = projection.as_ref().filter(|plan| !plan.blocked.is_empty()) {
        simulation.push((
            "Simulated replicas".into(),
            format_number(plan.after.replicas),
        ));
        simulation.push(("Simulated actions".into(), plan.summary()));
        for (unit, after) in &plan.after.capacity {
            if *after != 0
                || plan
                    .before
                    .capacity
                    .get(unit)
                    .is_some_and(|count| *count != 0)
            {
                simulation.push((format!("Simulated capacity · {unit}"), format_number(after)));
            }
        }
        simulation.push(("Simulated cost".into(), cost));
    } else {
        items.push(("Estimated cost".into(), cost));
    }
    // Control mirrors placement blockers in warnings. Render them once,
    // preserving any additional warnings, including on non-scaling plans.
    let warnings = impact.warnings.iter().filter(|warning| {
        projection
            .as_ref()
            .is_none_or(|plan| !plan.blocked.contains(warning))
    });
    rsx! {
        KeyValue { items }
        for reason in reasons { p { class: "ui-caption", "{reason}" } }
        if let Some(plan) = &projection { {plan.diagnostics()} }
        if !simulation.is_empty() {
            details {class:"ui-disclosure",
                summary { "Partial simulation only" }
                KeyValue {items:simulation}
            }
        }
        for warning in warnings {
            Alert { title: "Blocked or deferred", tone: AlertTone::Warning, body: warning.clone() }
        }
    }
}
