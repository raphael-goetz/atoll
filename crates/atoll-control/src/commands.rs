use atoll_store::{BlobId, ReadTransaction, Store};
use atoll_types::{
    ApiError, GroupId, Impact, InstanceId, NetworkId, NodeId, TemplateId, Timestamp, TokenId,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::{
    Action, Assignment, Boundary, Capacity, Change, Environment, Group, GroupKind, GroupRef,
    Intent, Manifest, Network, Node, Override, Phase, Policy, PortRange, Prepared, Reconciliation,
    Resources, Revision, RuntimeOutcome, RuntimePhase, Template, Transition, WorldPolicy, child_id,
    conflict, forbidden, invalid, missing,
    planner::{reserved, simulate},
    repository::{NETWORKS, Snapshot},
};

fn name(value: &str) -> Result<(), ApiError> {
    if value.is_empty()
        || value.len() > 64
        || !value
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_'))
    {
        return Err(invalid(
            "name",
            "Use 1–64 lowercase letters, digits, hyphens or underscores",
        ));
    }
    Ok(())
}

fn limits(total: Resources, headroom: Resources) -> Result<(), ApiError> {
    if total.cpu_millis <= headroom.cpu_millis || total.memory_mib <= headroom.memory_mib {
        return Err(invalid(
            "headroom",
            "Reserve positive CPU and memory after headroom",
        ));
    }
    Ok(())
}

fn resize_limits(
    s: &Snapshot,
    node: Option<NodeId>,
    total: Resources,
    headroom: Resources,
) -> Result<(), ApiError> {
    let (cpu, memory) = reserved(&s.desired, &s.observed, node)?;
    // Even an empty host must leave positive resources after headroom.
    let cpu = cpu.max(1) + u64::from(headroom.cpu_millis);
    let memory = memory.max(1) + u64::from(headroom.memory_mib);
    if cpu <= u64::from(total.cpu_millis) && memory <= u64::from(total.memory_mib) {
        return Ok(());
    }
    let target = if node.is_some() {
        "node capacity"
    } else {
        "network budget"
    };
    let minimum = format!(
        "Current reservations and headroom require a {target} of at least {cpu} thousandths of a CPU and {memory} MiB of memory."
    );
    if let Err(mut error) = limits(total, headroom) {
        error.message = format!("{}. {minimum}", error.message);
        return Err(error);
    }
    Err(ApiError::new(atoll_types::ErrorCode::Conflict, minimum))
}

fn port_ranges(ports: &[PortRange]) -> Result<Vec<PortRange>, ApiError> {
    let mut ports = ports.to_vec();
    ports.sort_by_key(|r| r.first);
    if ports.is_empty()
        || ports.iter().any(|r| r.first == 0 || r.last < r.first)
        || ports.windows(2).any(|p| p[0].last >= p[1].first)
    {
        return Err(invalid(
            "ports",
            "Supply nonempty, disjoint port ranges above zero",
        ));
    }
    Ok(ports)
}

fn impact(target: impl ToString, changes: impl Serialize) -> Impact {
    Impact {
        resources: vec![target.to_string()],
        changes: json!(changes),
        ..Impact::default()
    }
}

/// Set an installation-wide network boundary and aggregate process budget.
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CreateNetwork {
    /// Unique installation-local name.
    pub name: String,
    /// Network-wide ceiling.
    pub budget: Resources,
    /// Reserved control and other service capacity.
    #[serde(default)]
    pub headroom: Resources,
}

impl Change for CreateNetwork {
    type Output = Network;

    fn preview(
        &self,
        tx: &impl ReadTransaction,
        _: &Store,
        scope: Boundary,
        _: Timestamp,
    ) -> Result<Prepared<Network>, ApiError> {
        if scope != Boundary::Installation {
            return Err(forbidden());
        }
        name(&self.name)?;
        limits(self.budget, self.headroom)?;
        let index = tx.get(NETWORKS, &())?;
        if index
            .as_ref()
            .is_some_and(|r| r.value.values().any(|n| n.name == self.name))
        {
            return Err(conflict("Network name already exists"));
        }
        let network = Network {
            id: NetworkId::generate(),
            name: self.name.clone(),
            budget: self.budget,
            headroom: self.headroom,
        };
        let s = Snapshot::create(network.clone(), index.map_or(0, |r| r.version));
        Ok(s.prepare(
            network,
            impact(
                "networks",
                json!({
                    "name": self.name, "budget": self.budget, "headroom": self.headroom,
                }),
            ),
        ))
    }
}

/// Change the aggregate process budget without moving any servers.
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetNetworkResources {
    /// Owning network.
    pub network_id: NetworkId,
    /// Network-wide ceiling, including headroom.
    pub budget: Resources,
    /// Reserved control and other service capacity.
    pub headroom: Resources,
}

impl Change for SetNetworkResources {
    type Output = Network;

    fn preview(
        &self,
        tx: &impl ReadTransaction,
        _: &Store,
        scope: Boundary,
        _: Timestamp,
    ) -> Result<Prepared<Network>, ApiError> {
        scope.network(self.network_id)?;
        let mut s = Snapshot::load(tx, self.network_id)?;
        resize_limits(&s, None, self.budget, self.headroom)?;
        let network = &mut s.desired.network;
        let effects = impact(
            self.network_id,
            json!({
                "before": {"budget": network.budget, "headroom": network.headroom},
                "after": {"budget": self.budget, "headroom": self.headroom},
            }),
        );
        if network.budget != self.budget || network.headroom != self.headroom {
            network.budget = self.budget;
            network.headroom = self.headroom;
            s.reindex_network(tx)?;
        }
        let output = s.desired.network.clone();
        Ok(s.prepare(output, effects))
    }
}

/// Add a deployment environment.
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CreateEnvironment {
    /// Owning network.
    pub network_id: NetworkId,
    /// Unique key. The names prod and production always require production approval.
    pub name: String,
    /// Mark other live environments as protected.
    #[serde(default)]
    pub production: bool,
}

impl Change for CreateEnvironment {
    type Output = Environment;

    fn preview(
        &self,
        tx: &impl ReadTransaction,
        _: &Store,
        scope: Boundary,
        _: Timestamp,
    ) -> Result<Prepared<Environment>, ApiError> {
        scope.network(self.network_id)?;
        name(&self.name)?;
        let mut s = Snapshot::load(tx, self.network_id)?;
        let env = Environment {
            name: self.name.clone(),
            production: self.production || matches!(self.name.as_str(), "prod" | "production"),
        };
        if s.desired
            .environments
            .insert(self.name.clone(), env.clone())
            .is_some()
        {
            return Err(conflict("Environment already exists"));
        }
        s.dirty = true;
        let effects = impact(self.network_id, &env);
        Ok(s.prepare(env, effects))
    }
}

/// Enroll one credential-bound node.
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RegisterNode {
    /// Owning network.
    pub network_id: NetworkId,
    /// Unique node name.
    pub name: String,
    /// Non-secret delegated node token ID.
    pub credential_id: TokenId,
    /// Optional one-use bootstrap credential, distinct from the node identity.
    pub enrollment_id: Option<TokenId>,
    /// Required for bootstrap enrollment. Legacy pre-bound hosts may omit it.
    pub environment: Option<String>,
    /// Total host budget.
    pub capacity: Resources,
    /// Reserve resources for the host itself.
    #[serde(default)]
    pub headroom: Resources,
    /// Inclusive, non-overlapping process port intervals.
    pub ports: Vec<PortRange>,
    /// Fixed cost in euro cents for a month. Omit for unknown.
    pub monthly_cost_cents: Option<u64>,
}

impl Change for RegisterNode {
    type Output = Node;

    fn preview(
        &self,
        tx: &impl ReadTransaction,
        _: &Store,
        scope: Boundary,
        _: Timestamp,
    ) -> Result<Prepared<Node>, ApiError> {
        scope.network(self.network_id)?;
        name(&self.name)?;
        limits(self.capacity, self.headroom)?;
        let ports = port_ranges(&self.ports)?;
        let mut s = Snapshot::load(tx, self.network_id)?;
        if self.environment.is_none()
            && (self.enrollment_id.is_some() || s.desired.environments.len() > 1)
        {
            return Err(invalid("environment", "Enroll the node in one environment"));
        }
        if let Some(environment) = &self.environment
            && !s.desired.environments.contains_key(environment)
        {
            return Err(missing("Unknown environment"));
        }
        if self.enrollment_id == Some(self.credential_id) {
            return Err(invalid(
                "enrollment_id",
                "Supply a distinct bootstrap credential",
            ));
        }
        if s.desired.nodes.values().any(|n| {
            [Some(n.credential_id), n.enrollment_id]
                .into_iter()
                .flatten()
                .any(|id| id == self.credential_id || Some(id) == self.enrollment_id)
        }) {
            return Err(conflict("Credential already belongs to a node"));
        }
        let id = NodeId::from_ulid(
            child_id(self.network_id.into_ulid().into(), "node", &self.name).into(),
        );
        let node = Node {
            id,
            name: self.name.clone(),
            credential_id: self.credential_id,
            enrollment_id: self.enrollment_id,
            environment: self
                .environment
                .clone()
                .or_else(|| s.desired.environments.keys().next().cloned()),
            capacity: self.capacity,
            headroom: self.headroom,
            ports,
            monthly_cost_cents: self.monthly_cost_cents,
            cordoned: false,
        };
        if s.desired.nodes.insert(id, node.clone()).is_some() {
            return Err(conflict("Node already registered"));
        }
        s.dirty = true;
        let effects = impact(id, &node);
        Ok(s.prepare(node, effects))
    }
}

/// Activate a pre-authorized host once using its bootstrap identity.
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Enroll {
    /// Network containing the registration.
    pub network_id: NetworkId,
    /// Only this host's bootstrap credential can activate it.
    pub node_id: NodeId,
}

impl Change for Enroll {
    type Output = Node;

    fn preview(
        &self,
        tx: &impl ReadTransaction,
        _: &Store,
        scope: Boundary,
        _: Timestamp,
    ) -> Result<Prepared<Node>, ApiError> {
        let token = scope.agent(self.network_id)?;
        let mut s = Snapshot::load(tx, self.network_id)?;
        let node = s
            .desired
            .nodes
            .get_mut(&self.node_id)
            .filter(|node| node.enrollment_id == Some(token))
            .ok_or_else(forbidden)?;
        node.enrollment_id = None;
        let output = node.clone();
        s.dirty = true;
        let mut prepared = s.prepare(output, impact(self.node_id, json!({"activate": true})));
        prepared.observed = json!({"node": self.node_id, "enrollment": token});
        Ok(prepared)
    }
}

/// Change eligibility without evicting current assignments.
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CordonNode {
    /// Owning network.
    pub network_id: NetworkId,
    /// Target host.
    pub node_id: NodeId,
    /// Set false to restore placement.
    pub cordoned: bool,
}

impl Change for CordonNode {
    type Output = Node;

    fn preview(
        &self,
        tx: &impl ReadTransaction,
        _: &Store,
        scope: Boundary,
        _: Timestamp,
    ) -> Result<Prepared<Node>, ApiError> {
        scope.network(self.network_id)?;
        let mut s = Snapshot::load(tx, self.network_id)?;
        let node = s
            .desired
            .nodes
            .get_mut(&self.node_id)
            .ok_or_else(|| missing("Unknown node"))?;
        let effects = impact(
            self.node_id,
            json!({"before": node.cordoned, "after": self.cordoned}),
        );
        s.dirty = node.cordoned != self.cordoned;
        node.cordoned = self.cordoned;
        let output = node.clone();
        Ok(s.prepare(output, effects))
    }
}

/// Change a host's scheduling limits without moving any servers.
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetNodeResources {
    /// Owning network.
    pub network_id: NetworkId,
    /// Target host.
    pub node_id: NodeId,
    /// Total host capacity, including headroom.
    pub capacity: Resources,
    /// Reserved host resources.
    pub headroom: Resources,
}

impl Change for SetNodeResources {
    type Output = Node;

    fn preview(
        &self,
        tx: &impl ReadTransaction,
        _: &Store,
        scope: Boundary,
        _: Timestamp,
    ) -> Result<Prepared<Node>, ApiError> {
        scope.network(self.network_id)?;
        let mut s = Snapshot::load(tx, self.network_id)?;
        resize_limits(&s, Some(self.node_id), self.capacity, self.headroom)?;
        let node = s
            .desired
            .nodes
            .get_mut(&self.node_id)
            .ok_or_else(|| missing("Unknown node"))?;
        let effects = impact(
            self.node_id,
            json!({
                "before": {"capacity": node.capacity, "headroom": node.headroom},
                "after": {"capacity": self.capacity, "headroom": self.headroom},
            }),
        );
        s.dirty = node.capacity != self.capacity || node.headroom != self.headroom;
        node.capacity = self.capacity;
        node.headroom = self.headroom;
        let output = node.clone();
        Ok(s.prepare(output, effects))
    }
}

fn held_ports(s: &Snapshot, node: NodeId) -> std::collections::BTreeSet<u16> {
    let mut held = s.desired.stopped_writer_ports(&s.observed, node);
    held.extend(
        s.desired
            .assignments
            .values()
            .filter(|a| a.node_id == node && !a.phase(&s.observed).terminal())
            .map(|a| a.port),
    );
    held
}

/// Replace the port ranges a node may assign to game servers.
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetNodePorts {
    /// Owning network.
    pub network_id: NetworkId,
    /// Target host.
    pub node_id: NodeId,
    /// Inclusive, non-overlapping process port intervals.
    pub ports: Vec<PortRange>,
}

impl Change for SetNodePorts {
    type Output = Node;

    fn preview(
        &self,
        tx: &impl ReadTransaction,
        _: &Store,
        scope: Boundary,
        _: Timestamp,
    ) -> Result<Prepared<Node>, ApiError> {
        scope.network(self.network_id)?;
        let ports = port_ranges(&self.ports)?;
        let mut s = Snapshot::load(tx, self.network_id)?;
        if held_ports(&s, self.node_id)
            .iter()
            .any(|port| !ports.iter().any(|r| (r.first..=r.last).contains(port)))
        {
            return Err(conflict(
                "Keep ports reserved by running servers and in-place upgrades",
            ));
        }
        let node = s
            .desired
            .nodes
            .get_mut(&self.node_id)
            .ok_or_else(|| missing("Unknown node"))?;
        let effects = impact(self.node_id, json!({"before": node.ports, "after": ports}));
        s.dirty = node.ports != ports;
        node.ports = ports;
        let output = node.clone();
        Ok(s.prepare(output, effects))
    }
}

/// Reserve a template name without publishing mutable contents.
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CreateTemplate {
    /// Owning network.
    pub network_id: NetworkId,
    /// Unique name.
    pub name: String,
}

impl CreateTemplate {
    /// Stable identity used to plan a group before its first publication.
    pub fn id_for(network: NetworkId, name: &str) -> TemplateId {
        TemplateId::from_ulid(child_id(network.into_ulid().into(), "template", name).into())
    }
}

impl Change for CreateTemplate {
    type Output = Template;

    fn preview(
        &self,
        tx: &impl ReadTransaction,
        _: &Store,
        scope: Boundary,
        _: Timestamp,
    ) -> Result<Prepared<Template>, ApiError> {
        scope.network(self.network_id)?;
        name(&self.name)?;
        let mut s = Snapshot::load(tx, self.network_id)?;
        let id = Self::id_for(self.network_id, &self.name);
        let template = Template {
            id,
            name: self.name.clone(),
            revisions: Default::default(),
        };
        if s.desired.templates.insert(id, template.clone()).is_some() {
            return Err(conflict("Template already exists"));
        }
        s.dirty = true;
        let effects = impact(id, &template);
        Ok(s.prepare(template, effects))
    }
}

/// Append a revision after resolving every referenced artifact.
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PublishTemplate {
    /// Owning network.
    pub network_id: NetworkId,
    /// Existing template.
    pub template_id: TemplateId,
    /// Immutable process inputs.
    pub manifest: Manifest,
}

impl Change for PublishTemplate {
    type Output = Revision;

    fn prepare_apply(&self, store: &Store, scope: Boundary) {
        if self.manifest.distro == "lobby" {
            self.prepare_maps(store, scope);
        }
    }

    fn preview_follow(
        &self,
        tx: &impl ReadTransaction,
        store: &Store,
        scope: Boundary,
        now: Timestamp,
        step: &crate::FollowStep,
    ) -> Result<Prepared<Revision>, ApiError> {
        if scope != Boundary::Installation {
            return Err(crate::forbidden());
        }
        if let Some((bound, project)) = step.map_publication(tx, store, self)? {
            return bound
                .preview(tx, store, project, now)
                .map(|prepared| prepared.map(|output| output.template));
        }
        self.preview(tx, store, scope, now)
    }

    fn component(&self) -> bool {
        self.manifest.game.is_some()
    }

    fn secret_grants(
        &self,
        _: &impl ReadTransaction,
        _: Boundary,
    ) -> Result<Vec<String>, ApiError> {
        Ok(self.manifest.secrets.clone())
    }

    fn preview(
        &self,
        tx: &impl ReadTransaction,
        store: &Store,
        scope: Boundary,
        now: Timestamp,
    ) -> Result<Prepared<Revision>, ApiError> {
        scope.network(self.network_id)?;
        if self.manifest.distro == "lobby"
            && let Some(bound) = crate::maps::published_lobby(tx, store, self)?
        {
            return bound
                .preview(tx, store, Boundary::Network(self.network_id), now)
                .map(|prepared| prepared.map(|output| output.template));
        }
        let (s, output, _) = self.publication(tx, store, scope)?;
        let effects = impact(self.template_id, &output);
        Ok(s.prepare(output, effects))
    }
}

impl PublishTemplate {
    pub(crate) fn publication(
        &self,
        tx: &impl ReadTransaction,
        store: &Store,
        scope: Boundary,
    ) -> Result<(Snapshot, Revision, atoll_world::ReleaseRuntime), ApiError> {
        scope.network(self.network_id)?;
        let mut s = Snapshot::load(tx, self.network_id)?;
        let template = s
            .desired
            .templates
            .get_mut(&self.template_id)
            .ok_or_else(|| missing("Unknown template"))?;
        crate::maps::reject_raw_map(&self.manifest)?;
        let runtime = self.manifest.validate_runtime(store, self.network_id)?;
        let revision = template.revisions.len() as u64 + 1;
        template.revisions.insert(revision, self.manifest.clone());
        let output = Revision {
            template_id: self.template_id,
            revision,
            manifest: self.manifest.clone(),
        };
        s.dirty = true;
        Ok((s, output, runtime))
    }
}

/// Create one scaling authority pinned to a published revision.
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CreateGroup {
    /// Owning network.
    pub network_id: NetworkId,
    /// Stable network-local name.
    pub name: String,
    /// Existing deployment environment.
    pub environment: String,
    /// Workload role.
    pub kind: GroupKind,
    /// Existing template.
    pub template_id: TemplateId,
    /// Published version to pin.
    pub revision: u64,
    /// One policy for this group.
    #[serde(default)]
    pub policy: Option<Policy>,
    /// Development sessions only. Drain after 1–86400 idle seconds, default 1800.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dev_idle_seconds: Option<u32>,
    /// Require current node inventory and enforce these placement constraints.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placement: Option<crate::PlacementPolicy>,
    /// Optional assertion, required to equal the template's limits.
    pub capacity: Option<Capacity>,
    /// Kraken environment to follow from the start, like
    /// `group.content.set`. Not for templates with writable worlds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub follow: Option<String>,
}

impl CreateGroup {
    /// Stable route ID for a planned group, before its template exists.
    pub fn id_for(network: NetworkId, name: &str) -> GroupId {
        GroupId::from_ulid(child_id(network.into_ulid().into(), "group", name).into())
    }

    fn proposed(&self, manifest: &Manifest) -> Group {
        Group {
            id: Self::id_for(self.network_id, &self.name),
            name: self.name.clone(),
            environment: self.environment.clone(),
            kind: self.kind,
            template_id: self.template_id,
            revision: self.revision,
            capacity: self
                .capacity
                .clone()
                .unwrap_or_else(|| manifest.capacity.clone()),
            policy: self.policy.unwrap_or_else(|| Policy::for_kind(self.kind)),
            dev_idle_seconds: self.dev_idle_seconds,
            counter: None,
            placement: self.placement.clone(),
            canary: None,
            content: None,
            rollout: None,
            manual: None,
        }
    }

    /// Simulate a launch against the current inventory, including the first
    /// cold start or the extra replica needed while the old build serves.
    /// The proposed revision exists only in this private planning snapshot.
    pub fn arena_placement(
        &self,
        tx: &impl ReadTransaction,
        scope: Boundary,
        now: Timestamp,
        manifest: Manifest,
    ) -> Result<ArenaPlacement, ApiError> {
        scope.network(self.network_id)?;
        name(&self.name)?;
        let mut s = Snapshot::load(tx, self.network_id)?;
        let proposed = self.proposed(&manifest);
        let id = proposed.id;
        let policy = proposed.policy;
        let group = s.desired.groups.entry(id).or_insert(proposed);
        if self.kind != GroupKind::Arena
            || group.kind != GroupKind::Arena
            || group.environment != self.environment
            || group.template_id != self.template_id
        {
            return Err(conflict("Check the arena group and its environment"));
        }
        group.revision = self.revision;
        group.policy = policy;
        let template = s
            .desired
            .templates
            .entry(self.template_id)
            .or_insert_with(|| Template {
                id: self.template_id,
                name: self.name.clone(),
                revisions: Default::default(),
            });
        if self.revision != template.revisions.len() as u64 + 1 {
            return Err(conflict("Check the next arena template revision"));
        }
        template.revisions.insert(self.revision, manifest);
        let target = crate::scaling::current_target(tx, &s, s.desired.group(id)?, now)?;
        let active = s
            .desired
            .assignments
            .values()
            .filter(|a| a.group_id == id && !a.phase(&s.observed).terminal());
        let constraints = crate::planner::Constraints {
            target: target.max(active.clone().count() as u32 + 1),
            ready: active
                .filter(|a| a.intent == Intent::Run && a.phase(&s.observed) == Phase::Ready)
                .map(|a| a.id)
                .collect(),
            ..Default::default()
        };
        let startup = simulate(
            &s.desired,
            &s.observed,
            id,
            now,
            None,
            Some(&constraints),
            |node_id| {
                crate::NodeHealth {
                    network_id: self.network_id,
                    node_id,
                }
                .latest_sample(tx)
            },
        )?;
        Ok(ArenaPlacement { target, startup })
    }
}

/// Effective demand and the placement needed to open one arena revision.
pub struct ArenaPlacement {
    /// Steady demand, including the group's ready buffer and waiting players.
    pub target: u32,
    /// Simulation including overlapping or first on-demand starts.
    pub startup: Reconciliation,
}

impl ArenaPlacement {
    /// A zero-demand group with no serving replicas can remain asleep.
    pub fn sleeping(&self) -> bool {
        self.target == 0 && self.startup.before.replicas == 0
    }
}

impl Change for CreateGroup {
    type Output = Group;

    fn prepare_apply(&self, store: &Store, scope: Boundary) {
        if self.kind == GroupKind::Lobby {
            self.prepare_maps(store, scope);
        }
    }

    fn secret_grants(
        &self,
        tx: &impl ReadTransaction,
        scope: Boundary,
    ) -> Result<Vec<String>, ApiError> {
        scope.network(self.network_id)?;
        let state = Snapshot::load(tx, self.network_id)?;
        Ok(state
            .desired
            .manifest(self.template_id, self.revision)?
            .secrets
            .clone())
    }

    fn preview(
        &self,
        tx: &impl ReadTransaction,
        store: &Store,
        scope: Boundary,
        now: Timestamp,
    ) -> Result<Prepared<Group>, ApiError> {
        scope.network(self.network_id)?;
        name(&self.name)?;
        let mut s = Snapshot::load(tx, self.network_id)?;
        let manifest = s.desired.manifest(self.template_id, self.revision)?;
        let mut group = self.proposed(manifest);
        let id = group.id;
        s.desired.check_dev_environment(&group)?;
        group.configure_idle()?;
        if let Some(follow) = &self.follow {
            let policy = crate::ContentPolicy::new(store, &s.desired, &group, follow, false)?;
            group.content = Some(policy);
        }
        if s.desired.groups.insert(id, group).is_some() {
            return Err(conflict("Group already exists"));
        }
        s.dirty = true;
        plan_group(
            s,
            tx,
            store,
            scope,
            id,
            now,
            crate::scaling::Mode::Reconcile,
        )
    }
}

/// Update a fixed count, or apply a manual override until a future instant.
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ScaleGroup {
    /// Owning network.
    pub network_id: NetworkId,
    /// Existing group.
    pub group_id: GroupId,
    /// Desired count.
    pub replicas: u32,
    /// Required for ready-buffer groups. Omit to update the fixed policy itself.
    pub expires_at: Option<Timestamp>,
}

impl Change for ScaleGroup {
    type Output = Group;

    fn prepare_apply(&self, store: &Store, scope: Boundary) {
        self.prepare_maps(store, scope);
    }

    fn preview(
        &self,
        tx: &impl ReadTransaction,
        store: &Store,
        scope: Boundary,
        now: Timestamp,
    ) -> Result<Prepared<Group>, ApiError> {
        scope.group(self.network_id, self.group_id)?;
        let mut s = Snapshot::load(tx, self.network_id)?;
        let group = s
            .desired
            .groups
            .get_mut(&self.group_id)
            .ok_or_else(|| missing("Unknown group"))?;
        let before = (group.policy, group.manual);
        match self.expires_at {
            Some(expires_at) if expires_at > now => {
                group.manual = Some(Override {
                    replicas: self.replicas,
                    expires_at,
                });
            }
            None if matches!(group.policy, Policy::Fixed { .. }) => {
                group.policy = Policy::Fixed {
                    replicas: self.replicas,
                };
                group.manual = None;
            }
            _ => {
                return Err(invalid(
                    "expires_at",
                    "Manual overrides require a future expiry",
                ));
            }
        }
        s.dirty = before != (group.policy, group.manual);
        let mode = if self.expires_at.is_none() {
            crate::scaling::Mode::FixedScale
        } else {
            crate::scaling::Mode::Reconcile
        };
        let mut prepared = plan_group(s, tx, store, scope, self.group_id, now, mode)?;
        prepared.impact.recovery.push(
            "Review group.get and instance.list. Plan group.scale with the previous fixed count or wait for the temporary override to expire.".into(),
        );
        Ok(prepared)
    }
}

impl Change for GroupRef {
    type Output = Group;

    fn prepare_apply(&self, store: &Store, scope: Boundary) {
        self.prepare_maps(store, scope);
    }

    fn preview(
        &self,
        tx: &impl ReadTransaction,
        store: &Store,
        scope: Boundary,
        now: Timestamp,
    ) -> Result<Prepared<Group>, ApiError> {
        scope.group(self.network_id, self.group_id)?;
        let s = Snapshot::load(tx, self.network_id)?;
        plan_group(
            s,
            tx,
            store,
            scope,
            self.group_id,
            now,
            crate::scaling::Mode::Reconcile,
        )
    }
}

pub(crate) fn plan_group(
    mut s: Snapshot,
    tx: &impl ReadTransaction,
    store: &Store,
    scope: Boundary,
    id: GroupId,
    now: Timestamp,
    mode: crate::scaling::Mode,
) -> Result<Prepared<Group>, ApiError> {
    let group = s
        .desired
        .groups
        .get_mut(&id)
        .ok_or_else(|| missing("Unknown group"))?;
    if group.canary.is_some() {
        return Err(conflict(
            "Promote or cancel the pending lobby canary before scaling",
        ));
    }
    if group
        .rollout
        .as_ref()
        .is_some_and(crate::Rollout::pauses_scaling)
    {
        return Err(conflict(
            "Finish or roll back the group's rollout before scaling",
        ));
    }
    if group.manual.is_some_and(|m| m.expires_at <= now) {
        group.manual = None;
        s.dirty = true;
    }
    let (forecast, plan) = crate::scaling::evaluate(tx, &s, id, now, mode)?;
    let group = s
        .desired
        .groups
        .get_mut(&id)
        .ok_or_else(|| missing("Unknown group"))?;
    let expiry = group.kind == GroupKind::Dev && mode != crate::scaling::Mode::FixedScale;
    if expiry && plan.actions.iter().any(|a| matches!(a, Action::Drain(_))) {
        // Persist the new target with the drain. A managed room can wake
        // another session, up to the old limit. Never reopen a staff-set zero.
        if let Policy::Fixed { replicas } = group.policy
            && plan.after.replicas < replicas
        {
            let settings = crate::queues::settings(tx, s.desired.network.id)?;
            group.policy = if settings
                .policy
                .rooms
                .iter()
                .any(|room| room.group == id && room.matchmaking.is_some())
            {
                Policy::ReadyBuffer {
                    ready: 0,
                    max: replicas,
                }
            } else {
                Policy::Fixed {
                    replicas: plan.after.replicas,
                }
            };
        }
        if let Some(manual) = &mut group.manual {
            manual.replicas = manual.replicas.min(plan.after.replicas);
        }
    }
    // Scale plans and saved receipts can be read with only a scale grant.
    let output = group.clone().without_placement_details();
    let scaling = crate::scaling::PendingEvents::from_plan(&plan, expiry);
    let starts = plan.actions.iter().filter_map(|action| match action {
        Action::Start(a) => Some(a),
        Action::Drain(_) | Action::Stop(_) => None,
    });
    s.maps.reserve(tx, store, &s.desired, starts)?;
    let mut effects = stage(&mut s, plan, now)?;
    if matches!(scope, Boundary::Group(_)) {
        s.hide_placement_details();
    }
    effects.changes["group"] = json!(output);
    effects.changes["forecast"] = json!(forecast);
    let mut result = s.prepare(output, effects);
    result.scaling = scaling;
    Ok(result)
}

/// One generation-specific shutdown instruction. The operation name selects
/// graceful drain or explicit stop, never an input-controlled risk flag.
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Shutdown<const STOP: bool> {
    /// Owning network.
    pub network_id: NetworkId,
    /// Parent group.
    pub group_id: GroupId,
    /// Selected instance.
    pub instance_id: InstanceId,
    /// Expected process lifetime.
    pub generation: u64,
}

impl<const STOP: bool> Change for Shutdown<STOP> {
    type Output = Assignment;

    fn preview(
        &self,
        tx: &impl ReadTransaction,
        _: &Store,
        scope: Boundary,
        now: Timestamp,
    ) -> Result<Prepared<Assignment>, ApiError> {
        scope.group(self.network_id, self.group_id)?;
        let mut s = Snapshot::load(tx, self.network_id)?;
        if let Some(canary) = &s.desired.group(self.group_id)?.canary
            && canary.candidate != self.instance_id
        {
            return Err(conflict(
                "Cancel the canary before withdrawing the serving lobby",
            ));
        }
        let intent = if STOP { Intent::Stop } else { Intent::Drain };
        let plan = simulate(
            &s.desired,
            &s.observed,
            self.group_id,
            now,
            Some((self.instance_id, self.generation, intent)),
            None,
            |_| Ok(None),
        )?;
        let mut effects = stage(&mut s, plan, now)?;
        effects.recovery.push(
            "Confirm exit in instance.list, then plan group.reconcile to restore capacity under the current policy.".into(),
        );
        if STOP {
            // The registry adds the mandatory destructive approval itself.
            effects.approvals.retain(|grant| grant != "ops.production");
        }
        let output = s
            .desired
            .assignments
            .get(&self.instance_id)
            .ok_or_else(|| missing("Unknown instance"))?
            .clone();
        Ok(s.prepare(output, effects))
    }
}

pub(crate) fn stage(
    s: &mut Snapshot,
    plan: Reconciliation,
    now: Timestamp,
) -> Result<Impact, ApiError> {
    let group = s.desired.group(plan.group_id)?;
    let env = s
        .desired
        .environments
        .get(&group.environment)
        .ok_or_else(|| missing("Unknown deployment environment"))?;
    let mut effects = impact(group.id, &plan);
    if env.production {
        effects.approvals.push("ops.production".into());
    }
    effects.cost = Some(match plan.incremental_monthly_cents {
        Some(0) => "0 EUR/month incremental on existing fixed-price hosts".into(),
        _ => "Unknown monthly cost (missing host price)".into(),
    });
    effects.warnings.clone_from(&plan.blocked);
    // A rollout can stage several plans. Keep the first failed placement
    // even if a later step can proceed.
    if s.blocked.is_none() {
        s.blocked = plan.placement_error();
    }
    for action in plan.actions {
        let a = action.assignment();
        effects.resources.push(a.id.to_string());
        if matches!(action, Action::Start(_)) {
            for (phase, reason) in [
                (Phase::Pending, "replica requested"),
                (Phase::Assigned, "placement reserved"),
            ] {
                s.record(
                    a.id,
                    Transition {
                        generation: a.generation,
                        node_id: a.node_id,
                        phase,
                        at: now,
                        reason: reason.into(),
                        outcome: None,
                    },
                );
            }
        }
        s.desired.assignments.insert(a.id, a.clone());
        s.dirty = true;
    }
    Ok(effects)
}

/// Report one acknowledged transition from a specific enrolled node.
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Report {
    /// Owning network.
    pub network_id: NetworkId,
    /// Must be bound to the calling node credential.
    pub node_id: NodeId,
    /// Logical replica.
    pub instance_id: InstanceId,
    /// Process lifetime being acknowledged.
    pub generation: u64,
    /// New observed state.
    pub phase: Phase,
    /// Short reason code, without logs or operator-entered data.
    pub reason: String,
    /// If supplied by the runtime, limits must match the published revision.
    pub capacity: Option<Capacity>,
    /// Verified world revision restored for this generation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<String>")]
    pub map: Option<BlobId>,
    /// Final engine acknowledgement, if received before process exit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<RuntimeOutcome>,
    /// Request a fresh generation after confirmed abnormal exit.
    #[serde(default)]
    pub restart: bool,
}

impl Report {
    const BUSY_PORT: &'static str = "port_busy_";

    /// Reason code for an agent that found a spare before preparing a
    /// launch. The next assignment poll tells it which port to use.
    pub fn busy_port(spare: u16) -> String {
        format!("{}{spare}", Self::BUSY_PORT)
    }

    // Both a preflight proposal and a retry after the final monitor probe
    // are checked against all live reservations in the writer's snapshot.
    fn spare_port(s: &Snapshot, a: &Assignment, proposal: Option<u16>) -> Option<u16> {
        let node = s.desired.nodes.get(&a.node_id)?;
        let held = held_ports(s, a.node_id);
        if let Some(port) = proposal {
            return (!held.contains(&port)
                && node
                    .ports
                    .iter()
                    .any(|r| (r.first..=r.last).contains(&port)))
            .then_some(port);
        }
        // Walk forward across retries instead of bouncing between two
        // occupied sockets. Wrap around for the last port in a range.
        let mut free = node
            .ports
            .iter()
            .flat_map(|r| r.first..=r.last)
            .filter(|port| !held.contains(port));
        free.clone()
            .find(|&port| port > a.port)
            .or_else(|| free.next())
    }

    // A crash can happen before the first PID report. Only explicit failures
    // of preparation or spawn can exclude opening the world.
    fn failed_before_start(&self, before: Phase) -> bool {
        before == Phase::Preparing
            && self.phase == Phase::Failed
            && self.outcome.is_none()
            && (self.reason.starts_with("missing_secret_")
                || matches!(
                    self.reason.as_str(),
                    "secret_unavailable"
                        | "secret_access_denied"
                        | "secret_rotated"
                        | "protocol_mismatch"
                        | "incompatible_runtime"
                        | "artifact_corrupt"
                        | "artifact_unavailable"
                        | "staging_failed"
                        | "invalid_configuration"
                        | "invalid_manifest"
                        | "unsafe_instance_path"
                        | "isolation_failed"
                        | "unsupported_map_snapshot"
                        | "distro_mismatch"
                        | "content_forbidden"
                        | "content_rejected"
                        | "content_unavailable"
                        | "content_staging_failed"
                        | "secret_handoff_failed"
                        | "log_setup_failed"
                        | "port_busy"
                        | "link_setup_failed"
                        | "spawn_failed"
                ))
    }
}

impl Change for Report {
    type Output = Transition;

    fn prepare_apply(&self, store: &Store, scope: Boundary) {
        if self.restart && self.phase == Phase::Failed {
            self.prepare_maps(store, scope);
        }
    }

    fn preview(
        &self,
        tx: &impl ReadTransaction,
        store: &Store,
        scope: Boundary,
        now: Timestamp,
    ) -> Result<Prepared<Transition>, ApiError> {
        let mut s = Snapshot::for_node(tx, scope, self.network_id, self.node_id)?;
        let a = s
            .desired
            .assignments
            .get(&self.instance_id)
            .filter(|a| a.node_id == self.node_id)
            .ok_or_else(forbidden)?;
        if a.generation != self.generation {
            return Err(conflict("Stale instance generation"));
        }
        if self.reason.is_empty()
            || self.reason.len() > 48
            || !self
                .reason
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"_-".contains(&b))
        {
            return Err(invalid(
                "reason",
                "Supply a short lowercase diagnostic code",
            ));
        }
        if let Some(capacity) = &self.capacity {
            let group = s.desired.group(a.group_id)?;
            s.desired
                .manifest(a.template_id, a.revision)?
                .validate_group(group.kind, capacity)?;
        }
        if let Some(outcome) = &self.outcome {
            let writable =
                s.desired.manifest(a.template_id, a.revision)?.world == WorldPolicy::Writable;
            // A process can crash after reporting a successful checkpoint.
            if !self.phase.terminal()
                || !(outcome.valid_for(RuntimePhase::Stopped, writable)
                    || self.phase == Phase::Failed
                        && outcome.valid_for(RuntimePhase::Failed, writable))
            {
                return Err(invalid("outcome", "Check terminal status and world policy"));
            }
        }
        let phase = a.phase(&s.observed);
        let spare = if phase == Phase::Assigned
            && self.phase == Phase::Preparing
            && let Some(port) = self.reason.strip_prefix(Self::BUSY_PORT)
        {
            let port = port
                .parse()
                .map_err(|_| invalid("reason", "Invalid spare port"))?;
            Some(
                Self::spare_port(&s, a, Some(port))
                    .ok_or_else(|| conflict("The spare port is unavailable on this node"))?,
            )
        } else {
            None
        };
        if let Some(revision) = self.map {
            if self.phase != Phase::Ready
                || a.intent != Intent::Run
                || phase.terminal()
                || !matches!(
                    s.desired.group(a.group_id)?.kind,
                    GroupKind::Lobby | GroupKind::Arena | GroupKind::Dev
                )
                || crate::maps::assigned_manifest(tx, &s.desired, a)?.map != Some(revision)
            {
                return Err(conflict(
                    "Map acknowledgement differs from the active assignment",
                ));
            }
            s.maps.confirm_arena(tx, a, revision)?;
        }
        s.maps.report(tx, self.network_id, a, self.phase)?;
        if self.restart
            && (self.phase != Phase::Failed || a.intent != Intent::Run || phase.terminal())
        {
            return Err(conflict("Only a failed running assignment may restart"));
        }
        let group = s.desired.group(a.group_id)?;
        let trial = group.canary.clone();
        let port_taken = self.reason == "port_busy" && self.failed_before_start(phase);
        let candidate = trial.as_ref().is_some_and(|c| c.matches(a))
            || crate::rollout::blocks_restart(group, a, port_taken);
        let again = if port_taken {
            a.port_tries < PORT_TRIES
        } else {
            a.restarts < MAX_RESTARTS
        };
        let canary_group = a.group_id;
        let reported = a.clone();
        let mut replacement = if self.restart
            && !candidate
            && again
            && crate::planner::can_restart(tx, now, &s.desired, &s.observed, a)?
        {
            Some(Assignment {
                generation: a
                    .generation
                    .checked_add(1)
                    .ok_or_else(|| conflict("Instance generation exhausted"))?,
                restarts: a.restarts + u32::from(!port_taken),
                port_tries: if port_taken { a.port_tries + 1 } else { 0 },
                port: if port_taken {
                    Self::spare_port(&s, a, None).unwrap_or(a.port)
                } else {
                    a.port
                },
                ..a.clone()
            })
        } else {
            None
        };
        let mut warnings = Vec::new();
        if replacement.is_some()
            && let Some(reason) =
                crate::rollout::rollback_blocker(tx, &s.desired, a.group_id, a.revision)?
        {
            replacement = None;
            warnings.push(format!(
                "Restart blocked. {reason} Use game.launch with a different release."
            ));
        }
        if let Some(next) = &replacement
            && !s.maps.restart(tx, store, &s.desired, next)?
        {
            replacement = None;
            warnings.push(
                "Restart blocked. Check the template and its map variants before reconciling."
                    .into(),
            );
        }
        // The wire accepts only short codes. Render the explanation from
        // trusted template data, never from a node-provided message.
        let reason = if let Some(index) = self.reason.strip_prefix("missing_secret_") {
            let manifest = s.desired.manifest(a.template_id, a.revision)?;
            let secret = index
                .parse::<usize>()
                .ok()
                .filter(|_| self.phase == Phase::Failed)
                .and_then(|i| manifest.secrets.get(i))
                .ok_or_else(|| invalid("reason", "Unknown template secret"))?;
            let template = s
                .desired
                .templates
                .get(&a.template_id)
                .ok_or_else(forbidden)?;
            crate::missing_secret(secret, &template.name)
        } else {
            self.reason.clone()
        };
        let mut effects = impact(
            self.instance_id,
            json!({
                "generation": self.generation, "before": phase, "after": self.phase, "reason": reason,
                "replacement": replacement,
            }),
        );
        effects.warnings = warnings;
        // Other replicas can finish booting between plan and apply. A
        // proposed port is rechecked above before this transition commits.
        let observed = json!({
            "assignment": a,
            "last": s.observed.get(&self.instance_id),
        });
        let output = if phase == self.phase
            && let Some(previous) = s.observed.get(&self.instance_id)
            && previous.generation == self.generation
            && previous.reason == reason
            && previous.outcome == self.outcome
        {
            previous.clone()
        } else {
            if !phase.can_report(self.phase, a.intent) {
                return Err(conflict(
                    "Invalid lifecycle transition for this instruction",
                ));
            }
            let transition = Transition {
                generation: self.generation,
                node_id: self.node_id,
                phase: self.phase,
                reason,
                outcome: self.outcome.clone(),
                at: now,
            };
            s.record(self.instance_id, transition.clone());
            transition
        };
        if let Some(port) = spare {
            effects.changes["port"] = json!({"before": reported.port, "after": port});
            s.desired
                .assignments
                .get_mut(&self.instance_id)
                .ok_or_else(forbidden)?
                .port = port;
            s.dirty = true;
        }
        if let Some(next) = replacement {
            for (phase, reason) in [
                (Phase::Pending, "restart_requested"),
                (Phase::Assigned, "restart_backoff"),
            ] {
                s.record(
                    next.id,
                    Transition {
                        generation: next.generation,
                        node_id: next.node_id,
                        phase,
                        at: now,
                        reason: reason.into(),
                        outcome: None,
                    },
                );
            }
            crate::rollout::follow_retry(&mut s, &reported, &next);
            s.desired.assignments.insert(next.id, next);
            s.dirty = true;
        }
        if let Some(trial) = trial
            && self.phase.terminal()
            && (candidate
                || trial.serving == self.instance_id && trial.serving_generation == self.generation)
        {
            // The loss of either lifetime invalidates this exact trial.
            // A retry of the serving process retains the original revision.
            // Withdraw the isolated process without releasing its reservation
            // until the agent confirms exit for that generation.
            s.desired
                .groups
                .get_mut(&canary_group)
                .ok_or_else(|| missing("Unknown group"))?
                .canary = None;
            s.desired
                .assignments
                .get_mut(&trial.candidate)
                .filter(|a| trial.matches(a))
                .ok_or_else(|| missing("Unknown candidate assignment"))?
                .intent = Intent::Stop;
            effects.changes["canary_ended"] =
                json!({"candidate":trial.candidate,"generation":trial.generation});
            s.dirty = true;
        }
        if let Some(rollback) = crate::rollout::check_report(
            tx,
            &mut s,
            &reported,
            self.phase,
            self.failed_before_start(phase),
            self.restart,
            now,
        )? {
            effects.changes["rollout_rolled_back"] = rollback;
        }
        let mut prepared = s.prepare(output, effects);
        prepared.observed = observed;
        Ok(prepared)
    }
}

/// Safety ceiling for automatic retries before an operator must reconcile.
pub const MAX_RESTARTS: u32 = 8;

/// How many other ports a server gets in a row when each one was taken. That
/// says nothing about the server, so it costs none of its restarts.
const PORT_TRIES: u32 = 3;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refused_folder_or_isolation_never_counts_as_an_opened_world() {
        let failed = |reason: &str| Report {
            network_id: NetworkId::generate(),
            node_id: NodeId::generate(),
            instance_id: InstanceId::generate(),
            generation: 1,
            phase: Phase::Failed,
            reason: reason.into(),
            capacity: None,
            map: None,
            outcome: None,
            restart: false,
        };
        for reason in [
            "invalid_manifest",
            "unsafe_instance_path",
            "isolation_failed",
        ] {
            assert!(failed(reason).failed_before_start(Phase::Preparing));
            assert!(!failed(reason).failed_before_start(Phase::Starting));
        }
        assert!(!failed("process_exit").failed_before_start(Phase::Preparing));
    }
}
