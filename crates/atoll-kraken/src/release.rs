use std::collections::{BTreeMap, BTreeSet};

use atoll_store::{BlobId, ReadTransaction, Storage, Table, WriteTransaction};
use atoll_types::{
    AccountId, ApiError, ContentId, Cursor, ErrorCode, NetworkId, Page, ReleaseId, Timestamp,
};
use serde::{Deserialize, Serialize};

use crate::{
    DraftId, Kraken, Result, RevisionMetadata, RevisionRef, check_limit, model::valid_component,
    schema::invalid,
};

/// Per-target separation of duties. Each account counts at most once.
#[derive(
    Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize, schemars::JsonSchema,
)]
pub struct ReviewPolicy {
    /// Minimum number of distinct approvals. Zero allows solo publication.
    pub required_approvals: u16,
    /// Neither the proposing account nor the original author may approve.
    pub exclude_author: bool,
}

/// Constraints enforced again under the publication transaction.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct EnvironmentSettings {
    /// Target profile supported by the environment.
    pub target: String,
    /// Capabilities available on the target runtime.
    pub capabilities: BTreeSet<String>,
    /// Review gate for edits, promotions and rollbacks.
    pub review: ReviewPolicy,
}

impl Default for EnvironmentSettings {
    fn default() -> Self {
        Self {
            target: "default".into(),
            capabilities: BTreeSet::new(),
            review: ReviewPolicy::default(),
        }
    }
}

impl EnvironmentSettings {
    // A live environment starts with a second pair of eyes.
    fn reviewed(live: bool) -> Self {
        let mut settings = Self::default();
        if live {
            settings.review = ReviewPolicy {
                required_approvals: 1,
                exclude_author: true,
            };
        }
        settings
    }
}

/// One independent deployment head in this network.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct Environment {
    /// Stable network-local name.
    pub name: String,
    /// Zero before first publication. Each successful publication adds one.
    pub generation: u64,
    /// The release at this generation, absent only at generation zero.
    pub active: Option<ReleaseId>,
    /// Monotonic configuration revision, independent of publications.
    pub settings_version: u64,
    /// Current policy and runtime capabilities.
    pub settings: EnvironmentSettings,
    /// Live environment under another name than `production`. Publication
    /// needs the same confirmation.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub production: bool,
}

impl Environment {
    fn new(name: &str, settings: EnvironmentSettings) -> Self {
        Self {
            name: name.into(),
            active: None,
            generation: 0,
            settings_version: 1,
            settings,
            production: false,
        }
    }

    /// Whether a change needs the confirmation for live environments.
    pub fn protected(&self) -> bool {
        self.production || self.name == "production"
    }

    pub(crate) fn check(&self, compatibility: &Compatibility) -> Result<()> {
        if compatibility.target != self.settings.target
            || !compatibility
                .required_capabilities
                .is_subset(&self.settings.capabilities)
        {
            return Err(invalid(
                "select a compatible runtime target and capabilities",
            ));
        }
        Ok(())
    }
}

/// Build inputs and runtime constraints carried unchanged between environments.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct Compatibility {
    /// Exact compiler identity, including its version.
    pub compiler: String,
    /// Required runtime profile.
    pub target: String,
    /// Every required capability must be present in the destination.
    pub required_capabilities: BTreeSet<String>,
    /// Pinned carrier allocation manifest, if the build uses carriers.
    #[schemars(with = "Option<String>")]
    pub allocation: Option<BlobId>,
}

impl Default for Compatibility {
    fn default() -> Self {
        Self {
            compiler: "kraken-json-v1".into(),
            target: "default".into(),
            required_capabilities: BTreeSet::new(),
            allocation: None,
        }
    }
}

/// Start of the names of artifacts that are files of the asset library. The
/// name of a build output never starts like this.
const FILE: &str = "file:";

/// Path in the asset library of an artifact that is one of the files the
/// release was reviewed with. `None` for a build output.
pub fn library_file(artifact: &str) -> Option<&str> {
    artifact.strip_prefix(FILE)
}

/// Artifacts for the files that the host's release check read.
pub(crate) fn file_artifacts(files: BTreeMap<String, BlobId>) -> BTreeMap<String, BlobId> {
    files
        .into_iter()
        .map(|(path, digest)| (format!("{FILE}{path}"), digest))
        .collect()
}

/// Outputs of a build of the exact resolved graph. Stage bytes in the blob store.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct BuildOutput {
    /// Logical artifact name to BLAKE3 address.
    pub artifacts: BTreeMap<String, BlobId>,
    /// Compiler, target and carrier pins.
    pub compatibility: Compatibility,
}

/// A complete immutable snapshot plus its deployment identity. Dependency IDs
/// resolve exclusively within `content`, including for historical releases.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct ReleaseManifest {
    /// Identity of this deployment.
    pub release: ReleaseId,
    /// Destination environment.
    pub environment: String,
    /// One-based deployment sequence in this environment.
    pub generation: u64,
    /// Previous active release in the destination, if any.
    pub parent: Option<ReleaseId>,
    /// Exact revisions, schema versions, keys, payload digests and typed edges.
    pub content: BTreeMap<ContentId, RevisionMetadata>,
    /// Complete immutable build outputs by logical name.
    #[schemars(with = "BTreeMap<String, String>")]
    pub artifacts: BTreeMap<String, BlobId>,
    /// Whether the artifacts name every file of the asset library that the
    /// content uses, which can be none. Releases of earlier versions do not
    /// say it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub bound: bool,
    /// Required runtime and pinned build inputs.
    pub compatibility: Compatibility,
    /// Canonical digest of content, artifacts and compatibility only.
    #[schemars(with = "String")]
    pub digest: BlobId,
}

impl ReleaseManifest {
    /// Whether a caller's own compiler made the outputs. The files of the
    /// asset library that a release is bound to are none.
    pub(crate) fn compiled(&self) -> bool {
        self.compatibility != Compatibility::default()
            || self
                .artifacts
                .keys()
                .any(|name| library_file(name).is_none())
    }

    pub(crate) fn outputs(&self) -> impl Iterator<Item = BlobId> + '_ {
        self.artifacts
            .values()
            .copied()
            .chain(self.compatibility.allocation)
    }
}

/// Provenance of a deployment request.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReleaseKind {
    /// Resolve a changeset against the destination head.
    Changes,
    /// Install this retained snapshot in another environment.
    Promotion(ReleaseId),
    /// Restore a prior snapshot of the same environment.
    Rollback(ReleaseId),
}

/// Durable evidence of a successful publication. No payloads or discussion text.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ReleaseAudit {
    /// This release restores the baseline of a guarded rollout. The publisher
    /// authorized the guard before distribution, or cancelled it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub guard_recovery: bool,
    /// Staff replaced a halted trial instead of the guard restoring its
    /// baseline. Its previous generation must stay withdrawn after the gate ends.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub replaced_halted: bool,
    /// Distinct rejecting consumers that led to a guard recovery. Absent if
    /// there was no rejection or a person cancelled it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub automatic_rejections: Option<usize>,
    /// Network containing the deployment.
    pub network: NetworkId,
    /// Destination name.
    pub environment: String,
    /// Committed generation.
    pub generation: u64,
    /// New release and stable event identity.
    pub release: ReleaseId,
    /// Draft that consumed this generation.
    pub draft: DraftId,
    /// Reviewed candidate digest.
    pub candidate: BlobId,
    /// Review rule enforced at commit, even if the environment changes later.
    pub policy: ReviewPolicy,
    /// Deployment action and optional retained source.
    pub kind: ReleaseKind,
    /// Account proposing this deployment.
    pub author: AccountId,
    /// Author of the source changeset, preserved across promotions.
    pub content_author: AccountId,
    /// Distinct approving accounts at commit.
    pub approvers: BTreeSet<AccountId>,
    /// Account applying the deployment.
    pub publisher: AccountId,
    /// Commit-time UTC timestamp.
    pub at: Timestamp,
}

/// An identity present in both releases under different revision numbers.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct RevisionChange {
    /// Pin in the first release.
    pub before: RevisionRef,
    /// Pin in the second release.
    pub after: RevisionRef,
}

/// Content changes in permanent ID order. A rename is a revision change.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct ReleaseDiff {
    /// New identities and their exact pins.
    pub added: Vec<RevisionRef>,
    /// Identities with a new revision.
    pub changed: Vec<RevisionChange>,
    /// Previous pins absent from the second release.
    pub removed: Vec<RevisionRef>,
}

pub(crate) type Environments = BTreeMap<String, Environment>;
pub(crate) const ENVIRONMENTS: Table<NetworkId, Environments> =
    Table::new("kraken.environments", 1);
pub(crate) const RELEASES: Table<(NetworkId, ReleaseId), ReleaseManifest> =
    Table::new("kraken.releases", 1);
pub(crate) const GENERATIONS: Table<(NetworkId, String, u64), ReleaseId> =
    Table::new("kraken.generations", 1);
pub(crate) const AUDIT: Table<(NetworkId, ReleaseId), ReleaseAudit> =
    Table::new("kraken.release_audit", 1);

pub(crate) fn environments(
    tx: &impl ReadTransaction,
    network: NetworkId,
) -> atoll_store::Result<Environments> {
    if let Some(row) = tx.get(ENVIRONMENTS, &network)? {
        return Ok(row.value);
    }
    // Virtual defaults keep constructing a network handle read-only.
    Ok(["dev", "staging", "production"]
        .into_iter()
        .map(|name| {
            let settings = EnvironmentSettings::reviewed(name == "production");
            (name.to_owned(), Environment::new(name, settings))
        })
        .collect())
}

pub(crate) fn environment(
    tx: &impl ReadTransaction,
    network: NetworkId,
    name: &str,
) -> atoll_store::Result<Environment> {
    let mut all = environments(tx, network)?;
    match all.remove(name) {
        Some(env) => Ok(env),
        None => Err(unknown_environment(&all).into()),
    }
}

pub(crate) fn unknown_environment(all: &Environments) -> ApiError {
    let names: Vec<_> = all.keys().map(String::as_str).collect();
    let mut error = ApiError::new(
        ErrorCode::NotFound,
        format!(
            "unknown environment, this network has: {}",
            names.join(", ")
        ),
    );
    error.details = serde_json::json!({"environments": names});
    error
}

/// Give an environment of the network's deployment configuration a content
/// head. An existing head that becomes live also gets the confirmation and a
/// review policy for live environments. Returns the previous and new review
/// policy if anything changed.
pub fn adopt_environment(
    tx: &mut impl WriteTransaction,
    network: NetworkId,
    name: &str,
    production: bool,
) -> Result<Option<(Option<ReviewPolicy>, ReviewPolicy)>> {
    let mut all = environments(tx, network)?;
    let before = all.get(name).cloned();
    let env = match &before {
        Some(env) if !production || env.protected() => return Ok(None),
        Some(env) => {
            let mut env = env.clone();
            env.production = true;
            if env.settings.review.required_approvals == 0 {
                env.settings.review = EnvironmentSettings::reviewed(true).review;
            }
            env.settings_version = env
                .settings_version
                .checked_add(1)
                .ok_or(atoll_store::Error::Exhausted)?;
            env
        }
        None if !valid_component(name) => {
            return Err(invalid("provide a valid environment name"));
        }
        None => Environment {
            production,
            ..Environment::new(name, EnvironmentSettings::reviewed(production))
        },
    };
    all.insert(name.to_owned(), env.clone());
    tx.put(ENVIRONMENTS, &network, &all, None)?;
    crate::history::record(
        tx,
        network,
        crate::history::Attribution::system(),
        "kraken.environment.adopt",
        &name,
        &before,
        &env,
    )?;
    let old = before.map(|env| env.settings.review);
    Ok(Some((old, env.settings.review)))
}

// Compare and replace the settings of an existing environment.
pub(crate) fn configure(
    tx: &mut impl WriteTransaction,
    network: NetworkId,
    name: &str,
    expected_version: u64,
    settings: EnvironmentSettings,
) -> atoll_store::Result<Environment> {
    let mut all = environments(tx, network)?;
    let env = match all.remove(name) {
        Some(mut env) if env.settings_version == expected_version => {
            env.settings_version = expected_version
                .checked_add(1)
                .ok_or(atoll_store::Error::Exhausted)?;
            env.settings = settings;
            env
        }
        None if expected_version == 0 => Environment::new(name, settings),
        _ => return Err(conflict("environment settings version changed").into()),
    };
    all.insert(name.to_owned(), env.clone());
    tx.put(ENVIRONMENTS, &network, &all, None)?;
    Ok(env)
}

pub(crate) fn release(
    tx: &impl ReadTransaction,
    network: NetworkId,
    id: ReleaseId,
) -> atoll_store::Result<ReleaseManifest> {
    Ok(tx
        .get(RELEASES, &(network, id))?
        .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "unknown content release"))?
        .value)
}

pub(crate) fn conflict(message: &'static str) -> ApiError {
    ApiError::new(ErrorCode::Conflict, message)
}

pub(crate) fn history<T>(
    tx: &impl ReadTransaction,
    network: NetworkId,
    name: &str,
    limit: usize,
    cursor: Option<&Cursor>,
    project: impl Fn(ReleaseManifest) -> T,
) -> atoll_store::Result<Page<T>> {
    check_limit(limit)?;
    let mut next = environment(tx, network, name)?.active;
    let bad_cursor = || invalid("invalid release history cursor");
    if let Some(cursor) = cursor {
        let (owner, id): (NetworkId, ReleaseId) =
            serde_json::from_str(cursor.as_str()).map_err(|_| bad_cursor())?;
        if owner != network {
            return Err(bad_cursor().into());
        }
        next = crate::retention::previous(tx, network, name, Some(id))?;
    }
    let mut items = Vec::with_capacity(limit);
    while let Some(id) = next {
        let item = release(tx, network, id)?;
        if item.environment != name {
            return Err(bad_cursor().into());
        }
        next = crate::retention::previous(tx, network, name, item.parent)?;
        items.push(project(item));
        if items.len() == limit {
            break;
        }
    }
    let next_cursor = next
        .map(|id| serde_json::to_string(&(network, id)).map(Cursor::new))
        .transpose()?;
    Ok(Page { items, next_cursor })
}

impl<S: Storage> Kraken<S> {
    /// List this network's defaults and custom environments in name order.
    pub fn environments(&self) -> Result<Vec<Environment>> {
        Ok(self
            .store
            .read(|tx| environments(tx, self.network))?
            .into_values()
            .collect())
    }

    /// Read one environment including its current policy and generation.
    pub fn environment(&self, name: &str) -> Result<Environment> {
        Ok(self.store.read(|tx| environment(tx, self.network, name))?)
    }

    /// Add a custom environment. The name must be a lowercase key component.
    pub fn create_environment(
        &self,
        name: &str,
        settings: EnvironmentSettings,
    ) -> Result<Environment> {
        self.configure_environment(name, 0, settings)
    }

    /// Compare and replace settings, invalidating outstanding candidates.
    /// Use zero to create an environment only if the name is unused.
    pub fn configure_environment(
        &self,
        name: &str,
        expected_version: u64,
        settings: EnvironmentSettings,
    ) -> Result<Environment> {
        if !valid_component(name)
            || !crate::schema::valid_id(&settings.target)
            || settings
                .capabilities
                .iter()
                .any(|cap| !crate::schema::valid_id(cap))
        {
            return Err(invalid(
                "provide a valid environment name, target and capabilities",
            ));
        }
        Ok(self.store.write(|tx| {
            crate::distribution::check_settings(tx, self.network, name)?;
            let before = environments(tx, self.network)?.remove(name);
            let env = configure(tx, self.network, name, expected_version, settings)?;
            crate::history::record(
                tx,
                self.network,
                self.attribution.clone(),
                "kraken.environment.configure",
                &name,
                &before,
                &env,
            )?;
            Ok(env)
        })?)
    }

    /// Fetch one retained release, scoped to this network.
    pub fn release(&self, id: ReleaseId) -> Result<ReleaseManifest> {
        Ok(self.store.read(|tx| release(tx, self.network, id))?)
    }

    /// Read the head and its manifest in one snapshot.
    pub fn active_release(&self, name: &str) -> Result<Option<ReleaseManifest>> {
        Ok(self.store.read(|tx| {
            environment(tx, self.network, name)?
                .active
                .map(|id| release(tx, self.network, id))
                .transpose()
        })?)
    }

    /// Read a publication's audit record by release ID.
    pub fn release_audit(&self, id: ReleaseId) -> Result<ReleaseAudit> {
        Ok(self
            .store
            .read(|tx| tx.get(AUDIT, &(self.network, id)))?
            .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "unknown content release audit"))?
            .value)
    }

    /// Walk retained generations newest first, including restorations. A
    /// manifest's original parent ID survives collection of that parent.
    pub fn release_history(
        &self,
        name: &str,
        limit: usize,
        cursor: Option<&Cursor>,
    ) -> Result<Page<ReleaseManifest>> {
        Ok(self.store.read(|tx| {
            history(
                tx,
                self.network,
                name,
                limit,
                cursor,
                std::convert::identity,
            )
        })?)
    }

    /// Compare any two retained manifests within the network.
    pub fn diff(&self, from: ReleaseId, to: ReleaseId) -> Result<ReleaseDiff> {
        let from = self.release(from)?;
        let to = self.release(to)?;
        let mut diff = ReleaseDiff::default();
        for (id, before) in &from.content {
            match to.content.get(id) {
                None => diff.removed.push(before.reference()),
                Some(after) if before.revision != after.revision => {
                    diff.changed.push(RevisionChange {
                        before: before.reference(),
                        after: after.reference(),
                    })
                }
                Some(_) => {}
            }
        }
        for (id, after) in &to.content {
            if !from.content.contains_key(id) {
                diff.added.push(after.reference());
            }
        }
        Ok(diff)
    }
}
