use super::*;
use crate::{ContentKey, ListFilter, builtin, index, schema::EditorMetadata};
use atoll_types::{Cursor, Page};

// Every authoring append increments this table row's storage version. A
// continuation cannot silently skip entries after a rename or a text edit.
pub(crate) const SEARCH_VERSION: Table<NetworkId, ()> = Table::new("kraken.search_version", 1);

pub(super) fn limit(value: Option<usize>) -> Result<usize> {
    let n = value.unwrap_or(10);
    if !(1..=32).contains(&n) {
        return Err(invalid("choose a page size from 1 to 32"));
    }
    Ok(n)
}

pub(super) fn binding(data: impl Serialize) -> Result<BlobId> {
    Ok(BlobId::digest(
        &serde_json::to_vec(&data).map_err(atoll_store::Error::from)?,
    ))
}

pub(super) fn decode<T: DeserializeOwned + Default>(
    cursor: Option<&Cursor>,
    key: BlobId,
) -> Result<T> {
    let Some(cursor) = cursor else {
        return Ok(T::default());
    };
    let (version, position): (BlobId, T) =
        serde_json::from_str(cursor.as_str()).map_err(|_| invalid("invalid continuation"))?;
    if version != key {
        return Err(release::conflict("result changed, restart the query"));
    }
    Ok(position)
}

pub(super) fn encode(key: BlobId, pos: impl Serialize) -> Result<Cursor> {
    Ok(Cursor::new(
        serde_json::to_string(&(key, pos)).map_err(atoll_store::Error::from)?,
    ))
}

pub(super) fn page<T>(
    values: impl Iterator<Item = T>,
    size: Option<usize>,
    cursor: Option<&Cursor>,
    version: impl Serialize,
) -> Result<Page<T>> {
    let limit = limit(size)?;
    let key = binding(version)?;
    let start: usize = decode(cursor, key)?;
    let mut values = values.skip(start);
    let items = values.by_ref().take(limit).collect();
    let next_cursor = if values.next().is_some() {
        Some(encode(
            key,
            start
                .checked_add(limit)
                .ok_or_else(|| invalid("invalid offset"))?,
        )?)
    } else {
        None
    };
    Ok(Page { items, next_cursor })
}

/// List immutable schema families and their versions in sorted order.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ListSchemas {
    limit: Option<usize>,
    cursor: Option<Cursor>,
}

/// Exact lookup key for a schema or its editor description.
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GetSchema {
    schema: String,
    version: u32,
}

impl From<&Schema> for GetSchema {
    fn from(definition: &Schema) -> Self {
        Self {
            schema: definition.id.clone(),
            version: definition.version,
        }
    }
}

impl Query for ListSchemas {
    type Output = Page<GetSchema>;
    fn query(
        &self,
        tx: &impl ReadTransaction,
        cms: &Kraken,
        grant: Option<&Grant>,
    ) -> Result<Self::Output> {
        authoring(grant)?;
        let catalog = tx.get(CATALOG, &cms.network)?;
        let version = catalog.as_ref().map(|r| r.version);
        let managed = crate::parts::versions(tx, cms.network)?;
        let rows = catalog
            .into_iter()
            .flat_map(|r| r.value)
            .filter(|(id, version)| managed.get(id).is_none_or(|v| *v == Some(*version)))
            .map(|(schema, version)| GetSchema { schema, version });
        page(
            rows,
            self.limit,
            self.cursor.as_ref(),
            (cms.network, version, &managed),
        )
    }
}

/// A type and where it comes from.
#[derive(Serialize, JsonSchema)]
pub struct SchemaView {
    #[serde(flatten)]
    schema: Schema,
    /// Installed part that brings this type and the texts of its fields.
    #[serde(skip_serializing_if = "Option::is_none")]
    part: Option<String>,
}

impl Query for GetSchema {
    type Output = SchemaView;
    fn query(
        &self,
        tx: &impl ReadTransaction,
        cms: &Kraken,
        grant: Option<&Grant>,
    ) -> Result<SchemaView> {
        authoring(grant)?;
        let mut owners = crate::parts::type_owners(tx, cms.network)?;
        Ok(SchemaView {
            schema: schema(tx, cms.network, &self.schema, self.version)?,
            part: owners.remove(&self.schema),
        })
    }
}

/// Describe editor hints, declared references, migrations and renderer bindings.
#[derive(Deserialize, JsonSchema)]
#[serde(transparent)]
pub struct DescribeSchema(GetSchema);

/// Human-facing schema guidance without the full validation document.
#[derive(Serialize, JsonSchema)]
pub struct Description {
    schema: String,
    version: u32,
    editor: EditorMetadata,
    references: BTreeMap<String, String>,
    migrations: BTreeMap<u32, String>,
    bindings: Option<BTreeMap<String, builtin::Kind>>,
}

impl Query for DescribeSchema {
    type Output = Description;
    fn query(
        &self,
        tx: &impl ReadTransaction,
        cms: &Kraken,
        grant: Option<&Grant>,
    ) -> Result<Description> {
        let def = self.0.query(tx, cms, grant)?.schema;
        let bindings = def
            .json_schema
            .get("x-atoll-bindings")
            .and_then(|v| serde_json::from_value(v.clone()).ok());
        Ok(Description {
            schema: def.id,
            version: def.version,
            editor: def.editor,
            references: def.references,
            migrations: def.migrations,
            bindings,
        })
    }
}

/// Search live entries. Combine an exact type, key substring, text substring
/// and referenced ID. Text matches string values only, after projection.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Search {
    schema: Option<String>,
    key: Option<String>,
    text: Option<String>,
    references: Option<ContentId>,
    limit: Option<usize>,
    cursor: Option<Cursor>,
}

/// Compact immutable pin without payload, dependencies or private metadata.
#[derive(Serialize, JsonSchema)]
pub struct EntrySummary {
    id: ContentId,
    key: ContentKey,
    schema: String,
    schema_version: u32,
    revision: u64,
    digest: String,
    tombstone: bool,
}

impl<P> From<&crate::ContentRevision<P>> for EntrySummary {
    fn from(row: &crate::ContentRevision<P>) -> Self {
        Self {
            id: row.id,
            key: row.key.clone(),
            schema: row.schema.clone(),
            schema_version: row.schema_version,
            revision: row.revision,
            digest: row.digest.to_string(),
            tombstone: row.tombstone,
        }
    }
}

fn contains(value: &Value, query: &str) -> bool {
    match value {
        Value::String(s) => s.contains(query),
        Value::Object(o) => o.values().any(|v| contains(v, query)),
        Value::Array(a) => a.iter().any(|v| contains(v, query)),
        _ => false,
    }
}

impl Search {
    fn matches<P>(&self, row: &crate::ContentRevision<P>) -> bool {
        self.schema.as_ref().is_none_or(|s| *s == row.schema)
            && self
                .key
                .as_ref()
                .is_none_or(|k| row.key.as_str().contains(k))
            && self
                .references
                .is_none_or(|id| row.dependencies.iter().any(|edge| edge.id == id))
    }
}

impl Query for Search {
    type Output = Page<EntrySummary>;
    fn query(
        &self,
        tx: &impl ReadTransaction,
        cms: &Kraken,
        grant: Option<&Grant>,
    ) -> Result<Self::Output> {
        let size = limit(self.limit)?;
        let n = cms.network;
        let filter = (n, &self.schema, &self.key, &self.text, self.references);
        if let Some(grant) = grant {
            let Some((_, snapshot)) = projected(tx, cms, grant, None)? else {
                return Ok(Page {
                    items: vec![],
                    next_cursor: None,
                });
            };
            let hits = snapshot
                .entries
                .values()
                .filter(|row| {
                    self.matches(row)
                        && self.text.as_ref().is_none_or(|s| contains(&row.payload, s))
                })
                .map(EntrySummary::from);
            return page(
                hits,
                self.limit,
                self.cursor.as_ref(),
                (filter, snapshot.cursor),
            );
        }

        let catalog = tx.get(CATALOG, &n)?;
        let version = tx.get(SEARCH_VERSION, &n)?.map(|r| r.version);
        let key = binding((filter, version, catalog.as_ref().map(|r| r.version)))?;
        let (mut family, mut position): (usize, Option<Cursor>) =
            decode(self.cursor.as_ref(), key)?;
        let scopes = match (self.references, &self.schema) {
            (Some(id), _) => vec![ListFilter::References(id)],
            (None, Some(schema)) => vec![ListFilter::Schema(schema.clone())],
            (None, None) => catalog
                .into_iter()
                .flat_map(|r| r.value)
                .map(|(s, _)| s)
                .collect::<BTreeSet<_>>()
                .into_iter()
                .map(ListFilter::Schema)
                .collect(),
        };
        let mut items = Vec::new();
        // Sparse filters still have a bounded scan. An empty page can continue.
        for _ in 0..128 {
            let Some(scope) = scopes.get(family) else {
                break;
            };
            let chunk = index::page(tx, n, scope, 1, position.as_ref())?;
            position = chunk.next_cursor;
            if position.is_none() {
                family += 1;
            }
            let Some(id) = chunk.items.first() else {
                continue;
            };
            let row = storage::lookup(tx, n, *id, None)?.ok_or_else(missing)?;
            if self.matches(&row)
                && match &self.text {
                    Some(q) => contains(&cms.payload(row.digest)?, q),
                    None => true,
                }
            {
                items.push(EntrySummary::from(&row));
                if items.len() == size {
                    break;
                }
            }
        }
        let next_cursor = (family < scopes.len())
            .then(|| encode(key, (family, position)))
            .transpose()?;
        Ok(Page { items, next_cursor })
    }
}

/// Page backwards through this identity's append-only revisions.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct History {
    id: ContentId,
    limit: Option<usize>,
    cursor: Option<Cursor>,
}

impl Query for History {
    type Output = Page<EntrySummary>;
    fn query(
        &self,
        tx: &impl ReadTransaction,
        cms: &Kraken,
        grant: Option<&Grant>,
    ) -> Result<Self::Output> {
        authoring(grant)?;
        let page = storage::history(
            tx,
            cms.network,
            self.id,
            limit(self.limit)?,
            self.cursor.as_ref(),
        )?;
        Ok(Page {
            items: page.items.iter().map(Into::into).collect(),
            next_cursor: page.next_cursor,
        })
    }
}

/// Install every built-in content type. Safe to repeat. `atoll up` does this
/// for its network. The other installers add a part of the same set. A type
/// with another installed definition stays as it is and is named.
#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InstallBuiltins {}

/// Newly installed families. Existing identical versions are left in place.
#[derive(Serialize, JsonSchema)]
pub struct Installed {
    added: Vec<String>,
    /// Installed types whose definition differs from this build. They stay in
    /// place, because installed versions are immutable.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    differing: Vec<String>,
}

impl Change for InstallBuiltins {
    type Output = Installed;

    fn preview(
        &self,
        tx: &impl ReadTransaction,
        cms: &Kraken,
        actor: Actor,
    ) -> Result<Prepared<Installed>> {
        let schemas = builtin::BindingCatalog::default().schemas();
        install_catalog(tx, cms, actor, schemas, true)
    }
}

/// Install the pack compiler's built-in schema families as one staff action.
#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InstallPackSchemas {}

impl Change for InstallPackSchemas {
    type Output = Installed;

    fn preview(
        &self,
        tx: &impl ReadTransaction,
        cms: &Kraken,
        actor: Actor,
    ) -> Result<Prepared<Installed>> {
        install_catalog(tx, cms, actor, builtin::pack_schemas().into(), false)
    }
}

/// Install the `atoll.menu`, `atoll.npc` and `atoll.hologram` schemas with this build's
/// default viewer bindings and action catalog as one staff action. Safe to
/// repeat. Item icons need `schema.install_packs` as well.
#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InstallInteractionSchemas {}

impl Change for InstallInteractionSchemas {
    type Output = Installed;

    fn preview(
        &self,
        tx: &impl ReadTransaction,
        cms: &Kraken,
        actor: Actor,
    ) -> Result<Prepared<Installed>> {
        let schemas = builtin::BindingCatalog::default()
            .schemas()
            .into_iter()
            .filter(|s| [builtin::MENU, builtin::NPC, builtin::HOLOGRAM].contains(&s.id.as_str()))
            .collect();
        install_catalog(tx, cms, actor, schemas, false)
    }
}

/// Install the game, map, kit, reward and network settings schemas as one
/// staff action. Safe to repeat. A route may name every group; the router
/// refuses one that does not exist.
#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InstallGameplaySchemas {}

impl Change for InstallGameplaySchemas {
    type Output = Installed;

    fn preview(
        &self,
        tx: &impl ReadTransaction,
        cms: &Kraken,
        actor: Actor,
    ) -> Result<Prepared<Installed>> {
        use builtin::{GAME, KIT, MAP, NETWORK_SETTINGS, REWARD};
        let schemas = builtin::BindingCatalog::default()
            .schemas()
            .into_iter()
            .filter(|s| [GAME, MAP, KIT, REWARD, NETWORK_SETTINGS].contains(&s.id.as_str()))
            .collect();
        install_catalog(tx, cms, actor, schemas, false)
    }
}

fn install_catalog(
    tx: &impl ReadTransaction,
    cms: &Kraken,
    actor: Actor,
    schemas: Vec<Schema>,
    keep_differing: bool,
) -> Result<Prepared<Installed>> {
    actor.require_staff()?;
    let n = cms.network;
    for def in &schemas {
        def.check()?;
    }
    let version = schemas.iter().map(|schema| schema.version).max();
    let sync = builtin::BuiltinSync::compare(tx, n, schemas)?;
    // Versions are immutable. A network keeps the mob definition of an earlier
    // build and still gets the schemas it lacks.
    let refused: Vec<_> = sync
        .differing
        .iter()
        .filter(|id| !keep_differing && *id != builtin::MOB)
        .cloned()
        .collect();
    if !refused.is_empty() {
        let mut error = ApiError::new(
            ErrorCode::Conflict,
            format!(
                "these installed types differ from this build: {}",
                refused.join(", ")
            ),
        );
        error.details = json!({"differing": refused});
        return Err(error);
    }
    let added = sync.added();
    let mut impact = impact(
        n,
        json!({"add":added, "differing":sync.differing, "version":version}),
    );
    if !sync.differing.is_empty() {
        impact.warnings.push(format!(
            "These installed types differ from this build and stay as they are: {}.",
            sync.differing.join(", ")
        ));
    }
    impact.recovery =
        vec!["Installed versions are immutable. Use a new version for corrections.".into()];
    let observed = json!((&sync.missing, &sync.differing));
    Ok(Prepared::new(observed, impact, move |tx| {
        crate::install(tx, n, &sync.missing, true)?;
        Ok(Installed {
            added: added.clone(),
            differing: sync.differing.clone(),
        })
    })
    .tracking(history::Resource::Catalog))
}
