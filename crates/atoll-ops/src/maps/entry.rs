//! The content entry of a published map without a game, such as the map of a
//! lobby. Places and other entries point to it, and a click there is proven
//! by the map that the server really runs, exactly as on an arena. A game
//! brings the entry of its own map when it is launched.

use std::{collections::BTreeMap, sync::Arc, time::Duration};

use atoll_kraken::{
    ContentKey, DraftId,
    builtin::{MAP, MAP_VERSION, Map},
    operations::{Change as _, DraftBatch, InstallGameplaySchemas},
};
use atoll_store::{ReadTransaction, Storage, WriteTx};
use atoll_types::{ApiError, ContentId, ErrorCode};
use atoll_world::{MapId, MapReleaseId};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{diagnostic, maps};
use crate::{
    Context, Impact, Mutation, Operation, Preview, RegistrationError, Registry, Risk,
    WriteServices,
    games::attribution,
    kraken::{self, EDIT},
};

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct EntryInput {
    /// Published map.
    map: MapId,
    /// The publication that servers run.
    release: MapReleaseId,
    /// Name of a new entry, such as `lobby:main`. Left out, it follows the
    /// name of the map. A map that already has an entry keeps its name.
    key: Option<ContentKey>,
    /// Draft to extend. Left out, a new one opens.
    draft_id: Option<DraftId>,
}

#[derive(Serialize, JsonSchema)]
struct EntryDraft {
    /// Submit this draft for review together with the places that need it.
    draft_id: DraftId,
    /// Expected version for kraken.review.request.
    edit_version: u64,
    /// The entry, to select where a place asks for its map.
    entry: ContentId,
    /// Its name.
    key: ContentKey,
}

struct SaveEntry;

// Checking the terrain takes a while. The publication can never change.
struct Checked(Result<Arc<Found>, ApiError>);

struct Found {
    map: Map,
    /// What builders call the map.
    name: String,
    /// Name of the entry that this map has already.
    key: Option<ContentKey>,
}

fn read(ctx: &Context, input: &EntryInput, tx: &impl ReadTransaction) -> Result<(), ApiError> {
    ctx.principal.authorize("maps.read", None)?;
    let who = &ctx.principal;
    maps(ctx)?
        .map_release(tx, &who.scope, &who.id, input.map, input.release)
        .map_err(diagnostic)?;
    Ok(())
}

fn find(ctx: &Context, input: &EntryInput) -> Result<Found, ApiError> {
    let cms = kraken::service(ctx)?;
    let who = &ctx.principal;
    let map = cms.map_projection(&who.id, input.map, input.release)?;
    if map.component.is_some() {
        return Err(ApiError::new(
            ErrorCode::Conflict,
            "This map belongs to a game. Launch the game to add its map to the content.",
        ));
    }
    let record = maps(ctx)?.get(&who.scope, input.map).map_err(diagnostic)?;
    Ok(Found {
        map,
        name: record.name,
        key: cms.get(identity(input.map), None)?.map(|row| row.key),
    })
}

/// One entry per map, whatever it is called.
fn identity(map: MapId) -> ContentId {
    let digest = blake3::derive_key("atoll map entry v1", map.to_string().as_bytes());
    let mut id = [0; 16];
    id.copy_from_slice(&digest[..16]);
    ContentId::from_ulid(u128::from_be_bytes(id).into())
}

/// The name of the entry. A new one gets the first free name after the map.
fn key(
    tx: &impl ReadTransaction,
    input: &EntryInput,
    batch: &DraftBatch,
    found: &Found,
) -> Result<ContentKey, ApiError> {
    let pending = batch.pending();
    let known = pending.get(&identity(input.map)).map(|row| &row.key);
    if let Some(key) = known.or(found.key.as_ref()).or(input.key.as_ref()) {
        return Ok(key.clone());
    }
    let words = found
        .name
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join("_");
    let base = words.get(..48).unwrap_or(&words).to_ascii_lowercase();
    let base = if base.is_empty() { "map" } else { &base };
    for n in 1..100 {
        let name = match n {
            1 => format!("maps:{base}"),
            n => format!("maps:{base}_{n}"),
        };
        let Ok(key) = name.parse::<ContentKey>() else {
            break;
        };
        if batch.lookup(tx, &key)?.is_none() && !pending.values().any(|row| row.key == key) {
            return Ok(key);
        }
    }
    let mut error = ApiError::new(ErrorCode::InvalidInput, "Choose a name for this map");
    error.details = json!({"path": "/key"});
    Err(error)
}

impl Operation for SaveEntry {
    type Input = EntryInput;
    type Output = EntryDraft;
    const NAME: &'static str = "map.entry.save";
    const SUMMARY: &'static str = "Make a published map available to places in the content";
    const DESCRIPTION: &'static str = "Write the map of a lobby, or another published map without a game, to a dev draft as an atoll.map entry. A place can then point to it. Run it again after publishing a new version of the map. A game adds its own map when it is launched.";
    const CAPABILITY: &'static str = EDIT;
    const RISK: Risk = Risk::Write;
    const IDEMPOTENT: bool = false;
}

impl Mutation for SaveEntry {
    fn related_grants(_: &EntryInput, _: &impl ReadTransaction) -> Result<Vec<String>, ApiError> {
        Ok(vec!["maps.read".into()])
    }

    fn prepare(&self, ctx: &Context, input: &EntryInput) -> Result<Context, ApiError> {
        let store = &ctx.service::<WriteServices>()?.store;
        store.read(|tx| Ok(read(ctx, input, tx)))??;
        let checked = Checked(find(ctx, input).map(Arc::new));
        Ok(ctx.clone().with_service(checked))
    }

    fn preview(
        &self,
        ctx: &Context,
        input: &EntryInput,
        tx: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        read(ctx, input, tx)?;
        let found = match ctx.service::<Checked>() {
            Ok(checked) => checked.0.clone()?,
            Err(_) => Arc::new(find(ctx, input)?),
        };
        let cms = kraken::service(ctx)?;
        let batch = DraftBatch::load(tx, &cms, input.draft_id)?;
        let id = identity(input.map);
        let key = key(tx, input, &batch, &found)?;
        let payload = crate::encode(&found.map)?;
        batch.preview_builtin(tx, &cms, id, key.clone(), (MAP, MAP_VERSION), &payload)?;
        Ok(Preview {
            observed: json!({"draft": batch.observed()?, "release": input.release, "key": key}),
            impact: Impact {
                resources: vec![id.to_string()],
                changes: json!({
                    "entry": id, "key": key, "map": input.map, "release": input.release,
                    "dimensions": found.map.dimensions.keys().collect::<Vec<_>>(),
                    "environment": "dev",
                }),
                affected_players: Some(0),
                recovery: vec!["Discard the draft to leave the content as it is.".into()],
                ..Impact::default()
            },
        })
    }

    fn apply(
        &self,
        ctx: &Context,
        input: EntryInput,
        tx: &mut WriteTx,
    ) -> Result<EntryDraft, ApiError> {
        let found = ctx.service::<Checked>()?.0.clone()?;
        let cms = kraken::service(ctx)?;
        let who = attribution(ctx)?;
        let actor = kraken::actor(ctx)?;
        InstallGameplaySchemas {}
            .preview(tx, &cms, actor)?
            .commit_audited(tx, &cms, Self::NAME, who.clone())?;
        let batch = DraftBatch::load(tx, &cms, input.draft_id)?;
        let entry = identity(input.map);
        let key = key(tx, &input, &batch, &found)?;
        let schema = batch.schema(tx, MAP, MAP_VERSION)?;
        let payload = crate::encode(&found.map)?;
        let row = batch.propose(tx, entry, key.clone(), &schema, &payload)?;
        let changes = BTreeMap::from([(entry, (row, payload))]);
        let draft = batch.save_or_open(tx, &cms, who, changes)?;
        Ok(EntryDraft {
            draft_id: draft.id,
            edit_version: draft.edit_version,
            entry,
            key,
        })
    }
}

pub(super) fn register(registry: &mut Registry) -> Result<(), RegistrationError> {
    registry.register_mutation(SaveEntry)?;
    registry.set_budget(SaveEntry::NAME, Duration::from_secs(60));
    Ok(())
}
