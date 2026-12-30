//! Restores can only select existing pins. No build callback or operational
//! data store is reachable from this path. The entries of two releases that a
//! partial restore brings together pass the host's release check on submission.

use std::collections::{BTreeMap, BTreeSet};

use atoll_store::{ReadTransaction, Storage, WriteTransaction};
use atoll_types::{AccountId, ApiError, ContentId, NetworkId, ReleaseId};
use serde_json::json;

use crate::{
    Draft, Kraken, ReleaseKind, ReleaseManifest, Result, RevisionMetadata, draft, graph,
    history::{self, Attribution},
    publish::{self, GuardRecovery},
    release::{conflict, environment, release},
    schema::{field_error, invalid},
    storage,
};

fn other_schema(pin: &RevisionMetadata, now: &RevisionMetadata, message: &'static str) -> ApiError {
    let mut error = field_error(pin.id, "/schema_version", message);
    error.details["current"] = json!(now.schema_version);
    error.details["retained"] = json!(pin.schema_version);
    error.details["schema"] = json!(pin.schema);
    error
}

/// Drafts and promotions must preserve deployed schema migrations.
pub(crate) fn keeps_migrations(
    source: &BTreeMap<ContentId, RevisionMetadata>,
    current: &ReleaseManifest,
) -> Result<()> {
    for pin in source.values() {
        if let Some(now) = current.content.get(&pin.id)
            && (pin.schema != now.schema || pin.schema_version < now.schema_version)
        {
            return Err(other_schema(
                pin,
                now,
                "select a revision with at least the deployed schema version",
            ));
        }
    }
    Ok(())
}

/// The server has no guarantee that a reader for a superseded schema version
/// remains installed. Never treat a forward migration as a runtime downgrade.
pub(crate) fn compatible(
    tx: &impl ReadTransaction,
    network: NetworkId,
    proposed: &ReleaseManifest,
    current: &ReleaseManifest,
) -> Result<()> {
    graph::validate_graph(&proposed.content)?;
    for (&id, pin) in &proposed.content {
        if let Some(now) = current.content.get(&id)
            && (pin.schema != now.schema || pin.schema_version != now.schema_version)
        {
            return Err(other_schema(
                pin,
                now,
                "restore would change the deployed schema version, migrate the payload in a draft",
            ));
        }
        if pin.tombstone
            || pin.id != id
            || storage::lookup(tx, network, id, Some(pin.revision))?.as_ref() != Some(pin)
            || tx
                .get(
                    storage::SCHEMAS,
                    &(network, pin.schema.clone(), pin.schema_version),
                )?
                .is_none()
        {
            return Err(field_error(
                id,
                "/revision",
                "restore requires the exact retained revision and schema",
            ));
        }
    }
    Ok(())
}

pub(crate) fn open(
    tx: &impl ReadTransaction,
    network: NetworkId,
    source: ReleaseId,
    entries: Option<&BTreeSet<ContentId>>,
    author: AccountId,
) -> Result<Draft> {
    let source = release(tx, network, source)?;
    let mut item = draft::open(
        tx,
        network,
        &source.environment,
        "Restore",
        author,
        None,
        ReleaseKind::Rollback(source.release),
    )?;
    if let Some(entries) = entries {
        if entries.is_empty() {
            return Err(invalid(
                "select at least one entry or restore the complete release",
            ));
        }
        for &id in entries {
            let row = source.content.get(&id).ok_or_else(|| {
                field_error(
                    id,
                    "/revision",
                    "select an entry present in the retained release",
                )
            })?;
            item.changes.insert(id, Some(row.reference()));
        }
    }
    Ok(item)
}

/// What a restore brings back.
pub(crate) struct Restored {
    /// The source, or a partial restore without artifacts.
    pub manifest: ReleaseManifest,
    /// Set if the entries of two releases come together.
    pub mix: Option<Mix>,
}

/// Entries of two releases that nobody has seen together yet.
#[derive(Clone, Copy)]
pub(crate) struct Mix {
    /// Whether either release is bound to files of the asset library. The
    /// host's release check has to choose among them.
    pub files: bool,
}

pub(crate) fn mixed_build() -> ApiError {
    invalid(
        "a partial restore cannot reuse a different graph's build, restore the complete release",
    )
}

/// A rollback with explicit pins is a locked partial restore. Resolve the
/// remainder exclusively from the inspected deployment, never authoring heads.
pub(crate) fn snapshot(
    tx: &impl ReadTransaction,
    network: NetworkId,
    item: &Draft,
) -> Result<Restored> {
    let ReleaseKind::Rollback(source) = item.kind else {
        return Err(invalid("select a restore draft"));
    };
    let mut restored = release(tx, network, source)?;
    let env = environment(tx, network, &item.environment)?;
    let current = release(
        tx,
        network,
        env.active.ok_or_else(|| conflict("no active release"))?,
    )?;
    if restored.environment != env.name || restored.generation >= current.generation {
        return Err(invalid("select an earlier release of this environment"));
    }
    let mut mix = None;
    if !item.changes.is_empty() {
        if item.base != env.active {
            return Err(conflict(
                "deployment changed, select the restore entries again",
            ));
        }
        let mut content = current.content.clone();
        for (&id, &pin) in &item.changes {
            let row = restored
                .content
                .get(&id)
                .filter(|row| Some(row.reference()) == pin)
                .ok_or_else(|| {
                    field_error(id, "/revision", "select a pin from the source release")
                })?;
            content.insert(id, row.clone());
        }
        if content == current.content {
            return Err(conflict("selected pins are already active"));
        }
        // A text-only restore can reproduce the entire source graph without
        // selecting any of its pack files. Keep the running part bindings.
        let parts = |(name, _): &(&String, &atoll_store::BlobId)| {
            crate::release::library_file(name).is_some_and(|path| path.starts_with("part/"))
        };
        if content != restored.content
            || current
                .artifacts
                .iter()
                .filter(parts)
                .ne(restored.artifacts.iter().filter(parts))
        {
            if current.compiled() || restored.compiled() {
                return Err(mixed_build());
            }
            mix = Some(Mix {
                files: !current.artifacts.is_empty() || !restored.artifacts.is_empty(),
            });
            restored.artifacts.clear();
            restored.bound &= current.bound;
            restored.content = content;
            restored.digest = publish::hash((
                "kraken.snapshot.v1",
                &restored.content,
                &restored.artifacts,
                &restored.compatibility,
            ))?;
        }
    }
    compatible(tx, network, &restored, &current)?;
    env.check(&restored.compatibility)?;
    Ok(Restored {
        manifest: restored,
        mix,
    })
}

impl<S: Storage> Kraken<S> {
    /// Propose exact historical entries on the current deployment. Submit,
    /// review and publish like [Self::rollback]. No authoring head changes,
    /// including when a historical pin belongs to a retired identity.
    pub fn restore_entries(
        &self,
        source: ReleaseId,
        entries: &BTreeSet<ContentId>,
        author: AccountId,
    ) -> Result<Draft> {
        Ok(self.store.write(|tx| {
            let item = open(tx, self.network, source, Some(entries), author)?;
            snapshot(tx, self.network, &item)?;
            draft::insert(tx, self.network, &item)?;
            history::record(
                tx,
                self.network,
                self.attribution.by(author),
                "kraken.release.restore",
                &item.id,
                &(),
                &item,
            )?;
            Ok(item)
        })?)
    }
}

/// Called only by the guard that authenticated and deduplicated the triggering
/// rejection, or ended without success, or was cancelled by a person. The
/// caller verified the baseline bytes, rechecked the policy in this writer and
/// passes the account responsible for the decision as `actor`.
/// Record a distinct policy decision. Never manufacture human review votes.
pub(crate) fn automatic(
    tx: &mut impl WriteTransaction,
    network: NetworkId,
    failed: &ReleaseManifest,
    baseline: &ReleaseManifest,
    actor: AccountId,
    rejections: Option<usize>,
    who: Attribution,
) -> Result<ReleaseManifest> {
    let env = environment(tx, network, &failed.environment)?;
    if failed.parent != Some(baseline.release)
        || env.active != Some(failed.release)
        || env.generation != failed.generation
        || failed.environment != baseline.environment
    {
        return Err(conflict(
            "automatic recovery requires the failed head and its exact parent",
        ));
    }
    let item = open(tx, network, baseline.release, None, actor)?;
    let candidate = publish::submission(tx, network, &item, 0, &BTreeMap::new(), None)?;
    if candidate.manifest.digest != baseline.digest {
        return Err(conflict("recovery baseline changed"));
    }
    draft::insert(tx, network, &item)?;
    let saved = publish::submit(tx, network, &item, &candidate)?;
    publish::deploy(
        tx,
        network,
        saved,
        &candidate,
        actor,
        Some(GuardRecovery { rejections }),
    )?;
    history::record(
        tx,
        network,
        who,
        "kraken.rollout.rollback",
        &failed.environment,
        &failed,
        &candidate.manifest,
    )?;
    Ok(candidate.manifest)
}
