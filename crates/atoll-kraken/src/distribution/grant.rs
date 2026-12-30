use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use atoll_store::{BlobId, Storage};
use atoll_types::{ApiError, ContentId, ErrorCode, NetworkId};
use serde::Serialize;
use serde_json::Value;
use tokio::sync::watch;

use super::{ConsumerKind, Hello, Snapshot, VERSION};
use crate::{
    ContentRevision, Kraken, ReleaseManifest, Result, RevisionMetadata, canonical_json,
    schema::invalid,
};

/// One allowed class of definitions. A missing namespace permits all namespaces.
/// An empty field set permits the whole payload. Otherwise only the named JSON
/// Pointer subtrees of objects are included. Arrays are indivisible.
/// Gameplay definitions require the complete payload of every dependency.
#[derive(Clone, Debug, Default, Serialize)]
pub struct EntryRule {
    /// Exact schema family.
    pub schema: String,
    /// Optional exact namespace.
    pub namespace: Option<String>,
    /// Allowed object paths, for example `/locales/de`.
    pub fields: BTreeSet<String>,
    /// All must be present in the negotiated capability set.
    pub requires: BTreeSet<String>,
}

/// Trusted server-side subscription and download grants for one network's hub.
/// Never deserialize this from the wire. Derive it from current principal and
/// resource permissions, including permission to subscribe. Revoke the grant
/// before replacing it on a scope change. Clones share a revocation signal.
#[derive(Clone, Debug, Serialize)]
pub struct Grant {
    pub(super) consumer: String,
    kind: ConsumerKind,
    pub(super) environment: String,
    capabilities: BTreeSet<String>,
    pub(super) groups: BTreeSet<String>,
    entries: Vec<EntryRule>,
    graphs: BTreeSet<String>,
    artifacts: BTreeSet<String>,
    allocation: bool,
    #[serde(skip)]
    pub(super) revoked: watch::Sender<bool>,
}

pub(super) fn denied() -> ApiError {
    ApiError::new(ErrorCode::Forbidden, "Kraken distribution access denied")
}

impl Grant {
    /// Bind an authenticated consumer. Initially allows no definitions or artifacts.
    pub fn new(consumer: &str, kind: ConsumerKind, environment: &str) -> Self {
        Self {
            consumer: consumer.to_owned(),
            kind,
            environment: environment.to_owned(),
            capabilities: BTreeSet::new(),
            groups: BTreeSet::new(),
            entries: Vec::new(),
            graphs: BTreeSet::new(),
            artifacts: BTreeSet::new(),
            allocation: false,
            revoked: watch::channel(false).0,
        }
    }

    /// Permit this capability to be negotiated.
    pub fn capability(mut self, name: &str) -> Self {
        self.capabilities.insert(name.to_owned());
        self
    }

    /// Bind to a rollout group. Membership cannot be asserted in a hello.
    pub fn group(mut self, name: &str) -> Self {
        self.groups.insert(name.to_owned());
        self
    }

    /// Permit all payload fields for a schema in every namespace.
    pub fn allow_schema(self, schema: &str) -> Self {
        self.allow(EntryRule {
            schema: schema.to_owned(),
            ..EntryRule::default()
        })
    }

    /// Permit all entries of a family and the exact definitions they use.
    /// This grants full transitive reads. Use only for trusted hosts whose
    /// policy includes dependencies, never to widen a scoped reader's grant.
    pub fn allow_graph(mut self, schema: &str) -> Self {
        self.graphs.insert(schema.to_owned());
        self
    }

    /// IDs reached from this grant's whole-graph rules, before projection.
    /// Use for compatibility comparisons of already authorized manifests.
    pub fn graph_entries(&self, manifest: &ReleaseManifest) -> HashSet<ContentId> {
        if self.graphs.is_empty() {
            return HashSet::new();
        }
        let mut pending: Vec<_> = manifest
            .content
            .values()
            .filter(|row| self.graphs.contains(&row.schema))
            .map(|row| row.id)
            .collect();
        let mut seen = HashSet::new();
        while let Some(id) = pending.pop() {
            if seen.insert(id)
                && let Some(row) = manifest.content.get(&id)
            {
                pending.extend(row.dependencies.iter().map(|edge| edge.id));
            }
        }
        seen
    }

    /// Add one rule. Matching fields from multiple rules are unioned.
    pub fn allow(mut self, rule: EntryRule) -> Self {
        self.entries.push(rule);
        self
    }

    /// Permit discovery and retrieval of one named build output.
    pub fn allow_artifact(mut self, name: &str) -> Self {
        self.artifacts.insert(name.to_owned());
        self
    }

    /// Permit discovery and retrieval of the allocation manifest.
    pub fn allow_allocation(mut self) -> Self {
        self.allocation = true;
        self
    }

    /// Terminate subscriptions including any currently waiting for a commit.
    pub fn revoke(&self) {
        self.revoked.send_replace(true);
    }

    pub(crate) fn check(&self) -> Result<()> {
        if *self.revoked.borrow() {
            Err(denied())
        } else {
            Ok(())
        }
    }

    /// Construct a first connection using all permitted capabilities.
    pub fn hello(&self) -> Hello {
        Hello {
            version: VERSION,
            consumer: self.consumer.clone(),
            kind: self.kind,
            environment: self.environment.clone(),
            capabilities: self.capabilities.clone(),
            cursor: None,
        }
    }

    /// Provision this fingerprint with the offline policy. Changing any scope,
    /// network or negotiated capability invalidates old cursors and caches.
    pub fn projection(&self, network: NetworkId, hello: &Hello) -> Result<BlobId> {
        self.check()?;
        if hello.version != VERSION {
            return Err(invalid("unsupported Kraken protocol version"));
        }
        if hello.consumer != self.consumer
            || self.consumer.is_empty()
            || hello.kind != self.kind
            || hello.environment != self.environment
            || !hello.capabilities.is_subset(&self.capabilities)
        {
            return Err(denied());
        }
        Ok(BlobId::digest(
            &serde_json::to_vec(&(VERSION, network, self, &hello.capabilities))
                .map_err(atoll_store::Error::from)?,
        ))
    }

    /// Project one exact published release of this grant's environment, for
    /// a host that provisions a consumer's cache before the consumer starts.
    /// The result is sealed like a hub snapshot at the release's generation,
    /// so [crate::client::Client::receive] verifies and stages it unchanged.
    pub fn pinned<S: Storage>(
        &self,
        cms: &Kraken<S>,
        hello: &Hello,
        release: atoll_types::ReleaseId,
    ) -> Result<Snapshot> {
        let projection = self.projection(cms.network, hello)?;
        let manifest = cms.release(release)?;
        if manifest.environment != self.environment {
            return Err(denied());
        }
        let mut snapshot = Snapshot {
            cursor: super::Cursor {
                generation: manifest.generation,
                projection,
                digest: BlobId::digest(&[]),
            },
            release: Some(release),
            published_at: cms.release_audit(release)?.at,
            entries: Default::default(),
            artifacts: Default::default(),
            compatibility: Default::default(),
        };
        self.project(cms, hello, &manifest, None, &mut snapshot)?;
        snapshot.seal()?;
        Ok(snapshot)
    }

    pub(super) fn matching<'a>(
        &'a self,
        row: &'a RevisionMetadata,
        hello: &'a Hello,
    ) -> impl Iterator<Item = &'a EntryRule> {
        self.entries.iter().filter(|rule| {
            rule.schema == row.schema
                && rule
                    .namespace
                    .as_deref()
                    .is_none_or(|ns| ns == row.key.namespace())
                && rule.requires.is_subset(&hello.capabilities)
        })
    }

    pub(crate) fn project<S: Storage>(
        &self,
        cms: &Kraken<S>,
        hello: &Hello,
        manifest: &ReleaseManifest,
        previous: Option<&Snapshot>,
        snapshot: &mut Snapshot,
    ) -> Result<()> {
        snapshot.artifacts = manifest
            .artifacts
            .iter()
            .filter(|(name, _)| self.artifacts.contains(*name))
            .map(|(name, id)| (name.clone(), *id))
            .collect();
        snapshot.compatibility = manifest.compatibility.clone();
        if !self.allocation {
            snapshot.compatibility.allocation = None;
        }
        let mut partial = Vec::new();
        let graph = self.graph_entries(manifest);
        for row in manifest.content.values() {
            let mut matching = self.matching(row, hello).peekable();
            let whole = graph.contains(&row.id);
            if !whole && matching.peek().is_none() {
                continue;
            }
            // Reachability can change while a dependency's revision stays
            // fixed. Never reuse yesterday's full row for a partial grant.
            if self.graphs.is_empty()
                && let Some(old) = previous.and_then(|s| s.entries.get(&row.id))
                && old.revision == row.revision
            {
                if old.digest != row.digest {
                    partial.push(row.id);
                }
                snapshot.entries.insert(row.id, old.clone());
                continue;
            }
            let payload = cms.payload(row.digest)?;
            let mut projected = row.clone().attach(payload);
            if !whole && !self.matching(row, hello).any(|rule| rule.fields.is_empty()) {
                let mut filtered = Value::Object(Default::default());
                for path in matching.flat_map(|r| &r.fields) {
                    copy_path(&projected.payload, &mut filtered, path);
                }
                if filtered.as_object().is_none_or(|o| o.is_empty()) {
                    continue;
                }
                projected
                    .dependencies
                    .retain(|d| filtered.pointer(&d.path).is_some());
                projected.digest =
                    BlobId::digest(&canonical_json(&filtered).map_err(atoll_store::Error::from)?);
                if projected.digest != row.digest {
                    partial.push(row.id);
                }
                projected.payload = filtered;
            }
            snapshot.entries.insert(row.id, projected);
        }
        prune_dangling(&mut snapshot.entries, partial);
        Ok(())
    }
}

fn copy_path(source: &Value, target: &mut Value, path: &str) {
    if !path.starts_with('/') || source.pointer(path).is_none() {
        return;
    }
    let mut source = source;
    let mut target = target;
    let mut parts = path[1..].split('/').peekable();
    while let Some(part) = parts.next() {
        let name = part.replace("~1", "/").replace("~0", "~");
        let Some(child) = source.as_object().and_then(|object| object.get(&name)) else {
            return;
        };
        source = child;
        if parts.peek().is_none() {
            target[name] = child.clone();
            return;
        }
        if !source.is_object() {
            return;
        }
        if target.get(&name).is_none() {
            target[&name] = Value::Object(Default::default());
        }
        target = &mut target[&name];
    }
}

// A visible reference to an inaccessible definition would leak its identity
// and produce an unusable release. Remove the entire reverse dependency closure.
fn prune_dangling(entries: &mut BTreeMap<ContentId, ContentRevision>, mut partial: Vec<ContentId>) {
    let mut parents: HashMap<_, Vec<_>> = HashMap::new();
    let mut remove = Vec::new();
    for row in entries.values() {
        for edge in &row.dependencies {
            if entries.contains_key(&edge.id) {
                parents.entry(edge.id).or_default().push(row.id);
            } else {
                remove.push(row.id);
            }
        }
    }
    // Dropping even an optional field can change a game rule or a grant
    // without changing its revision. Keep authorized partial presentations
    // visible on their own, but withhold gameplay that would consume them.
    let mut seen = HashSet::new();
    while let Some(id) = partial.pop() {
        if !seen.insert(id) {
            continue;
        }
        let row = &entries[&id];
        if crate::builtin::validation::supported(&row.schema, row.schema_version) {
            remove.push(id);
        } else if let Some(more) = parents.get(&id) {
            partial.extend(more);
        }
    }
    while let Some(id) = remove.pop() {
        if entries.remove(&id).is_some()
            && let Some(more) = parents.remove(&id)
        {
            remove.extend(more);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Compatibility,
        builtin::{GAME, Game, MAP},
        distribution::Cursor,
    };
    use atoll_store::Store;
    use atoll_types::{ReleaseId, Timestamp};

    #[test]
    fn omit_incomplete_gameplay_even_when_the_defaults_would_validate()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        let doc = include_str!("../../../../docs/development/kraken-games.md");
        let example = |n| {
            serde_json::from_str::<Value>(
                doc.split("```json\n")
                    .nth(n)
                    .unwrap()
                    .split("```")
                    .next()
                    .unwrap(),
            )
        };
        let game = example(1)?;
        let map = example(3)?;
        let definition: Game = serde_json::from_value(game.clone())?;
        let game_id = ContentId::generate();
        let map_id = definition.map.id;
        let temp = tempfile::tempdir()?;
        let store = Store::open(temp.path())?;
        let network = NetworkId::generate();
        let cms = Kraken::new(store.clone(), network);
        let mut content = BTreeMap::new();
        for (id, schema, payload, dependencies) in [
            (game_id, GAME, &game, definition.validate()?),
            (map_id, MAP, &map, vec![]),
        ] {
            content.insert(
                id,
                RevisionMetadata {
                    id,
                    schema: schema.into(),
                    schema_version: 1,
                    revision: 1,
                    parent: None,
                    key: format!("arena:{schema}").parse()?,
                    payload: (),
                    dependencies,
                    tombstone: false,
                    digest: store.blobs().put(&canonical_json(payload)?)?,
                },
            );
        }
        let manifest = ReleaseManifest {
            release: ReleaseId::generate(),
            environment: "dev".into(),
            generation: 1,
            parent: None,
            content,
            artifacts: BTreeMap::new(),
            bound: false,
            compatibility: Compatibility::default(),
            digest: BlobId::digest(&[]),
        };
        let project = |game_fields: BTreeSet<String>, map_fields: BTreeSet<String>| -> Result<_> {
            let grant = Grant::new("arena", ConsumerKind::Server, "dev")
                .allow(EntryRule {
                    schema: GAME.into(),
                    fields: game_fields,
                    ..EntryRule::default()
                })
                .allow(EntryRule {
                    schema: MAP.into(),
                    fields: map_fields,
                    ..EntryRule::default()
                });
            let hello = grant.hello();
            let mut snapshot = Snapshot {
                cursor: Cursor {
                    generation: 1,
                    projection: grant.projection(network, &hello)?,
                    digest: BlobId::digest(&[]),
                },
                release: Some(manifest.release),
                published_at: Timestamp::now(),
                entries: BTreeMap::new(),
                artifacts: BTreeMap::new(),
                compatibility: Compatibility::default(),
            };
            grant.project(&cms, &hello, &manifest, None, &mut snapshot)?;
            Ok(snapshot.entries)
        };
        let fields = |payload: &Value| {
            payload
                .as_object()
                .unwrap()
                .keys()
                .map(|k| format!("/{k}"))
                .collect::<BTreeSet<_>>()
        };
        let mut permitted = fields(&game);
        assert_eq!(project(permitted.clone(), fields(&map))?.len(), 2);
        // Hiding only the timer override would silently replace 90 with 120.
        assert!(permitted.remove("/settings"));
        let mut fallback = definition.clone();
        fallback.settings.clear();
        assert_ne!(definition.typed_settings()?, fallback.typed_settings()?);
        let visible = project(permitted, fields(&map))?;
        assert!(!visible.contains_key(&game_id));
        assert!(visible.contains_key(&map_id));
        let mut permitted = fields(&map);
        assert!(permitted.remove("/regions"));
        assert!(project(fields(&game), permitted.clone())?.is_empty());

        // A map read in full as a dependency is no longer available once
        // the game is removed, even though its own revision did not change.
        let grant = Grant::new("arena", ConsumerKind::Server, "dev")
            .allow_graph(GAME)
            .allow(EntryRule {
                schema: MAP.into(),
                fields: permitted,
                ..EntryRule::default()
            });
        let hello = grant.hello();
        let mut old = Snapshot {
            cursor: Cursor {
                generation: 1,
                projection: grant.projection(network, &hello)?,
                digest: BlobId::digest(&[]),
            },
            release: Some(manifest.release),
            published_at: Timestamp::now(),
            entries: BTreeMap::new(),
            artifacts: BTreeMap::new(),
            compatibility: Compatibility::default(),
        };
        let mut new = old.clone();
        grant.project(&cms, &hello, &manifest, None, &mut old)?;
        assert_eq!(old.entries[&map_id].payload, map);
        let mut next = manifest;
        next.content.remove(&game_id);
        grant.project(&cms, &hello, &next, Some(&old), &mut new)?;
        assert!(new.entries.is_empty());
        Ok(())
    }
}
