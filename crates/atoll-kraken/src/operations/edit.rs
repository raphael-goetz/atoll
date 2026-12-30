use super::*;
use crate::{
    ContentKey, ReleaseKind, canonical_json, next_revision,
    release::conflict,
    schema::{field_error, valid_pointer},
};

impl Kraken {
    /// Check a payload with the rules [AddEntry] applies, without a draft and
    /// without saving anything. `def` is the definition this network stores.
    ///
    /// Returns the references. The caller checks that each names an entry of
    /// its schema. Rules that need the content of a target are not checked
    /// here. A review request finds a menu background that names no bitmap
    /// glyph of its font. Only a pack build finds a bone or clip that the
    /// model of a mob lacks, or drops above the stack limit for items with
    /// small stacks: review and publication do not look for them.
    pub fn check_entry(&self, def: &Schema, payload: &Value) -> Result<Vec<crate::Dependency>> {
        let bytes = canonical_json(payload).map_err(atoll_store::Error::from)?;
        let payload = serde_json::from_slice(&bytes).map_err(atoll_store::Error::from)?;
        let id = ContentId::generate();
        let edges = def.validate_as(id, &payload, &|permission| self.editor_allows(permission))?;
        self.check_operations(id, &def.id, &payload)?;
        Ok(edges)
    }
}

type Proposed = BTreeMap<ContentId, RevisionMetadata>;
pub(crate) const PROPOSALS: Table<(NetworkId, DraftId), Proposed> =
    Table::new("kraken.proposals", 1);

pub(crate) fn pending(tx: &impl ReadTransaction, n: NetworkId, id: DraftId) -> Result<Proposed> {
    Ok(tx
        .get(PROPOSALS, &(n, id))?
        .map(|r| r.value)
        .unwrap_or_default())
}

// Never advance HEADS, reserve a key, or expose a new fallback dependency
// before publication. Atomic rollback covers the entire group and its outbox.
pub(crate) fn materialize(
    tx: &mut impl WriteTransaction,
    n: NetworkId,
    item: &Draft,
) -> Result<()> {
    let rows = pending(tx, n, item.id)?;
    for row in rows.values() {
        let head = storage::lookup(tx, n, row.id, None)?;
        let change = match head {
            Some(old) if old.tombstone => return Err(conflict("content is retired")),
            Some(_) if row.tombstone => storage::Change::Deleted,
            Some(old) if old.key != row.key => storage::Change::Renamed(old.key),
            Some(_) => storage::Change::Updated,
            None => storage::Change::Created,
        };
        storage::append_proposed(tx, n, row, change, &rows)?;
    }
    #[cfg(unix)]
    if !rows.is_empty() {
        crate::part_texts::published(tx, n, item, &rows)?;
    }
    Ok(())
}

pub(super) fn selected(
    tx: &impl ReadTransaction,
    n: NetworkId,
    item: &Draft,
    id: ContentId,
) -> Result<RevisionMetadata> {
    if let Some(row) = pending(tx, n, item.id)?.remove(&id) {
        return Ok(row);
    }
    // A collected provisional pin can now be an unrelated authored save.
    if item.status == DraftStatus::Discarded {
        return Err(missing());
    }
    let base = match item.kind {
        ReleaseKind::Changes => item.base,
        ReleaseKind::Rollback(_) if !item.changes.is_empty() => item.base,
        ReleaseKind::Rollback(source) | ReleaseKind::Promotion(source) => Some(source),
    };
    let revision = if let Some(pin) = item.changes.get(&id) {
        Some(pin.ok_or_else(missing)?.revision)
    } else if let Some(base) = base {
        release::release(tx, n, base)?
            .content
            .get(&id)
            .map(|row| row.revision)
    } else {
        None
    };
    storage::lookup(tx, n, id, revision)?.ok_or_else(missing)
}

/// One field assignment or removal relative to the payload, in request order.
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(untagged, deny_unknown_fields)]
enum FieldEdit {
    Set { path: String, value: Value },
    Remove { remove: String },
}

impl FieldEdit {
    fn path(&self) -> &str {
        match self {
            Self::Set { path, .. } => path,
            Self::Remove { remove } => remove,
        }
    }

    fn apply(&self, id: ContentId, payload: &mut Value) -> Result<()> {
        let (path, value) = match self {
            Self::Set { path, value } => (path, Some(value)),
            Self::Remove { remove } => (remove, None),
        };
        let bad = || field_error(id, path, "use an existing parent and a valid JSON Pointer");
        if path.len() > 512 || !valid_pointer(path) {
            return Err(bad());
        }
        if path.is_empty() {
            *payload = value.ok_or_else(bad)?.clone();
            return Ok(());
        }
        let (parent, name) = path.rsplit_once('/').ok_or_else(bad)?;
        let name = name.replace("~1", "/").replace("~0", "~");
        match payload.pointer_mut(parent) {
            Some(Value::Object(map)) => match value {
                Some(value) => {
                    map.insert(name, value.clone());
                }
                None => {
                    map.remove(&name).ok_or_else(bad)?;
                }
            },
            Some(Value::Array(array)) => {
                let index: usize = name.parse().map_err(|_| bad())?;
                if index >= array.len() || index.to_string() != name {
                    return Err(bad());
                }
                match value {
                    Some(value) => array[index] = value.clone(),
                    None => {
                        array.remove(index);
                    }
                }
            }
            _ => return Err(bad()),
        }
        Ok(())
    }
}

// Keep human review useful without copying a whole document into a plan.
fn field_summary(value: Option<&Value>) -> Result<Value> {
    let Some(value) = value else {
        return Ok(json!({"absent":true}));
    };
    let bytes = canonical_json(value).map_err(atoll_store::Error::from)?;
    if bytes.len() <= 128 {
        Ok(json!({"value":value}))
    } else {
        Ok(json!({"digest":BlobId::digest(&bytes), "bytes":bytes.len()}))
    }
}

enum Edit<'a> {
    Add(&'a AddEntry),
    Patch(&'a [FieldEdit], Option<u32>),
    Rename(&'a ContentKey),
    Tombstone,
    Restore(u64),
}

macro_rules! changes {
    ($($(#[$attr:meta])* $name:ident { $($field:ident: $ty:ty),* } |$input:ident| $id:expr, $edit:expr;)*) => {$(
        $(#[$attr])*
        #[derive(Serialize, Deserialize, JsonSchema)]
        #[serde(deny_unknown_fields)]
        pub struct $name {
            draft_id: DraftId,
            expected: u64,
            $($field: $ty,)*
        }
        impl Change for $name {
            type Output = DraftSummary;
            fn preview(&self, tx: &impl ReadTransaction, cms: &Kraken, actor: Actor) -> Result<Prepared<DraftSummary>> {
                let $input = self;
                stage(tx, cms, actor, self.draft_id, self.expected, $id, $edit)
            }
        }
    )*};
}

changes! {
    /// Propose a new typed entry. Its permanent ID is returned on apply.
    AddEntry { key: ContentKey, schema: String, version: u32, payload: Value }
        |i| ContentId::generate(), Edit::Add(i);
    /// Assign or remove payload fields and validate the resulting document. A
    /// `version` moves the entry to a later version of its schema, with no
    /// further edit if the fields stay the same.
    PatchDraft { id: ContentId, edits: Vec<FieldEdit>, version: Option<u32> }
        |i| i.id, Edit::Patch(&i.edits, i.version);
    /// Propose a different namespaced key for the same permanent identity.
    RenameEntry { id: ContentId, key: ContentKey } |i| i.id, Edit::Rename(&i.key);
    /// Propose retirement. Only a confirmed publication retires the identity.
    Tombstone { id: ContentId } |i| i.id, Edit::Tombstone;
    /// Copy an older payload into a new revision, keeping the current key.
    Restore { id: ContentId, revision: u64 } |i| i.id, Edit::Restore(i.revision);
}

fn stage(
    tx: &impl ReadTransaction,
    cms: &Kraken,
    actor: Actor,
    draft_id: DraftId,
    expected: u64,
    id: ContentId,
    edit: Edit<'_>,
) -> Result<Prepared<DraftSummary>> {
    let n = cms.network;
    let before = draft::draft(tx, n, draft_id)?;
    actor.owns(&before)?;
    crate::parts::ownership::check_import_change(tx, n, &before)?;
    let mut after = before.clone();
    draft::advance(&mut after, expected)?;
    let mut rows = pending(tx, n, draft_id)?;
    let head = storage::lookup(tx, n, id, None)?;
    let parent = head.as_ref().map(|r| r.revision);
    if head.as_ref().is_some_and(|r| r.tombstone)
        || rows.get(&id).is_some_and(|r| r.parent != parent)
    {
        return Err(conflict("entry changed or retired, restart the proposal"));
    }
    let (mut row, mut payload) = if let Edit::Add(input) = &edit {
        (
            RevisionMetadata {
                id,
                key: input.key.clone(),
                schema: input.schema.clone(),
                schema_version: input.version,
                parent: None,
                revision: 1,
                dependencies: vec![],
                tombstone: false,
                payload: (),
                digest: BlobId::digest(&[]),
            },
            input.payload.clone(),
        )
    } else {
        // A release may pin an older save than the latest authoring head.
        // Start new edits from the current save so a rename or a migration
        // cannot be silently undone. Further edits retain their original base.
        let mut row = rows
            .get(&id)
            .or(head.as_ref())
            .cloned()
            .ok_or_else(missing)?;
        if row.tombstone {
            return Err(conflict("cannot edit retired content"));
        }
        row.parent = parent;
        row.revision = next_revision(parent.unwrap_or_default())?;
        let payload = cms.payload(row.digest)?;
        (row, payload)
    };
    let source = head.as_ref().map(EntrySummary::from);
    let detail = match edit {
        Edit::Add(_) => json!({"create": row.key, "schema":row.schema}),
        Edit::Patch(edits, version) => {
            if let Some(version) = version.filter(|version| *version != row.schema_version) {
                let next = schema(tx, n, &row.schema, version)?;
                if version < row.schema_version {
                    return Err(invalid("choose a later schema version"));
                }
                next.check_migration(id, row.schema_version)?;
                if row.schema == crate::builtin::GAME && row.schema_version == 1 {
                    payload = crate::builtin::game_payload(1, &payload).into_owned();
                }
                row.schema_version = version;
            } else if edits.is_empty() {
                return Err(invalid("provide between 1 and 64 field edits"));
            }
            if edits.len() > 64 {
                return Err(invalid("provide between 1 and 64 field edits"));
            }
            let mut fields = Vec::new();
            for edit in edits {
                let path = edit.path();
                let prior = field_summary(payload.pointer(path))?;
                edit.apply(id, &mut payload)?;
                let next = match edit {
                    FieldEdit::Set { .. } => field_summary(payload.pointer(path))?,
                    FieldEdit::Remove { .. } => json!({"removed":true}),
                };
                fields.push(json!({"path":path,"before":prior,"after":next}));
            }
            // An unversioned patch was written against the old form. Expand
            // its names after applying it, including a whole-document edit.
            if row.schema == crate::builtin::GAME && row.schema_version == 1 {
                payload = crate::builtin::game_payload(1, &payload).into_owned();
                row.schema_version = crate::builtin::GAME_VERSION;
            }
            json!({"id":id, "fields":fields, "schema_version":row.schema_version})
        }
        Edit::Rename(key) => {
            if *key == row.key {
                return Err(invalid("choose a different content key"));
            }
            let old = std::mem::replace(&mut row.key, key.clone());
            json!({"id":id, "from":old, "to":key})
        }
        Edit::Tombstone => {
            let old = head
                .as_ref()
                .ok_or_else(|| invalid("only retained entries can be retired"))?;
            row.key = old.key.clone();
            row.schema_version = old.schema_version;
            payload = cms.payload(old.digest)?;
            row.tombstone = true;
            json!({"id":id,"retire":row.key})
        }
        Edit::Restore(revision) => {
            let old = storage::lookup(tx, n, id, Some(revision))?.ok_or_else(missing)?;
            if old.tombstone || parent.is_none_or(|current| revision >= current) {
                return Err(invalid("select an earlier live revision"));
            }
            // Never silently downgrade the current schema.
            row.schema_version = head.as_ref().ok_or_else(missing)?.schema_version;
            payload = cms.payload(old.digest)?;
            if row.schema == crate::builtin::GAME && old.schema_version == 1 {
                payload = crate::builtin::game_payload(1, &payload).into_owned();
                row.schema_version = row.schema_version.max(crate::builtin::GAME_VERSION);
            }
            json!({"id":id,"restore_payload_from":revision})
        }
    };
    if matches!(edit, Edit::Add(_)) && row.schema == crate::builtin::GAME && row.schema_version == 1
    {
        return Err(invalid("save games with schema version 2"));
    }
    if row.key.as_str().len() > 256 {
        return Err(field_error(
            id,
            "/key",
            "limit the content key to 256 bytes",
        ));
    }
    crate::builtin::check_key(&row)?;
    if tx
        .get(storage::KEYS, &(n, row.key.clone()))?
        .is_some_and(|r| r.value != id)
        || rows.values().any(|r| r.id != id && r.key == row.key)
    {
        return Err(conflict("content key is already in use"));
    }
    crate::parts::ownership::writable(tx, n, &row.schema, id)?;
    let selects_version = parent.is_none()
        || rows
            .get(&id)
            .or(head.as_ref())
            .is_some_and(|prior| prior.schema_version != row.schema_version);
    if selects_version {
        crate::parts::check_active(tx, n, &row.schema, row.schema_version)?;
    }
    let def = schema(tx, n, &row.schema, row.schema_version)?;
    // Only the trusted world importer can attest terrain and immutable map
    // release evidence. An editor may retire or rename an imported record.
    if row.schema == crate::builtin::MAP && !matches!(edit, Edit::Rename(_) | Edit::Tombstone) {
        return Err(field_error(
            id,
            "/schema",
            "import a verified world release",
        ));
    }
    let bytes = canonical_json(&payload).map_err(atoll_store::Error::from)?;
    let normalized = serde_json::from_slice(&bytes).map_err(atoll_store::Error::from)?;
    row.dependencies = def.validate_with(
        &def.validator()?,
        id,
        &normalized,
        &|permission| cms.editor_allows(permission),
        |edges, issues| {
            Ok(storage::check_edges(
                tx,
                n,
                id,
                parent.is_some(),
                edges,
                &rows,
                issues,
            )?)
        },
    )?;
    if !matches!(edit, Edit::Rename(_) | Edit::Tombstone) {
        cms.check_operations(id, &row.schema, &normalized)?;
    }
    if let Some(head) = &head {
        cms.check_game_update(head, &def, &normalized)?;
    }
    row.digest = BlobId::digest(&bytes);
    if row.tombstone {
        storage::check_retirement(tx, n, row.id, &rows)?;
    } else {
        storage::check_dependencies(tx, n, &row, &rows)?;
    }
    let observed = json!((&before, &rows, head, def, row.digest));
    let impact = impact(
        draft_id,
        json!({"change":detail,"edit_version":after.edit_version,"source":source,
        "revision":row.revision,"payload_digest":row.digest}),
    );
    let routes = if row.tombstone {
        BTreeMap::new()
    } else {
        routes_of(&row.key, &row.schema, &normalized)
    };
    after
        .changes
        .insert(id, (!row.tombstone).then_some(row.reference()));
    rows.insert(id, row);
    let store = cms.store.clone();
    Ok(Prepared::new(observed, impact, move |tx| {
        if let Some(row) = rows.get(&id) {
            crate::parts::ownership::writable(tx, n, &row.schema, id)?;
            if selects_version {
                crate::parts::check_active(tx, n, &row.schema, row.schema_version)?;
            }
        }
        let digest = atoll_store::Storage::blobs(&store)
            .put(&bytes)
            .map_err(atoll_store::Error::from)?;
        storage::retain(tx, n, digest)?;
        tx.put(PROPOSALS, &(n, draft_id), &rows, None)?;
        draft::save(tx, n, &before, &after)?;
        Ok(DraftSummary {
            entry_id: Some(id),
            ..DraftSummary::from(&after)
        })
    })
    .leading_to(routes)
    .tracking(history::Resource::Draft(draft_id)))
}
