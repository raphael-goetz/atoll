//! Content releases on deployed servers: which release a group follows and
//! which lifetime may provision its pinned release.
//!
//! A group can follow a Kraken environment. The installation's controller
//! then publishes a template revision whose `content_release` is that
//! environment's current release and rolls the group to it, so every
//! instance still runs an exact, immutable pin. Without a policy the
//! template revision's own pin applies, which may be none.

use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};

use atoll_kraken::Kraken;
use atoll_store::{ReadTransaction, Store, Table, WriteTransaction, WriteTx};
use atoll_types::{
    ApiError, ErrorCode, GroupId, Impact, InstanceId, NetworkId, NodeId, ReleaseId, Timestamp,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::{
    Boundary, Change, Group, Manifest, Prepared, WorldPolicy, forbidden, invalid,
    repository::Snapshot,
};

mod requests;
pub use requests::ContentRequests;

/// Follow the current release of one Kraken environment.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ContentPolicy {
    /// Kraken environment, such as `dev` or `production`.
    pub follow: String,
    /// The operator accepted in-place restarts of writable worlds for
    /// releases that cannot be applied live.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub accept_replacement: bool,
    /// Begin once more although the last rollout of the release rolled back.
    /// Set by `group.content.set`, cleared when that rollout begins.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub retry: bool,
    /// Why the environment's current release has not reached the group.
    /// Absent once the group follows it, or while a rollout is under way.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked: Option<FollowBlock>,
}

/// A followed release the controller could not pin.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct FollowBlock {
    /// Release the group should run. Absent if the environment itself could
    /// not be read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release: Option<ReleaseId>,
    /// Stable error category.
    pub code: ErrorCode,
    /// What an operator has to correct.
    pub message: String,
    /// The controller tries again on its own. Otherwise it waits for another
    /// release or for `group.content.set`.
    pub retrying: bool,
}

// Existing stores have the complete placement message, without a separate
// cause. Ignore only the quantities printed by Used::shortage. Quoted node
// names (including numeric ones) and any other diagnostics stay significant.
fn placement_words(message: &str) -> impl Iterator<Item = &str> {
    let mut words = message.split(' ').peekable();
    std::iter::from_fn(move || {
        let word = words.next()?;
        Some(
            if matches!(words.peek().copied(), Some("MiB" | "thousandths"))
                && word.bytes().all(|b| b.is_ascii_digit() || b == b',')
            {
                "<amount>"
            } else {
                word
            },
        )
    })
}

impl FollowBlock {
    fn placement(&self) -> bool {
        self.retrying
            && self.code == ErrorCode::Conflict
            && self.message.starts_with("Placement blocked:")
    }

    fn same_placement(&self, other: &Self) -> bool {
        self.placement()
            && other.placement()
            && self.release == other.release
            && placement_words(&self.message).eq(placement_words(&other.message))
    }
}

impl Group {
    // Overlay current observations only on the network reader's answer.
    // Feeding them into a planning snapshot would change reviewed effects.
    pub(crate) fn with_latest_placement(
        mut self,
        tx: &impl ReadTransaction,
        network: NetworkId,
    ) -> Result<Self, ApiError> {
        if let Some(blocked) = self
            .content
            .as_mut()
            .and_then(|policy| policy.blocked.as_mut())
            && blocked.placement()
            && let Some(latest) = tx
                .get(RETRIES, &(network, self.id))?
                .and_then(|row| row.value.latest_placement)
            && blocked.same_placement(&latest)
        {
            *blocked = latest;
        }
        Ok(self)
    }

    pub(crate) fn without_placement_details(mut self) -> Self {
        if let Some(blocked) = self
            .content
            .as_mut()
            .and_then(|policy| policy.blocked.as_mut())
        {
            crate::hide_placement_details(&mut blocked.message);
        }
        self
    }
}

/// When the controller tries a blocked release again. Apart from the desired
/// state, because a new version of that makes every open plan of the network
/// stale. Counts only while the group shows a passing problem.
#[derive(Serialize, Deserialize)]
struct Retry {
    attempts: u32,
    at: Option<Timestamp>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    latest_placement: Option<FollowBlock>,
}

const RETRIES: Table<(NetworkId, GroupId), Retry> = Table::new("control.follow_retries", 1);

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
    /// Required for writable worlds. Incompatible publications stop the
    /// group's servers and start them again in place.
    #[serde(default)]
    pub accept_replacement: bool,
}

impl ContentPolicy {
    /// Check that this group can follow the environment by itself.
    pub(crate) fn new(
        store: &Store,
        desired: &crate::Desired,
        group: &Group,
        follow: &str,
        accept_replacement: bool,
    ) -> Result<Self, ApiError> {
        Kraken::new(store.clone(), desired.network.id)
            .environment(follow)
            .map_err(|error| {
                if error.code == ErrorCode::NotFound || error.code == ErrorCode::InvalidInput {
                    invalid("follow", "Select an existing Kraken environment")
                } else {
                    error
                }
            })?;
        if desired
            .environments
            .get(&group.environment)
            .is_some_and(|environment| environment.production)
        {
            return Err(invalid(
                "follow",
                "Rollouts in this group's environment need staff approval, so it cannot follow. Pin a release with template.publish and group.rollout.begin",
            ));
        }
        let writable = writable(desired, group)?;
        if writable && !accept_replacement {
            return Err(invalid(
                "accept_replacement",
                "This group has writable worlds. Accept that incompatible releases restart its servers in place, or pin releases by hand",
            ));
        }
        Ok(Self {
            follow: follow.into(),
            accept_replacement: writable,
            retry: false,
            blocked: None,
        })
    }
}

fn writable(desired: &crate::Desired, group: &Group) -> Result<bool, ApiError> {
    let manifest = desired.manifest(group.template_id, group.revision)?;
    Ok(manifest.world == WorldPolicy::Writable)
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
        let mut s = Snapshot::load(tx, self.network_id)?;
        let group = s.desired.group(self.group_id)?;
        let mut content = self
            .follow
            .as_deref()
            .map(|follow| {
                ContentPolicy::new(store, &s.desired, group, follow, self.accept_replacement)
            })
            .transpose()?;
        // Setting the policy again is how an operator releases a parked one.
        if let Some(policy) = &mut content {
            policy.retry = group.rollout.as_ref().is_some_and(|r| {
                matches!(
                    r.status,
                    crate::RolloutStatus::RolledBack | crate::RolloutStatus::RestoreFailed
                )
            });
        }
        let mut warnings = Vec::new();
        if content.as_ref().is_some_and(|c| c.accept_replacement) {
            warnings.push(
                "Incompatible releases restart the servers of this group in place. Players leave the world during a restart".to_owned(),
            );
            warnings.push(format!(
                "A content rollback keeps changes made on the new release. Check group.get for a previous upgrade checkpoint. {}",
                crate::rollout::CHECKPOINT_LIMIT
            ));
        }
        let group = s
            .desired
            .groups
            .get_mut(&self.group_id)
            .ok_or_else(|| crate::missing("Unknown group"))?;
        s.dirty = group.content != content;
        group.content = content;
        let output = group.clone();
        let impact = Impact {
            resources: vec![self.group_id.to_string()],
            changes: json!({"group_id": self.group_id, "follow": self.follow}),
            warnings,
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
    /// Resolve the pinned inputs after checking the calling node and lifetime.
    /// Content selection must use this configuration, never a caller-supplied list.
    pub fn manifest(
        &self,
        tx: &impl ReadTransaction,
        scope: Boundary,
    ) -> Result<Manifest, ApiError> {
        assigned(
            tx,
            scope,
            (self.network_id, self.node_id),
            (self.instance_id, self.generation),
        )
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
    let instruction = crate::rollout::reload::instruction(&s.desired, a)?;
    crate::maps::assigned_manifest(tx, &s.desired, &instruction)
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
    /// Kraken environment the group followed when this step was planned.
    pub follow: String,
    /// The group's template.
    pub template_id: atoll_types::TemplateId,
    /// Revision the group serves now.
    pub expected_revision: u64,
    /// An existing revision with exactly this manifest and map selection, if any.
    pub revision: Option<u64>,
    /// The serving manifest with the followed release pinned.
    pub manifest: Manifest,
    /// The release the environment points to.
    pub release: ReleaseId,
}

impl FollowStep {
    fn publication(&self) -> crate::PublishTemplate {
        crate::PublishTemplate {
            network_id: self.network_id,
            template_id: self.template_id,
            manifest: self.manifest.clone(),
        }
    }

    pub(crate) fn map_publication(
        &self,
        tx: &impl ReadTransaction,
        store: &Store,
        input: &crate::PublishTemplate,
    ) -> Result<Option<(crate::PublishMapTemplate, Boundary)>, ApiError> {
        if self.manifest.distro != "lobby" {
            return Ok(None);
        }
        let state = Snapshot::load(tx, self.network_id)?;
        let group = state.desired.group(self.group_id)?;
        let cms = Kraken::new(store.clone(), self.network_id);
        let serving = state.desired.manifest(group.template_id, group.revision)?;
        if group.revision != self.expected_revision
            || group.template_id != self.template_id
            || input.network_id != self.network_id
            || input.template_id != self.template_id
            || group.content.as_ref().map(|p| &p.follow) != Some(&self.follow)
            || input.manifest != self.manifest
            || self.manifest != follow(&cms, serving, self.release)?
        {
            return Err(crate::conflict("The lobby changed before publication"));
        }
        let binding = crate::maps::checked_following_binding(
            tx,
            &cms,
            self.network_id,
            group,
            self.release,
            self.revision,
        )?;
        binding
            .map(|binding| binding.publication(self.publication()))
            .transpose()
    }

    /// Validate the next release against the selected map outside the writer,
    /// even when the process revision already exists. Its channels can move.
    pub fn check_lobby_map(
        &self,
        tx: &impl ReadTransaction,
        store: &Store,
    ) -> Result<(), ApiError> {
        if let Some((publication, scope)) = self.map_publication(tx, store, &self.publication())? {
            publication
                .preview(tx, store, scope, Timestamp::now())
                .map_err(|mut error| {
                    error.message = format!(
                        "Cannot use this content release with the lobby map. {}",
                        error.message
                    );
                    error
                })?;
        }
        Ok(())
    }
}

/// Why a pass did not begin the rollout of a followed release.
#[derive(Clone, Debug)]
pub struct Blocked {
    /// Release the environment points to, if it could be read.
    pub release: Option<ReleaseId>,
    /// Cause.
    pub error: ApiError,
    /// Another attempt can succeed without a change by an operator.
    pub retrying: bool,
}

impl Blocked {
    /// Errors in the request or the release are final. Any other can pass.
    pub fn new(release: Option<ReleaseId>, error: ApiError) -> Self {
        let retrying = !matches!(
            error.code,
            ErrorCode::InvalidInput | ErrorCode::NotFound | ErrorCode::Forbidden
        );
        Self {
            release,
            error,
            retrying,
        }
    }

    // The only final conflict is a rollout that rolled back.
    fn rolled_back(&self) -> bool {
        !self.retrying && self.error.code == ErrorCode::Conflict
    }
}

/// Pause after this many failed attempts: 5 seconds, doubled up to 5 minutes.
fn pause(attempts: u32) -> Duration {
    let factor = 1_u64 << attempts.saturating_sub(1).min(6);
    Duration::from_secs(5 * factor).min(Duration::from_secs(300))
}

/// Show on the group why its followed release was not pinned, or clear an
/// earlier reason. Only a new reason changes the group. For the installation's
/// controller only, like the scaling pass.
pub fn record_follow(
    tx: &mut WriteTx,
    (network_id, group_id): (NetworkId, GroupId),
    blocked: Option<&Blocked>,
    now: Timestamp,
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
    // An operator released the rolled back rollout during this pass.
    if policy.retry && blocked.is_some_and(Blocked::rolled_back) {
        return Ok(());
    }
    let blocked = blocked.map(|b| FollowBlock {
        release: b.release,
        code: b.error.code,
        message: b.error.message.clone(),
        retrying: b.retrying,
    });
    if let Some(b) = blocked.as_ref().filter(|b| b.retrying) {
        let key = (network_id, group_id);
        let again = policy
            .blocked
            .as_ref()
            .is_some_and(|old| old.release == b.release && old.retrying);
        let earlier = tx.get(RETRIES, &key)?.filter(|_| again);
        let attempts = earlier
            .map_or(0, |row| row.value.attempts)
            .saturating_add(1);
        let at = now.checked_add(pause(attempts));
        let figures_only = policy
            .blocked
            .as_ref()
            .is_some_and(|old| old != b && old.same_placement(b));
        let retry = Retry {
            attempts,
            at,
            latest_placement: figures_only.then(|| b.clone()),
        };
        tx.put(RETRIES, &key, &retry, None)?;
        if figures_only {
            return Ok(());
        }
    }
    if policy.blocked == blocked {
        return Ok(());
    }
    policy.blocked = blocked;
    s.dirty = true;
    s.prepare((), Impact::default()).commit(tx)
}

/// Every content release the groups of a network run, roll to or would roll
/// back to, with the names of those groups. Kraken must not collect these.
/// Empty for a network without deployments.
pub fn used_releases(
    tx: &impl ReadTransaction,
    network_id: NetworkId,
) -> Result<BTreeMap<ReleaseId, BTreeSet<String>>, ApiError> {
    let mut used = BTreeMap::<_, BTreeSet<_>>::new();
    let known = tx
        .get(crate::repository::NETWORKS, &())?
        .is_some_and(|row| row.value.contains_key(&network_id));
    if !known {
        return Ok(used);
    }
    let desired = Snapshot::load(tx, network_id)?.desired;
    let mut revisions = Vec::new();
    for group in desired.groups.values() {
        let rollout = group.rollout.iter().flat_map(|r| [r.from, r.to]);
        let canary = group.canary.iter().map(|c| c.revision);
        for revision in [group.revision].into_iter().chain(rollout).chain(canary) {
            revisions.push((group, group.template_id, revision));
        }
    }
    // An instance can still finish on a revision its group has left.
    for a in desired.assignments.values() {
        if let Some(group) = desired.groups.get(&a.group_id) {
            revisions.push((group, a.template_id, a.revision));
        }
    }
    for (group, template, revision) in revisions {
        if let Some(release) = desired.manifest(template, revision)?.content_release {
            used.entry(release).or_default().insert(group.name.clone());
        }
    }
    Ok(used)
}

/// The controller's work for one pass.
#[derive(Clone, Debug, Default)]
pub struct Follows {
    /// Groups that need another release.
    pub steps: Vec<FollowStep>,
    /// Groups that run the followed release but still show an old reason.
    pub settled: Vec<(NetworkId, GroupId)>,
    /// Groups that cannot get their release now, with the reason.
    pub blocked: Vec<((NetworkId, GroupId), Blocked)>,
    /// Networks whose deployment state could not be read. Their groups wait.
    pub unreadable: Vec<(NetworkId, ApiError)>,
}

enum Next {
    Step(Box<FollowStep>),
    Settled,
    Blocked(Blocked),
    Wait,
}

/// Groups whose followed environment points to a release other than their
/// serving pin. An open gate in that environment keeps them on its baseline.
/// A group waits while a canary, a running or halted rollout or
/// a manual override is pending, so a failed rollout keeps the previous
/// instances serving until an operator acts. A problem of one group or
/// network never stops the pass for the others.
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
        let s = match Snapshot::load(tx, network_id) {
            Ok(s) => s,
            Err(error) => {
                follows.unreadable.push((network_id, error));
                continue;
            }
        };
        let cms = Kraken::new(store.clone(), network_id);
        for group in s.desired.groups.values() {
            let Some(policy) = &group.content else {
                continue;
            };
            let key = (network_id, group.id);
            let retry = tx.get(RETRIES, &key)?.and_then(|row| row.value.at);
            let paused = retry.is_some_and(|at| at > now);
            match next(tx, &s, &cms, group, policy, (paused, now)) {
                Next::Step(step) => follows.steps.push(*step),
                Next::Settled => follows.settled.push(key),
                Next::Blocked(blocked) => follows.blocked.push((key, blocked)),
                Next::Wait => {}
            }
        }
    }
    Ok(follows)
}

fn next(
    tx: &impl ReadTransaction,
    s: &Snapshot,
    cms: &Kraken,
    group: &Group,
    policy: &ContentPolicy,
    (paused, now): (bool, Timestamp),
) -> Next {
    if group.canary.is_some()
        || group
            .rollout
            .as_ref()
            .is_some_and(crate::Rollout::pauses_scaling)
        || group.manual.is_some_and(|m| m.expires_at > now)
    {
        return Next::Wait;
    }
    // A known problem waits for its next attempt, or for an operator.
    let waiting = |release: Option<ReleaseId>| {
        policy
            .blocked
            .as_ref()
            .is_some_and(|b| b.release == release && (!b.retrying || paused))
    };
    let blocked = |release: Option<ReleaseId>, error: ApiError| {
        if waiting(release) {
            Next::Wait
        } else {
            Next::Blocked(Blocked::new(release, error))
        }
    };
    let release = match cms.followed_release(&policy.follow) {
        Ok(release) => release,
        Err(error) if matches!(error.code, ErrorCode::NotFound | ErrorCode::InvalidInput) => {
            return blocked(
                None,
                crate::missing("The followed Kraken environment does not exist"),
            );
        }
        Err(error) => return blocked(None, error),
    };
    let Some(release) = release else {
        // Nothing is published there yet, which is no problem.
        return if policy.blocked.is_some() {
            Next::Settled
        } else {
            Next::Wait
        };
    };
    let serving = match s.desired.manifest(group.template_id, group.revision) {
        Ok(serving) => serving,
        Err(error) => return blocked(Some(release), error),
    };
    if serving
        .content_release
        .is_some_and(|serving| same_content(cms, serving, release))
    {
        return if policy.blocked.is_some() {
            Next::Settled
        } else {
            Next::Wait
        };
    }
    if waiting(Some(release)) {
        return Next::Wait;
    }
    if serving.world == WorldPolicy::Writable && !policy.accept_replacement {
        return blocked(
            Some(release),
            invalid(
                "accept_replacement",
                "The group now has writable worlds. Call group.content.set with accept_replacement, or pin releases by hand",
            ),
        );
    }
    let manifest = match follow(cms, serving, release) {
        Ok(manifest) => manifest,
        Err(error) => return blocked(Some(release), error),
    };
    let network = s.desired.network.id;
    let template = group.template_id;
    let mut candidates = s
        .desired
        .templates
        .get(&template)
        .into_iter()
        .flat_map(|t| &t.revisions)
        .filter_map(|(&revision, m)| (m == &manifest).then_some(revision));
    let revision = if manifest.distro == "lobby" {
        let expected = match crate::maps::following_binding(tx, cms, network, group, release) {
            Ok(source) => source,
            Err(error) => return blocked(Some(release), error),
        };
        match crate::maps::followed_revision(tx, network, template, candidates, expected.as_ref()) {
            Ok(revision) => revision,
            Err(error) => return blocked(Some(release), error),
        }
    } else {
        candidates.next()
    };
    // A rollout to this pin that rolled back stays the last word until the
    // environment moves again or an operator sets the policy again. One that
    // only a shutdown interrupted starts again.
    let rolled_back = group.rollout.as_ref().filter(|r| {
        matches!(
            r.status,
            crate::RolloutStatus::RolledBack | crate::RolloutStatus::RestoreFailed
        ) && Some(r.to) == revision
            && r.failure
                .as_ref()
                .is_none_or(|f| f.gate != crate::GateFailure::Interrupted)
    });
    if let Some(rollout) = rolled_back
        && !policy.retry
    {
        let gate = rollout
            .failure
            .as_ref()
            .and_then(|f| serde_json::to_value(f.gate).ok())
            .and_then(|gate| gate.as_str().map(str::to_owned))
            .unwrap_or_else(|| "requested".into());
        let detail = rollout
            .reason
            .as_ref()
            .map(|message| format!(" {message}"))
            .unwrap_or_default();
        let error = ApiError::new(
            ErrorCode::Conflict,
            format!(
                "The rollout of this release was rolled back (gate: {gate}).{detail} Publish another release, or call group.content.set again to retry this one"
            ),
        );
        return Next::Blocked(Blocked {
            release: Some(release),
            error,
            retrying: false,
        });
    }
    Next::Step(Box::new(FollowStep {
        network_id: s.desired.network.id,
        group_id: group.id,
        follow: policy.follow.clone(),
        template_id: group.template_id,
        expected_revision: group.revision,
        revision,
        manifest,
        release,
    }))
}

// A guarded rollout that restores its baseline commits it as a new release of
// the same environment. Servers on the baseline already run that content.
fn same_content(cms: &Kraken, serving: ReleaseId, release: ReleaseId) -> bool {
    serving == release
        || matches!((cms.release(serving), cms.release(release)), (Ok(a), Ok(b))
            if a.digest == b.digest && a.environment == b.environment)
}

impl Manifest {
    /// The template's own pack survives a content change. A pack declared by
    /// the current release leaves with that release unless the next pins it.
    pub fn independent_pack(&self, cms: &Kraken) -> Option<atoll_store::BlobId> {
        let current = self
            .content_release
            .and_then(|id| cms.release(id).ok())
            .and_then(|r| r.artifacts.get("pack").copied());
        self.pack.filter(|&pin| Some(pin) != current)
    }
}

fn follow(cms: &Kraken, serving: &Manifest, release: ReleaseId) -> Result<Manifest, ApiError> {
    let mut manifest = serving.clone();
    let next = cms.release(release)?;
    manifest.pack = next
        .artifacts
        .get("pack")
        .copied()
        .or_else(|| serving.independent_pack(cms));
    manifest.content_release = Some(release);
    Ok(manifest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attempts_double_their_pause_up_to_five_minutes() {
        let seconds = [1, 2, 3, 6, 7, 40].map(|attempts| pause(attempts).as_secs());
        assert_eq!(seconds, [5, 10, 20, 160, 300, 300]);
    }
}
