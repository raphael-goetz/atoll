//! Shared view of a live group forecast and a frozen group.scale plan.
//! The confirmation screen only displays the impact covered by the digest.

use std::collections::BTreeMap;

use atoll_types::{Impact, InstanceId};
use atoll_ui::{Alert, AlertTone, KeyValue, format_number, format_quantity};
use dioxus::prelude::*;
use serde::Deserialize;

use super::short;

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
            for reason in &self.plan.blocked {
                Alert { title:"Scaling blocked", tone:AlertTone::Warning, body:reason.clone() }
            }
        }
    }
}

pub(super) fn blocked(impact: &Impact) -> bool {
    impact.changes["blocked"]
        .as_array()
        .is_some_and(|items| !items.is_empty())
}

impl Projection {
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

pub(super) fn review(impact: &Impact) -> (Vec<(String, String)>, Vec<String>) {
    let mut items = Vec::new();
    let mut reasons = Vec::new();
    if let Ok(plan) = serde_json::from_value::<Projection>(impact.changes.clone()) {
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
    items.push((
        "Estimated cost".into(),
        impact.cost.clone().unwrap_or_else(|| "Unknown".into()),
    ));
    (items, reasons)
}
