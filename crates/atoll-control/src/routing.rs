//! Network-scoped routing publications. Each head points at an immutable row.
//! Read the head and directory in one transaction for reproducible simulation.

use atoll_routing::{
    CompiledPolicy, Decision, FieldError, Replica, RouteRequest, RuleSet, ValidationErrors,
};
use atoll_store::{ReadTransaction, Store, Table, WriteTransaction, WriteTx};
use atoll_types::{ApiError, ErrorCode, Impact, NetworkId, Timestamp};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::{
    Boundary, Change, GroupKind, Instance, Intent, ListInstances, Phase, Prepared, Query,
    RUNTIME_LEASE, RuntimePhase, conflict, invalid, missing,
    repository::{NETWORKS, Snapshot},
};

const HEAD: Table<NetworkId, u64> = Table::new("control.routing_head", 1);
const REVISIONS: Table<(NetworkId, u64), RoutingPublication> =
    Table::new("control.routing_revisions", 1);

/// One complete policy. Revision zero is the built-in policy before the first publication.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RoutingPublication {
    /// Monotonic within this network.
    pub revision: u64,
    /// Ordered rule source.
    pub policy: RuleSet,
    /// Controller acceptance time. The built-in policy has no timestamp.
    pub published_at: Option<Timestamp>,
}

impl RoutingPublication {
    /// Build an immutable policy before replacing a proxy's directory snapshot.
    pub fn compile(&self) -> Result<CompiledPolicy, ApiError> {
        CompiledPolicy::compile(self.revision, &self.policy)
            .map_err(|errors| validation_error("policy", errors))
    }
}

fn fields(prefix: &str, errors: ValidationErrors) -> Vec<FieldError> {
    errors
        .errors
        .into_iter()
        .map(|mut field| {
            field.path = format!("{prefix}.{}", field.path);
            field
        })
        .collect()
}

fn validation_error(prefix: &str, errors: ValidationErrors) -> ApiError {
    let errors = fields(prefix, errors);
    let paths: Vec<_> = errors.iter().map(|error| &error.path).collect();
    let mut error = ApiError::new(ErrorCode::InvalidInput, "Check the routing fields");
    error.details = json!({"field_paths": paths, "errors": errors});
    error
}

pub(crate) fn authorize(
    tx: &impl ReadTransaction,
    scope: Boundary,
    network: NetworkId,
) -> Result<(), ApiError> {
    scope.network(network)?;
    if !tx
        .get(NETWORKS, &())?
        .is_some_and(|row| row.value.contains_key(&network))
    {
        return Err(missing("Unknown network"));
    }
    Ok(())
}

fn publication(
    tx: &impl ReadTransaction,
    network: NetworkId,
    revision: u64,
) -> Result<RoutingPublication, ApiError> {
    if revision == 0 {
        return Ok(RoutingPublication::default());
    }
    tx.get(REVISIONS, &(network, revision))?
        .map(|row| row.value)
        .ok_or_else(|| ApiError::new(ErrorCode::Unavailable, "Missing routing revision"))
}

/// Read the active policy for a network.
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GetRoutingPolicy {
    /// Owning network.
    pub network_id: NetworkId,
}

impl Query for GetRoutingPolicy {
    type Output = RoutingPublication;

    fn query(&self, tx: &impl ReadTransaction, scope: Boundary) -> Result<Self::Output, ApiError> {
        authorize(tx, scope, self.network_id)?;
        let revision = tx.get(HEAD, &self.network_id)?.map_or(0, |row| row.value);
        publication(tx, self.network_id, revision)
    }
}

/// Read an exclusive page of published policies in descending revision order.
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RoutingHistory {
    /// Owning network.
    pub network_id: NetworkId,
    /// Return revisions strictly older than this revision.
    pub before: Option<u64>,
    /// From 1 to 100. Defaults to 20.
    pub limit: Option<u16>,
}

impl Query for RoutingHistory {
    type Output = Vec<RoutingPublication>;

    fn query(&self, tx: &impl ReadTransaction, scope: Boundary) -> Result<Self::Output, ApiError> {
        authorize(tx, scope, self.network_id)?;
        let limit = self.limit.unwrap_or(20);
        if !(1..=100).contains(&limit) {
            return Err(invalid("limit", "Request between 1 and 100 revisions"));
        }
        let active = tx.get(HEAD, &self.network_id)?.map_or(0, |row| row.value);
        let last = self
            .before
            .map_or(active, |before| active.min(before.saturating_sub(1)));
        (1..=last)
            .rev()
            .take(usize::from(limit))
            .map(|revision| publication(tx, self.network_id, revision))
            .collect()
    }
}

/// Test a proposed policy without creating a plan.
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ValidateRoutingPolicy {
    /// Owning network.
    pub network_id: NetworkId,
    /// Complete replacement policy.
    pub policy: RuleSet,
}

/// Diagnostics for all rejected policy fields.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct RoutingValidation {
    /// Empty when compilation succeeded.
    pub errors: Vec<FieldError>,
}

impl Query for ValidateRoutingPolicy {
    type Output = RoutingValidation;

    fn query(&self, tx: &impl ReadTransaction, scope: Boundary) -> Result<Self::Output, ApiError> {
        authorize(tx, scope, self.network_id)?;
        Ok(RoutingValidation {
            errors: match CompiledPolicy::compile(0, &self.policy) {
                Ok(_) => Vec::new(),
                Err(errors) => fields("policy", errors),
            },
        })
    }
}

/// Replace the routing policy of a network if its active revision still matches.
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PublishRoutingPolicy {
    /// Owning network.
    pub network_id: NetworkId,
    /// Use zero for the first publication.
    pub expected_revision: u64,
    /// Complete replacement policy.
    pub policy: RuleSet,
}

pub(crate) struct PendingPublication {
    head_version: u64,
    publication: RoutingPublication,
}

impl PendingPublication {
    pub(crate) fn commit(&self, tx: &mut WriteTx, network: NetworkId) -> Result<(), ApiError> {
        let revision = self.publication.revision;
        tx.put(REVISIONS, &(network, revision), &self.publication, Some(0))?;
        tx.put(HEAD, &network, &revision, Some(self.head_version))?;
        Ok(())
    }
}

impl Change for PublishRoutingPolicy {
    type Output = RoutingPublication;

    fn preview(
        &self,
        tx: &impl ReadTransaction,
        _: &Store,
        scope: Boundary,
        now: Timestamp,
    ) -> Result<Prepared<Self::Output>, ApiError> {
        scope.network(self.network_id)?;
        let state = Snapshot::load(tx, self.network_id)?;
        let (head_version, active) = tx
            .get(HEAD, &self.network_id)?
            .map(|row| (row.version, row.value))
            .unwrap_or_default();
        if self.expected_revision != active {
            return Err(conflict(
                "Routing policy changed. Refresh the active revision",
            ));
        }
        let revision = active
            .checked_add(1)
            .ok_or_else(|| conflict("Routing revisions exhausted"))?;
        let publication = RoutingPublication {
            revision,
            policy: self.policy.clone(),
            published_at: Some(now),
        };
        publication.compile()?;
        let mut impact = Impact {
            resources: vec![self.network_id.to_string()],
            changes: json!({"previous_revision": active, "revision": revision, "policy": self.policy}),
            recovery: vec!["Publish the preceding policy against the new active revision.".into()],
            ..Impact::default()
        };
        if state
            .desired
            .environments
            .values()
            .any(|env| env.production)
        {
            impact.approvals.push("ops.production".into());
        }
        let mut prepared = state.prepare(publication.clone(), impact);
        // Heartbeats and placement churn do not invalidate a reviewed policy.
        prepared.observed = json!({"routing_revision": active});
        prepared.routing = Some(Box::new(PendingPublication {
            head_version,
            publication,
        }));
        Ok(prepared)
    }
}

/// Replay a hypothetical join or move without consulting any live admission service.
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SimulateRoute {
    /// Owning network.
    pub network_id: NetworkId,
    /// Hypothetical request facts, never used to authorize an actual move.
    pub request: RouteRequest,
}

impl Query for SimulateRoute {
    type Output = Decision;

    fn query(&self, tx: &impl ReadTransaction, scope: Boundary) -> Result<Self::Output, ApiError> {
        let network_id = self.network_id;
        scope.network(network_id)?;
        self.request
            .validate()
            .map_err(|errors| validation_error("request", errors))?;
        let policy = GetRoutingPolicy { network_id }
            .query(tx, scope)?
            .compile()?;
        let now = Timestamp::now();
        let directory = ListInstances {
            network_id,
            group_id: None,
        }
        .at(tx, scope, now)?;
        let pressure = crate::admission::pressure(tx, network_id, now)?;
        let replicas: Vec<_> = directory
            .iter()
            .map(|instance| {
                let mut replica = instance.routing_replica(now);
                pressure.apply(&mut replica, true);
                replica
            })
            .collect();
        let seconds = u64::try_from(now.into_jiff().as_second())
            .map_err(|_| ApiError::new(ErrorCode::Unavailable, "Invalid routing clock"))?;
        Ok(policy.evaluate(&self.request, &replicas, seconds))
    }
}

impl Instance {
    /// Project the same generation, lease and occupancy for both simulation and the proxy feed.
    /// Keep unavailable replicas in the snapshot so their exclusions can be explained.
    pub fn routing_replica(&self, now: Timestamp) -> Replica {
        let runtime = self.runtime.as_ref();
        let lease_until = self
            .live_at
            .or(self.runtime_at)
            .and_then(|at| at.checked_add(RUNTIME_LEASE))
            .and_then(|at| u64::try_from(at.into_jiff().as_second()).ok());
        let phase = runtime.map(|report| report.phase);
        // A serving process can host a match already in progress. Never
        // infer "waiting" from occupancy or accept a game phase on a build host.
        let game = matches!(self.group_kind, Some(GroupKind::Game | GroupKind::Arena))
            || (self.group_kind == Some(GroupKind::Dev)
                && runtime.is_some_and(|r| r.arena.is_some()));
        Replica {
            replica: self.assignment.id.to_string(),
            generation: self.assignment.generation,
            group: self.assignment.group_id.to_string(),
            lobby: self.group_kind == Some(GroupKind::Lobby),
            online: lease_until.is_some()
                && self.phase != Phase::Stopped
                && phase != Some(RuntimePhase::Stopped),
            ready: self.serving_runtime(now).is_some_and(|report| {
                report.capabilities.contains("java")
                    && report.capabilities.contains("velocity")
                    && (!game
                        || report.game_phase.is_some()
                        || (matches!(self.group_kind, Some(GroupKind::Arena | GroupKind::Dev))
                            && report.arena.is_some()
                            && report.capabilities.contains(crate::ARENA_CAPABILITY)))
            }),
            draining: self.assignment.intent != Intent::Run
                || self.retiring
                || matches!(self.phase, Phase::Draining | Phase::Saving)
                || matches!(phase, Some(RuntimePhase::Draining | RuntimePhase::Saving)),
            failed: self.phase == Phase::Failed || phase == Some(RuntimePhase::Failed),
            blocked: self.canary
                || matches!(
                    self.group_kind,
                    None | Some(GroupKind::Proxy | GroupKind::Limbo)
                ),
            lease_until,
            // A lifecycle transition may briefly have no matching heartbeat.
            // Control persists a live activation together with its heartbeat,
            // so that gap cannot take players back to the previous release.
            release: runtime
                .filter(|report| report.phase.accepting())
                .and_then(|report| report.release)
                .or(self.content_release)
                .map(|id| id.to_string()),
            phase: runtime
                .filter(|_| game)
                .and_then(|report| report.game_phase.clone()),
            exclusive: self.exclusive && self.group_kind == Some(GroupKind::Game),
            capacity: runtime.map_or(0, |report| report.connection_limit),
            connections: runtime.and_then(|report| report.connections),
            participant_limit: runtime.map(|report| report.participant_limit),
            participants: runtime.and_then(|report| report.participants),
            spectator_limit: self.spectator_limit,
            ..Replica::default()
        }
    }
}
