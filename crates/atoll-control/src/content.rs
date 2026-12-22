//! Content releases on deployed servers: which release a group follows and
//! which lifetime may provision its pinned release.
//!
//! A group can follow a Kraken environment. The installation's controller
//! then publishes a template revision whose `content_release` is that
//! environment's current release and rolls the group to it, so every
//! instance still runs an exact, immutable pin. Without a policy the
//! template revision's own pin applies, which may be none.

use atoll_kraken::Kraken;
use atoll_store::{ReadTransaction, Store, WriteTx};
use atoll_types::{
    ApiError, ErrorCode, GroupId, Impact, InstanceId, NetworkId, NodeId, ReleaseId, Timestamp,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::{
    Boundary, Change, Group, Manifest, Prepared, forbidden, invalid, repository::Snapshot,
};

/// Follow the current release of one Kraken environment.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ContentPolicy {
    /// Kraken environment, such as `dev` or `production`.
    pub follow: String,
    /// Why the environment's current release has not reached the group.
    /// Absent once the group follows it, or while a rollout is under way.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked: Option<FollowBlock>,
}

/// A followed release the controller could not pin.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct FollowBlock {
    /// Release the group should run.
    pub release: ReleaseId,
    /// Stable error category.
    pub code: ErrorCode,
    /// What an operator has to correct.
    pub message: String,
    /// The controller tries again on its own. Otherwise it waits for another
    /// release or for `group.content.set`.
    pub retrying: bool,
}

/// Set or clear the content release policy of one group.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetContentPolicy {
    /// Owning network.
    pub network_id: NetworkId,
    /// Existing group.
    pub group_id: GroupId,
    /// Kraken environment to follow. Omit to keep the revision's own pin.
    #[serde(default)]
    pub follow: Option<String>,
}

impl Change for SetContentPolicy {
    type Output = Group;

    fn preview(
        &self,
        tx: &impl ReadTransaction,
        store: &Store,
        scope: Boundary,
        _: Timestamp,
    ) -> Result<Prepared<Group>, ApiError> {
        scope.group(self.network_id, self.group_id)?;
        if let Some(name) = &self.follow {
            Kraken::new(store.clone(), self.network_id)
                .environment(name)
                .map_err(|error| {
                    if error.code == ErrorCode::NotFound || error.code == ErrorCode::InvalidInput {
                        invalid("follow", "Select an existing Kraken environment")
                    } else {
                        error
                    }
                })?;
        }
        let mut s = Snapshot::load(tx, self.network_id)?;
        let group = s
            .desired
            .groups
            .get_mut(&self.group_id)
            .ok_or_else(|| crate::missing("Unknown group"))?;
        let content = self.follow.clone().map(|follow| ContentPolicy {
            follow,
            blocked: None,
        });
        s.dirty = group.content != content;
        group.content = content;
        let output = group.clone();
        let impact = Impact {
            resources: vec![self.group_id.to_string()],
            changes: json!({"group_id": self.group_id, "follow": self.follow}),
            recovery: vec![
                "Plan group.content.set again with the previous environment or none".into(),
            ],
            ..Impact::default()
        };
        Ok(s.prepare(output, impact))
    }
}

/// The exact content release of one running lifetime, requested by its node.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProvisionContent {
    /// Network containing the deployment.
    pub network_id: NetworkId,
    /// Registered node requesting the release.
    pub node_id: NodeId,
    /// Exact instance being prepared.
    pub instance_id: InstanceId,
    /// Reject retired, stopped or reassigned generations.
    pub generation: u64,
}

impl ProvisionContent {
    /// Authorize the lifetime and return its pinned release, if any.
    pub fn release(
        &self,
        tx: &impl ReadTransaction,
        scope: Boundary,
    ) -> Result<Option<ReleaseId>, ApiError> {
        Ok(assigned(
            tx,
            scope,
            (self.network_id, self.node_id),
            (self.instance_id, self.generation),
        )?
        .content_release)
    }
}

/// Manifest of a current, running lifetime assigned to the calling node.
pub(crate) fn assigned(
    tx: &impl ReadTransaction,
    scope: Boundary,
    (network_id, node_id): (NetworkId, NodeId),
    (instance_id, generation): (InstanceId, u64),
) -> Result<Manifest, ApiError> {
    let s = Snapshot::for_node(tx, scope, network_id, node_id)?;
    let a = s
        .desired
        .assignments
        .get(&instance_id)
        .filter(|a| a.node_id == node_id)
        .ok_or_else(forbidden)?;
    if a.generation != generation
        || a.intent != crate::Intent::Run
        || a.phase(&s.observed).terminal()
    {
        return Err(crate::conflict(
            "Assignment changed during artifact transfer",
        ));
    }
    crate::maps::assigned_manifest(tx, &s.desired, a)
}

/// One group whose followed environment moved to another release. The
/// controller publishes `manifest` as a new revision, or reuses `revision`
/// when an earlier pass already published it, then begins a rollout.
#[derive(Clone, Debug)]
pub struct FollowStep {
    /// Owning network.
    pub network_id: NetworkId,
    /// Following group.
    pub group_id: GroupId,
    /// The group's template.
    pub template_id: atoll_types::TemplateId,
    /// Revision the group serves now.
    pub expected_revision: u64,
    /// An existing revision with exactly this manifest, if any.
    pub revision: Option<u64>,
    /// The serving manifest with the followed release pinned.
    pub manifest: Manifest,
    /// The release the environment points to.
    pub release: ReleaseId,
}

/// Show on the group why its followed release was not pinned, or clear an
/// earlier reason. Unchanged reasons do not write. For the installation's
/// controller only, like the scaling pass.
pub fn record_follow(
    tx: &mut WriteTx,
    (network_id, group_id): (NetworkId, GroupId),
    blocked: Option<(ReleaseId, &ApiError)>,
) -> Result<(), ApiError> {
    let mut s = Snapshot::load(tx, network_id)?;
    let Some(policy) = s
        .desired
        .groups
        .get_mut(&group_id)
        .and_then(|group| group.content.as_mut())
    else {
        return Ok(());
    };
    let blocked = blocked.map(|(release, error)| FollowBlock {
        release,
        code: error.code,
        message: error.message.clone(),
        retrying: !matches!(
            error.code,
            ErrorCode::InvalidInput | ErrorCode::NotFound | ErrorCode::Forbidden
        ),
    });
    if policy.blocked == blocked {
        return Ok(());
    }
    policy.blocked = blocked;
    s.dirty = true;
    s.prepare((), Impact::default()).commit(tx)
}

/// The controller's work for one pass.
#[derive(Clone, Debug, Default)]
pub struct Follows {
    /// Groups that need another release.
    pub steps: Vec<FollowStep>,
    /// Groups that run the followed release but still show an old reason.
    pub settled: Vec<(NetworkId, GroupId)>,
}

/// Groups whose followed environment points to a release other than their
/// serving pin. A group waits while a canary, a running or halted rollout or
/// a manual override is pending, so a failed rollout keeps the previous
/// instances serving until an operator acts.
pub fn pending_follows(
    tx: &impl ReadTransaction,
    store: &Store,
    now: Timestamp,
) -> Result<Follows, ApiError> {
    let mut follows = Follows::default();
    let Some(networks) = tx.get(crate::repository::NETWORKS, &())? else {
        return Ok(follows);
    };
    for &network_id in networks.value.keys() {
        let s = Snapshot::load(tx, network_id)?;
        let cms = Kraken::new(store.clone(), network_id);
        for group in s.desired.groups.values() {
            let Some(policy) = &group.content else {
                continue;
            };
            if group.canary.is_some()
                || group
                    .rollout
                    .as_ref()
                    .is_some_and(crate::Rollout::pauses_scaling)
                || group.manual.is_some_and(|m| m.expires_at > now)
            {
                continue;
            }
            let Ok(environment) = cms.environment(&policy.follow) else {
                continue;
            };
            let Some(release) = environment.active else {
                continue;
            };
            let serving = s.desired.manifest(group.template_id, group.revision)?;
            if serving.content_release == Some(release) {
                if policy.blocked.is_some() {
                    follows.settled.push((network_id, group.id));
                }
                continue;
            }
            if policy
                .blocked
                .as_ref()
                .is_some_and(|b| b.release == release && !b.retrying)
            {
                continue;
            }
            let manifest = follow(&cms, serving, release)?;
            let revision = s.desired.templates.get(&group.template_id).and_then(|t| {
                t.revisions
                    .iter()
                    .find(|(_, m)| **m == manifest)
                    .map(|(revision, _)| *revision)
            });
            // A rollout to this pin that rolled back stays the last word until
            // the environment moves again or an operator rolls the group. One
            // that only a shutdown interrupted starts again.
            if revision.is_some()
                && group.rollout.as_ref().is_some_and(|r| {
                    r.status == crate::RolloutStatus::RolledBack
                        && Some(r.to) == revision
                        && r.failure
                            .as_ref()
                            .is_none_or(|f| f.gate != crate::GateFailure::Interrupted)
                })
            {
                continue;
            }
            follows.steps.push(FollowStep {
                network_id,
                group_id: group.id,
                template_id: group.template_id,
                expected_revision: group.revision,
                revision,
                manifest,
                release,
            });
        }
    }
    Ok(follows)
}

// Pin the release and the pack it declares. A pack that only the previous
// release declared leaves with it; any other template pack stays.
fn follow(cms: &Kraken, serving: &Manifest, release: ReleaseId) -> Result<Manifest, ApiError> {
    let mut manifest = serving.clone();
    let next = cms.release(release)?;
    let previous = match serving.content_release {
        Some(id) => cms
            .release(id)
            .ok()
            .and_then(|r| r.artifacts.get("pack").copied()),
        None => None,
    };
    manifest.pack = match next.artifacts.get("pack") {
        Some(pack) => Some(*pack),
        None if previous.is_some() && previous == serving.pack => None,
        None => serving.pack,
    };
    manifest.content_release = Some(release);
    Ok(manifest)
}
