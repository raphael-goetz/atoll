//! Map-local restrictions narrow the caller's existing project capabilities.
//! Use the authenticated scope and subject, never a request-supplied actor.

use std::collections::{BTreeMap, BTreeSet};

use atoll_store::{BlobId, ReadTransaction, Storage, Table, WriteTransaction, WriteTx};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{
    MapBounds, MapEdit, MapId, MapMetadata, MapRecord, MapStore, Position, Prepared,
    ProtectedRegion, RegionShape, Result, WorldError, catalog, invalid,
};

/// Exact actions. Administration does not implicitly grant any other action.
#[derive(
    Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum MapAction {
    /// Inspect a world or its metadata.
    Read,
    /// Modify a branch or submit its head.
    Edit,
    /// Inspect and decide a review.
    Review,
    /// Publish or deploy a release.
    Release,
    /// Manage the catalog entry or its access policy.
    Admin,
}

/// Explicit grants keyed by the authenticator's stable, opaque subject ID.
pub type MapGrants = BTreeMap<String, BTreeSet<MapAction>>;

/// An installed policy denies unlisted subjects and actions at each level.
/// A region without its own list inherits the world list.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MapAccess {
    /// Required for every action on this world.
    pub world: MapGrants,
    /// Additional restrictions by stable protected-region ID across branches.
    #[serde(default)]
    pub regions: BTreeMap<String, MapGrants>,
}

/// Revisioned access settings. A null policy restores project-only authorization.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(extend("required" = ["map", "version", "policy"]))]
pub struct MapPolicy {
    /// World within the current project.
    pub map: MapId,
    /// Optimistic concurrency token. Zero only before the first change.
    pub version: u64,
    /// Additional restrictions. Clearing them requires an explicit null.
    #[serde(deserialize_with = "Option::deserialize")]
    pub policy: Option<MapAccess>,
}

pub(crate) const POLICIES: Table<(String, MapId), Option<MapAccess>> =
    Table::new("world.access", 1);

fn policy(tx: &impl ReadTransaction, scope: &str, map: MapId) -> Result<MapPolicy> {
    let (version, policy) = tx
        .get(POLICIES, &(scope.into(), map))?
        .map(|r| (r.version, r.value))
        .unwrap_or_default();
    Ok(MapPolicy {
        map,
        version,
        policy,
    })
}

pub(crate) fn policy_version(tx: &impl ReadTransaction, scope: &str, map: MapId) -> Result<u64> {
    Ok(policy(tx, scope, map)?.version)
}

// A clone must not turn a restricted source into a project-wide copy.
pub(crate) fn inherit_policy(
    tx: &mut WriteTx,
    scope: &str,
    source: MapId,
    copy: MapId,
) -> Result<()> {
    let access = policy(tx, scope, source)?;
    if access.policy.is_some() {
        tx.put(POLICIES, &(scope.into(), copy), &access.policy, Some(0))?;
    }
    Ok(())
}

/// Give one person every action on a new map and nobody else any.
pub(crate) fn restrict_to(tx: &mut WriteTx, scope: &str, map: MapId, actor: &str) -> Result<()> {
    let actions = BTreeSet::from([
        MapAction::Read,
        MapAction::Edit,
        MapAction::Review,
        MapAction::Release,
        MapAction::Admin,
    ]);
    let access = MapAccess {
        world: MapGrants::from([(actor.to_owned(), actions)]),
        regions: BTreeMap::new(),
    };
    tx.put(POLICIES, &(scope.into(), map), &Some(access), Some(0))?;
    Ok(())
}

pub(crate) fn require_unrestricted(
    tx: &impl ReadTransaction,
    scope: &str,
    map: MapId,
) -> Result<()> {
    if policy(tx, scope, map)?.policy.is_some() {
        return Err(WorldError::Forbidden);
    }
    Ok(())
}

fn granted(grants: &MapGrants, actor: &str, action: MapAction) -> bool {
    grants
        .get(actor)
        .is_some_and(|actions| actions.contains(&action))
}

impl MapAccess {
    fn check(&self, actor: &str, action: MapAction) -> Result<()> {
        if !granted(&self.world, actor, action) {
            return Err(WorldError::Forbidden);
        }
        Ok(())
    }

    pub(crate) fn administers(&self, actor: &str) -> bool {
        granted(&self.world, actor, MapAction::Admin)
            && self
                .regions
                .values()
                .all(|list| granted(list, actor, MapAction::Admin))
    }

    fn check_revision(
        &self,
        maps: &MapStore,
        actor: &str,
        action: MapAction,
        revision: BlobId,
    ) -> Result<()> {
        self.check(actor, action)?;
        if !self.regions.is_empty()
            && maps.metadata(revision)?.regions.keys().any(|id| {
                self.regions
                    .get(id)
                    .is_some_and(|list| !granted(list, actor, action))
            })
        {
            return Err(WorldError::Forbidden);
        }
        Ok(())
    }
}

impl MapPolicy {
    /// Read settings after checking administration of all protected regions,
    /// including IDs reserved for future branches.
    pub fn get(tx: &impl ReadTransaction, scope: &str, map: MapId, actor: &str) -> Result<Self> {
        catalog::record(tx, scope, map)?;
        let current = policy(tx, scope, map)?;
        if current
            .policy
            .as_ref()
            .is_some_and(|acl| !acl.administers(actor))
        {
            return Err(WorldError::Forbidden);
        }
        Ok(current)
    }

    /// Check authority and expected version without changing the catalog.
    pub fn check(&self, tx: &impl ReadTransaction, scope: &str, actor: &str) -> Result<()> {
        if Self::get(tx, scope, self.map, actor)?.version != self.version {
            return Err(WorldError::Conflict);
        }
        if let Some(acl) = &self.policy {
            if !acl
                .world
                .keys()
                .any(|subject| !subject.trim().is_empty() && acl.administers(subject))
            {
                return Err(invalid(
                    "policy.world",
                    "retain an administrator for the world and every region",
                ));
            }
            if acl
                .regions
                .keys()
                .any(|id| id.is_empty() || id.trim() != id || id.contains(char::is_control))
            {
                return Err(invalid("policy.regions", "invalid region ID"));
            }
        }
        Ok(())
    }

    /// Replace the policy in the same transaction as the audit receipt.
    pub fn commit(&self, tx: &mut WriteTx, scope: &str, actor: &str) -> Result<u64> {
        self.check(tx, scope, actor)?;
        Ok(tx.put(
            POLICIES,
            &(scope.into(), self.map),
            &self.policy,
            Some(self.version),
        )?)
    }
}

impl MapStore {
    /// Publish metadata on an unrestricted map for a trusted host. Registry
    /// callers use [MetadataEdit::prepare] and [PreparedMetadata::commit] so
    /// publication shares the writer with their audit record and receipt.
    pub fn update_metadata(
        &self,
        scope: &str,
        map: MapId,
        branch: &str,
        expected: BlobId,
        metadata: &MapMetadata,
    ) -> Result<BlobId> {
        let edit = MetadataEdit {
            map,
            branch: branch.into(),
            revision: expected,
            metadata: metadata.clone(),
        };
        let staged = edit.prepare_as(self, scope, None)?;
        Ok(self.store.write(|tx| Ok(staged.commit(tx)?))?)
    }

    /// Authorize an entire revision, including all of its protected regions.
    /// Resolve the digest through this map's branch, candidate or release in
    /// the same transaction before calling this method.
    pub fn authorize_map(
        &self,
        tx: &impl ReadTransaction,
        scope: &str,
        map: MapId,
        actor: &str,
        action: MapAction,
        revision: BlobId,
    ) -> Result<()> {
        catalog::record(tx, scope, map)?;
        if let Some(acl) = policy(tx, scope, map)?.policy {
            acl.check_revision(self, actor, action, revision)?;
        }
        Ok(())
    }

    /// Whether the actor may edit the world at all, and the regions of this
    /// revision that do not let them.
    pub(crate) fn edit_grants(
        &self,
        tx: &impl ReadTransaction,
        scope: &str,
        map: MapId,
        actor: &str,
        revision: BlobId,
    ) -> Result<(bool, Vec<ProtectedRegion>)> {
        let Some(acl) = policy(tx, scope, map)?.policy else {
            return Ok((true, Vec::new()));
        };
        if !granted(&acl.world, actor, MapAction::Edit) {
            return Ok((false, Vec::new()));
        }
        if acl.regions.is_empty() {
            return Ok((true, Vec::new()));
        }
        let mut regions = self.metadata(revision)?.regions;
        regions.retain(|id, _| {
            acl.regions
                .get(id)
                .is_some_and(|list| !granted(list, actor, MapAction::Edit))
        });
        Ok((true, regions.into_values().collect()))
    }

    /// Filter the catalog and its branch summaries under a single snapshot.
    pub fn list_visible(
        &self,
        scope: &str,
        actor: &str,
        include_archived: bool,
    ) -> Result<Vec<MapRecord>> {
        self.list_where(scope, include_archived, |tx, record| {
            if let Some(acl) = policy(tx, scope, record.id)?.policy {
                for &revision in record.branches.values() {
                    match acl.check_revision(self, actor, MapAction::Read, revision) {
                        Ok(()) => (),
                        Err(WorldError::Forbidden) => return Ok(false),
                        Err(other) => return Err(other),
                    }
                }
            }
            Ok(true)
        })
    }

    /// Resolve a branch and authorize the entire revision in the caller's
    /// transaction, including jobs that publish derived artifacts.
    pub fn authorize_branch(
        &self,
        tx: &impl ReadTransaction,
        scope: &str,
        map: MapId,
        branch: &str,
        actor: &str,
        action: MapAction,
    ) -> Result<BlobId> {
        let revision = catalog::record(tx, scope, map)?.value.revision(branch)?;
        self.authorize_map(tx, scope, map, actor, action, revision)?;
        Ok(revision)
    }

    /// Resolve and authorize a complete branch document in one snapshot.
    pub fn read_metadata(
        &self,
        scope: &str,
        actor: &str,
        map: MapId,
        branch: &str,
    ) -> Result<(BlobId, MapMetadata)> {
        Ok(self.store.read(|tx| {
            let revision = self.authorize_branch(tx, scope, map, branch, actor, MapAction::Read)?;
            Ok((revision, self.metadata(revision)?))
        })?)
    }

    /// Protect catalog edits and bind the current access policy to their plans.
    pub fn authorize_edit(
        &self,
        tx: &impl ReadTransaction,
        scope: &str,
        actor: &str,
        edit: &MapEdit,
    ) -> Result<u64> {
        let (map, action) = match edit {
            MapEdit::Create { .. } | MapEdit::Import { .. } => return Ok(0),
            MapEdit::CloneMap { map, .. } => (*map, MapAction::Read),
            MapEdit::Branch { map, .. } => (*map, MapAction::Edit),
            MapEdit::Archive { map, .. } | MapEdit::Rename { map, .. } => (*map, MapAction::Admin),
        };
        let row = catalog::record(tx, scope, map)?.value;
        let access = policy(tx, scope, map)?;
        if let Some(acl) = access.policy {
            // Catalog changes return a complete record with all branch heads.
            for revision in row.branches.into_values() {
                acl.check_revision(self, actor, action, revision)?;
            }
        }
        Ok(access.version)
    }
}

/// A full replacement guarded by the exact branch manifest, including terrain.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MetadataEdit {
    /// World within the authenticated project.
    pub map: MapId,
    /// Writable branch name.
    pub branch: String,
    /// Manifest returned by the last metadata read.
    #[schemars(with = "String", regex(pattern = "^[0-9a-f]{64}$"))]
    pub revision: BlobId,
    /// Versioned gameplay document, including unchanged entries.
    pub metadata: MapMetadata,
}

/// Authorized staged metadata change. Private fields bind the staged bytes to
/// the exact project, branch, revision and policy checked before the writer.
pub struct PreparedMetadata {
    scope: String,
    map: MapId,
    branch: String,
    revision: BlobId,
    policy_version: u64,
    change: Change,
    next: Prepared,
}

enum Change {
    Dependencies(BlobId),
    // Use the original actor to authorize disclosure of a concurrent head.
    // A trusted host without an actor must still have no map-local policy.
    Metadata(Option<(MapStore, String)>),
}

fn stale_revision(
    expected: BlobId,
    current: BlobId,
    acl: Option<&MapAccess>,
    reader: Option<(&MapStore, &str)>,
) -> WorldError {
    if let Some(acl) = acl
        && !reader.is_some_and(|(maps, actor)| {
            acl.check_revision(maps, actor, MapAction::Read, current)
                .is_ok()
        })
    {
        // A newly protected region can make the new branch head private.
        return WorldError::Conflict;
    }
    WorldError::StaleRevision { expected, current }
}

/// Pin a configured pack and content registry without accepting arbitrary
/// object addresses from a branch editor.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DependencyEdit {
    /// World in the authenticated project.
    pub map: MapId,
    /// Branch to update.
    pub branch: String,
    /// Current branch manifest.
    #[schemars(with = "String")]
    pub revision: BlobId,
    /// Expected digest returned by release configuration.
    #[schemars(with = "String")]
    pub profile: BlobId,
    /// Subset of target capabilities required by this map variant.
    pub capabilities: BTreeSet<String>,
}

impl DependencyEdit {
    /// Resolve authorized deployment inputs and the map access version.
    pub fn observe(
        &self,
        maps: &MapStore,
        tx: &impl ReadTransaction,
        scope: &str,
        actor: &str,
    ) -> Result<(u64, crate::Dependencies)> {
        if catalog::head(tx, scope, self.map, &self.branch)? != self.revision {
            return Err(WorldError::Conflict);
        }
        maps.authorize_map(tx, scope, self.map, actor, MapAction::Edit, self.revision)?;
        crate::workspace::unheld(tx, scope, self.map, &self.branch)?;
        let target = crate::release::index(tx, scope, self.map)?
            .profile
            .filter(|target| target.digest == self.profile)
            .ok_or(WorldError::Conflict)?;
        let mut deps = target.profile.target.dependencies;
        if !self.capabilities.is_subset(&deps.capabilities) {
            return Err(invalid("capabilities", "unsupported map capability"));
        }
        deps.capabilities.clone_from(&self.capabilities);
        Ok((policy_version(tx, scope, self.map)?, deps))
    }

    /// Stage the child snapshot outside the writer. Commit checks the head,
    /// access policy, expected profile and collection epoch again.
    pub fn prepare(&self, maps: &MapStore, scope: &str, actor: &str) -> Result<PreparedMetadata> {
        let (policy_version, deps) = maps
            .store
            .read(|tx| Ok(self.observe(maps, tx, scope, actor)))??;
        Ok(PreparedMetadata {
            scope: scope.into(),
            map: self.map,
            branch: self.branch.clone(),
            revision: self.revision,
            policy_version,
            change: Change::Dependencies(self.profile),
            next: maps.stage_dependencies(self.revision, deps)?,
        })
    }
}

impl MetadataEdit {
    /// Validate unsaved changes against the branch's actual terrain and the
    /// project's release rules. The result names the checked profile. It is
    /// advisory and cannot be submitted as evidence for a candidate.
    pub fn validate(
        &self,
        maps: &MapStore,
        tx: &impl ReadTransaction,
        scope: &str,
        actor: &str,
    ) -> Result<BlobId> {
        self.observe_as(maps, tx, scope, Some(actor))?;
        maps.authorize_map(tx, scope, self.map, actor, MapAction::Read, self.revision)?;
        let profile = crate::release::index(tx, scope, self.map)?
            .profile
            .ok_or_else(|| invalid("profile", "configure a release target first"))?;
        maps.validate_draft(self.revision, &self.metadata, &profile.profile)?;
        Ok(profile.digest)
    }

    /// Validate a metadata preview and return the policy version for the plan.
    /// A branch that a build session holds is refused.
    pub fn observe(
        &self,
        maps: &MapStore,
        tx: &impl ReadTransaction,
        scope: &str,
        actor: &str,
    ) -> Result<u64> {
        let observed = self.observe_as(maps, tx, scope, Some(actor));
        if !matches!(
            observed,
            Err(WorldError::Forbidden | WorldError::NotFound | WorldError::Store(_))
        ) {
            // Before a stale head: saves of the session move it as well.
            crate::workspace::unheld(tx, scope, self.map, &self.branch)?;
        }
        observed
    }

    fn observe_as(
        &self,
        maps: &MapStore,
        tx: &impl ReadTransaction,
        scope: &str,
        actor: Option<&str>,
    ) -> Result<u64> {
        let access = policy(tx, scope, self.map)?;
        if let Some(acl) = &access.policy {
            acl.check(actor.ok_or(WorldError::Forbidden)?, MapAction::Edit)?;
        }
        let current = catalog::head(tx, scope, self.map, &self.branch)?;
        if current != self.revision {
            return Err(stale_revision(
                self.revision,
                current,
                access.policy.as_ref(),
                actor.map(|a| (maps, a)),
            ));
        }
        self.metadata.validate()?;
        let old = maps.metadata(self.revision)?;
        if self.metadata.dimensions.keys().ne(old.dimensions.keys()) {
            return Err(invalid(
                "metadata.dimensions",
                "dimensions differ from world",
            ));
        }
        let mut denied = Vec::new();
        if let (Some(acl), Some(actor)) = (access.policy, actor) {
            for (id, list) in &acl.regions {
                if granted(list, actor, MapAction::Edit) {
                    continue;
                }
                if touches(id, &old, &self.metadata)? {
                    return Err(WorldError::Forbidden);
                }
                if let Some(region) = old.regions.get(id) {
                    denied.push(region);
                }
            }
            if !denied.is_empty() && old.placements != self.metadata.placements {
                self.check_placements(maps, &old, &denied)?;
            }
        }
        if actor.is_some() && old.placements != self.metadata.placements {
            self.check_new_pieces(maps, &old, denied.is_empty())?;
        }
        Ok(access.version)
    }

    /// Ask for new furniture what Build asks when somebody places it. A kind
    /// with a permission needs edit rights on the whole map. An older pack
    /// does not say which kinds have one, so nothing more can be placed.
    fn check_new_pieces(&self, maps: &MapStore, old: &MapMetadata, whole: bool) -> Result<()> {
        let Some(registry) = maps.manifest(self.revision)?.dependencies.registry else {
            return Ok(());
        };
        // A registry without readable furniture has no kinds with a rule.
        let Ok(models) =
            atoll_pack::compiler::release_furniture(&maps.store.blobs().get(registry)?)
        else {
            return Ok(());
        };
        for (name, placement) in &self.metadata.placements {
            if old
                .placements
                .get(name)
                .is_some_and(|before| before.asset == placement.asset)
            {
                continue;
            }
            let Some(model) = models.get(&placement.asset) else {
                continue;
            };
            match &model.shape.permission {
                None if model.shape.item.is_some() => {
                    return Err(invalid(
                        format!("placements/{name}"),
                        "the pinned pack is too old to place more furniture. Build the pack again and select it for this map",
                    ));
                }
                Some(Some(_)) if !whole => return Err(WorldError::Forbidden),
                _ => {}
            }
        }
        Ok(())
    }

    // Moving a piece frees its old cells and fills its new ones. The same
    // pinned shape and turn determine the barriers when Build opens the map.
    fn check_placements(
        &self,
        maps: &MapStore,
        old: &MapMetadata,
        denied: &[&ProtectedRegion],
    ) -> Result<()> {
        let registry = maps
            .manifest(self.revision)?
            .dependencies
            .registry
            .ok_or(WorldError::Forbidden)?;
        let models = atoll_pack::compiler::release_furniture(&maps.store.blobs().get(registry)?)
            .map_err(|_| WorldError::Forbidden)?;
        for (from, to) in [(old, &self.metadata), (&self.metadata, old)] {
            for (name, placement) in &from.placements {
                if to.placements.get(name) == Some(placement) {
                    continue;
                }
                let model = models.get(&placement.asset).ok_or(WorldError::Forbidden)?;
                let (cell, turn) = placement.pose(model).ok_or(WorldError::Forbidden)?;
                let mut point = placement.position.clone();
                let offsets = model
                    .shape
                    .cells(turn)
                    .into_iter()
                    .chain(model.shape.reach(turn))
                    .chain([[0; 3]]);
                for offset in offsets {
                    for (coord, (base, delta)) in
                        point.xyz.iter_mut().zip(cell.into_iter().zip(offset))
                    {
                        *coord = f64::from(base.checked_add(delta).ok_or(WorldError::Forbidden)?);
                    }
                    if denied.iter().any(|region| region.contains(&point)) {
                        return Err(WorldError::Forbidden);
                    }
                }
            }
        }
        Ok(())
    }

    /// Check permissions before staging immutable bytes outside the writer.
    pub fn prepare(&self, maps: &MapStore, scope: &str, actor: &str) -> Result<PreparedMetadata> {
        self.prepare_as(maps, scope, Some(actor))
    }

    fn prepare_as(
        &self,
        maps: &MapStore,
        scope: &str,
        actor: Option<&str>,
    ) -> Result<PreparedMetadata> {
        let policy_version = maps
            .store
            .read(|tx| Ok(self.observe_as(maps, tx, scope, actor)))??;
        Ok(PreparedMetadata {
            scope: scope.into(),
            map: self.map,
            branch: self.branch.clone(),
            revision: self.revision,
            policy_version,
            change: Change::Metadata(actor.map(|a| (maps.clone(), a.into()))),
            next: maps.stage_metadata(self.revision, &self.metadata)?,
        })
    }
}

impl PreparedMetadata {
    /// Publish only if the policy, collection epoch and branch head still match.
    pub fn commit(&self, tx: &mut WriteTx) -> Result<BlobId> {
        let access = policy(tx, &self.scope, self.map)?;
        if matches!(self.change, Change::Metadata(None)) && access.policy.is_some() {
            return Err(WorldError::Forbidden);
        }
        if access.version != self.policy_version {
            return Err(WorldError::Conflict);
        }
        // Moving the head under a session would make its last save impossible.
        crate::workspace::unheld(tx, &self.scope, self.map, &self.branch)?;
        if let Change::Dependencies(expected) = self.change
            && crate::release::index(tx, &self.scope, self.map)?
                .profile
                .map(|p| p.digest)
                != Some(expected)
        {
            return Err(WorldError::Conflict);
        }
        catalog::advance_checked(
            tx,
            &self.scope,
            self.map,
            &self.branch,
            self.revision,
            &self.next,
            |current| match &self.change {
                Change::Dependencies(_) => WorldError::Conflict,
                Change::Metadata(reader) => stale_revision(
                    self.revision,
                    current,
                    access.policy.as_ref(),
                    reader.as_ref().map(|(maps, actor)| (maps, actor.as_str())),
                ),
            },
        )?;
        Ok(self.next.id())
    }
}

impl ProtectedRegion {
    /// Test membership in this dimension using the floored block coordinates.
    /// A block on a polygon edge or vertex belongs to the protected volume.
    pub fn contains(&self, point: &Position) -> bool {
        self.contains_at(&point.dimension, point.xyz)
    }

    /// As [Self::contains], borrowing the dimension name for movement checks.
    pub fn contains_at(&self, dimension: &str, xyz: [f64; 3]) -> bool {
        if self.dimension != dimension {
            return false;
        }
        let RegionShape::Polygon {
            vertices,
            min_y,
            max_y,
        } = &self.shape
        else {
            return matches!(self.shape, RegionShape::Cuboid { bounds } if bounds.contains(xyz));
        };
        if !xyz
            .iter()
            .all(|v| (f64::from(i32::MIN)..=f64::from(i32::MAX)).contains(&v.floor()))
        {
            return false;
        }
        let [x, y, z] = xyz.map(|v| v.floor() as i128);
        if !(i128::from(*min_y)..=i128::from(*max_y)).contains(&y) {
            return false;
        }
        let mut inside = false;
        for (a, b) in vertices.iter().zip(vertices.iter().cycle().skip(1)) {
            let [ax, az] = a.map(i128::from);
            let [bx, bz] = b.map(i128::from);
            let cross = (bx - ax) * (z - az) - (bz - az) * (x - ax);
            if cross == 0
                && (ax.min(bx)..=ax.max(bx)).contains(&x)
                && (az.min(bz)..=az.max(bz)).contains(&z)
            {
                return true;
            }
            if (az > z) != (bz > z) && (cross > 0) == (bz > az) {
                inside = !inside;
            }
        }
        inside
    }

    /// Whether any block between two corners, both included, belongs to the
    /// region. May say yes for a box that only touches a slanted edge, never
    /// no for one that reaches inside.
    pub fn reaches(&self, dimension: &str, min: [i32; 3], max: [i32; 3]) -> bool {
        if self.dimension != dimension {
            return false;
        }
        let overlaps = |axis: usize, low: i32, high: i32| min[axis] <= high && low <= max[axis];
        let (vertices, min_y, max_y) = match &self.shape {
            RegionShape::Cuboid { bounds } => {
                return (0..3).all(|axis| overlaps(axis, bounds.min[axis], bounds.max[axis]));
            }
            RegionShape::Polygon {
                vertices,
                min_y,
                max_y,
            } => (vertices, *min_y, *max_y),
        };
        if !overlaps(1, min_y, max_y) {
            return false;
        }
        let corners = [
            [min[0], min[2]],
            [min[0], max[2]],
            [max[0], min[2]],
            [max[0], max[2]],
        ];
        // An edge meets the box unless one side of the box or the edge's own
        // line separates the two.
        let crosses = |a: [i32; 2], b: [i32; 2]| {
            if !overlaps(0, a[0].min(b[0]), a[0].max(b[0]))
                || !overlaps(2, a[1].min(b[1]), a[1].max(b[1]))
            {
                return false;
            }
            let [ax, az, bx, bz] = [a[0], a[1], b[0], b[1]].map(i128::from);
            let sides = corners.map(|[x, z]| {
                ((bx - ax) * (i128::from(z) - az) - (bz - az) * (i128::from(x) - ax)).signum()
            });
            !(sides.iter().all(|side| *side > 0) || sides.iter().all(|side| *side < 0))
        };
        vertices
            .iter()
            .zip(vertices.iter().cycle().skip(1))
            .any(|(a, b)| crosses(*a, *b))
            // No edge meets the box: it lies inside as a whole or not at all.
            || self.contains_at(dimension, [min[0], min[1].max(min_y), min[2]].map(f64::from))
    }
}

fn touches(id: &str, before: &MapMetadata, after: &MapMetadata) -> Result<bool> {
    if before.regions.get(id) != after.regions.get(id) {
        return Ok(true);
    }
    let Some(region) = before.regions.get(id) else {
        return Ok(false);
    };
    // These edits affect gameplay throughout the world or dimension.
    if before.players != after.players
        || before.teams != after.teams
        || before.fields != after.fields
        || before.dimensions.get(&region.dimension) != after.dimensions.get(&region.dimension)
    {
        return Ok(true);
    }
    let bounds = region.shape.bounds("regions")?;
    // Check both sides. A removal or a move out of a restricted region must
    // require the same grant as inserting a point there.
    for (a, b) in [(before, after), (after, before)] {
        macro_rules! points {
            ($field:ident) => {
                a.$field.iter().any(|(key, value)| {
                    b.$field.get(key) != Some(value) && region.contains(&value.position)
                })
            };
        }
        if points!(spawns) || points!(markers) || points!(placements) || points!(objectives) {
            return Ok(true);
        }
        // Conservative bounds for swept segments and overlapping region edits.
        for (key, other) in &a.regions {
            if b.regions.get(key) != Some(other)
                && other.dimension == region.dimension
                && overlaps(bounds, other.shape.bounds("regions")?)
            {
                return Ok(true);
            }
        }
        for (key, points) in &a.paths {
            if b.paths.get(key) != Some(points)
                && points.windows(2).any(|segment| {
                    let (p, q) = (&segment[0], &segment[1]);
                    if p.dimension != q.dimension {
                        return region.contains(p) || region.contains(q);
                    }
                    p.dimension == region.dimension
                        && (0..3).all(|axis| {
                            let x = p.xyz[axis].floor();
                            let y = q.xyz[axis].floor();
                            x.min(y) <= f64::from(bounds.max[axis])
                                && x.max(y) >= f64::from(bounds.min[axis])
                        })
                })
            {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

fn overlaps(a: MapBounds, b: MapBounds) -> bool {
    (0..3).all(|i| a.min[i] <= b.max[i] && b.min[i] <= a.max[i])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Generator, Marker};
    use atoll_store::Store;
    use serde_json::json;

    fn point(x: f64, z: f64) -> Position {
        Position {
            dimension: "minecraft:overworld".into(),
            xyz: [x, 0.0, z],
        }
    }

    fn protected() -> MapMetadata {
        let mut metadata = MapMetadata::default();
        metadata.regions.insert(
            "keep".into(),
            serde_json::from_value(json!({
                "dimension":"minecraft:overworld", "priority":0,
                "shape":{"kind":"polygon","vertices":[[-2,-2],[2,-2],[-2,2]],"min_y":0,"max_y":3}
            }))
            .unwrap(),
        );
        metadata
    }

    #[test]
    fn protects_both_endpoints_boundaries_and_crossing_paths() {
        let old = protected();
        let region = &old.regions["keep"];
        assert!(region.contains(&point(0.9, 0.5)));
        assert!(region.contains(&point(-2.0, -2.0)));
        assert!(region.contains(&point(-1.0, -1.0)));
        assert!(!region.contains(&point(-2.01, -2.0)));
        assert!(!region.contains(&point(1.0, 1.0)));
        assert!(!region.contains(&Position {
            dimension: "other:area".into(),
            ..point(0., 0.)
        }));
        // A box reaches the triangle by a corner, across it, and from inside.
        let reaches =
            |min: [i32; 3], max: [i32; 3]| region.reaches("minecraft:overworld", min, max);
        assert!(reaches([-9, 0, -9], [-2, 0, -2]));
        assert!(reaches([-9, 2, -1], [9, 9, -1]));
        assert!(reaches([-9, 0, -9], [9, 0, 9]));
        assert!(reaches([-1, 0, -1], [-1, 0, -1]));
        assert!(!reaches([-9, 0, -9], [-3, 0, 9]), "beside");
        assert!(!reaches([1, 0, 1], [9, 0, 9]), "beyond the slanted edge");
        assert!(!reaches([-1, 4, -1], [-1, 9, -1]), "above");
        assert!(!region.reaches("other:area", [-9; 3], [9; 3]));
        let mut new = old.clone();
        let marker = Marker {
            label: "Inside".into(),
            public: false,
            position: point(0.0, 0.0),
        };
        new.markers.insert("point".into(), marker);
        assert!(touches("keep", &old, &new).unwrap());
        assert!(touches("keep", &new, &old).unwrap());
        new.markers.get_mut("point").unwrap().position = point(1.0, 1.0);
        assert!(!touches("keep", &old, &new).unwrap());
        new.paths
            .insert("crossing".into(), vec![point(-3.0, 0.0), point(3.0, 0.0)]);
        assert!(touches("keep", &old, &new).unwrap());
        new.paths.clear();
        new.regions.insert("overlay".into(), region.clone());
        assert!(touches("keep", &old, &new).unwrap());
    }

    #[test]
    fn prepared_metadata_rechecks_the_head_inside_the_writer() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let maps = MapStore::new(store.clone());
        let base = maps.stage_new(Generator::Flat).unwrap();
        let map = store
            .write(|tx| Ok(maps.create(tx, "a", "Arena", None, &base)?.id))
            .unwrap();
        let edit = MetadataEdit {
            map,
            branch: "main".into(),
            revision: base.id(),
            metadata: protected(),
        };
        let staged = edit.prepare(&maps, "a", "writer").unwrap();
        let mut winner = MapMetadata::default();
        winner.players.max += 1;
        let head = maps
            .update_metadata("a", map, "main", base.id(), &winner)
            .unwrap();
        let rejected = store.write(|tx| Ok(staged.commit(tx)?)).unwrap_err();
        assert!(matches!(
            WorldError::from(rejected),
            WorldError::StaleRevision { expected, current }
                if expected == base.id() && current == head
        ));
        assert!(matches!(
            edit.prepare(&maps, "a", "writer"),
            Err(WorldError::StaleRevision { expected, current })
                if expected == base.id() && current == head
        ));
        assert_eq!(maps.get("a", map).unwrap().revision("main").unwrap(), head);
        assert_eq!(maps.metadata(head).unwrap(), winner);
    }

    #[test]
    fn stale_edit_cannot_reveal_a_newly_protected_head() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let maps = MapStore::new(store.clone());
        let base = maps.stage_new(Generator::Flat).unwrap();
        let map = store
            .write(|tx| Ok(maps.create(tx, "a", "Arena", None, &base)?.id))
            .unwrap();
        let policy: MapPolicy = serde_json::from_value(json!({
            "map":map,"version":0,
            "policy":{
                "world":{"admin":["admin","read","edit"],"writer":["read","edit"]},
                "regions":{"keep":{"admin":["admin","read","edit"]}}
            }
        }))
        .unwrap();
        store
            .write(|tx| Ok(policy.commit(tx, "a", "admin")?))
            .unwrap();
        let edit = MetadataEdit {
            map,
            branch: "main".into(),
            revision: base.id(),
            metadata: MapMetadata::default(),
        };
        let staged = edit.prepare(&maps, "a", "writer").unwrap();
        let other = MetadataEdit {
            metadata: protected(),
            ..edit.clone()
        }
        .prepare(&maps, "a", "admin")
        .unwrap();
        let head = store.write(|tx| Ok(other.commit(tx)?)).unwrap();
        assert!(matches!(
            edit.prepare(&maps, "a", "writer"),
            Err(WorldError::Conflict)
        ));
        assert!(matches!(
            WorldError::from(store.write(|tx| Ok(staged.commit(tx)?)).unwrap_err()),
            WorldError::Conflict
        ));
        assert!(matches!(
            edit.prepare(&maps, "a", "admin"),
            Err(WorldError::StaleRevision { current, .. }) if current == head
        ));
    }

    #[test]
    fn policy_change_fences_staged_edits_and_restricts_whole_world_actions() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let maps = MapStore::new(store.clone());
        let source = maps.stage_new(Generator::Flat).unwrap();
        let prepared = maps.stage_metadata(source.id(), &protected()).unwrap();
        let map = store
            .write(|tx| Ok(maps.create(tx, "a", "Arena", None, &prepared)?.id))
            .unwrap();
        let edit = MetadataEdit {
            map,
            branch: "main".into(),
            revision: prepared.id(),
            metadata: protected(),
        };
        let staged = edit.prepare(&maps, "a", "writer").unwrap();
        let trusted = edit.prepare_as(&maps, "a", None).unwrap();
        let archive = MapEdit::Archive {
            map,
            archived: true,
        };
        let before_restriction = archive.clone().prepare(&maps, "a").unwrap();
        let policy: MapPolicy = serde_json::from_value(json!({
            "map":map,"version":0,
            "policy":{
                "world":{"admin":["admin"], "writer":["edit","review","release"]},
                "regions":{"keep":{"admin":["admin"], "writer":["review"]}}
            }
        }))
        .unwrap();
        store
            .write(|tx| Ok(policy.commit(tx, "a", "admin")?))
            .unwrap();
        assert!(store.write(|tx| Ok(staged.commit(tx)?)).is_err());
        assert!(matches!(
            WorldError::from(store.write(|tx| Ok(trusted.commit(tx)?)).unwrap_err()),
            WorldError::Forbidden
        ));
        assert!(
            store
                .write(|tx| Ok(before_restriction.commit(&maps, tx)?))
                .is_err()
        );
        assert!(matches!(
            archive.clone().prepare(&maps, "a"),
            Err(WorldError::Forbidden)
        ));
        assert!(matches!(
            archive.clone().prepare_for(&maps, "a", "writer"),
            Err(WorldError::Forbidden)
        ));
        archive.prepare_for(&maps, "a", "admin").unwrap();
        assert!(matches!(
            maps.update_metadata("a", map, "main", prepared.id(), &protected()),
            Err(WorldError::Forbidden)
        ));
        assert_eq!(
            maps.get("a", map).unwrap().revision("main").unwrap(),
            prepared.id()
        );
        let check = |scope, action| {
            store
                .read(|tx| Ok(maps.authorize_map(tx, scope, map, "writer", action, prepared.id())))
                .unwrap()
        };
        check("a", MapAction::Review).unwrap();
        assert!(matches!(
            check("a", MapAction::Release),
            Err(WorldError::Forbidden)
        ));
        assert!(matches!(
            check("b", MapAction::Review),
            Err(WorldError::NotFound)
        ));
    }
}
