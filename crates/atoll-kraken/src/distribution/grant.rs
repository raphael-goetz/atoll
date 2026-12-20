use std::collections::{BTreeMap, BTreeSet, HashMap};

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

    fn matching<'a>(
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
        for row in manifest.content.values() {
            if let Some(old) = previous.and_then(|s| s.entries.get(&row.id))
                && old.revision == row.revision
            {
                snapshot.entries.insert(row.id, old.clone());
                continue;
            }
            let mut matching = self.matching(row, hello).peekable();
            if matching.peek().is_none() {
                continue;
            }
            let payload = cms.payload(row.digest)?;
            let mut projected = row.clone().attach(payload);
            if !self.matching(row, hello).any(|rule| rule.fields.is_empty()) {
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
                projected.payload = filtered;
            }
            snapshot.entries.insert(row.id, projected);
        }
        prune_dangling(&mut snapshot.entries);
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
fn prune_dangling(entries: &mut BTreeMap<ContentId, ContentRevision>) {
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
    while let Some(id) = remove.pop() {
        if entries.remove(&id).is_some()
            && let Some(more) = parents.remove(&id)
        {
            remove.extend(more);
        }
    }
}
