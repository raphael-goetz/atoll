use atoll_types::{Cursor, Page, ReleaseId};

use super::*;
use crate::{
    history::{self, Attribution, MutationAudit},
    retention::{self, RetentionPlan, RetentionPolicy},
};

/// List the retained deployments available for comparison or restoration.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReleaseHistory {
    environment: String,
    limit: Option<usize>,
    cursor: Option<Cursor>,
}

/// Compact deployment reference. An original parent can have been collected.
#[derive(Serialize, JsonSchema)]
pub struct Deployment {
    release_id: ReleaseId,
    generation: u64,
    parent: Option<ReleaseId>,
    digest: String,
    entries: usize,
    artifacts: usize,
}

impl Query for ReleaseHistory {
    type Output = Page<Deployment>;

    fn query(
        &self,
        tx: &impl ReadTransaction,
        cms: &Kraken,
        grant: Option<&Grant>,
    ) -> Result<Self::Output> {
        read::authoring(grant)?;
        Ok(release::history(
            tx,
            cms.network,
            &self.environment,
            search::limit(self.limit)?,
            self.cursor.as_ref(),
            |m| Deployment {
                release_id: m.release,
                generation: m.generation,
                parent: m.parent,
                digest: m.digest.to_string(),
                entries: m.content.len(),
                artifacts: m.artifacts.len(),
            },
        )?)
    }
}

/// Read committed Kraken mutations, newest first. Requires network audit access.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AuditHistory {
    limit: Option<usize>,
    cursor: Option<Cursor>,
}

impl Query for AuditHistory {
    type Output = Page<MutationAudit>;

    fn query(
        &self,
        tx: &impl ReadTransaction,
        cms: &Kraken,
        grant: Option<&Grant>,
    ) -> Result<Self::Output> {
        read::authoring(grant)?;
        Ok(history::page(
            tx,
            cms.network,
            search::limit(self.limit)?,
            self.cursor.as_ref(),
        )?)
    }
}

/// Submit a locked restore for review. Omit entries for an exact snapshot.
#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RestoreRelease {
    release_id: ReleaseId,
    entries: Option<BTreeSet<ContentId>>,
}

impl Change for RestoreRelease {
    type Output = DraftSummary;

    fn preview(
        &self,
        tx: &impl ReadTransaction,
        cms: &Kraken,
        actor: Actor,
    ) -> Result<Prepared<DraftSummary>> {
        actor.require_staff()?;
        let item = crate::restore::open(
            tx,
            cms.network,
            self.release_id,
            self.entries.as_ref(),
            actor.account,
        )?;
        review::prepare_submission(tx, cms, item, true)
    }
}

/// Compute exact, network-local retention effects without modifying any root.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PlanRetention {
    policy: RetentionPolicy,
}

impl Query for PlanRetention {
    type Output = RetentionPlan;

    fn query(
        &self,
        tx: &impl ReadTransaction,
        cms: &Kraken,
        grant: Option<&Grant>,
    ) -> Result<RetentionPlan> {
        read::authoring(grant)?;
        retention::plan(tx, cms.network, &self.policy, &cms.in_use)
    }
}

/// Apply only the inspected removals. The host collects shared blobs separately.
#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ApplyRetention {
    policy: RetentionPolicy,
    #[schemars(with = "String")]
    digest: BlobId,
}

/// Bounded receipt for an exact retention plan.
#[derive(Clone, Serialize, JsonSchema)]
pub struct Collected {
    #[schemars(with = "String")]
    digest: BlobId,
    releases: usize,
    revisions: usize,
    candidates: usize,
    proposals: usize,
    unlinked_blobs: usize,
}

impl Change for ApplyRetention {
    type Output = Collected;

    fn preview(
        &self,
        tx: &impl ReadTransaction,
        cms: &Kraken,
        actor: Actor,
    ) -> Result<Prepared<Collected>> {
        actor.require_staff()?;
        let n = cms.network;
        let policy = self.policy.clone();
        let in_use = cms.in_use.clone();
        let plan = retention::plan(tx, n, &policy, &in_use)?;
        if plan.digest != self.digest {
            return Err(release::conflict("retention changed, inspect the new plan"));
        }
        let receipt = Collected {
            digest: plan.digest,
            releases: plan.releases.len(),
            revisions: plan.revisions.len(),
            candidates: plan.candidates.len(),
            proposals: plan.proposals.len(),
            unlinked_blobs: plan.blobs.len(),
        };
        let mut impact = impact(n, json!(receipt));
        impact.recovery =
            vec!["Recover collected history from an offline archive into a fresh store.".into()];
        impact
            .warnings
            .push("The listed manifests and revisions will no longer be readable.".into());
        Ok(Prepared::new(json!(plan.digest), impact, move |tx| {
            retention::apply(tx, n, &policy, &in_use, receipt.digest)?;
            Ok(receipt.clone())
        }))
    }
}

/// Authoritative state read under the writer on both sides of a registry
/// mutation. Include the provisional rows because a draft pin alone can be
/// reused by multiple edits before materialization.
pub(super) enum Resource {
    Draft(DraftId),
    Environment(String),
    Catalog,
    Rollout(String),
    Settings(String),
}

impl Resource {
    fn state(&self, tx: &WriteTx, n: NetworkId) -> Result<Value> {
        Ok(match self {
            Self::Draft(id) => json!((
                tx.get(draft::DRAFTS, &(n, *id))?.map(|r| r.value),
                pending(tx, n, *id)?,
                tx.get(BRIEFS, &(n, *id))?.map(|r| r.value)
            )),
            Self::Environment(name) => {
                let env = release::environment(tx, n, name)?;
                json!(
                    env.active
                        .map(|id| release::release(tx, n, id))
                        .transpose()?
                )
            }
            Self::Settings(name) => json!(release::environment(tx, n, name)?),
            Self::Catalog => json!(tx.get(CATALOG, &n)?.map(|r| r.value)),
            Self::Rollout(name) => json!(crate::distribution::rollout::Policy::load(
                tx,
                &(n, name.clone())
            )?),
        })
    }

    fn target(&self, n: NetworkId) -> String {
        match self {
            Self::Draft(id) => id.to_string(),
            Self::Environment(name) | Self::Rollout(name) | Self::Settings(name) => name.clone(),
            Self::Catalog => n.to_string(),
        }
    }
}

impl<T: Serialize> Prepared<T> {
    pub(super) fn tracking(mut self, resource: Resource) -> Self {
        self.resource = Some(resource);
        self
    }

    /// Apply inside the registry's authorized transaction and include the
    /// verified request identity in the portable editorial audit.
    pub fn commit_audited(
        &self,
        tx: &mut WriteTx,
        cms: &Kraken,
        action: &'static str,
        mut who: Attribution,
    ) -> Result<T> {
        let n = cms.network;
        let before = self.resource.as_ref().map(|r| r.state(tx, n)).transpose()?;
        let result = (self.apply)(tx)?;
        if let Some(resource) = &self.resource {
            let after = resource.state(tx, n)?;
            if let Resource::Environment(name) = resource {
                let id = release::environment(tx, n, name)?
                    .active
                    .ok_or_else(missing)?;
                let publication = tx.get(release::AUDIT, &(n, id))?.ok_or_else(missing)?.value;
                who.approvals.extend(publication.approvers);
            }
            history::record(tx, n, who, action, &resource.target(n), &before, &after)?;
        } else {
            // Maintenance operations have a checked set of removals and a
            // committed receipt instead of a single mutable resource.
            history::record(
                tx,
                n,
                who,
                action,
                &self.impact.resources,
                &self.observed,
                &result,
            )?;
        }
        Ok(result)
    }
}
