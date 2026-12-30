use super::*;
use crate::{
    ContentKey, Environment, ReleaseKind, canonical_json,
    history::{Attribution, Subject},
    next_revision,
    release::conflict,
};
use atoll_store::Storage;

#[cfg(test)]
mod tests;

/// A read-only development draft snapshot for staging related entries together.
/// The caller authorizes the network and supplies authenticated attribution.
/// Provisional pins are local to the draft until normal review and publication.
#[derive(PartialEq, Eq)]
pub struct DraftBatch {
    network: NetworkId,
    environment: Environment,
    draft: Option<Draft>,
    pending: BTreeMap<ContentId, RevisionMetadata>,
    keys: BTreeMap<ContentKey, ContentId>,
}

impl DraftBatch {
    /// Inspect a development changeset, or plan a fresh one without allocating a draft.
    pub fn load(
        tx: &impl ReadTransaction,
        cms: &Kraken,
        draft_id: Option<DraftId>,
    ) -> Result<Self> {
        let network = cms.network;
        let environment = release::environment(tx, network, "dev")?;
        let draft = draft_id
            .map(|id| draft::draft(tx, network, id))
            .transpose()?;
        if draft.as_ref().is_some_and(|item| {
            item.environment != environment.name || item.kind != ReleaseKind::Changes
        }) {
            return Err(conflict("select a development changeset"));
        }
        let pending = draft_id
            .map(|id| pending(tx, network, id))
            .transpose()?
            .unwrap_or_default();
        if let Some(item) = &draft
            && item.status == DraftStatus::Editing
        {
            crate::publish::check_pending(tx, network, item, &environment, &pending)?;
        }
        let keys = pending
            .values()
            .map(|row| (row.key.clone(), row.id))
            .collect();
        Ok(Self {
            network,
            environment,
            draft,
            pending,
            keys,
        })
    }

    /// The network in which all lookups and saves are scoped.
    pub fn network(&self) -> NetworkId {
        self.network
    }

    /// Bind review to the destination head, policy, draft and provisional payload digests.
    pub fn observed(&self) -> Result<BlobId> {
        Ok(crate::publish::hash((
            self.network,
            &self.environment,
            &self.draft,
            &self.pending,
        ))?)
    }

    /// The existing draft, including its lifecycle state and exact edit version.
    pub fn draft(&self) -> Option<&Draft> {
        self.draft.as_ref()
    }

    /// Isolated proposals that take precedence over authored heads in this draft.
    pub fn pending(&self) -> &BTreeMap<ContentId, RevisionMetadata> {
        &self.pending
    }

    /// Resolve a registered schema in this network.
    pub fn schema(&self, tx: &impl ReadTransaction, id: &str, version: u32) -> Result<Schema> {
        schema(tx, self.network, id, version)
    }

    /// Resolve the authored head for an exact key, including a retired identity.
    pub fn lookup(
        &self,
        tx: &impl ReadTransaction,
        key: &ContentKey,
    ) -> Result<Option<RevisionMetadata>> {
        let Some(id) = tx.get(storage::KEYS, &(self.network, key.clone()))? else {
            return Ok(None);
        };
        Ok(storage::lookup(tx, self.network, id.value, None)?)
    }

    /// Validate one payload without saving bytes. Call [Self::check] once all
    /// candidate identities are known, including any forward references.
    pub fn propose(
        &self,
        tx: &impl ReadTransaction,
        id: ContentId,
        key: ContentKey,
        schema: &Schema,
        payload: &Value,
    ) -> Result<RevisionMetadata> {
        crate::parts::ownership::writable(tx, self.network, &schema.id, id)?;
        let registered = self.schema(tx, &schema.id, schema.version)?;
        if registered != *schema {
            return Err(conflict("schema does not match the registered version"));
        }
        Ok(self.prepare(tx, id, key, registered, payload, &|_| true)?.0)
    }

    /// Preview an entry for an operation that also installs missing built-ins.
    /// An installed definition always wins, including its action permissions.
    /// Saving still requires the actual schema in this network.
    pub fn preview_builtin(
        &self,
        tx: &impl ReadTransaction,
        cms: &Kraken,
        id: ContentId,
        key: ContentKey,
        (name, version): (&str, u32),
        payload: &Value,
    ) -> Result<RevisionMetadata> {
        crate::parts::ownership::writable(tx, self.network, name, id)?;
        if cms.network != self.network {
            return Err(denied());
        }
        let schema = match self.schema(tx, name, version) {
            Ok(schema) => schema,
            Err(error) if error.code == ErrorCode::NotFound => {
                static BUILTINS: std::sync::LazyLock<Vec<Schema>> =
                    std::sync::LazyLock::new(|| {
                        crate::builtin::BindingCatalog::default().schemas()
                    });
                BUILTINS
                    .iter()
                    .find(|schema| schema.id == name && schema.version == version)
                    .cloned()
                    .ok_or(error)?
            }
            Err(error) => return Err(error),
        };
        Ok(self
            .prepare(tx, id, key, schema, payload, &|cap| cms.editor_allows(cap))?
            .0)
    }

    // A provider returning after an editorial import may preview its own
    // missing messages. Saving still requires it to be installed in this writer.
    #[cfg(unix)]
    pub(crate) fn preview_import(
        &self,
        tx: &impl ReadTransaction,
        id: ContentId,
        key: ContentKey,
        schema: &Schema,
        payload: &Value,
    ) -> Result<RevisionMetadata> {
        if let Some(origin) =
            crate::parts::ownership::missing_provider(tx, self.network, &schema.id, id)?
            && origin != key.namespace()
        {
            return Err(denied());
        }
        Ok(self
            .prepare(tx, id, key, schema.clone(), payload, &|_| true)?
            .0)
    }

    fn prepare(
        &self,
        tx: &impl ReadTransaction,
        id: ContentId,
        key: ContentKey,
        schema: Schema,
        payload: &Value,
        allows: &dyn Fn(&str) -> bool,
    ) -> Result<(RevisionMetadata, Vec<u8>)> {
        if schema.id == crate::builtin::GAME && schema.version == 1 {
            return Err(invalid("save games with schema version 2"));
        }
        if key.as_str().len() > 256 {
            return Err(invalid("limit the content key to 256 bytes"));
        }
        if self.keys.get(&key).is_some_and(|owner| *owner != id)
            || tx
                .get(storage::KEYS, &(self.network, key.clone()))?
                .is_some_and(|owner| owner.value != id)
        {
            return Err(conflict("content key is already in use"));
        }
        let head = storage::lookup(tx, self.network, id, None)?;
        let parent = head.as_ref().map(|row| row.revision);
        let pending = self.pending.get(&id);
        if parent.is_none()
            || pending
                .or(head.as_ref())
                .is_some_and(|old| old.schema_version != schema.version)
        {
            crate::parts::check_active(tx, self.network, &schema.id, schema.version)?;
        }
        if pending.is_some_and(|row| row.parent != parent) {
            return Err(conflict("entry changed since the proposal was opened"));
        }
        for old in head.iter().chain(pending) {
            if old.tombstone || old.key != key || old.schema != schema.id {
                return Err(conflict("entry retired or identity changed"));
            }
            if old.schema_version != schema.version
                && !schema.migrations.contains_key(&old.schema_version)
            {
                return Err(invalid(
                    "select a schema with a migration from the current version",
                ));
            }
        }
        let bytes = canonical_json(payload).map_err(atoll_store::Error::from)?;
        let normalized = serde_json::from_slice(&bytes).map_err(atoll_store::Error::from)?;
        let dependencies = schema.validate_as(id, &normalized, allows)?;
        let row = RevisionMetadata {
            id,
            key,
            revision: next_revision(parent.unwrap_or_default())?,
            schema: schema.id,
            schema_version: schema.version,
            parent,
            payload: (),
            dependencies,
            digest: BlobId::digest(&bytes),
            tombstone: false,
        };
        crate::builtin::check_key(&row)?;
        Ok((row, bytes))
    }

    /// Check references and cycles against the complete proposed graph.
    /// Include unchanged [Self::pending] rows in the supplied overlay.
    pub fn check(
        &self,
        tx: &impl ReadTransaction,
        row: &RevisionMetadata,
        proposed: &BTreeMap<ContentId, RevisionMetadata>,
    ) -> Result<()> {
        Ok(storage::check_dependencies(
            tx,
            self.network,
            row,
            proposed,
        )?)
    }

    /// Revalidate the snapshot, payloads and references in the caller's writer.
    /// Stage one audited edit without advancing authored or published heads.
    pub fn save(
        self,
        tx: &mut WriteTx,
        cms: &Kraken,
        who: Attribution,
        changes: BTreeMap<ContentId, (RevisionMetadata, Value)>,
    ) -> Result<Draft> {
        self.save_changes(tx, cms, who, changes, false, Default::default())
    }

    /// Like [Self::save], but leave the author an editable draft even if
    /// every requested entry is already present in the release.
    pub fn save_or_open(
        self,
        tx: &mut WriteTx,
        cms: &Kraken,
        who: Attribution,
        changes: BTreeMap<ContentId, (RevisionMetadata, Value)>,
    ) -> Result<Draft> {
        self.save_changes(tx, cms, who, changes, true, Default::default())
    }

    pub(crate) fn save_changes(
        self,
        tx: &mut WriteTx,
        cms: &Kraken,
        who: Attribution,
        changes: BTreeMap<ContentId, (RevisionMetadata, Value)>,
        open_empty: bool,
        import: crate::parts::Import,
    ) -> Result<Draft> {
        let Subject::Account(author) = who.actor else {
            return Err(denied());
        };
        if self != Self::load(tx, cms, self.draft.as_ref().map(|item| item.id))? {
            return Err(conflict("development draft or environment changed"));
        }
        if let Some(item) = &self.draft {
            if item.author != author || item.agent != who.delegation {
                return Err(denied());
            }
            if item.status != DraftStatus::Editing {
                return Err(conflict("select an editing draft"));
            }
        }
        let n = self.network;
        let mut rows = self.pending.clone();
        let crate::parts::Import { retire, files } = import;
        let retiring = !retire.is_empty();
        for mut row in retire {
            // A reinstalled part can use the original key again. Historical
            // releases keep their exact IDs and keys, including after export.
            row.key = format!(
                "{}:retired/{}",
                row.key.namespace(),
                row.id.to_string().to_ascii_lowercase()
            )
            .parse()
            .map_err(|_| invalid("Invalid retired message key"))?;
            row.parent = Some(row.revision);
            row.revision = next_revision(row.revision)?;
            row.tombstone = true;
            rows.insert(row.id, row);
        }
        let mut blobs = Vec::new();
        for (id, (expected, payload)) in changes {
            crate::parts::ownership::writable(tx, self.network, &expected.schema, id)?;
            let schema = self.schema(tx, &expected.schema, expected.schema_version)?;
            let (row, bytes) =
                self.prepare(tx, id, expected.key.clone(), schema, &payload, &|cap| {
                    cms.editor_allows(cap)
                })?;
            if row != expected {
                return Err(conflict("proposal changed before save"));
            }
            if rows.get(&id) != Some(&row) {
                blobs.push(bytes);
                rows.insert(id, row);
            }
        }
        if !retiring && blobs.is_empty() && (!open_empty || self.draft.is_some()) {
            return self
                .draft
                .ok_or_else(|| invalid("provide at least one proposal"));
        }
        let mut keys = BTreeSet::new();
        for row in rows.values() {
            if !keys.insert(&row.key) {
                return Err(conflict("content key is already in use"));
            }
            if !row.tombstone {
                self.check(tx, row, &rows)?;
            }
        }
        let before = match &self.draft {
            Some(item) => item.clone(),
            None => {
                let mut item = draft::open(
                    tx,
                    n,
                    "dev",
                    "Content import",
                    author,
                    who.delegation,
                    ReleaseKind::Changes,
                )?;
                if let Some(change) = &files {
                    for &digest in change.files.values() {
                        storage::retain(tx, n, digest)?;
                    }
                }
                item.part_files = files;
                draft::insert(tx, n, &item)?;
                if rows.is_empty() {
                    crate::history::record(
                        tx,
                        n,
                        who,
                        "kraken.draft.create",
                        &item.id,
                        &(),
                        &item,
                    )?;
                    return Ok(item);
                }
                item
            }
        };
        let mut after = before.clone();
        draft::advance(&mut after, before.edit_version)?;
        for row in rows.values() {
            after
                .changes
                .insert(row.id, (!row.tombstone).then_some(row.reference()));
        }
        for bytes in blobs {
            let digest = cms
                .store
                .blobs()
                .put(&bytes)
                .map_err(atoll_store::Error::from)?;
            storage::retain(tx, n, digest)?;
        }
        tx.put(PROPOSALS, &(n, after.id), &rows, None)?;
        draft::save(tx, n, &before, &after)?;
        crate::history::record(
            tx,
            n,
            who,
            "kraken.draft.save",
            &after.id,
            &(&self.draft, &self.pending),
            &(&after, &rows),
        )?;
        Ok(after)
    }
}
