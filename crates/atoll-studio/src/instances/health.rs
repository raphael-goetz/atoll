/// One process observation in a node health sample.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub(crate) struct ProcessSample {
    pub instance_id: InstanceId,
    pub generation: u64,
    pub cpu_millis: u32,
    pub rss_bytes: u64,
    #[serde(default)]
    pub runtime: Option<RuntimeSample>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub(crate) struct RuntimeSample {
    pub metrics: MetricSample,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub(crate) struct MetricSample {
    #[serde(default)]
    pub tps_milli: u32,
    #[serde(default)]
    pub players: u32,
    #[serde(default)]
    pub tick_count: u64,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub(crate) struct HealthSample {
    pub at: Timestamp,
    pub heartbeat: Heartbeat,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub(crate) struct Heartbeat {
    #[serde(default)]
    pub instances: Vec<ProcessSample>,
}

/// Oldest-first series for one generation. Missing samples leave gaps.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Series {
    pub cpu: Vec<Option<f64>>,
    pub memory: Vec<Option<f64>>,
    pub tps: Vec<Option<f64>>,
    pub players: Vec<Option<f64>>,
}

impl Series {
    pub(crate) fn new(samples: &[HealthSample], instance: InstanceId, generation: u64) -> Self {
        let mut series = Self::default();
        for sample in samples {
            let process = sample
                .heartbeat
                .instances
                .iter()
                .find(|p| p.instance_id == instance && p.generation == generation);
            series
                .cpu
                .push(process.map(|p| f64::from(p.cpu_millis) / 1000.0));
            series
                .memory
                .push(process.map(|p| p.rss_bytes as f64 / (1024.0 * 1024.0)));
            let metrics = process
                .and_then(|p| p.runtime.as_ref())
                .map(|r| &r.metrics)
                .filter(|m| m.tick_count >= 2);
            series
                .tps
                .push(metrics.map(|m| f64::from(m.tps_milli) / 1000.0));
            series.players.push(metrics.map(|m| f64::from(m.players)));
        }
        series
    }
}

use atoll_types::{InstanceId, NetworkId, NodeId, Timestamp};
use atoll_ui::{Sparkline, page::Trouble};
use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::json;

use super::{failure, read};
use crate::{live, workspace::Session};

#[component]
pub(super) fn Health(
    network: NetworkId,
    node: NodeId,
    instance: InstanceId,
    generation: u64,
) -> Element {
    let session = use_context::<Session>();
    let mut health = use_signal(|| None::<Result<Series, String>>);
    let mut load = use_future(move || async move {
        loop {
            live::wait_until_visible().await;
            let input = json!({"network_id":network,"node_id":node});
            let sample =
                read::<Vec<HealthSample>>(&(session.client)(), "node.health", &input).await;
            health.set(Some(
                sample
                    .map(|samples| Series::new(&samples, instance, generation))
                    .map_err(|error| failure(&error)),
            ));
            live::wait(10_000).await;
        }
    });
    let state = health.read();
    match state.as_ref() {
        Some(Ok(series)) => readings(series),
        Some(Err(message)) => {
            rsx! { Trouble { title:"Couldn’t load the last five minutes",body:message.clone(),on_retry:move |_| load.restart() } }
        }
        None => rsx! {},
    }
}

pub(super) fn readings(series: &Series) -> Element {
    let values = [
        ("Processor", &series.cpu, "cores", 2),
        ("Memory", &series.memory, "MiB", 0),
        ("Speed", &series.tps, "ticks per second", 1),
        ("Players", &series.players, "", 0),
    ];
    rsx! {
        if values.iter().any(|(_,v,_,_)| v.iter().any(Option::is_some)) {
            section { aria_label:"Readings from the last five minutes",
                p { "Last five minutes" }
                for (title, samples, unit, decimals) in values {
                    if let Some(last) = samples.iter().rev().flatten().next() {
                        div { class:"ui-row",
                            span { {format!("{title} · {last:.decimals$} {unit}")} }
                            Sparkline { samples:samples.clone() }
                        }
                    }
                }
            }
        }
    }
}
