//! A source branch is read only when the creator selects it. The game owns a
//! separate map and publication. Repeating a scaffold uses the immutable pin.

use atoll_store::{BlobId, ReadTransaction, Storage};
use atoll_types::{
    ApiError, ErrorCode,
    game::{check_places, check_places_with},
};
use atoll_world::{GameArena, MapAction, MapEdit, MapId, MapMetadata, MapStore, WorldError};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{
    Record, Template, Values, conflict,
    definition::{BotMap, PinnedBlocks, pinned_blocks},
    lab,
    template::{Issue, refuse},
};
use crate::{Context, WriteServices};

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(untagged, deny_unknown_fields)]
pub(super) enum Choice {
    /// Use the last save on this branch.
    Saved {
        map: MapId,
        branch: String,
        /// Refuse a newer save than the one the creator saw.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[schemars(with = "Option<String>")]
        revision: Option<BlobId>,
    },
    Built(Built),
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(super) enum Built {
    Template,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub(super) struct Pin {
    pub(super) map: MapId,
    branch: String,
    #[schemars(with = "String")]
    pub(super) revision: BlobId,
}

#[derive(Debug, Serialize, JsonSchema)]
pub(super) struct View {
    map: MapId,
    branch: String,
    #[schemars(with = "String")]
    revision: BlobId,
    /// Minimum roster supported by the pinned revision.
    minimum: u32,
    /// The branch has moved since this version was selected.
    newer: bool,
}

impl View {
    pub(super) fn pin(&self) -> Pin {
        Pin {
            map: self.map,
            branch: self.branch.clone(),
            revision: self.revision,
        }
    }
}

fn store(ctx: &Context) -> Result<MapStore, ApiError> {
    Ok(MapStore::new(ctx.service::<WriteServices>()?.store.clone()))
}

fn inaccessible(error: WorldError) -> ApiError {
    match error {
        WorldError::NotFound | WorldError::Forbidden => ApiError::new(
            ErrorCode::Forbidden,
            "Choose a map and branch you can read.",
        ),
        other => other.into(),
    }
}

impl Pin {
    pub(super) fn edit(&self, name: &str) -> MapEdit {
        MapEdit::CloneMap {
            map: self.map,
            branch: self.branch.clone(),
            name: name.into(),
            category: Some("Games".into()),
        }
    }

    pub(super) fn authorize(
        &self,
        ctx: &Context,
        tx: &impl ReadTransaction,
    ) -> Result<(), ApiError> {
        let p = &ctx.principal;
        p.authorize("maps.read", None)?;
        store(ctx)?
            .authorize_map(
                tx,
                &p.scope,
                self.map,
                &p.id,
                MapAction::Read,
                self.revision,
            )
            .map_err(inaccessible)
    }

    pub(super) fn view(&self, ctx: &Context, tx: &impl ReadTransaction) -> Result<View, ApiError> {
        let p = &ctx.principal;
        let head = store(ctx)?
            .authorize_branch(tx, &p.scope, self.map, &self.branch, &p.id, MapAction::Read)
            .map_err(inaccessible)?;
        let minimum = store(ctx)?.metadata(self.revision)?.players.min;
        Ok(View {
            map: self.map,
            branch: self.branch.clone(),
            revision: self.revision,
            minimum,
            newer: head != self.revision,
        })
    }
}

/// Also bind the plan to the source access policy, including region grants.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub(super) struct Selection {
    pub(super) pin: Pin,
    policy: u64,
}

pub(super) fn select(
    ctx: &Context,
    tx: &impl ReadTransaction,
    known: Option<&Record>,
    template: Template,
    choice: Option<&Choice>,
    name: &str,
) -> Result<Option<Selection>, ApiError> {
    let saved = known.and_then(|game| game.source_map.as_ref());
    if let Some(game) = known {
        game.authorize(ctx, tx)?;
    }
    let (map, branch, expected) = match choice {
        Some(Choice::Saved {
            map,
            branch,
            revision,
        }) => (*map, branch, *revision),
        Some(Choice::Built(_)) => return Ok(None),
        None => match saved {
            Some(pin) => (pin.map, &pin.branch, None),
            None => return Ok(None),
        },
    };
    if template.map_places().is_empty() {
        return Err(refuse(&[Issue::new(
            "/map",
            "This template uses only the map it builds.",
        )]));
    }
    let p = &ctx.principal;
    p.authorize("maps.read", None)?;
    p.authorize("maps.write", None)?;
    let maps = store(ctx)?;
    let revision = if let (None, Some(pin)) = (choice, saved) {
        pin.revision
    } else {
        maps.authorize_branch(tx, &p.scope, map, branch, &p.id, MapAction::Read)
            .map_err(inaccessible)?
    };
    let pin = Pin {
        map,
        branch: branch.clone(),
        revision,
    };
    // A copy exposes the full document. Check every branch just as map.clone does.
    let edit = pin.edit(name);
    let policy = maps
        .authorize_edit(tx, &p.scope, &p.id, &edit)
        .map_err(inaccessible)?;
    if saved != Some(&pin) {
        edit.observe(tx, &p.scope)
            .map_err(crate::maps::diagnostic)?;
    }
    if expected.is_some_and(|id| id != revision) {
        return Err(conflict(
            "The map changed. Check its places and choose the saved version again.",
        ));
    }
    Ok(Some(Selection { pin, policy }))
}

/// The picker checks the same immutable head as scaffold. Repeat copy access
/// in the read's audit transaction before returning any result.
pub(crate) fn preview_places(
    ctx: &Context,
    map: MapId,
    branch: String,
    revision: BlobId,
    template: Template,
    metadata: &MapMetadata,
) -> Result<(Option<String>, crate::ReadCheck), ApiError> {
    let choice = Choice::Saved {
        map,
        branch,
        revision: Some(revision),
    };
    let check: crate::ReadCheck = std::sync::Arc::new(move |ctx, tx| {
        select(ctx, tx, None, template, Some(&choice), "Game").map(drop)
    });
    let store = &ctx.service::<WriteServices>()?.store;
    store.read(|tx| Ok(check(ctx, &atoll_store::View::Snapshot(tx))?))?;
    let problem = match checked_blocks(ctx, template, revision, metadata) {
        Ok(blocks) if template == Template::GhostHouse => {
            super::template::check_vaults(metadata, |at| blocks.get(&at), None)
                .err()
                .map(|issue| refuse(&[issue]).message)
        }
        Ok(_) => None,
        Err(e) if e.code == ErrorCode::InvalidInput => Some(e.message),
        Err(e) => return Err(e),
    };
    Ok((problem, check))
}

fn checked_blocks(
    ctx: &Context,
    template: Template,
    revision: BlobId,
    metadata: &MapMetadata,
) -> Result<PinnedBlocks, ApiError> {
    let rules = template.map_places();
    let document = crate::encode(metadata)?;
    let invalid =
        |e: atoll_types::game::PlaceProblems| refuse(&[Issue::new("/map", e.to_string())]);
    // An empty, unbuilt world has no terrain files yet. Show the builder
    // the missing places even before the first save in Build.
    if metadata.markers.is_empty() {
        check_places(&rules, &document).map_err(invalid)?;
    }
    let blocks = pinned_blocks(&ctx.service::<WriteServices>()?.store, revision)?;
    check_places_with(&rules, &document, |at| blocks.can_stand(at)).map_err(invalid)?;
    Ok(blocks)
}

impl Selection {
    pub(super) fn metadata(
        &self,
        ctx: &Context,
        template: Template,
        values: &Values,
        explicit_players: bool,
    ) -> Result<(BotMap, GameArena), ApiError> {
        let revision = self.pin.revision;
        let maps = store(ctx)?;
        let metadata = maps.metadata(revision)?;
        let invalid = |message| refuse(&[Issue::new("/map", message)]);
        let blocks = checked_blocks(ctx, template, revision, &metadata)?;
        let limits = metadata.players;
        if let Some(players) = values.players
            && (players < limits.min || (explicit_players && players > limits.max))
        {
            return Err(refuse(&[Issue::new(
                "/values/players",
                format!(
                    "Choose {} to {} places per round for this map.",
                    limits.min, limits.max
                ),
            )]));
        }
        // Carry the verified graph into the copy and publication. Only the
        // component still needs checking when it arrives with the writer.
        if values.dynamic_light == Some(true) {
            atoll_control::check_lit_match(&ctx.service::<WriteServices>()?.store, revision)?;
        }
        let arena = maps
            .prepare_game_arena(&blocks.snapshot, lab(ctx)?.runtime().pin)
            .map_err(|error| match error {
                WorldError::Invalid { path, reason } if path.starts_with("/spawns/") => {
                    let name = path.split('/').nth(2).unwrap_or_default();
                    invalid(format!("Check the floor and space at {name}. {reason}."))
                }
                other => crate::maps::diagnostic(other),
            })?;
        Ok((
            BotMap {
                metadata,
                blocks: Some(blocks),
            },
            arena,
        ))
    }
}
