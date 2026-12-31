//! Project the content declarations of the resolved network into Kraken.
//! Schema rows are immutable. Only the small family-to-version index changes
//! when the installer replaces the active set, in the same store transaction.

pub(crate) mod ownership;

use ownership::PROVIDERS;
use std::collections::{BTreeMap, BTreeSet};

use atoll_part::{Documents, Kind, Manifest};
use atoll_store::{ReadTransaction, Table, WriteTransaction};
use atoll_types::{ApiError, ContentId, ErrorCode, NetworkId};
use serde_json::json;

use crate::{
    Kraken, Result, RevisionMetadata, Schema, history, release::conflict, schema::invalid,
};

/// The complete pack contribution of one origin. An empty set removes that
/// origin's files. Other origins always come from the release being edited.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct FileChange {
    pub(crate) origin: String,
    pub(crate) files: BTreeMap<String, atoll_store::BlobId>,
}

impl FileChange {
    /// Apply only this draft's bindings to the previous release.
    pub fn overlay(&self, files: &mut BTreeMap<String, atoll_store::BlobId>) -> Result<()> {
        let prefix = format!("part/{}/", self.origin);
        if self.origin.is_empty()
            || self.origin.contains('/')
            || self.files.keys().any(|key| !key.starts_with(&prefix))
        {
            return Err(invalid("The imported pack files belong to another part"));
        }
        files.retain(|name, _| !name.starts_with(&prefix));
        files.extend(self.files.clone());
        Ok(())
    }
}

#[derive(Default)]
pub(crate) struct Import {
    pub(crate) content_author: Option<atoll_types::AccountId>,
    pub(crate) retire: Vec<RevisionMetadata>,
    pub(crate) withdraw: Vec<ContentId>,
    pub(crate) files: Option<FileChange>,
}

// A retired family remains reserved so reinstalling a part cannot take
// over a family someone else authored in the meantime.
type Versions = BTreeMap<String, Option<u32>>;
pub(crate) const VERSIONS: Table<NetworkId, Versions> = Table::new("kraken.part_types", 1);

pub(crate) fn versions(tx: &impl ReadTransaction, network: NetworkId) -> Result<Versions> {
    Ok(tx
        .get(VERSIONS, &network)?
        .map(|row| row.value)
        .unwrap_or_default())
}

/// Exact part bindings in the published development release. Pending
/// installations and discarded imports have no effect on these files.
pub fn published_files(
    tx: &impl ReadTransaction,
    network: NetworkId,
) -> Result<BTreeMap<String, atoll_store::BlobId>> {
    let Some(id) = crate::release::environment(tx, network, "dev")?.active else {
        return Ok(BTreeMap::new());
    };
    Ok(crate::release::release(tx, network, id)?
        .artifacts
        .into_iter()
        .filter_map(|(name, pin)| {
            let path = crate::release::library_file(&name)?;
            path.starts_with("part/").then(|| (path.to_owned(), pin))
        })
        .collect())
}

/// Families actually installed by each provider, including retired ones.
/// A folder updated while switched off can declare types it never owned.
pub fn type_owners(
    tx: &impl ReadTransaction,
    network: NetworkId,
) -> Result<BTreeMap<String, String>> {
    Ok(tx
        .get(PROVIDERS, &network)?
        .map(|row| row.value.owners)
        .unwrap_or_default())
}

/// Visit live entries selected by open drafts in this network. Include
/// provisional rows without heads, explicit pins, and the complete graph
/// frozen for review. A draft can be invalid and still contain people's work.
pub fn visit_open_entries(
    tx: &impl ReadTransaction,
    network: NetworkId,
    mut visit: impl FnMut(&crate::Draft, &RevisionMetadata),
) -> Result<()> {
    use crate::{DraftStatus, ReleaseKind, draft, operations, publish, release, storage};

    tx.visit_group(draft::DRAFTS, &network, |id, saved| {
        let item = saved.value;
        if matches!(
            item.status,
            DraftStatus::Published(_) | DraftStatus::Discarded
        ) {
            return Ok(());
        }
        let mut entry = |row: &RevisionMetadata| {
            if !row.tombstone {
                visit(&item, row);
            }
        };
        if let Some(digest) = item.candidate {
            let frozen = publish::candidate(tx, network, digest)?;
            frozen.manifest.content.values().for_each(entry);
        } else if let ReleaseKind::Promotion(source) | ReleaseKind::Rollback(source) = item.kind {
            // A partial rollback only needs the selected pins from the source.
            let source = release::release(tx, network, source)?;
            for row in source.content.values() {
                if item.changes.is_empty() || item.changes.contains_key(&row.id) {
                    entry(row);
                }
            }
        } else {
            let pending = operations::pending(tx, network, id)?;
            for row in pending.values() {
                entry(row);
            }
            for pin in item.changes.values().flatten() {
                if !pending.contains_key(&pin.id)
                    && let Some(row) = storage::lookup(tx, network, pin.id, Some(pin.revision))?
                {
                    entry(&row);
                }
            }
        }
        Ok(())
    })?;
    Ok(())
}

// Historical schemas remain readable. Only an active version can be a new destination.
// Check again inside the writer in case a part changed after planning.
pub(crate) fn check_active(
    tx: &impl ReadTransaction,
    network: NetworkId,
    family: &str,
    version: u32,
) -> Result<()> {
    if let Some(record) = tx.get(VERSIONS, &network)?
        && let Some(active) = record.value.get(family)
        && *active != Some(version)
    {
        let message = match active {
            Some(current) => {
                format!(
                    "Use the active version {current} of {family} for new entries and migrations"
                )
            }
            None => format!(
                "Turn on the part that provides {family} before adding or migrating entries"
            ),
        };
        return Err(ApiError::new(ErrorCode::Conflict, message));
    }
    Ok(())
}

/// Checked content definitions only. Records, facts and public events never
/// enter the content catalogue.
#[derive(Default)]
pub struct PartTypes {
    schemas: Vec<Schema>,
    versions: Versions,
    owners: BTreeMap<String, String>,
    origins: BTreeSet<String>,
}

impl PartTypes {
    /// Prepare all providers selected by the resolver, outside the writer.
    /// Use the checked documents from the same generation as the manifests.
    pub fn prepare<'a>(
        providers: impl IntoIterator<Item = (&'a Manifest, &'a Documents)>,
    ) -> Result<Self> {
        let mut types = Self::default();
        for (manifest, docs) in providers {
            types.origins.insert(manifest.id.clone());
            for (_, item) in &manifest.provide {
                if !matches!(item.kind, Kind::Type {}) {
                    continue;
                }
                let definition = docs
                    .definitions
                    .get(&item.id)
                    .ok_or_else(|| invalid("Missing checked content type"))?;
                if item.id.starts_with("atoll.")
                    || types
                        .versions
                        .insert(item.id.clone(), Some(definition.version))
                        .is_some()
                {
                    return Err(conflict("Select one provider for each content type"));
                }
                types.owners.insert(item.id.clone(), manifest.id.clone());
                let mut schema =
                    Schema::new(&item.id, definition.version, definition.json_schema.clone());
                schema.references.clone_from(&definition.references);
                schema.migrations.clone_from(&definition.migrations);
                schema.check()?;
                types.schemas.push(schema);
            }
        }
        Ok(types)
    }

    /// Leave the types of these parts as they are. They are switched on, but
    /// this checked set had to do without them.
    pub fn keep(
        &mut self,
        tx: &impl ReadTransaction,
        network: NetworkId,
        parts: &BTreeSet<String>,
    ) -> Result<()> {
        let owners = type_owners(tx, network)?;
        for (family, version) in versions(tx, network)? {
            if owners.get(&family).is_some_and(|part| parts.contains(part)) {
                self.versions.entry(family).or_insert(version);
            }
        }
        Ok(())
    }

    /// Check every version the network still uses, including provisional
    /// entries and frozen reviews. A named migration is a single direct step,
    /// just like an explicit draft patch. Never infer one from a similar shape.
    pub fn check_install(
        &self,
        tx: &impl ReadTransaction,
        network: NetworkId,
        visible: bool,
    ) -> Result<()> {
        let before = versions(tx, network)?;
        let providers = ownership::providers(tx, network, &before)?;
        for (family, origin) in &self.owners {
            if let Some(owner) = providers.owners.get(family)
                && owner != origin
            {
                return Err(ApiError::new(
                    ErrorCode::Conflict,
                    format!("Rename {family} because it belongs to {owner}."),
                ));
            }
        }
        // A byte-identical version still belongs to the network. Accepting
        // it would silently reserve all of the family's other versions.
        // Networks predating the optional search index may have no catalogue
        // or a partial one. Only the first claim needs a scan of immutable keys.
        if self.versions.keys().any(|id| !before.contains_key(id)) {
            tx.visit(crate::storage::SCHEMAS, |(owner, id, _), _| {
                if owner == network && self.versions.contains_key(&id) && !before.contains_key(&id) {
                    return Err(ApiError::new(
                        ErrorCode::Conflict,
                        format!(
                            "Rename the part type {id} because the network already has its own type with that name."
                        ),
                    ).into());
                }
                Ok(())
            })?;
        }
        for schema in &self.schemas {
            let key = (network, schema.id.clone(), schema.version);
            if let Some(saved) = tx.get(crate::storage::SCHEMAS, &key)?
                && !schema.matches_saved(&saved.value)
            {
                return Err(ApiError::new(
                    ErrorCode::Conflict,
                    format!(
                        "Give {} a new schema version because version {} already has a different definition.",
                        schema.id, schema.version
                    ),
                ));
            }
        }
        let updating = self
            .schemas
            .iter()
            .filter(|s| before.get(&s.id).is_some_and(|v| *v != Some(s.version)))
            .map(|s| (s.id.as_str(), s))
            .collect::<BTreeMap<_, _>>();
        if updating.is_empty() {
            return Ok(());
        }
        let mut missing = std::collections::BTreeSet::new();
        let mut inspect = |row: &RevisionMetadata| {
            if let Some(schema) = updating.get(row.schema.as_str())
                && !row.tombstone
                && row.schema_version != schema.version
                && !schema.migrations.contains_key(&row.schema_version)
            {
                let key = if visible {
                    row.key.as_str()
                } else {
                    "An entry outside your view"
                };
                missing.insert(format!(
                    "{key} needs a migration of {} from version {} to {}",
                    schema.id, row.schema_version, schema.version
                ));
            }
        };
        for family in updating.keys() {
            let filter = crate::ListFilter::Schema((*family).to_owned());
            let mut cursor = None;
            loop {
                let page = crate::storage::list(tx, network, &filter, 100, cursor.as_ref())?;
                page.items.iter().for_each(&mut inspect);
                cursor = page.next_cursor;
                if cursor.is_none() {
                    break;
                }
            }
        }
        for env in crate::release::environments(tx, network)?.values() {
            if let Some(active) = env.active {
                let release = crate::release::release(tx, network, active)?;
                release.content.values().for_each(&mut inspect);
            }
        }
        visit_open_entries(tx, network, |_, row| inspect(row))?;
        if !missing.is_empty() {
            return Err(ApiError::new(
                ErrorCode::Conflict,
                missing.into_iter().collect::<Vec<_>>().join(". "),
            ));
        }
        Ok(())
    }

    /// Automatic recovery must reproduce the exact baseline, even when the
    /// active canary no longer contains any entries from this part. Check
    /// only a complete proposed set here, never a single disabled folder.
    pub fn check_recovery(&self, tx: &impl ReadTransaction, network: NetworkId) -> Result<()> {
        let current = versions(tx, network)?;
        if current
            .iter()
            .all(|(name, version)| self.versions.get(name).copied().flatten() == *version)
        {
            return Ok(());
        }
        for (name, env) in crate::release::environments(tx, network)? {
            let policy = crate::distribution::rollout::Policy::load(tx, &(network, name.clone()))?;
            let Some(recovery) = policy
                .rollout
                .and_then(|gate| gate.recovery)
                .filter(|recovery| recovery.restored.is_none())
            else {
                continue;
            };
            let baseline = crate::release::release(tx, network, recovery.baseline)?;
            let check = |manifest: &crate::ReleaseManifest, reason: &str| -> Result<()> {
                for row in manifest.content.values() {
                    if current.contains_key(&row.schema)
                        && self.versions.get(&row.schema) != Some(&Some(row.schema_version))
                    {
                        return Err(ApiError::new(
                            ErrorCode::Conflict,
                            format!(
                                "Finish the guarded rollout in {name} first. {reason} needs {} version {}",
                                row.schema, row.schema_version
                            ),
                        ));
                    }
                }
                Ok(())
            };
            check(&baseline, "Automatic recovery")?;
            // Before delivery the exact candidate must still be publishable.
            // A migration would change its digest and invalidate the guard.
            if env.active == Some(recovery.baseline) {
                let scheduled = crate::publish::candidate(tx, network, recovery.candidate)?;
                check(&scheduled.manifest, "The scheduled release")?;
            }
        }
        Ok(())
    }

    /// Install this complete set under the installer's generation check and
    /// attribution. Abort the transaction on error. Keep historic schemas so
    /// an existing match or enrolment can still read its own release.
    pub fn install(
        &self,
        tx: &mut impl WriteTransaction,
        cms: &Kraken,
        who: history::Attribution,
    ) -> Result<()> {
        let network = cms.network;
        self.check_recovery(tx, network)?;
        self.check_install(tx, network, true)?;
        let before = versions(tx, network)?;
        let mut after = self.versions.clone();
        for id in before.keys() {
            after.entry(id.clone()).or_default();
        }
        crate::install(tx, network, &self.schemas, true)?;
        let mut providers = ownership::providers(tx, network, &before)?;
        providers.owners.extend(self.owners.clone());
        providers
            .absent
            .retain(|name, _| !self.owners.contains_key(name));
        providers
            .messages
            .retain(|_, origin| !self.origins.contains(origin));
        tx.put(PROVIDERS, &network, &providers, None)?;
        if before != after {
            tx.put(VERSIONS, &network, &after, None)?;
            history::record(
                tx,
                network,
                who,
                "kraken.schema.register",
                &network,
                &before,
                &after,
            )?;
        }
        Ok(())
    }
}

// Check again under the writer. An upgrade can land while a candidate is
// being built or waiting for approval. Never relabel a saved revision.
pub(crate) fn check_versions(
    tx: &impl ReadTransaction,
    network: NetworkId,
    content: &BTreeMap<ContentId, RevisionMetadata>,
) -> Result<()> {
    let Some(active) = tx.get(VERSIONS, &network)? else {
        return Ok(());
    };
    for row in content.values() {
        let Some(&version) = active.value.get(&row.schema) else {
            continue;
        };
        let Some(version) = version else {
            let mut error = ApiError::new(
                ErrorCode::InvalidInput,
                format!(
                    "Restore the part that provides {} or remove {} from the release",
                    row.schema, row.key
                ),
            );
            error.details = json!({"id": row.id, "schema":row.schema, "path":"/schema"});
            return Err(error);
        };
        if version == row.schema_version {
            continue;
        }
        let schema = tx
            .get(
                crate::storage::SCHEMAS,
                &(network, row.schema.clone(), version),
            )?
            .ok_or_else(|| conflict("The installed content type is missing"))?
            .value;
        let migration = schema.migrations.get(&row.schema_version);
        let action = migration.map_or_else(
            || "Ask the part author for a migration".to_owned(),
            |name| format!("Apply {name} and save the result"),
        );
        let mut error = ApiError::new(
            ErrorCode::InvalidInput,
            format!(
                "{} uses {} version {}. {action} before releasing version {version}.",
                row.key, row.schema, row.schema_version,
            ),
        );
        error.details = json!({"id": row.id, "path":"/schema_version", "schema":row.schema,
            "from": row.schema_version, "to":version, "migration":migration});
        return Err(error);
    }
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::DraftEdit;
    use atoll_store::{Storage, Store};
    use atoll_types::AccountId;

    #[test]
    fn a_partial_catalogue_cannot_hide_a_network_family_from_the_installer()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let store = Store::open(dir.path())?;
        let network = NetworkId::generate();
        let cms = Kraken::new(store.clone(), network);
        let folder = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../examples/parts/beacon-quests");
        let part = atoll_part::check(&folder).unwrap();
        let mut types = PartTypes::prepare([(&part.manifest, &part.documents)])?;
        let schema = types
            .schemas
            .iter()
            .find(|s| s.id == "trail.place")
            .unwrap();
        cms.register_schema(schema.clone())?;
        store.write(|tx| tx.delete(crate::operations::CATALOG, &network, None))?;
        cms.register_schema(Schema::new("other.name", 1, json!({"type":"object"})))?;
        for version in [1, 2] {
            types.versions.insert("trail.place".into(), Some(version));
            types
                .schemas
                .iter_mut()
                .find(|s| s.id == "trail.place")
                .unwrap()
                .version = version;
            let error = store
                .read(|tx| Ok(types.check_install(tx, network, true)))?
                .unwrap_err();
            assert_eq!(error.code, ErrorCode::Conflict);
            assert!(
                error.message.contains("Rename the part type trail.place"),
                "{error:?}"
            );
        }
        Ok(())
    }

    #[test]
    fn upgrading_after_review_requires_the_named_migration_even_for_inherited_entries()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let store = Store::open(dir.path())?;
        let cms = Kraken::new(store.clone(), NetworkId::generate());
        let author = AccountId::generate();
        let folder = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../examples/parts/beacon-quests");
        let part = atoll_part::check(&folder).unwrap();
        let install = |docs: &Documents| -> Result<()> {
            let types = PartTypes::prepare([(&part.manifest, docs)])?;
            Ok(store.write(|tx| {
                Ok(types.install(tx, &cms, history::Attribution::account(author))?)
            })?)
        };
        install(&part.documents)?;
        assert!(cms.schema("trail.progress", 1)?.is_none());
        let mut docs = part.documents.clone();
        let new = |docs: &mut Documents, version| {
            let def = docs.definitions.get_mut("trail.place").unwrap();
            def.version = version;
            def.json_schema = json!({"type":"object","required":[format!("label{version}")]});
            def.references.clear();
            def.migrations
                .insert(version - 1, "trail.change_label".into());
        };
        new(&mut docs, 2);
        install(&docs)?;
        let place = cms.create(
            "test:place".parse()?,
            "trail.place",
            2,
            json!({"label2":"A"}),
        )?;
        let submit = |pin| -> Result<_> {
            let draft = cms.create_draft("dev", "Place", author)?;
            let draft = cms.save_draft(draft.id, draft.edit_version, &[DraftEdit::Pin(pin)])?;
            cms.submit_draft(draft.id, draft.edit_version)
        };
        let first = submit(place.reference())?;
        let live = cms.publish(first.draft, first.digest, author)?;
        let pending = submit(place.reference())?;
        new(&mut docs, 3);
        install(&docs)?;
        let historical = cms
            .create("test:old".parse()?, "trail.place", 2, json!({"label2":"B"}))
            .unwrap_err();
        assert!(historical.message.contains("active version 3"));
        let error = cms
            .publish(pending.draft, pending.digest, author)
            .unwrap_err();
        assert_eq!(error.details["migration"], "trail.change_label");
        assert!(error.message.contains("test:place"));
        let empty = cms.create_draft("dev", "Other changes", author)?;
        assert_eq!(
            cms.submit_draft(empty.id, empty.edit_version)
                .unwrap_err()
                .details,
            error.details
        );
        assert_eq!(cms.active_release("dev")?, Some(live));
        let next = cms.update(place.id, 1, 3, json!({"label3":"A"}))?;
        let migrated = submit(next.reference())?;
        cms.publish(migrated.draft, migrated.digest, author)?;
        let visible = || -> Result<_> {
            use crate::operations::{ListSchemas, Query};
            let list: ListSchemas = serde_json::from_value(json!({})).unwrap();
            Ok(store.read(|tx| Ok(json!(list.query(tx, &cms, None)?.items)))?)
        };
        assert_eq!(
            visible()?,
            json!([{"schema":"trail.place","version":3},{"schema":"trail.quest","version":1}])
        );
        store.write(|tx| {
            Ok(PartTypes::default().install(tx, &cms, history::Attribution::account(author))?)
        })?;
        assert_eq!(visible()?, json!([]));
        assert!(
            cms.register_schema(Schema::new("trail.place", 4, json!({})))
                .is_err()
        );
        assert!(
            submit(next.reference())
                .unwrap_err()
                .message
                .contains("Restore the part")
        );
        assert_eq!(cms.get(place.id, Some(1))?, Some(place));
        install(&docs)?;
        submit(next.reference())?;
        Ok(())
    }
}
