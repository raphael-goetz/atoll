//! Shared validation for Studio, authored revisions and frozen releases.
//!
//! Use [check] with an installed [Schema], the current actor's effective
//! capabilities and the exact target revisions selected for the release.
//! No lookup falls back to a live head. The browser build has no store,
//! networking, wall clock or game engine dependencies.

use std::{collections::BTreeMap, sync::LazyLock};

use atoll_types::ContentId;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value as Json;

use super::{
    ACTIONS, BINDINGS, BindingCatalog, FURNITURE, Furniture, GAME, GROUPS, Game, HOLOGRAM,
    Hologram, KIT, Kit, MAP, MENU, Map, Menu, NETWORK_SETTINGS, NPC, NetworkSettings, Npc, Problem,
    REWARD, Reward,
};
use crate::{Dependency, Schema, canonical_json};

/// A live revision in the candidate snapshot. Keys are permanent content IDs.
#[derive(Clone, Debug, Serialize, Deserialize, schemars::JsonSchema)]
pub struct Target {
    /// Registered family.
    pub schema: String,
    /// Exact schema version.
    pub schema_version: u32,
    /// Exact, one-based revision.
    pub revision: u64,
    /// Normalized content of this revision.
    pub payload: Json,
}

/// Supply a single immutable snapshot, excluding retired entries.
pub type Targets = BTreeMap<ContentId, Target>;

pub(super) fn escape(key: &str) -> String {
    key.replace('~', "~0").replace('/', "~1")
}

pub(super) fn name(key: &str) -> bool {
    key.len() <= 64 && crate::model::valid_component(key)
}

pub(super) fn decode<T: DeserializeOwned>(payload: &Json) -> Result<T, Problem> {
    use serde_path_to_error::Segment;
    serde_path_to_error::deserialize(payload).map_err(|error| {
        let mut path = String::new();
        for segment in error.path() {
            match segment {
                Segment::Seq { index } => path.push_str(&format!("/{index}")),
                Segment::Map { key } => path.push_str(&format!("/{}", escape(key))),
                Segment::Enum { .. } | Segment::Unknown => {}
            }
        }
        Problem::new(path, "match the declared field type and format")
    })
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn supported(id: &str, version: u32) -> bool {
    match id {
        GAME | MAP | KIT | REWARD | NETWORK_SETTINGS | MENU | NPC | HOLOGRAM => true,
        // An earlier entry is a shape alone. Releases may keep it, and
        // servers leave it out.
        FURNITURE => version >= super::FURNITURE_VERSION,
        _ => false,
    }
}

/// Validate a complete editor payload and its direct references. Run for each
/// edited entry and its dependents. Always repeat on the authoritative server.
/// For game edits within a version, also call [Game::compatible] on the prior
/// definition. [Game::settings_json_schema] describes its dynamic fields.
pub fn check(
    schema: &Schema,
    payload: &Json,
    targets: &Targets,
    allows: &dyn Fn(&str) -> bool,
) -> Result<Vec<Dependency>, Problem> {
    let bytes = canonical_json(payload).map_err(|_| Problem::new("", "cannot encode payload"))?;
    let payload =
        serde_json::from_slice(&bytes).map_err(|_| Problem::new("", "cannot decode payload"))?;
    schema.validate_shape(&payload).map_err(|error| {
        Problem::new(
            error.details["path"].as_str().unwrap_or_default(),
            error.message,
        )
    })?;
    let edges = local(schema, &payload, allows)?;
    resolved(&schema.id, &payload, &edges, targets)?;
    Ok(edges)
}

fn catalog<T: DeserializeOwned>(schema: &Schema, key: &str) -> Result<T, Problem> {
    T::deserialize(&schema.json_schema[key]).map_err(|_| {
        Problem::new(
            format!("/schema/{key}"),
            "install the trusted binding catalog",
        )
    })
}

// Authoring can extract references before a release has selected its pins.
// Version upgrades still pass the same safety checks, even for custom schemas.
pub(crate) fn local(
    schema: &Schema,
    payload: &Json,
    allows: &dyn Fn(&str) -> bool,
) -> Result<Vec<Dependency>, Problem> {
    match schema.id.as_str() {
        GAME => decode::<Game>(&super::game_payload(schema.version, payload))?.validate(),
        MAP => decode::<Map>(payload)?.validate().map(|()| Vec::new()),
        NETWORK_SETTINGS => {
            let groups: Option<_> = catalog(schema, GROUPS)?;
            decode::<NetworkSettings>(payload)?.validate(groups.as_ref())
        }
        KIT => decode::<Kit>(payload)?.validate(),
        REWARD => decode::<Reward>(payload)?.validate(),
        MENU => decode::<Menu>(payload)?.validate(
            &catalog(schema, ACTIONS)?,
            &catalog(schema, BINDINGS)?,
            allows,
        ),
        NPC => decode::<Npc>(payload)?.validate(
            &catalog(schema, ACTIONS)?,
            &catalog(schema, BINDINGS)?,
            allows,
        ),
        FURNITURE => decode::<Furniture>(payload)?.validate(&catalog(schema, ACTIONS)?, allows),
        HOLOGRAM => decode::<Hologram>(payload)?.validate(
            &catalog(schema, ACTIONS)?,
            &catalog(schema, BINDINGS)?,
            allows,
        ),
        _ => Err(Problem::new(
            "/schema",
            "select a gameplay or network definition",
        )),
    }
}

/// Latest native reader for this family. Other definitions use the
/// network's published schema and the generic JSON reader.
pub fn native_version(family: &str) -> Option<u32> {
    static VERSIONS: LazyLock<BTreeMap<String, u32>> = LazyLock::new(|| {
        BindingCatalog::default()
            .schemas()
            .into_iter()
            .map(|schema| (schema.id, schema.version))
            .collect()
    });
    VERSIONS.get(family).copied()
}

impl Target {
    pub(super) fn matches(&self, family: &str) -> bool {
        self.schema == family
            && self.revision > 0
            && self.schema_version > 0
            && native_version(family).is_none_or(|latest| self.schema_version <= latest)
    }
}

fn resolved(
    id: &str,
    payload: &Json,
    edges: &[Dependency],
    targets: &Targets,
) -> Result<(), Problem> {
    for edge in edges {
        if targets
            .get(&edge.id)
            .is_none_or(|target| !target.matches(&edge.schema))
        {
            return Err(Problem::new(
                &edge.path,
                "select a live revision of the required family in a version this build knows",
            ));
        }
    }
    match id {
        GAME => decode::<Game>(payload)?.check_resolved(targets),
        KIT => decode::<Kit>(payload)?.check_resolved(targets),
        REWARD => decode::<Reward>(payload)?.check_resolved(targets),
        MENU => decode::<Menu>(payload)?.check_resolved(targets),
        NPC => decode::<Npc>(payload)?.check_resolved(targets),
        FURNITURE => decode::<Furniture>(payload)?.check_resolved(targets),
        HOLOGRAM => decode::<Hologram>(payload)?.check_resolved(targets),
        _ => Ok(()),
    }
}

#[cfg(not(target_arch = "wasm32"))]
mod native {
    use atoll_store::Storage;

    use super::*;
    use crate::{ContentRevision, Kraken, RevisionMetadata};

    impl From<&ContentRevision> for Target {
        fn from(row: &ContentRevision) -> Self {
            Self {
                schema: row.schema.clone(),
                schema_version: row.schema_version,
                revision: row.revision,
                payload: row.payload.clone(),
            }
        }
    }

    impl<S: Storage> Kraken<S> {
        pub(crate) fn check_game_update(
            &self,
            current: &RevisionMetadata,
            schema: &Schema,
            next: &Json,
        ) -> crate::Result<()> {
            if current.schema != GAME {
                return Ok(());
            }
            schema.check_migration(current.id, current.schema_version)?;
            if current.schema_version == schema.version
                || schema.version == crate::builtin::GAME_VERSION
            {
                let previous = self.payload(current.digest)?;
                decode::<Game>(&crate::builtin::game_payload(
                    current.schema_version,
                    &previous,
                ))
                .and_then(|game| {
                    game.compatible(&decode(&crate::builtin::game_payload(
                        schema.version,
                        next,
                    ))?)
                })
                .map_err(|problem| problem.api(current.id))?;
            }
            Ok(())
        }
    }

    // Hydrate only rows involved in these checks, once per snapshot. In
    // particular never substitute an authoring head for an inherited pin.
    pub(crate) fn check_graph<P>(
        rows: &BTreeMap<ContentId, ContentRevision<P>>,
        mut load: impl FnMut(&ContentRevision<P>) -> crate::Result<Json>,
    ) -> crate::Result<()> {
        // Scenes are not gameplay definitions. Check their frozen revisions
        // here too, including inherited pins and changes made before the cap.
        let mut automatic = 0;
        for row in rows
            .values()
            .filter(|row| row.schema == crate::builtin::SCENE && !row.tombstone)
        {
            let payload = load(row)?;
            if payload["starts"].is_null() {
                continue;
            }
            automatic += 1;
            if automatic > atoll_content::MAX_AUTOMATIC_SCENES {
                return Err(Problem::new(
                    "/starts",
                    "A release can have up to 32 automatic scenes",
                )
                .api(row.id));
            }
            let scene = decode::<atoll_content::Scene>(&payload).map_err(|p| p.api(row.id))?;
            if let Some(issue) = scene
                .analyze()
                .1
                .into_iter()
                .find(|d| d.severity == atoll_content::Severity::Error)
            {
                return Err(Problem::new(issue.path, issue.message).api(row.id));
            }
        }
        let mut targets = Targets::new();
        let checked = || {
            rows.values()
                .filter(|row| supported(&row.schema, row.schema_version))
        };
        for row in checked() {
            for id in std::iter::once(row.id).chain(row.dependencies.iter().map(|edge| edge.id)) {
                if let std::collections::btree_map::Entry::Vacant(slot) = targets.entry(id)
                    && let Some(target) = rows.get(&id).filter(|r| !r.tombstone)
                {
                    slot.insert(Target {
                        schema: target.schema.clone(),
                        schema_version: target.schema_version,
                        revision: target.revision,
                        payload: load(target)?,
                    });
                }
            }
        }
        for row in checked() {
            let target = targets
                .get(&row.id)
                .ok_or_else(|| Problem::new("/revision", "select a live revision").api(row.id))?;
            resolved(&row.schema, &target.payload, &row.dependencies, &targets)
                .map_err(|problem| problem.api(row.id))?;
        }
        crate::builtin::check_places(&targets).map_err(|(id, problem)| problem.api(id))?;
        crate::builtin::check_items(&targets).map_err(|(id, problem)| problem.api(id))
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) use native::check_graph;
