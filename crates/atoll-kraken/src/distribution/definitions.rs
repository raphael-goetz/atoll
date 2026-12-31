//! Release-local inputs for a single call or match. Follow concrete edges,
//! never a key lookup or a mutable authoring head.

use std::collections::BTreeMap;

use atoll_part::Kind;
use atoll_store::Storage;
use atoll_types::{ApiError, ContentId, ErrorCode, ReleaseId};
use serde::Serialize;

use super::{Grant, grant::denied};
use crate::{ContentRevision, Kraken, ReleaseManifest, Result, RevisionRef, schema::invalid};

/// A settings entry and exactly the definitions it references, deduplicated
/// by ID. Serialize this value for the match-steps world's start call.
#[derive(Debug, Serialize)]
pub struct PinnedDefinitions {
    /// Release shared by every row, including secondary references.
    pub release: ReleaseId,
    /// The entry selected by the host.
    pub root: RevisionRef,
    /// Concrete paths and targets, including the root's typed JSON payload.
    pub entries: BTreeMap<ContentId, ContentRevision>,
}

/// One definition in the service world's delivery record.
#[derive(Debug, Serialize)]
pub struct ServiceDefinition {
    /// Full family ID.
    pub kind: String,
    /// Permanent content identity.
    pub id: String,
    /// Schema version, independent of the entry revision.
    pub schema: u32,
    /// Decimal revision of this entry.
    pub revision: String,
    /// Canonical payload digest.
    pub digest: String,
    /// Canonical JSON, as required by the service interface.
    pub value: String,
}

fn missing() -> ApiError {
    ApiError::new(
        ErrorCode::NotFound,
        "The requested definition is unavailable in this release",
    )
}

impl PinnedDefinitions {
    // Limit a guest's input independently of the size of the network. The
    // stack holds identities, not paths, even for many repeated references.
    // Follow only references to wanted types.
    pub(crate) fn resolve(
        release: ReleaseId,
        root: RevisionRef,
        family: &str,
        wanted: impl Fn(&str) -> bool,
        mut load: impl FnMut(ContentId) -> Result<ContentRevision>,
    ) -> Result<Self> {
        let mut entries = BTreeMap::new();
        let mut whole = true;
        let mut remaining = 4 * 1024 * 1024usize;
        let mut pending = BTreeMap::from([(root.id, family.to_owned())]);
        let too_large =
            || invalid("A guest can read up to 1024 definitions and 4 MiB of JSON per delivery");
        while let Some((id, kind)) = pending.pop_first() {
            if entries.len() >= 1024 {
                return Err(too_large());
            }
            let row = load(id)?;
            if row.id != id
                || row.tombstone
                || row.schema != kind
                || (id == root.id && row.revision != root.revision)
            {
                return Err(missing());
            }
            let bytes = serde_json::to_vec(&row).map_err(atoll_store::Error::from)?;
            remaining = remaining.checked_sub(bytes.len()).ok_or_else(too_large)?;
            for edge in &row.dependencies {
                if !wanted(&edge.schema) {
                    whole = false;
                } else if !entries.contains_key(&edge.id) {
                    pending.insert(edge.id, edge.schema.clone());
                    if entries.len() + pending.len() > 1024 {
                        return Err(too_large());
                    }
                }
            }
            entries.insert(id, row);
        }
        // A published release was checked as a whole. Here some references
        // can lead out of what the guest gets.
        if whole {
            crate::graph::validate_graph(&entries)?;
        }
        Ok(Self {
            release,
            root,
            entries,
        })
    }

    /// Resolve a particular occurrence, even if other rows name the same target.
    pub fn target(&self, source: ContentId, path: &str) -> Option<&ContentRevision> {
        let edge = self
            .entries
            .get(&source)?
            .dependencies
            .iter()
            .find(|edge| edge.path == path)?;
        self.entries
            .get(&edge.id)
            .filter(|row| row.schema == edge.schema)
    }

    /// Encode checked inputs for the existing match-steps start function.
    pub fn settings_json(&self) -> Result<String> {
        Ok(serde_json::to_string(self).map_err(atoll_store::Error::from)?)
    }
}

impl Grant {
    /// Resolve only the requested entry's graph on demand. A component's
    /// definitions declaration narrows the effective network grant: an entry
    /// of a type that it does not name is left out, with everything that only
    /// such an entry leads to. A field-limited read cannot supply a whole
    /// definition to a service.
    /// The caller binds the grant, exact release and root to the authenticated
    /// delivery, and must recheck authorization before committing effects.
    pub fn service_definitions<S: Storage>(
        &self,
        cms: &Kraken<S>,
        release: ReleaseId,
        root: RevisionRef,
        family: &str,
        service: &Kind,
    ) -> Result<Vec<ServiceDefinition>> {
        self.check()?;
        self.released_definitions(cms, &cms.release(release)?, root, family, service)
    }

    /// Like [Self::service_definitions], with a manifest of this network that
    /// the caller has read. It names the whole content, so a caller with many
    /// entries of one release should parse it once.
    pub fn released_definitions<S: Storage>(
        &self,
        cms: &Kraken<S>,
        manifest: &ReleaseManifest,
        root: RevisionRef,
        family: &str,
        service: &Kind,
    ) -> Result<Vec<ServiceDefinition>> {
        let Kind::Service { definitions, .. } = service else {
            return Err(invalid("Select a service"));
        };
        let hello = self.hello();
        self.projection(cms.network, &hello)?;
        if manifest.environment != self.environment {
            return Err(denied());
        }
        let named = |schema: &str| definitions.iter().any(|own| own == schema);
        let pins = PinnedDefinitions::resolve(manifest.release, root, family, named, |id| {
            let row = manifest.content.get(&id).ok_or_else(denied)?;
            if !named(&row.schema)
                || !self
                    .matching(row, &hello)
                    .any(|rule| rule.fields.is_empty())
            {
                return Err(denied());
            }
            Ok(row.clone().attach(cms.payload(row.digest)?))
        })?;
        let rows = pins
            .entries
            .into_values()
            .map(|row| {
                let bytes =
                    crate::canonical_json(&row.payload).map_err(atoll_store::Error::from)?;
                Ok(ServiceDefinition {
                    kind: row.schema,
                    id: row.id.to_string(),
                    schema: row.schema_version,
                    revision: row.revision.to_string(),
                    digest: row.digest.to_string(),
                    value: String::from_utf8(bytes)
                        .map_err(|_| invalid("Invalid definition text"))?,
                })
            })
            .collect::<Result<_>>()?;
        self.check()?;
        Ok(rows)
    }
}

#[cfg(feature = "client")]
impl crate::client::View {
    /// Pin exactly one graph at its effective activation boundary. Prepare
    /// the guest inputs outside the tick, then keep them for the whole match.
    pub fn pin(&self, root: RevisionRef, family: &str) -> Result<PinnedDefinitions> {
        let release = self.release_for(root.id).ok_or_else(missing)?;
        PinnedDefinitions::resolve(
            release,
            root,
            family,
            |_| true,
            |id| {
                self.definition(id)
                    .filter(|_| self.release_for(id) == Some(release))
                    .cloned()
                    .ok_or_else(missing)
            },
        )
    }

    /// The settings family comes from the checked match contribution. The
    /// selected revision and its typed dependencies come from this view.
    pub fn game_settings(&self, game: &Kind, root: RevisionRef) -> Result<PinnedDefinitions> {
        let Kind::Game { settings, .. } = game else {
            return Err(invalid("Select a game"));
        };
        self.pin(root, settings)
    }
}
