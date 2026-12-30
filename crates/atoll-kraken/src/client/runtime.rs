//! Build the transition on a worker. Activation only advances fences and
//! switches references. A View owns everything needed by a running match.

use std::{
    any::Any,
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    sync::Arc,
};

use atoll_store::BlobId;
use atoll_types::{ContentId, ReleaseId};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{
    Compatibility, ContentRevision, Result, RevisionRef,
    distribution::{Cursor, Snapshot},
    release::conflict,
    schema::{field_error, invalid, valid_id},
};

/// Local policy for a schema version. The publisher cannot lower this fence.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Boundary {
    /// Apply at the next simulation tick or proxy policy swap.
    Live,
    /// Existing matches retain their pinned view.
    NextMatch,
    /// Requires successful application of every required pack.
    PackReady,
    /// For changes such as listener, storage, registry or feature replacement.
    Restart,
}

type Compiled = Arc<dyn Any + Send + Sync>;
type Decode = dyn Fn(&ContentRevision) -> Result<Compiled> + Send + Sync;

struct Definition {
    boundary: Boundary,
    decode: Option<Box<Decode>>,
    outputs: BTreeSet<String>,
}

/// Local schema allowlist and compiler for one consumer. The default profile
/// accepts Kraken's JSON build and no schema versions until registered.
pub struct Compiler {
    target: String,
    compiler: String,
    definitions: HashMap<String, HashMap<u32, Arc<Definition>>>,
    projected: Option<Arc<Definition>>,
    required_types: BTreeSet<String>,
    required: BTreeMap<ContentId, String>,
    packs: BTreeMap<Uuid, String>,
    any_build: bool,
    external_packs: bool,
    pub(crate) gameplay_schemas: BTreeMap<String, crate::Schema>,
}

impl Default for Compiler {
    fn default() -> Self {
        let defaults = Compatibility::default();
        Self::new(defaults.target, defaults.compiler)
    }
}

impl Compiler {
    pub(crate) fn registered(&self, schema: &str, version: u32) -> bool {
        self.definitions
            .get(schema)
            .is_some_and(|versions| versions.contains_key(&version))
    }

    /// Require the exact target profile and compiler version.
    pub fn new(target: impl Into<String>, compiler: impl Into<String>) -> Self {
        Self {
            target: target.into(),
            compiler: compiler.into(),
            definitions: HashMap::new(),
            projected: None,
            required_types: BTreeSet::new(),
            required: BTreeMap::new(),
            packs: BTreeMap::new(),
            any_build: false,
            external_packs: false,
            gameplay_schemas: BTreeMap::new(),
        }
    }

    /// Accept releases of every target, compiler and capability profile. Only
    /// for a consumer that reads authored definitions and no build output,
    /// such as a proxy. Its view of the content does not depend on the build.
    #[must_use]
    pub fn any_build(mut self) -> Self {
        self.any_build = true;
        self
    }

    /// Decode this version into a typed immutable runtime value.
    pub fn register<T: DeserializeOwned + Send + Sync + 'static>(
        &mut self,
        schema: &str,
        version: u32,
        boundary: Boundary,
    ) -> Result<()> {
        self.register_with::<T, T>(schema, version, boundary, Ok)
    }

    /// Decode T, validate domain limits and compile U on a worker. For example,
    /// a proxy can compile ordered rules, or a filter can enforce pattern and
    /// comparison budgets here. Use a deterministic compiler because unchanged
    /// revisions are reused. Supply only redacted diagnostics on failure.
    pub fn register_with<T, U>(
        &mut self,
        schema: &str,
        version: u32,
        boundary: Boundary,
        compile: impl Fn(T) -> Result<U> + Send + Sync + 'static,
    ) -> Result<()>
    where
        T: DeserializeOwned,
        U: Send + Sync + 'static,
    {
        if !valid_id(schema) || version == 0 {
            return Err(invalid("provide a schema ID and a positive version"));
        }
        let versions = self.definitions.entry(schema.into()).or_default();
        if versions.contains_key(&version) {
            return Err(conflict("schema version already registered"));
        }
        let decode = move |row: &ContentRevision| -> Result<Compiled> {
            let input = T::deserialize(&row.payload)
                .map_err(|_| field_error(row.id, "/payload", "invalid runtime payload"))?;
            Ok(Arc::new(compile(input)?))
        };
        versions.insert(
            version,
            Arc::new(Definition {
                boundary,
                decode: Some(Box::new(decode)),
                outputs: BTreeSet::new(),
            }),
        );
        Ok(())
    }

    /// Withhold readiness if an essential definition such as the proxy's
    /// routing policy is absent or has a different schema. This check also
    /// applies to every candidate considered during offline recovery.
    pub fn require_entry(&mut self, id: ContentId, schema: &str) -> Result<()> {
        if !valid_id(schema) || self.required.contains_key(&id) {
            return Err(invalid("provide a distinct required entry and schema"));
        }
        self.required.insert(id, schema.into());
        Ok(())
    }

    /// Require a released entry of this family, including on offline recovery.
    pub fn require_type(&mut self, schema: &str) -> Result<()> {
        if !valid_id(schema) {
            return Err(invalid("Name a required content type"));
        }
        self.required_types.insert(schema.to_owned());
        Ok(())
    }

    // Managed projections are authorized and schema-checked by Kraken.
    // A new version of a native family must still pass its own reader.
    pub(crate) fn accept_projected_types(&mut self) {
        self.projected = Some(Arc::new(Definition {
            boundary: Boundary::Live,
            decode: None,
            outputs: BTreeSet::new(),
        }));
    }

    /// Require a named output for this schema version, e.g. a game component
    /// or map. Even an output-only rebuild must respect the schema's boundary.
    /// Definitions sharing an output always switch as one dependent set.
    pub fn require_artifact(&mut self, schema: &str, version: u32, name: &str) -> Result<()> {
        let definition = self
            .definitions
            .get_mut(schema)
            .and_then(|versions| versions.get_mut(&version))
            .and_then(Arc::get_mut)
            .ok_or_else(|| invalid("configure outputs after registration and before staging"))?;
        if !valid_id(name) {
            return Err(invalid("provide an artifact name"));
        }
        definition.outputs.insert(name.into());
        Ok(())
    }

    /// Bind an artifact name to the UUID sent in resource pack offers. All
    /// declared packs are mandatory for a pack-dependent projection.
    pub fn require_pack(&mut self, name: &str, uuid: Uuid) -> Result<()> {
        if !valid_id(name)
            || self.packs.contains_key(&uuid)
            || self.packs.values().any(|n| n == name)
        {
            return Err(invalid("provide a distinct pack name and UUID"));
        }
        self.packs.insert(uuid, name.into());
        Ok(())
    }

    /// Accept visual definitions without a required pack. For a consumer
    /// whose sessions get their packs from another party, which also checks
    /// their application: a game server behind the proxy reads items, blocks,
    /// fonts and HUDs but never offers a pack itself.
    pub fn external_packs(&mut self) {
        self.external_packs = true;
    }

    /// Schema families this consumer can compile. Derive its grant from
    /// these, so that the grant never permits what the consumer rejects.
    pub fn schemas(&self) -> impl Iterator<Item = &str> {
        self.definitions.keys().map(String::as_str)
    }

    /// Whether this consumer accepts the complete projection, without
    /// staging it. The host that hands out a projection asks this first.
    pub fn check(&self, snapshot: &Snapshot, capabilities: &BTreeSet<String>) -> Result<()> {
        self.prepare(snapshot, capabilities, HashMap::new(), None)
            .map(drop)
    }

    fn compile(
        &self,
        row: &ContentRevision,
        outputs: &BTreeMap<String, BlobId>,
        slot: &Slot,
    ) -> Result<Arc<Entry>> {
        let reader = match self.definitions.get(&row.schema) {
            Some(versions) => versions.get(&row.schema_version),
            None if valid_id(&row.schema) && row.schema_version > 0 => self.projected.as_ref(),
            None => None,
        };
        let Some(definition) = reader else {
            let mut error = field_error(row.id, "/schema_version", "unsupported runtime schema");
            error.details["schema"] = json!(row.schema);
            error.details["version"] = json!(row.schema_version);
            return Err(error);
        };
        let mut rebuilt = false;
        for name in &definition.outputs {
            let digest = outputs.get(name).ok_or_else(|| {
                field_error(row.id, "/artifacts", "missing required runtime artifact")
            })?;
            rebuilt |= slot.before_assets.as_ref().and_then(|a| a.names.get(name)) != Some(digest);
        }
        if !rebuilt
            && let Some(old) = &slot.before
            && old.row.reference() == row.reference()
            && old.row.digest == row.digest
            && old.row.schema == row.schema
            && old.row.schema_version == row.schema_version
            && old.row.key == row.key
            && Arc::ptr_eq(&old.definition, definition)
            && row.dependencies == old.row.dependencies
        {
            return Ok(old.clone());
        }
        let value = definition
            .decode
            .as_ref()
            .map(|decode| decode(row))
            .transpose()
            .map_err(|mut error| {
                if error.details == Value::Null {
                    error.details = json!({"id": row.id, "path": "/payload"});
                } else if error.details.is_object() && error.details["id"].is_null() {
                    error.details["id"] = json!(row.id);
                }
                error
            })?;
        Ok(Arc::new(Entry {
            row: row.clone(),
            value,
            definition: definition.clone(),
        }))
    }

    // Only the SDK may construct a transition, after verifying the projected
    // snapshot and downloaded bytes. Never keep a chain of previous plans.
    pub(super) fn prepare(
        &self,
        snapshot: &Snapshot,
        capabilities: &BTreeSet<String>,
        artifacts: HashMap<BlobId, Arc<[u8]>>,
        previous: Option<&View>,
    ) -> Result<Prepared> {
        let profile = &snapshot.compatibility;
        if !self.any_build
            && (profile.target != self.target
                || profile.compiler != self.compiler
                || !profile.required_capabilities.is_subset(capabilities))
        {
            return Err(invalid(
                "incompatible runtime target, compiler or capability",
            ));
        }
        if !self.required_types.is_empty() {
            let present = snapshot
                .entries
                .values()
                .map(|r| r.schema.as_str())
                .collect::<HashSet<_>>();
            if let Some(schema) = self
                .required_types
                .iter()
                .find(|schema| !present.contains(schema.as_str()))
            {
                let mut error = invalid("A required content type is missing");
                error.message = format!("The release has no entries of the required type {schema}");
                error.details = json!({"schema":schema});
                return Err(error);
            }
        }
        for (&id, schema) in &self.required {
            if snapshot
                .entries
                .get(&id)
                .is_none_or(|row| row.schema != *schema)
            {
                return Err(field_error(
                    id,
                    "/schema",
                    "missing required runtime definition",
                ));
            }
        }
        if !self.gameplay_schemas.is_empty() {
            // Validate consumer bindings against the local catalog, including
            // dependencies whose selected revision changed independently.
            crate::builtin::validation::check_graph(&snapshot.entries, |row| {
                if let Some(schema) = self.gameplay_schemas.get(&row.schema)
                    // Every earlier version of these families has the same fields.
                    && row.schema_version <= schema.version
                {
                    // The spelling of game reference targets depends on the
                    // version pinned by this release, even during offline recovery.
                    let mut legacy;
                    let schema = if row.schema == crate::builtin::GAME && row.schema_version == 1 {
                        legacy = schema.clone();
                        legacy.version = row.schema_version;
                        &legacy
                    } else {
                        schema
                    };
                    if schema.validate(row.id, &row.payload)? == row.dependencies {
                        return Ok(row.payload.clone());
                    }
                    return Err(field_error(
                        row.id,
                        "/schema",
                        "incomplete gameplay projection",
                    ));
                }
                Ok(row.payload.clone())
            })?;
        }
        let mut slots = HashMap::<ContentId, Slot>::with_capacity(snapshot.entries.len());
        if let Some(view) = previous {
            for (&id, slot) in view.slots.iter() {
                if let Some(entry) = slot.at(view.reached) {
                    let old = slots.entry(id).or_default();
                    old.before = Some(entry.clone());
                    old.before_assets = view.source(id).cloned();
                }
            }
        }
        for (&id, row) in &snapshot.entries {
            let slot = slots.entry(id).or_default();
            let entry = self.compile(row, &snapshot.artifacts, slot)?;
            if let Some(pin) = entry.game_pack() {
                let expected = pin
                    .to_string()
                    .parse::<BlobId>()
                    .map_err(|_| field_error(id, "/pack", "invalid game pack digest"))?;
                let required = self
                    .packs
                    .values()
                    .filter_map(|name| snapshot.artifacts.get(name))
                    .any(|digest| *digest == expected);
                let external = self.external_packs
                    && snapshot
                        .artifacts
                        .values()
                        .any(|digest| *digest == expected);
                if !required && !external {
                    return Err(field_error(
                        id,
                        "/pack",
                        "the pinned game pack must be in the required release packs",
                    ));
                }
            }
            slot.after = Some(entry);
        }
        let has_visuals = slots.values().any(|s| {
            s.after
                .as_ref()
                .is_some_and(|e| e.definition.boundary == Boundary::PackReady)
        });
        if has_visuals && self.packs.is_empty() && !self.external_packs {
            return Err(invalid("declare the required packs for visual content"));
        }
        let mut packs = BTreeMap::new();
        if has_visuals
            || self
                .packs
                .values()
                .any(|name| snapshot.artifacts.contains_key(name))
        {
            for (&uuid, name) in &self.packs {
                let digest = snapshot
                    .artifacts
                    .get(name)
                    .ok_or_else(|| invalid("missing required pack"))?;
                packs.insert(uuid, *digest);
            }
        }
        let before = previous.and_then(|view| view.assets.clone());
        let packs_changed =
            !packs.is_empty() && before.as_ref().is_none_or(|old| old.packs != packs);
        let (required, asset_gate) = group(&mut slots, packs_changed, !packs.is_empty());
        Ok(Prepared {
            base: previous.map(View::state),
            slots: Arc::new(slots),
            required,
            asset_gate,
            reached: Gates::default(),
            capabilities: if self.any_build {
                BTreeSet::new()
            } else {
                profile.required_capabilities.clone()
            },
            before,
            after: Arc::new(Assets {
                cursor: snapshot.cursor,
                release: snapshot.release,
                names: snapshot.artifacts.clone(),
                packs,
                artifacts,
            }),
        })
    }
}

struct Entry {
    row: ContentRevision,
    value: Option<Compiled>,
    definition: Arc<Definition>,
}

impl Entry {
    fn get<T: Send + Sync + 'static>(&self) -> Option<&T> {
        match &self.value {
            Some(value) => value.downcast_ref(),
            None => (&self.row.payload as &dyn Any).downcast_ref(),
        }
    }

    fn game_pack(&self) -> Option<&atoll_content::AssetHash> {
        self.get::<crate::builtin::Game>()?.pack.as_ref()
    }
}

#[derive(Default)]
struct Slot {
    before: Option<Arc<Entry>>,
    before_assets: Option<Arc<Assets>>,
    after: Option<Arc<Entry>>,
    fence: Gates,
}

impl Slot {
    fn at(&self, reached: Gates) -> Option<&Arc<Entry>> {
        if reached.covers(self.fence) {
            self.after.as_ref()
        } else {
            self.before.as_ref()
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
enum Timing {
    #[default]
    Live,
    NextMatch,
    Restart,
}

// A next-match or restart boundary reached *before* all packs were applied
// cannot unlock a combined set when the outstanding pack finally arrives.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct Gates {
    time: Timing,
    packed: Option<Timing>,
}

impl Gates {
    fn covers(self, required: Self) -> bool {
        self.time >= required.time && self.packed >= required.packed
    }

    fn advance(&mut self, timing: Timing) {
        self.time = self.time.max(timing);
        self.packed = self.packed.map(|t| t.max(timing));
    }
}

// Use the union of old and new edges. An edit that severs a dependency or
// removes an entry must not expose the new value to the old dependent.
fn group(
    slots: &mut HashMap<ContentId, Slot>,
    packs_changed: bool,
    has_packs: bool,
) -> (Gates, Gates) {
    let mut edges = HashMap::<ContentId, Vec<ContentId>>::new();
    let mut owners = HashMap::new();
    for (&id, slot) in slots.iter() {
        for entry in slot.before.iter().chain(&slot.after) {
            for name in &entry.definition.outputs {
                if let Some(other) = owners.insert(name, id)
                    && other != id
                {
                    edges.entry(id).or_default().push(other);
                    edges.entry(other).or_default().push(id);
                }
            }
            for edge in &entry.row.dependencies {
                let target = edge.id;
                edges.entry(id).or_default().push(target);
                edges.entry(target).or_default().push(id);
            }
        }
    }
    let mut required = Gates {
        packed: packs_changed.then_some(Timing::Live),
        ..Gates::default()
    };
    let mut visited = HashSet::with_capacity(slots.len());
    let mut visuals = Vec::new();
    let mut asset_gate = required;
    let mut component = Vec::new();
    for root in slots.keys().copied().collect::<Vec<_>>() {
        if !visited.insert(root) {
            continue;
        }
        component.clear();
        component.push(root);
        let mut time = Timing::Live;
        let mut visual = false;
        let mut changed = false;
        let mut i = 0;
        while i < component.len() {
            let id = component[i];
            i += 1;
            let slot = &slots[&id];
            changed |= !matches!((&slot.before, &slot.after), (Some(old), Some(new)) if Arc::ptr_eq(old, new));
            for entry in slot.before.iter().chain(&slot.after) {
                // A game can require a pack without referencing a visual
                // definition. It still needs application before the next match.
                visual |= entry.game_pack().is_some();
                match entry.definition.boundary {
                    Boundary::Live => (),
                    Boundary::NextMatch => time = time.max(Timing::NextMatch),
                    Boundary::PackReady => visual = true,
                    Boundary::Restart => time = Timing::Restart,
                }
            }
            if let Some(neighbors) = edges.get(&id) {
                component.extend(neighbors.iter().copied().filter(|id| visited.insert(*id)));
            }
        }
        if changed || visual && packs_changed {
            required.time = required.time.max(time);
            if visual {
                visuals.extend_from_slice(&component);
                asset_gate.time = asset_gate.time.max(time);
                asset_gate.packed = has_packs.then_some(asset_gate.time);
                required.packed = asset_gate.packed;
                continue;
            }
            for id in &component {
                if let Some(slot) = slots.get_mut(id) {
                    slot.fence.time = time;
                }
            }
        }
    }
    // A single pack bundle serves every visual component. Keep the old bytes
    // until the final dependent switches, including removal of the last pack.
    for id in visuals {
        if let Some(slot) = slots.get_mut(&id) {
            slot.fence = asset_gate;
        }
    }
    (required, asset_gate)
}

struct Assets {
    cursor: Cursor,
    release: Option<ReleaseId>,
    names: BTreeMap<String, BlobId>,
    packs: BTreeMap<Uuid, BlobId>,
    artifacts: HashMap<BlobId, Arc<[u8]>>,
}

impl Assets {
    fn artifact(&self, name: &str) -> Option<&[u8]> {
        self.artifacts.get(self.names.get(name)?).map(AsRef::as_ref)
    }

    fn offer(self: &Arc<Self>, session: Uuid) -> Option<PackReceipt> {
        if self.packs.is_empty() {
            return None;
        }
        Some(PackReceipt {
            release: self.release?,
            session,
            assets: self.clone(),
            applied: BTreeSet::new(),
        })
    }
}

/// One session's pack offer and verified successful application responses.
/// Feed only successful application events from the authenticated connection.
pub struct PackReceipt {
    release: ReleaseId,
    session: Uuid,
    assets: Arc<Assets>,
    applied: BTreeSet<Uuid>,
}

impl PackReceipt {
    /// Release bound to this offer.
    pub fn release(&self) -> ReleaseId {
        self.release
    }

    /// Every required UUID and its exact artifact digest.
    pub fn packs(&self) -> &BTreeMap<Uuid, BlobId> {
        &self.assets.packs
    }

    /// Read pinned bytes, including after a subsequent cache rotation.
    pub fn bytes(&self, uuid: Uuid) -> Option<&[u8]> {
        self.assets
            .artifacts
            .get(self.packs().get(&uuid)?)
            .map(AsRef::as_ref)
    }

    /// Record a successful application. Do not call for acceptance or download.
    pub fn applied(&mut self, session: Uuid, release: ReleaseId, pack: Uuid) -> Result<()> {
        if self.session != session || self.release != release || !self.packs().contains_key(&pack) {
            return Err(conflict(
                "pack response does not match the session and release",
            ));
        }
        self.applied.insert(pack);
        Ok(())
    }

    fn valid(&self, assets: &Arc<Assets>) -> bool {
        Arc::ptr_eq(&self.assets, assets) && self.applied.len() == self.packs().len()
    }
}

/// Cheap immutable tick snapshot and match pin. Retain the same clone for
/// reconnects and late spectators, even across promotions or cache rotation.
#[derive(Clone)]
pub struct View {
    slots: Arc<HashMap<ContentId, Slot>>,
    assets: Option<Arc<Assets>>,
    cursor: Cursor,
    target: Arc<Assets>,
    reached: Gates,
}

impl View {
    fn state(&self) -> (Cursor, Gates) {
        (self.target.cursor, self.reached)
    }

    fn entry(&self, id: ContentId) -> Option<&Entry> {
        self.slots.get(&id)?.at(self.reached).map(AsRef::as_ref)
    }

    fn source(&self, id: ContentId) -> Option<&Arc<Assets>> {
        let slot = self.slots.get(&id)?;
        if self.reached.covers(slot.fence) {
            slot.after.as_ref().map(|_| &self.target)
        } else {
            slot.before_assets.as_ref()
        }
    }

    /// Last completely activated cursor. Generation zero means no complete
    /// release yet. During a transition use [Self::revision] per entry.
    pub fn cursor(&self) -> Cursor {
        self.cursor
    }

    /// Read the effective compiled value without decoding, locking or I/O.
    /// Projected types without a native reader return a serde_json::Value.
    pub fn get<T: Send + Sync + 'static>(&self, id: ContentId) -> Option<&T> {
        self.entry(id)?.get()
    }

    /// Every effective definition of one compiled type, in unspecified order.
    pub fn iter<T: Send + Sync + 'static>(&self) -> impl Iterator<Item = (ContentId, &T)> {
        self.slots
            .iter()
            .filter_map(|(id, slot)| Some((*id, slot.at(self.reached)?.get::<T>()?)))
    }

    /// Effective revision of a single definition, including partial activation.
    pub fn revision(&self, id: ContentId) -> Option<RevisionRef> {
        Some(self.entry(id)?.row.reference())
    }

    /// The published value and every concrete reference, including those
    /// of native readers. No access to newer authoring heads.
    pub fn definition(&self, id: ContentId) -> Option<&ContentRevision> {
        Some(&self.entry(id)?.row)
    }

    /// Enumerate just the released entries of one family in this view.
    pub fn definitions<'a>(&'a self, family: &'a str) -> impl Iterator<Item = &'a ContentRevision> {
        self.slots.values().filter_map(move |slot| {
            let row = &slot.at(self.reached)?.row;
            (row.schema == family).then_some(row)
        })
    }

    /// Get an artifact from the effective pack bundle. For a game component
    /// or map tied to a particular definition use [Self::artifact_for].
    pub fn artifact(&self, name: &str) -> Option<&[u8]> {
        self.assets.as_ref()?.artifact(name)
    }

    /// Release of the effective artifact bundle. After an offline restore
    /// this is the release of every definition in the view.
    pub fn release(&self) -> Option<ReleaseId> {
        self.assets.as_ref()?.release
    }

    /// Exact release of this dependent set, even during partial activation.
    pub fn release_for(&self, id: ContentId) -> Option<ReleaseId> {
        self.source(id)?.release
    }

    /// Read bytes from the same release as the effective definition.
    pub fn artifact_for(&self, id: ContentId, name: &str) -> Option<&[u8]> {
        self.source(id)?.artifact(name)
    }

    /// The exact pack offer for a joining or returning session.
    pub fn offer(&self, session: Uuid) -> Option<PackReceipt> {
        self.assets.as_ref()?.offer(session)
    }

    /// Check before showing this view's visuals to a particular session.
    /// One player's application never authorizes another player's display.
    pub fn ready_for(&self, session: Uuid, receipt: &PackReceipt) -> bool {
        session == receipt.session && self.assets.as_ref().is_some_and(|a| receipt.valid(a))
    }
}

/// The result of one tick-boundary swap. Inspect the new [View] for the
/// effective settings and exact revision of each dependent set.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Activation {
    /// Generation being applied.
    pub generation: u64,
    /// Host tick on which the switch occurred.
    pub tick: u64,
    /// All dependent sets have switched to this generation.
    pub complete: bool,
    /// At least one dependent set still needs a restart.
    pub restart_required: bool,
}

pub(super) struct Prepared {
    base: Option<(Cursor, Gates)>,
    slots: Arc<HashMap<ContentId, Slot>>,
    required: Gates,
    asset_gate: Gates,
    reached: Gates,
    capabilities: BTreeSet<String>,
    before: Option<Arc<Assets>>,
    after: Arc<Assets>,
}

#[derive(Default)]
pub(super) struct Runtime {
    active: Option<View>,
    pending: Option<Prepared>,
}

impl Runtime {
    pub(super) fn view(&self) -> Option<View> {
        self.active.clone()
    }

    pub(super) fn offer(&self, session: Uuid) -> Option<PackReceipt> {
        self.pending.as_ref()?.after.offer(session)
    }

    pub(super) fn stage(&mut self, prepared: Prepared) -> Result<()> {
        if self.active.as_ref().map(View::state) != prepared.base {
            return Err(conflict("runtime view changed during compilation"));
        }
        self.pending = Some(prepared);
        Ok(())
    }

    // Boot constitutes a restart with no players. Future sessions must pass
    // the pinned view's readiness check before receiving any visuals.
    pub(super) fn restore(&mut self, prepared: Prepared) -> Result<()> {
        if self.active.is_some() || self.pending.is_some() || prepared.base.is_some() {
            return Err(conflict("offline restore requires an empty runtime"));
        }
        self.active = Some(View {
            cursor: prepared.after.cursor,
            target: prepared.after.clone(),
            reached: prepared.required,
            slots: prepared.slots,
            assets: Some(prepared.after),
        });
        Ok(())
    }

    pub(super) fn activate(
        &mut self,
        expected_generation: u64,
        tick: u64,
        boundary: Boundary,
        capabilities: &BTreeSet<String>,
    ) -> Result<Activation> {
        if boundary == Boundary::PackReady {
            return Err(invalid(
                "pack activation requires successful application receipts",
            ));
        }
        self.apply(expected_generation, tick, boundary, None, capabilities)
    }

    pub(super) fn activate_packs(
        &mut self,
        expected_generation: u64,
        tick: u64,
        receipt: &PackReceipt,
        capabilities: &BTreeSet<String>,
    ) -> Result<Activation> {
        self.apply(
            expected_generation,
            tick,
            Boundary::PackReady,
            Some(receipt),
            capabilities,
        )
    }

    fn apply(
        &mut self,
        generation: u64,
        tick: u64,
        boundary: Boundary,
        receipt: Option<&PackReceipt>,
        capabilities: &BTreeSet<String>,
    ) -> Result<Activation> {
        let plan = self
            .pending
            .as_mut()
            .ok_or_else(|| conflict("no staged release"))?;
        let cursor = plan.after.cursor;
        if cursor.generation != generation {
            return Err(conflict("staged generation changed before activation"));
        }
        if !plan.capabilities.is_subset(capabilities) {
            return Err(conflict(
                "required runtime capability lost before activation",
            ));
        }
        match boundary {
            Boundary::Live => (),
            Boundary::NextMatch => plan.reached.advance(Timing::NextMatch),
            Boundary::Restart => plan.reached.advance(Timing::Restart),
            Boundary::PackReady => {
                if !receipt.is_some_and(|r| r.valid(&plan.after)) {
                    return Err(conflict("missing or stale pack application"));
                }
                plan.reached.packed.get_or_insert(Timing::Live);
            }
        }
        let complete = plan.reached.covers(plan.required);
        let restart_required = plan.required.time == Timing::Restart
            && plan.reached.time < Timing::Restart
            || plan.required.packed == Some(Timing::Restart)
                && plan.reached.packed < Some(Timing::Restart);
        self.active = Some(View {
            slots: plan.slots.clone(),
            cursor: if complete {
                cursor
            } else {
                self.active.as_ref().map_or(
                    Cursor {
                        generation: 0,
                        ..cursor
                    },
                    View::cursor,
                )
            },
            target: plan.after.clone(),
            reached: plan.reached,
            assets: if plan.reached.covers(plan.asset_gate) {
                Some(plan.after.clone())
            } else {
                plan.before.clone()
            },
        });
        if complete {
            self.pending = None;
        }
        Ok(Activation {
            generation,
            tick,
            complete,
            restart_required,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Dependency, canonical_json};
    use atoll_types::Timestamp;
    use serde::Deserialize;

    const SESSION: Uuid = Uuid::from_u128(10);
    const OTHER: Uuid = Uuid::from_u128(11);
    const ART: Uuid = Uuid::from_u128(12);
    const SOUND: Uuid = Uuid::from_u128(13);

    #[derive(Deserialize)]
    struct Payload {
        number: u64,
    }

    #[test]
    fn a_server_view_keeps_visuals_that_the_proxy_delivers() -> Result<()> {
        let caps = BTreeSet::new();
        let id = ContentId::generate();
        let rows = [row(id, "model", 1, None)];
        let mut compiler = Compiler::default();
        compiler.register::<Value>("model", 1, Boundary::PackReady)?;
        let snapshot = |rows: &[ContentRevision]| Snapshot {
            cursor: Cursor {
                generation: 1,
                projection: BlobId::digest(b"server"),
                digest: BlobId::digest(&[]),
            },
            release: Some(ReleaseId::generate()),
            published_at: Timestamp::now(),
            compatibility: Compatibility::default(),
            entries: rows.iter().map(|r| (r.id, r.clone())).collect(),
            artifacts: BTreeMap::new(),
        };
        let prepare = |c: &Compiler| c.prepare(&snapshot(&rows), &caps, HashMap::new(), None);
        assert!(prepare(&compiler).is_err());
        compiler.external_packs();
        let mut runtime = Runtime::default();
        runtime.restore(prepare(&compiler)?)?;
        let view = runtime.view().unwrap();
        assert!(view.get::<Value>(id).is_some());
        assert!(view.offer(SESSION).is_none());
        Ok(())
    }

    fn compiler() -> Result<Compiler> {
        let mut compiler = Compiler::default();
        for (schema, boundary) in [
            ("message", Boundary::Live),
            ("score", Boundary::NextMatch),
            ("model", Boundary::PackReady),
            ("world", Boundary::Restart),
        ] {
            compiler.register_with::<Payload, u64>(schema, 1, boundary, |value| {
                if value.number > 100 {
                    return Err(invalid("rule exceeds runtime budget"));
                }
                Ok(value.number)
            })?;
        }
        compiler.require_pack("art", ART)?;
        compiler.require_pack("sounds", SOUND)?;
        compiler.require_artifact("score", 1, "game")?;
        Ok(compiler)
    }

    fn row(
        id: ContentId,
        schema: &str,
        revision: u64,
        link: Option<(ContentId, &str)>,
    ) -> ContentRevision {
        let payload = json!({"number": revision, "child": link.map(|(id, _)| id)});
        ContentRevision {
            id,
            key: format!("game:{schema}").parse().unwrap(),
            revision,
            parent: (revision > 1).then_some(revision - 1),
            schema: schema.to_owned(),
            schema_version: 1,
            digest: BlobId::digest(&canonical_json(&payload).unwrap()),
            payload,
            dependencies: link
                .into_iter()
                .map(|(id, schema)| Dependency {
                    id,
                    path: "/child".into(),
                    schema: schema.into(),
                })
                .collect(),
            tombstone: false,
        }
    }

    fn caps() -> BTreeSet<String> {
        BTreeSet::from(["rules".into()])
    }

    fn plan(
        compiler: &Compiler,
        runtime: &Runtime,
        generation: u64,
        rows: &[ContentRevision],
    ) -> Result<Prepared> {
        let mut snapshot = Snapshot {
            cursor: Cursor {
                generation,
                projection: BlobId::digest(b"game"),
                digest: BlobId::digest(&[]),
            },
            release: Some(ReleaseId::generate()),
            published_at: Timestamp::now(),
            compatibility: Compatibility {
                required_capabilities: caps(),
                ..Compatibility::default()
            },
            entries: rows.iter().cloned().map(|row| (row.id, row)).collect(),
            artifacts: BTreeMap::new(),
        };
        let mut bytes = HashMap::new();
        let mut outputs = Vec::new();
        if rows
            .iter()
            .any(|r| matches!(r.schema.as_str(), "model" | crate::builtin::GAME))
        {
            outputs.extend(["art", "sounds"]);
        }
        if rows.iter().any(|r| r.schema == "score") {
            outputs.push("game");
        }
        for name in outputs {
            let payload = format!("{name}-{generation}").into_bytes();
            let digest = BlobId::digest(&payload);
            bytes.insert(digest, Arc::from(payload));
            snapshot.artifacts.insert(name.into(), digest);
        }
        snapshot.seal()?;
        snapshot.verify()?;
        compiler.prepare(&snapshot, &caps(), bytes, runtime.view().as_ref())
    }

    #[test]
    fn a_game_pack_requires_the_exact_offer_before_the_next_match() -> Result<()> {
        use crate::builtin::{BindingCatalog, GAME, Game, MAP};

        let doc = include_str!("../../../../docs/development/kraken-games.md");
        let example = |n| {
            let source = doc
                .split("```json\n")
                .nth(n)
                .unwrap()
                .split("```")
                .next()
                .unwrap();
            serde_json::from_str::<Value>(source).unwrap()
        };
        let game_id = ContentId::generate();
        let map_id = ContentId::generate();
        let rows = |pack: BlobId| {
            let mut game = row(game_id, GAME, 1, Some((map_id, MAP)));
            game.payload = example(1);
            game.payload["map"]["id"] = json!(map_id);
            game.payload["pack"] = json!(pack);
            game.dependencies[0].path = "/map/id".into();
            game.digest = BlobId::digest(&canonical_json(&game.payload).unwrap());
            let mut map = row(map_id, MAP, 1, None);
            map.payload = example(3);
            map.payload["pack"] = json!(pack);
            map.digest = BlobId::digest(&canonical_json(&map.payload).unwrap());
            [game, map]
        };
        let mut compiler = Compiler::default();
        compiler.register_builtins(&BindingCatalog::default())?;
        let mut runtime = Runtime::default();
        let packed = rows(BlobId::digest(b"art-1"));
        let error = plan(&compiler, &runtime, 1, &packed).err().unwrap();
        assert_eq!(error.details["path"], "/pack");
        compiler.require_pack("art", ART)?;
        // The sound artifact is in the snapshot but is not a required pack.
        let wrong = rows(BlobId::digest(b"sounds-1"));
        let error = plan(&compiler, &runtime, 1, &wrong).err().unwrap();
        assert_eq!(error.details["path"], "/pack");
        runtime.stage(plan(&compiler, &runtime, 1, &packed)?)?;
        assert!(
            !runtime
                .activate(1, 1, Boundary::NextMatch, &caps())?
                .complete
        );
        assert!(runtime.view().unwrap().get::<Game>(game_id).is_none());
        let mut receipt = runtime.offer(SESSION).unwrap();
        receipt.applied(SESSION, receipt.release(), ART)?;
        assert!(!runtime.activate_packs(1, 2, &receipt, &caps())?.complete);
        assert!(runtime.view().unwrap().get::<Game>(game_id).is_none());
        assert!(
            runtime
                .activate(1, 3, Boundary::NextMatch, &caps())?
                .complete
        );
        let view = runtime.view().unwrap();
        assert!(view.ready_for(SESSION, &receipt));
        assert_eq!(view.match_pins(game_id)?.map.id, map_id);
        Ok(())
    }

    #[test]
    fn independent_boundaries_preserve_the_running_match_and_its_pack_offer() -> Result<()> {
        let compiler = compiler()?;
        let mut runtime = Runtime::default();
        let ids = [(); 4].map(|_| ContentId::generate());
        let release = |revision| {
            let schemas = ["message", "score", "model", "world"];
            std::array::from_fn::<_, 4, _>(|i| row(ids[i], schemas[i], revision, None))
        };
        let numbers = |view: &View| ids.map(|id| *view.get::<u64>(id).unwrap());
        runtime.restore(plan(&compiler, &runtime, 1, &release(1))?)?;
        let pinned = runtime.view().unwrap();
        runtime.stage(plan(&compiler, &runtime, 2, &release(2))?)?;

        assert!(runtime.activate(1, 23, Boundary::Live, &caps()).is_err());
        assert!(
            runtime
                .activate(2, 23, Boundary::Live, &BTreeSet::new())
                .is_err()
        );
        assert_eq!(numbers(&runtime.view().unwrap()), [1; 4]);
        let live = runtime.activate(2, 24, Boundary::Live, &caps())?;
        assert_eq!((live.generation, live.tick), (2, 24));
        assert!(live.restart_required && !live.complete);
        assert_eq!(numbers(&runtime.view().unwrap()), [2, 1, 1, 1]);
        runtime.activate(2, 25, Boundary::NextMatch, &caps())?;
        assert_eq!(numbers(&runtime.view().unwrap()), [2, 2, 1, 1]);

        let mut offer = runtime.offer(SESSION).unwrap();
        let release = offer.release();
        assert!(offer.applied(OTHER, release, ART).is_err());
        assert!(offer.applied(SESSION, ReleaseId::generate(), ART).is_err());
        assert!(offer.applied(SESSION, release, Uuid::nil()).is_err());
        offer.applied(SESSION, release, ART)?;
        offer.applied(SESSION, release, ART)?;
        assert!(runtime.activate_packs(2, 26, &offer, &caps()).is_err());
        assert!(
            runtime
                .activate(2, 26, Boundary::PackReady, &caps())
                .is_err()
        );
        assert_eq!(numbers(&runtime.view().unwrap()), [2, 2, 1, 1]);
        offer.applied(SESSION, release, SOUND)?;
        runtime.activate_packs(2, 27, &offer, &caps())?;
        let view = runtime.view().unwrap();
        assert_eq!(numbers(&view), [2, 2, 2, 1]);
        assert_eq!(view.release_for(ids[1]), Some(release));
        assert_eq!(view.release_for(ids[3]), pinned.release_for(ids[3]));
        assert_eq!(view.artifact_for(ids[3], "art"), Some(b"art-1".as_slice()));
        assert!(view.ready_for(SESSION, &offer));
        assert!(!view.ready_for(OTHER, &offer));
        assert_eq!(view.cursor().generation, 1);
        assert!(
            runtime
                .activate(2, 28, Boundary::Restart, &caps())?
                .complete
        );
        let current = runtime.view().unwrap();
        assert_eq!(current.cursor().generation, 2);
        assert_eq!(numbers(&current), [2; 4]);
        assert_eq!(current.artifact("art"), Some(b"art-2".as_slice()));
        assert_eq!(numbers(&pinned), [1; 4]);
        assert_eq!(
            pinned.offer(OTHER).unwrap().bytes(ART),
            Some(b"art-1".as_slice())
        );
        assert!(!pinned.ready_for(SESSION, &offer));
        Ok(())
    }

    #[test]
    fn restart_and_last_pack_removal_preserve_joined_sets() -> Result<()> {
        let compiler = compiler()?;
        let mut runtime = Runtime::default();
        let [world, model, message] = [(); 3].map(|_| ContentId::generate());
        let rows = |revision| {
            [
                row(world, "world", revision, Some((model, "model"))),
                row(model, "model", revision, Some((message, "message"))),
                row(message, "message", revision, None),
            ]
        };
        runtime.restore(plan(&compiler, &runtime, 1, &rows(1))?)?;
        runtime.stage(plan(&compiler, &runtime, 2, &rows(2))?)?;
        let mut receipt = runtime.offer(SESSION).unwrap();
        for id in [ART, SOUND] {
            receipt.applied(SESSION, receipt.release(), id)?;
        }
        runtime.activate(2, 1, Boundary::Restart, &caps())?;
        assert!(
            runtime
                .activate_packs(2, 2, &receipt, &caps())?
                .restart_required
        );
        assert_eq!(runtime.view().unwrap().get::<u64>(message), Some(&1));
        assert!(runtime.activate(2, 3, Boundary::Restart, &caps())?.complete);

        let next = [
            row(world, "world", 3, None),
            row(message, "message", 3, None),
        ];
        runtime.stage(plan(&compiler, &runtime, 3, &next)?)?;
        assert!(runtime.activate_packs(3, 4, &receipt, &caps()).is_err());
        runtime.activate(3, 4, Boundary::Live, &caps())?;
        let old = runtime.view().unwrap();
        assert_eq!(old.get::<u64>(message), Some(&2));
        assert_eq!(old.get::<u64>(model), Some(&2));
        assert_eq!(old.artifact("art"), Some(b"art-2".as_slice()));
        assert!(runtime.activate(3, 5, Boundary::Restart, &caps())?.complete);
        let view = runtime.view().unwrap();
        assert_eq!(view.get::<u64>(message), Some(&3));
        assert_eq!(view.get::<u64>(model), None);
        assert_eq!(view.artifact("art"), None);
        Ok(())
    }

    #[test]
    fn offline_recovery_and_live_updates_require_the_exact_routing_policy() -> Result<()> {
        let mut compiler = Compiler::default();
        let mut runtime = Runtime::default();
        let policy = ContentId::generate();
        compiler.register::<Payload>("route", 1, Boundary::Live)?;
        compiler.require_entry(policy, "route")?;
        for rows in [
            vec![],
            vec![row(policy, "message", 1, None)],
            vec![row(ContentId::generate(), "route", 1, None)],
        ] {
            let failure = plan(&compiler, &runtime, 1, &rows).err().unwrap();
            assert_eq!(failure.details["id"], json!(policy));
            assert!(runtime.view().is_none());
        }
        runtime.restore(plan(
            &compiler,
            &runtime,
            2,
            &[row(policy, "route", 1, None)],
        )?)?;
        assert!(plan(&compiler, &runtime, 3, &[]).is_err());
        assert_eq!(
            runtime
                .view()
                .unwrap()
                .get::<Payload>(policy)
                .unwrap()
                .number,
            1
        );
        Ok(())
    }

    #[test]
    fn output_only_rebuild_respects_the_shared_component_boundary() -> Result<()> {
        let mut compiler = compiler()?;
        compiler.require_artifact("message", 1, "game")?;
        let mut runtime = Runtime::default();
        let [message, score] = [(); 2].map(|_| ContentId::generate());
        let rows = [
            row(message, "message", 1, None),
            row(score, "score", 1, None),
        ];
        assert!(plan(&compiler, &runtime, 1, &rows[..1]).is_err());
        runtime.restore(plan(&compiler, &runtime, 1, &rows)?)?;
        runtime.stage(plan(&compiler, &runtime, 2, &rows)?)?;
        assert!(!runtime.activate(2, 1, Boundary::Live, &caps())?.complete);
        let pinned = runtime.view().unwrap();
        assert!(
            runtime
                .activate(2, 2, Boundary::NextMatch, &caps())?
                .complete
        );
        let new_match = runtime.view().unwrap();
        for id in [message, score] {
            assert_eq!(pinned.artifact_for(id, "game"), Some(b"game-1".as_slice()));
            assert_eq!(
                new_match.artifact_for(id, "game"),
                Some(b"game-2".as_slice())
            );
        }
        Ok(())
    }

    #[test]
    fn stale_compilation_and_invalid_rules_leave_the_working_view_untouched() -> Result<()> {
        let compiler = compiler()?;
        let mut runtime = Runtime::default();
        let id = ContentId::generate();
        let build =
            |runtime: &Runtime, n| plan(&compiler, runtime, n, &[row(id, "message", n, None)]);
        runtime.stage(build(&runtime, 1)?)?;
        let stale = build(&runtime, 2)?;
        runtime.activate(1, 1, Boundary::Live, &caps())?;
        assert!(runtime.stage(stale).is_err());
        let mut incompatible = row(id, "message", 2, None);
        incompatible.schema_version = 2;
        let error = plan(&compiler, &runtime, 2, &[incompatible]).err().unwrap();
        assert_eq!(error.details["path"], "/schema_version");
        assert_eq!(error.details["version"], 2);
        let error = build(&runtime, 101).err().unwrap();
        assert_eq!(error.details["id"], json!(id));
        assert_eq!(runtime.view().unwrap().get::<u64>(id), Some(&1));
        Ok(())
    }
}
