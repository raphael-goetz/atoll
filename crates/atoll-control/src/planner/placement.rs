//! One inventory read per candidate. Observed pressure affects preference,
//! never the configured hard CPU, memory, or port reservations.

use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet},
};

use atoll_store::ReadTransaction;
use atoll_types::{ApiError, InstanceId, NodeId, Timestamp};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{
    Assignment, Desired, Group, GroupKind, HealthSample, Heartbeat, Node, NodeHealth, Observed,
    Phase, RUNTIME_LEASE, Resources, WorldPolicy, health::label, invalid, missing,
};

/// Hard requirements for every replica. An explicit policy requires fresh
/// node inventory, even when every field uses its default.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct PlacementPolicy {
    /// Up to 32 exact host labels, including any needed storage or network access.
    pub required_labels: BTreeSet<String>,
    /// Exact host architecture, for example aarch64.
    pub architecture: Option<String>,
    /// Minimum free bytes on the agent data volume at placement time.
    pub min_disk_bytes: Option<u64>,
    /// Minimum declared link capacity in megabits per second.
    pub min_network_mbps: Option<u64>,
    /// Require one distinct key=value label value per replica, for example rack.
    pub distinct_domain: Option<String>,
}

impl PlacementPolicy {
    pub(super) fn validate(&self) -> Result<(), ApiError> {
        if self.required_labels.len() > 32 || self.required_labels.iter().any(|s| !label(s)) {
            return Err(invalid(
                "placement.required_labels",
                "Use up to 32 short node labels",
            ));
        }
        if self.architecture.as_ref().is_some_and(|s| !label(s)) {
            return Err(invalid(
                "placement.architecture",
                "Use a short node architecture code",
            ));
        }
        if self
            .distinct_domain
            .as_ref()
            .is_some_and(|s| !label(s) || s.contains('=') || s.len() > 62)
        {
            return Err(invalid(
                "placement.distinct_domain",
                "Use a label key without its value",
            ));
        }
        Ok(())
    }

    fn check(&self, h: &Heartbeat) -> Result<Option<String>, &'static str> {
        if self.required_labels.iter().any(|s| !h.labels.contains(s)) {
            return Err("required node labels");
        }
        if self
            .architecture
            .as_ref()
            .is_some_and(|s| s != &h.architecture)
        {
            return Err("architecture");
        }
        if h.available_disk_bytes < self.min_disk_bytes {
            return Err("disk availability");
        }
        if h.network_mbps < self.min_network_mbps {
            return Err("link capacity");
        }
        let Some(key) = &self.distinct_domain else {
            return Ok(None);
        };
        let mut domains = h.labels.iter().filter_map(|s| {
            let (k, v) = s.split_once('=')?;
            (k == key).then_some(v)
        });
        let Some(domain) = domains.next().filter(|v| !v.is_empty()) else {
            return Err("missing failure domain");
        };
        if domains.any(|v| v != domain) {
            return Err("ambiguous failure domain");
        }
        Ok(Some(domain.to_owned()))
    }
}

#[derive(Default)]
struct Used {
    cpu: u64,
    memory: u64,
}

impl Used {
    fn reserve(&mut self, resources: Resources) {
        self.cpu += u64::from(resources.cpu_millis);
        self.memory += u64::from(resources.memory_mib);
    }

    fn limit(&self, ceiling: Resources, extra: Resources) -> Option<&'static str> {
        if self.cpu + u64::from(extra.cpu_millis) > u64::from(ceiling.cpu_millis) {
            Some("CPU")
        } else if self.memory + u64::from(extra.memory_mib) > u64::from(ceiling.memory_mib) {
            Some("memory")
        } else {
            None
        }
    }

    fn shortage(&self, ceiling: Resources, peak: Resources, resource: &str) -> String {
        let (free, needed, unit, suffix) = if resource == "CPU" {
            (
                u64::from(ceiling.cpu_millis).saturating_sub(self.cpu),
                peak.cpu_millis,
                "thousandths of a CPU",
                "thousandths",
            )
        } else {
            (
                u64::from(ceiling.memory_mib).saturating_sub(self.memory),
                peak.memory_mib,
                "MiB of memory",
                "MiB",
            )
        };
        format!(
            "has {} {unit} left and the server needs {} {suffix} to start",
            number(free),
            number(u64::from(needed))
        )
    }
}

fn number(value: u64) -> String {
    let mut digits = value.to_string();
    for offset in (1..digits.len()).rev().skip(2).step_by(3) {
        digits.insert(offset, ',');
    }
    digits
}

// Most reservations end on confirmed exit. An in-place rollout holds the
// larger of the live writer and its replacement in each dimension until
// exit, then just the replacement's peak. The writers never overlap.
fn held(
    desired: &Desired,
    observed: &Observed,
    a: &Assignment,
    upgrades: &BTreeMap<InstanceId, u64>,
) -> Result<Option<Resources>, ApiError> {
    let phase = a.phase(observed);
    let upgrade = upgrades
        .get(&a.id)
        .map(|&to| {
            desired
                .manifest(a.template_id, to)
                .map(|m| m.resources.startup)
        })
        .transpose()?;
    if phase.terminal() {
        return Ok(upgrade);
    }
    let profile = desired.manifest(a.template_id, a.revision)?.resources;
    let live = match phase {
        Phase::Pending | Phase::Assigned | Phase::Preparing | Phase::Starting => profile.startup,
        _ => profile.steady,
    };
    let next = upgrade.unwrap_or_default();
    Ok(Some(Resources {
        cpu_millis: live.cpu_millis.max(next.cpu_millis),
        memory_mib: live.memory_mib.max(next.memory_mib),
    }))
}

/// CPU and memory held by live generations and writer upgrades, before headroom.
pub(crate) fn reserved(
    desired: &Desired,
    observed: &Observed,
    node: Option<NodeId>,
) -> Result<(u64, u64), ApiError> {
    let mut used = Used::default();
    let upgrades = desired.writer_upgrades();
    for a in desired.assignments.values() {
        if node.is_none_or(|id| id == a.node_id)
            && let Some(resources) = held(desired, observed, a, &upgrades)?
        {
            used.reserve(resources);
        }
    }
    Ok((used.cpu, used.memory))
}

#[derive(Default)]
struct Inventory {
    domain: Option<String>,
    cached: usize,
    busy: bool,
}

impl Inventory {
    fn assess(
        sample: Option<HealthSample>,
        single: bool,
        needs_secrets: bool,
        policy: Option<&PlacementPolicy>,
        pins: &BTreeSet<String>,
        now: Timestamp,
    ) -> Result<Self, &'static str> {
        if needs_secrets && !sample.as_ref().is_some_and(|s| s.heartbeat.service_secrets) {
            return Err("node lacks service secret support");
        }
        let Some(sample) = sample else {
            // Bootstrap the default installation before its first poll.
            return if single && policy.is_none() {
                Ok(Self::default())
            } else {
                Err("missing inventory")
            };
        };
        if !now
            .duration_since(sample.at)
            .is_some_and(|age| age < RUNTIME_LEASE)
        {
            return Err("expired inventory");
        }
        let h = &sample.heartbeat;
        let domain = policy.map(|p| p.check(h)).transpose()?.flatten();
        let cached = h
            .cached_digests
            .iter()
            .filter(|digest| pins.contains(*digest))
            .count();
        // Deliberately coarse to avoid repricing a plan on every CPU sample.
        let busy = h.cpu_millis >= h.logical_cpus.saturating_mul(900)
            || h.io_pressure_millis.is_some_and(|n| n >= 200)
            || h.available_memory_bytes < h.total_memory_bytes / 10;
        Ok(Self {
            domain,
            cached,
            busy,
        })
    }
}

struct Host<'a> {
    node: &'a Node,
    inventory: Result<Inventory, &'static str>,
    used: Used,
    ports: BTreeSet<u16>,
    last: u16,
    peers: usize,
}

impl Host<'_> {
    fn next_port(&self) -> Result<u16, &'static str> {
        let next = self.last.checked_add(1).ok_or("ports")?;
        self.node
            .ports
            .iter()
            .flat_map(|r| r.first.max(next)..=r.last)
            .find(|port| !self.ports.contains(port))
            .ok_or("ports")
    }

    fn obstacle(&self, reason: &str, peak: Resources) -> String {
        let problem = match reason {
            "CPU" | "memory" => self.used.shortage(self.node.capacity, peak, reason),
            "ports" => "has no free port".into(),
            "cordoned" => "is cordoned".into(),
            "missing inventory" | "expired inventory" => "has no current health report".into(),
            "environment" => "cannot run this environment".into(),
            _ => format!("cannot run this server ({reason})"),
        };
        format!("node \"{}\" {problem}", self.node.name)
    }
}

// Name at most three hosts and prefer ones that could take this server
// after a change to capacity or ports.
fn node_failure(hosts: &[(&Host<'_>, &str)], peak: Resources) -> String {
    let reasons = hosts
        .iter()
        .map(|(host, reason)| host.obstacle(reason, peak))
        .collect::<Vec<_>>()
        .join(", ");
    let ports = hosts.iter().any(|(_, reason)| *reason == "ports");
    let capacity = hosts
        .iter()
        .any(|(_, reason)| matches!(*reason, "CPU" | "memory"));
    let help = match (ports, capacity) {
        (true, true) => {
            "Stop a server, add ports with node.ports.set or raise capacity with node.resources.set."
        }
        (true, false) => "Add ports with node.ports.set or start with atoll up --game-ports.",
        (false, true) => "Stop a server or raise capacity with node.resources.set.",
        (false, false) => "Check node.list and node.health for an eligible host.",
    };
    format!("{reasons}. {help}")
}

#[derive(Eq, PartialEq, Ord, PartialOrd)]
struct Rank {
    peers: usize,
    busy: bool,
    cached: Reverse<usize>,
    empty: bool,
    remaining_cpu: u64,
    remaining_memory: u64,
    price: u64,
    node: NodeId,
}

impl Rank {
    fn disadvantage(&self, winner: &Self) -> &'static str {
        if self.peers != winner.peers {
            "more same-kind replicas"
        } else if self.busy != winner.busy {
            "higher pressure"
        } else if self.cached != winner.cached {
            "fewer matching artifact pins"
        } else if self.empty != winner.empty {
            "prefer an occupied host"
        } else if self.remaining_cpu != winner.remaining_cpu
            || self.remaining_memory != winner.remaining_memory
        {
            "looser resource fit"
        } else if self.price != winner.price {
            "higher or unknown host price"
        } else {
            "node ID tiebreak"
        }
    }
}

pub(super) struct Reservations<'a> {
    network: Used,
    nodes: BTreeMap<NodeId, Host<'a>>,
    spread: bool,
    writable: bool,
    domains: BTreeSet<String>,
    unknown_domain: bool,
}

impl<'a> Reservations<'a> {
    fn network_failure(
        &self,
        ceiling: Resources,
        peak: Resources,
    ) -> Option<(&'static str, String)> {
        let limit = self.network.limit(ceiling, peak)?;
        let shortage = self.network.shortage(ceiling, peak, limit);
        Some((
            limit,
            format!(
                "this network {shortage}. Stop a server or raise the budget with network.resources.set."
            ),
        ))
    }

    pub(super) fn load(
        desired: &'a Desired,
        observed: &Observed,
        group: &Group,
        now: Timestamp,
        restart: Option<InstanceId>,
        sample: impl Fn(NodeId) -> Result<Option<HealthSample>, ApiError>,
    ) -> Result<Self, ApiError> {
        desired.check_dev_environment(group)?;
        let manifest = desired.manifest(group.template_id, group.revision)?;
        let pins = manifest
            .retained_blobs()
            .map(|digest| digest.to_string())
            .collect();
        let mut network = Used::default();
        network.reserve(desired.network.headroom);
        let mut nodes = BTreeMap::new();
        for (&id, node) in &desired.nodes {
            let mut used = Used::default();
            used.reserve(node.headroom);
            let inventory = Inventory::assess(
                sample(id)?,
                desired.nodes.len() == 1,
                !manifest.secrets.is_empty(),
                group.placement.as_ref(),
                &pins,
                now,
            );
            nodes.insert(
                id,
                Host {
                    node,
                    inventory,
                    used,
                    ports: BTreeSet::new(),
                    last: 0,
                    peers: 0,
                },
            );
        }
        let mut domains = BTreeSet::new();
        let mut unknown_domain = false;
        let upgrades = desired.writer_upgrades();
        for a in desired.assignments.values() {
            // A retry is planned in the exit transaction, while an in-place
            // upgrade follows a confirmed exit. In both cases the next
            // generation reacquires its entire reservation below.
            if Some(a.id) == restart {
                continue;
            }
            let Some(reserved) = held(desired, observed, a, &upgrades)? else {
                continue;
            };
            let host = nodes
                .get_mut(&a.node_id)
                .ok_or_else(|| missing("Unknown assigned node"))?;
            network.reserve(reserved);
            host.used.reserve(reserved);
            host.ports.insert(a.port);
            if desired.group(a.group_id)?.kind == group.kind {
                host.peers += 1;
            }
            if a.group_id == group.id
                && group
                    .placement
                    .as_ref()
                    .is_some_and(|p| p.distinct_domain.is_some())
            {
                // A missing owner may still be running in any domain.
                match host.inventory.as_ref().ok().and_then(|i| i.domain.as_ref()) {
                    Some(domain) => {
                        domains.insert(domain.clone());
                    }
                    None => unknown_domain = true,
                }
            }
        }
        for host in nodes.values_mut() {
            if host.node.enrollment_id.is_some() {
                host.inventory = Err("pending enrollment");
            } else if host.node.environment.as_ref().map_or(
                desired.environments.len() > 1 || !manifest.secrets.is_empty(),
                |env| env != &group.environment,
            ) {
                host.inventory = Err("environment");
            } else if host.node.cordoned {
                host.inventory = Err("cordoned");
            }
        }
        Ok(Self {
            network,
            nodes,
            domains,
            unknown_domain,
            writable: manifest.world == WorldPolicy::Writable,
            spread: matches!(
                group.kind,
                GroupKind::Proxy | GroupKind::Survival | GroupKind::Build
            ),
        })
    }

    fn eligible<'b>(
        &self,
        host: &'b Host<'_>,
        peak: Resources,
        owner: Option<NodeId>,
    ) -> Result<&'b Inventory, &'static str> {
        if self.writable && owner.is_some_and(|prior| prior != host.node.id) {
            return Err("writable world ownership");
        }
        let inventory = host.inventory.as_ref().map_err(|error| *error)?;
        if self.unknown_domain {
            return Err("unconfirmed peer failure domain");
        }
        if inventory
            .domain
            .as_ref()
            .is_some_and(|domain| self.domains.contains(domain))
        {
            return Err("occupied failure domain");
        }
        if let Some(reason) = host.used.limit(host.node.capacity, peak) {
            return Err(reason);
        }
        Ok(inventory)
    }

    fn rank(
        &self,
        host: &Host<'_>,
        peak: Resources,
        owner: Option<NodeId>,
    ) -> Result<(Rank, u16), &'static str> {
        let inventory = self.eligible(host, peak, owner)?;
        let port = host.next_port()?;
        let capacity = host.node.capacity;
        Ok((
            Rank {
                peers: if self.spread { host.peers } else { 0 },
                busy: inventory.busy,
                cached: Reverse(inventory.cached),
                empty: !self.spread && host.ports.is_empty(),
                remaining_cpu: u64::from(capacity.cpu_millis) - host.used.cpu,
                remaining_memory: u64::from(capacity.memory_mib) - host.used.memory,
                price: host.node.monthly_cost_cents.unwrap_or(u64::MAX),
                node: host.node.id,
            },
            port,
        ))
    }

    // Keep every network reservation, but limit the candidate host set.
    pub(super) fn restrict_to(&mut self, node: NodeId) {
        self.nodes.retain(|id, _| *id == node);
    }

    pub(super) fn place(
        &mut self,
        ceiling: Resources,
        peak: Resources,
        owner: Option<NodeId>,
        explanation: &mut Vec<String>,
    ) -> Result<(NodeId, u16), (Vec<String>, String)> {
        if let Some((limit, detail)) = self.network_failure(ceiling, peak) {
            return Err((
                vec![format!("Network {limit} budget exceeded during startup")],
                detail,
            ));
        }
        if self.nodes.is_empty() {
            return Err((
                vec!["No registered nodes".into()],
                "No registered nodes. Register a host with node.register.".into(),
            ));
        }
        let explain = explanation.is_empty();
        let mut reasons = Vec::new();
        let mut rejected: Vec<(&Host<'_>, &str)> = Vec::new();
        let mut alternatives = Vec::new();
        let mut best = None;
        for (&id, host) in &self.nodes {
            match self.rank(host, peak, owner) {
                Ok((rank, port)) => {
                    let alternative = if best.as_ref().is_none_or(|(prior, _)| rank < *prior) {
                        best.replace((rank, port))
                    } else {
                        Some((rank, port))
                    };
                    if explain
                        && alternatives.len() < 32
                        && let Some((other, _)) = alternative
                    {
                        alternatives.push(other);
                    }
                }
                Err(reason) => {
                    if reasons.len() < 32 {
                        reasons.push(format!("{id} limited by {reason}"));
                    }
                    if best.is_none() {
                        let priority = |cause: &str| match cause {
                            "ports" | "CPU" | "memory" => 0,
                            "cordoned" | "missing inventory" | "expired inventory" => 1,
                            _ => 2,
                        };
                        let at = rejected
                            .partition_point(|&(_, cause)| priority(cause) <= priority(reason));
                        if at < 3 {
                            rejected.insert(at, (host, reason));
                            rejected.truncate(3);
                        }
                    }
                }
            }
        }
        let Some((rank, port)) = best else {
            return Err((reasons, node_failure(&rejected, peak)));
        };
        let id = rank.node;
        if explain {
            let strategy = if self.spread { "spread" } else { "consolidate" };
            explanation.push(format!(
                "{id} selected to {strategy} with {} cached pins",
                rank.cached.0
            ));
            explanation.extend(reasons);
            for other in alternatives {
                explanation.push(format!(
                    "{} ranked lower due to {}",
                    other.node,
                    other.disadvantage(&rank)
                ));
            }
        }
        let Some(host) = self.nodes.get_mut(&id) else {
            return Err((
                vec!["Selected node unavailable".into()],
                "The selected host is unavailable. Check node.health.".into(),
            ));
        };
        if let Ok(Inventory {
            domain: Some(domain),
            ..
        }) = &host.inventory
        {
            self.domains.insert(domain.clone());
        }
        host.last = port;
        host.ports.insert(port);
        host.peers += 1;
        host.used.reserve(peak);
        self.network.reserve(peak);
        Ok((id, port))
    }
}

/// A retry reacquires the startup peak and rechecks placement restrictions.
/// The report may then exchange a busy port for a spare on that same node.
pub(crate) fn can_restart(
    tx: &impl ReadTransaction,
    now: Timestamp,
    desired: &Desired,
    observed: &Observed,
    a: &Assignment,
) -> Result<bool, ApiError> {
    Ok(restart_blocker(tx, now, desired, observed, a)?.is_none())
}

pub(crate) fn restart_blocker(
    tx: &impl ReadTransaction,
    now: Timestamp,
    desired: &Desired,
    observed: &Observed,
    a: &Assignment,
) -> Result<Option<(&'static str, String)>, ApiError> {
    // A replacement may target a revision other than the serving one.
    // Assess its own requirements, including its environment binding.
    let mut group = desired.group(a.group_id)?.clone();
    group.revision = a.revision;
    let reservations = Reservations::load(desired, observed, &group, now, Some(a.id), |node_id| {
        NodeHealth {
            network_id: desired.network.id,
            node_id,
        }
        .latest_sample(tx)
    })?;
    let host = reservations
        .nodes
        .get(&a.node_id)
        .ok_or_else(|| missing("Unknown node"))?;
    let peak = desired
        .manifest(a.template_id, a.revision)?
        .resources
        .startup;
    if let Some(failure) = reservations.network_failure(desired.network.budget, peak) {
        return Ok(Some(failure));
    }
    if host.ports.contains(&a.port)
        || !host
            .node
            .ports
            .iter()
            .any(|r| (r.first..=r.last).contains(&a.port))
    {
        return Ok(Some((
            "port unavailable",
            format!(
                "node \"{}\" cannot reuse the writer's port. Check node.ports.set and stop any server holding that port.",
                host.node.name
            ),
        )));
    }
    Ok(reservations
        .eligible(host, peak, Some(a.node_id))
        .err()
        .map(|reason| (reason, node_failure(&[(host, reason)], peak))))
}

#[cfg(test)]
mod tests;
