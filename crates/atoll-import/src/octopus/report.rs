use std::collections::BTreeMap;

use atoll_kraken::{ContentKey, DraftId, RevisionMetadata, RevisionRef};
use atoll_store::{BlobId, ReadTransaction, Table};
use atoll_types::{ApiError, ErrorCode, NetworkId};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{Result, digest};

/// Small, exact approval input. The digest covers all decisions, the source,
/// mapping configuration and the development state inspected by the planner.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Summary {
    /// Network-local, operator-defined source alias.
    pub profile: String,
    /// Lowercase BLAKE3 of the reviewed scan.
    pub digest: String,
    /// First proposals for new entries.
    pub create: usize,
    /// Replacements or additional versions.
    pub update: usize,
    /// Versions already mapped with identical content.
    pub unchanged: usize,
    /// Transient or operational rows.
    pub excluded: usize,
    /// Rows requiring manual intervention.
    pub quarantined: usize,
}

/// Disposition of one returned record.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    /// First version for a new ID.
    Create,
    /// New draft value for an entry.
    Update,
    /// Existing verified provenance.
    Unchanged,
    /// Deliberate policy exclusion.
    Exclude,
    /// Unverified or ambiguous content.
    Quarantine,
}

/// One proposed or reconciled entry. The revision is provisional until the
/// ordinary Kraken review and publish workflow materializes the draft.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Target {
    /// Namespaced Kraken lookup key.
    pub key: ContentKey,
    /// Permanent entry ID and provisional revision.
    pub pin: RevisionRef,
    /// Exact target schema family.
    pub schema: String,
    /// Exact target schema version.
    pub schema_version: u32,
    /// Digest of the mapped payload.
    pub digest: String,
}

impl From<&RevisionMetadata> for Target {
    fn from(row: &RevisionMetadata) -> Self {
        Self {
            key: row.key.clone(),
            pin: row.reference(),
            schema: row.schema.clone(),
            schema_version: row.schema_version,
            digest: row.digest.to_string(),
        }
    }
}

/// A payload-free decision. Untrusted and operational keys use opaque hashes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Decision {
    /// Verified source key or redacted fingerprint.
    pub key: String,
    /// Octopus write version.
    pub version: u64,
    /// Octopus preserved revision.
    pub revision: u64,
    /// Canonical source value digest.
    pub digest: String,
    /// Mapping position (one-based), or zero for schema inference.
    pub mapping: Option<usize>,
    /// Intended effect.
    pub action: Action,
    /// Safe reason for a skipped record.
    pub reason: Option<String>,
    /// Verified destination, absent for rejected rows.
    pub target: Option<Target>,
}

impl Decision {
    pub(super) fn reject(&mut self, action: Action, reason: impl Into<String>) {
        self.action = action;
        self.reason = Some(reason.into());
        self.target = None;
    }
}

/// Inclusive range of write versions absent from a source snapshot.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Gap {
    /// Verified authored source key.
    pub key: String,
    /// First unavailable version.
    pub first: u64,
    /// Last unavailable version.
    pub last: u64,
}

/// Reconcile accepted source rows with the same ordered set of draft revisions.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Reconciliation {
    /// Mapping number, with zero denoting inference.
    pub mapping: usize,
    /// Verified input versions.
    pub source_count: usize,
    /// Ordered digest before field and reference conversion.
    pub source_digest: String,
    /// Ordered digest after the declared conversion.
    pub mapped_digest: String,
    /// Proposed or independently read-back target versions.
    pub target_count: usize,
    /// Must equal the mapped digest.
    pub target_digest: String,
}

/// Complete migration preview with no embedded source values.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Plan {
    /// Copy exactly into the reviewed apply operation.
    pub summary: Summary,
    /// One decision per row in deterministic order.
    pub decisions: Vec<Decision>,
    /// Missing history cannot be reconstructed from overwritten values.
    pub gaps: Vec<Gap>,
    /// Expected counts and digests for accepted records.
    pub mappings: Vec<Reconciliation>,
}

/// Immutable receipt committed with development proposals and provenance.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Report {
    /// Absent if no proposal was needed and the profile has no draft.
    pub draft_id: Option<DraftId>,
    /// Committed decisions and actual reconciled totals.
    pub plan: Plan,
}

/// Immutable source-to-draft binding. Kraken may reuse the same provisional
/// revision across edits. Keep the edit and exact mapped value with its digest.
#[derive(Serialize, Deserialize)]
pub struct Provenance {
    /// Operator-defined logical source identity within the network.
    pub profile: String,
    /// Version of the Octopus wire and storage contract.
    pub api_version: u32,
    /// Approved scan, including the mapping configuration.
    pub plan_digest: String,
    /// Development draft owning this version.
    pub draft_id: DraftId,
    /// Draft edit at which this version was received.
    pub edit_version: u64,
    /// Source and target metadata, including both digests.
    pub decision: Decision,
    /// Exact validated proposal, including its dependency edges.
    pub revision: RevisionMetadata,
    /// Mapped value retained even after a later edit supersedes this version.
    pub payload: Value,
}

pub(super) const REPORTS: Table<(NetworkId, BlobId), Report> =
    Table::new("import.octopus.reports", 1);
pub(super) const VERSIONS: Table<(NetworkId, String, String, u64), Provenance> =
    Table::new("import.octopus.versions", 1);

/// Read a finished receipt by address, within an authorized network.
pub fn report(tx: &impl ReadTransaction, network: NetworkId, id: BlobId) -> Result<Report> {
    let report = tx
        .get(REPORTS, &(network, id))?
        .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "Unknown Octopus report"))?
        .value;
    if digest(&report)? != id {
        return Err(mismatch());
    }
    Ok(report)
}

/// Resolve a source version to an immutable draft value. Authorize access to
/// the network's full authoring payloads before using this Rust API.
pub fn provenance(
    tx: &impl ReadTransaction,
    network: NetworkId,
    profile: &str,
    key: &str,
    version: u64,
) -> Result<Option<Provenance>> {
    Ok(tx
        .get(VERSIONS, &(network, profile.into(), key.into(), version))?
        .map(|r| r.value))
}

pub(super) fn mismatch() -> ApiError {
    ApiError::new(ErrorCode::Conflict, "Octopus reconciliation failed")
}

#[derive(Default)]
struct Group<'a> {
    source: Vec<(&'a str, u64, &'a str)>,
    mapped: Vec<(&'a str, u64, &'a str)>,
    actual: Vec<(&'a str, u64, String)>,
}

pub(super) fn reconcile(
    decisions: &[Decision],
    rule_count: usize,
    mut read: impl FnMut(&Decision, &Target) -> Result<String>,
) -> Result<Vec<Reconciliation>> {
    let first = usize::from(rule_count != 0);
    let mut groups: BTreeMap<_, _> = (first..=rule_count)
        .map(|id| (id, Group::default()))
        .collect();
    for row in decisions {
        if let Some(target) = &row.target {
            let group = groups.entry(row.mapping.ok_or_else(mismatch)?).or_default();
            group.source.push((&row.key, row.version, &row.digest));
            group.mapped.push((&row.key, row.version, &target.digest));
            group
                .actual
                .push((&row.key, row.version, read(row, target)?));
        }
    }
    groups
        .into_iter()
        .map(|(mapping, group)| {
            let mapped_digest = digest(&group.mapped)?;
            let target_digest = digest(&group.actual)?;
            if mapped_digest != target_digest || group.source.len() != group.actual.len() {
                return Err(mismatch());
            }
            Ok(Reconciliation {
                mapping,
                source_count: group.source.len(),
                source_digest: digest(&group.source)?.to_string(),
                mapped_digest: mapped_digest.to_string(),
                target_count: group.actual.len(),
                target_digest: target_digest.to_string(),
            })
        })
        .collect()
}
