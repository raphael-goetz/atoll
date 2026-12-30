//! A live override for one process generation. A fresh template pin keeps the
//! component available to its node and binds round results to the same game.

use atoll_control::{
    Change, DevAction, DevCommand, DevRequest, DevTarget, GroupKind, ListInstances, ListTemplates,
    MapTemplateRef, PublishMapTemplate, Query,
};
use atoll_store::{BlobId, ReadTransaction, Storage, Store, WriteTx};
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
    /// Names that the replacement asks for and this server already holds.
    secrets: Vec<String>,
    publication: Option<(PublishMapTemplate, Vec<u8>)>,
}

/// The part of a stored game manifest that decides about credentials.
#[derive(Deserialize)]
struct Requested {
    #[serde(default)]
    secrets: Vec<String>,
}

fn requested(store: &Store, manifest: BlobId) -> Result<Vec<String>, ApiError> {
    store
        .blobs()
        .clone()
        .with_max_bytes(1 << 20)
        .get(manifest)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Requested>(&bytes).ok())
        .map(|manifest| manifest.secrets)
        .ok_or_else(|| conflict("A verified game manifest of at most 1 MiB is required"))
}

/// A process keeps the values that it got at its start. A build can lose
/// access by a reload, but a name it newly asks for needs a deployment.
fn held_secrets(
    requested: Vec<String>,
    granted: &[String],
    deployed: &[String],
) -> Result<Vec<String>, ApiError> {
    if let Some(name) = requested
        .iter()
        .find(|name| !granted.contains(name) && !deployed.contains(name))
    {
        return Err(conflict(format!(
            "This build asks for the secret {name}, which this server did not get at its start. Deploy the game to grant it"
        )));
    }
    Ok(requested
        .into_iter()
        .filter(|name| granted.contains(name))
        .collect())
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
        let (build, manifest, asks) = match (&self.key, self.revision) {
            (Some(key), None) => {
                if super::network(ctx)? != network_id {
                    return Err(ApiError::new(
                        ErrorCode::Forbidden,
                        "Select this game's network",
                    ));
                }
                let known = record(ctx, tx, network_id, key)?;
                if !known
                    .servers
                    .is_some_and(|s| s.group_id == group_id && s.template_id == template_id)
                {
                    return Err(conflict("Select this game's development server"));
                }
                let now = deploy::for_release(ctx, tx, key, &known)?;
                if !now.items.is_empty()
                    && deploy::content(ctx, tx, &now)? != assigned.content_release
                {
                    return Err(conflict(
                        "The kit needs a different content release. Deploy the game again.",
                    ));
                }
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
                (build, manifest, now.guest.secrets.clone())
            }
            (None, Some(revision)) => {
                let next = template
                    .revisions
                    .get(&revision)
                    .ok_or_else(|| conflict("Choose a revision of this server's template"))?;
                if next.secrets != assigned.secrets {
                    return Err(conflict(
                        "This revision grants other secrets than the running server got at its start. Roll it out instead",
                    ));
                }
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
                let (build, manifest) = next
                    .game
                    .zip(next.game_manifest)
                    .ok_or_else(|| conflict("Choose a revision that pins a game and manifest"))?;
                (build, manifest, requested(store, manifest)?)
            }
            _ => {
                return Err(ApiError::new(
                    ErrorCode::InvalidInput,
                    "Supply either a game key or a template revision",
                ));
            }
        };
        let secrets = if asks.is_empty() {
            Vec::new()
        } else {
            let deployed = assigned
                .game_manifest
                .map(|manifest| requested(store, manifest))
                .transpose()?
                .unwrap_or_default();
            held_secrets(asks, &assigned.secrets, &deployed)?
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
            secrets,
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
    const DESCRIPTION: &'static str = "Choose a scaffolded game key after game.build.push or a revision of the same template. The server validates the candidate before switching new matches. Supply match_id to restart that match's guest too. The build keeps the secrets that the server got at its start. A build that asks for another one needs game.deploy. Check the sequence, accepted flag and build in dev.profile.get. Restarting the process restores the deployment.";
    const CAPABILITY: &'static str = "network.write";
    const RISK: Risk = Risk::Write;
    const IDEMPOTENT: bool = false;
}

impl Mutation for Reload {
    fn prepare(&self, ctx: &Context, _: &ReloadInput) -> Result<Context, ApiError> {
        Ok(super::definition::with_walk(ctx))
    }

    fn normalized_input(input: &ReloadInput, _: &Value) -> Result<Value, ApiError> {
        crate::encode(input)
    }

    fn review_rules(
        ctx: &Context,
        input: &ReloadInput,
        tx: &impl ReadTransaction,
    ) -> Result<crate::ReviewRules, ApiError> {
        let mut related_grants: Vec<String> = if input.key.is_some() {
            vec![
                kraken::READ.into(),
                "maps.read".into(),
                "maps.release".into(),
            ]
        } else {
            Vec::new()
        };
        // New code reads existing credentials, as in a deployment. The
        // preview reports why there is no candidate.
        if input
            .candidate(ctx, tx)
            .is_ok_and(|candidate| !candidate.secrets.is_empty())
        {
            related_grants.push("secrets.manage".into());
        }
        Ok(crate::ReviewRules {
            related_grants,
            ..Default::default()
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
        impact.changes["secrets"] = json!(candidate.secrets);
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
