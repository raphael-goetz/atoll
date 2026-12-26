//! A live override for one process generation. A fresh template pin keeps the
//! component available to its node and binds round results to the same game.

use atoll_control::{
    Change, DevAction, DevCommand, DevRequest, DevTarget, GroupKind, ListInstances, ListTemplates,
    MapTemplateRef, PublishMapTemplate, Query,
};
use atoll_store::{BlobId, ReadTransaction, Storage, WriteTx};
use atoll_types::{ApiError, ErrorCode, Timestamp};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{COMPONENT_BYTES, conflict, consent, deploy, record};
use crate::{
    Context, Mutation, Operation, Preview, RegistrationError, Registry, Risk, WriteServices,
    control::boundary, kraken,
};

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ReloadInput {
    /// Running development server from instance.list.
    #[serde(flatten)]
    target: DevTarget,
    /// Use the current build pushed to this scaffolded game. Omit for a template revision.
    #[serde(default)]
    key: Option<String>,
    /// Use the game pins of this revision of the server's own template. Omit for a key.
    #[serde(default)]
    revision: Option<u64>,
    /// Restart this match's guest too, aborting its current round. Omit to keep all matches pinned.
    #[serde(default)]
    match_id: Option<u32>,
}

struct Candidate {
    request: DevRequest,
    publication: Option<(PublishMapTemplate, Vec<u8>)>,
}

impl ReloadInput {
    fn candidate(&self, ctx: &Context, tx: &impl ReadTransaction) -> Result<Candidate, ApiError> {
        let DevTarget {
            network_id,
            group_id,
            instance_id,
            generation,
        } = self.target;
        let store = &ctx.service::<WriteServices>()?.store;
        let scope = boundary(ctx)?;
        let instance = ListInstances {
            network_id,
            group_id: Some(group_id),
        }
        .query(tx, scope)?
        .into_iter()
        .find(|i| i.assignment.id == instance_id && i.assignment.generation == generation)
        .ok_or_else(|| conflict("Select the current development session"))?;
        if instance.group_kind != Some(GroupKind::Dev) {
            return Err(ApiError::new(
                ErrorCode::Forbidden,
                "Only development servers can reload games",
            ));
        }
        let template_id = instance.assignment.template_id;
        let template = ListTemplates { network_id }
            .query(tx, scope)?
            .into_iter()
            .find(|t| t.id == template_id)
            .ok_or_else(|| conflict("The server template is missing"))?;
        let assigned = template
            .revisions
            .get(&instance.assignment.revision)
            .filter(|m| m.distro == "dev" && m.game.is_some() && m.game_manifest.is_some())
            .ok_or_else(|| conflict("Choose a development server with a game"))?;
        let world = instance.runtime.as_ref().and_then(|r| r.map);
        let incompatible = || conflict("The world or runtime changed. Deploy the game instead");
        let mut publication = None;
        let (build, manifest) = match (&self.key, self.revision) {
            (Some(key), None) => {
                if kraken::network(ctx)? != network_id {
                    return Err(ApiError::new(
                        ErrorCode::Forbidden,
                        "Select this game's network",
                    ));
                }
                let known = record(tx, network_id, key)?;
                if !known
                    .servers
                    .is_some_and(|s| s.group_id == group_id && s.template_id == template_id)
                {
                    return Err(conflict("Select this game's development server"));
                }
                let now = deploy::for_release(ctx, tx, key, &known)?;
                if now.candidate.component != known.component {
                    return Err(conflict(
                        "Push the selected component with game.build.push first",
                    ));
                }
                if world != Some(now.candidate.world)
                    || now.candidate.runtime != assigned.runtime_digest
                {
                    return Err(incompatible());
                }
                let build = now.candidate.component;
                let guest = deploy::guest_bytes(key, &now)?;
                let manifest = BlobId::digest(&guest);
                let mut next = assigned.clone();
                next.game = Some(build);
                next.game_manifest = Some(manifest);
                if !template.revisions.values().any(|m| *m == next) {
                    publication = Some((
                        deploy::publication(network_id, template_id, next, &now)?,
                        guest,
                    ));
                }
                (build, manifest)
            }
            (None, Some(revision)) => {
                let next = template
                    .revisions
                    .get(&revision)
                    .ok_or_else(|| conflict("Choose a revision of this server's template"))?;
                let mut expected = assigned.clone();
                expected.game = next.game;
                expected.game_manifest = next.game_manifest;
                if next != &expected {
                    return Err(incompatible());
                }
                // A reload cannot allocate a world. Compare the two frozen
                // contracts without following a channel that may have moved
                // since this instance pinned its map.
                let contract = |revision| {
                    let target = MapTemplateRef {
                        network_id,
                        template_id,
                        revision,
                    };
                    match target.query(tx, scope) {
                        Ok(binding) => Ok(Some((binding.sources, binding.roster))),
                        Err(error) if error.code == ErrorCode::NotFound => Ok(None),
                        Err(error) => Err(error),
                    }
                };
                let current = contract(instance.assignment.revision)?;
                if (current.is_none() && assigned.map != world) || contract(revision)? != current {
                    return Err(incompatible());
                }
                next.game
                    .zip(next.game_manifest)
                    .ok_or_else(|| conflict("Choose a revision that pins a game and manifest"))?
            }
            _ => {
                return Err(ApiError::new(
                    ErrorCode::InvalidInput,
                    "Supply either a game key or a template revision",
                ));
            }
        };
        store
            .blobs()
            .clone()
            .with_max_bytes(COMPONENT_BYTES as u64)
            .verify(build)
            .map_err(|_| conflict("A verified game component of at most 8 MiB is required"))?;
        if publication.is_none() {
            store
                .blobs()
                .clone()
                .with_max_bytes(1 << 20)
                .verify(manifest)
                .map_err(|_| conflict("A verified game manifest of at most 1 MiB is required"))?;
        }
        Ok(Candidate {
            request: DevRequest {
                network_id,
                group_id,
                instance_id,
                generation,
                action: DevAction::Reload {
                    build,
                    manifest,
                    restart: self
                        .match_id
                        .map(|id| {
                            instance
                                .runtime
                                .as_ref()
                                .and_then(|r| r.dev_restart(id))
                                .ok_or_else(|| conflict("Choose a running development round"))
                        })
                        .transpose()?,
                },
            },
            publication,
        })
    }
}

struct Reload;

impl Operation for Reload {
    type Input = ReloadInput;
    type Output = DevCommand;
    const NAME: &'static str = "game.reload";
    const SUMMARY: &'static str = "Try a replacement game on one running development server";
    const DESCRIPTION: &'static str = "Choose a scaffolded game key after game.build.push or a revision of the same template. The server validates the candidate before switching new matches. Supply match_id to restart that match's guest too. Check the sequence, accepted flag and build in dev.profile.get. Restarting the process restores the deployment.";
    const CAPABILITY: &'static str = "network.write";
    const RISK: Risk = Risk::Write;
    const IDEMPOTENT: bool = false;
}

impl Mutation for Reload {
    fn normalized_input(input: &ReloadInput, _: &Value) -> Result<Value, ApiError> {
        crate::encode(input)
    }

    fn related_grants(
        input: &ReloadInput,
        _: &impl ReadTransaction,
    ) -> Result<Vec<String>, ApiError> {
        Ok(if input.key.is_some() {
            vec![
                kraken::READ.into(),
                "maps.read".into(),
                "maps.release".into(),
            ]
        } else {
            Vec::new()
        })
    }

    fn preview(
        &self,
        ctx: &Context,
        input: &ReloadInput,
        tx: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        let candidate = input.candidate(ctx, tx)?;
        let store = &ctx.service::<WriteServices>()?.store;
        let prepared = candidate
            .request
            .preview(tx, store, boundary(ctx)?, Timestamp::now())?;
        let mut impact = prepared.impact;
        impact.approvals.extend(consent(ctx));
        if let Some((publication, _)) = candidate.publication {
            impact.changes["publish_template_revision"] = json!(publication);
            impact
                .resources
                .push(publication.template.template_id.to_string());
        }
        Ok(Preview {
            observed: prepared.observed,
            impact,
        })
    }

    fn apply(
        &self,
        ctx: &Context,
        input: ReloadInput,
        tx: &mut WriteTx,
    ) -> Result<DevCommand, ApiError> {
        crate::support::person_applies(ctx)?;
        let candidate = input.candidate(ctx, tx)?;
        let store = &ctx.service::<WriteServices>()?.store;
        let scope = boundary(ctx)?;
        let time = Timestamp::now();
        if let Some((publication, guest)) = candidate.publication {
            store
                .blobs()
                .put(&guest)
                .map_err(atoll_store::Error::from)?;
            publication.preview(tx, store, scope, time)?.commit(tx)?;
        }
        candidate
            .request
            .preview(tx, store, scope, time)?
            .commit(tx)
    }
}

pub(super) fn register(registry: &mut Registry) -> Result<(), RegistrationError> {
    registry.register_mutation(Reload)
}
