//! Keeps the content side of a network in step with its deployment side. Both
//! use the same environments, so a name from `environment.create` is also a
//! Kraken environment. Hosts call the startup and controller steps here.

use std::time::Instant;

use atoll_control::{Boundary, ListEnvironments, ListNetworks, Query as _};
use atoll_kraken::{Kraken, builtin::BindingCatalog, distribution::Controller};
use atoll_store::{Storage, Store, WriteTransaction};
use atoll_types::{ApiError, ErrorCode, NetworkId, Timestamp};
use serde::Deserialize;

use crate::{Context, WriteServices};

/// Deployment operation that also opens the content environment.
pub(crate) const CREATE: &str = "environment.create";

#[derive(Deserialize)]
struct Created {
    network_id: NetworkId,
    name: String,
    #[serde(default)]
    production: bool,
}

/// Open the content environment in the transaction that creates the
/// deployment environment. A content environment that becomes live this way,
/// such as `staging`, gets its review rule in the same change.
pub(crate) fn created(
    tx: &mut impl WriteTransaction,
    input: serde_json::Value,
) -> Result<(), ApiError> {
    let new: Created = serde_json::from_value(input)
        .map_err(|_| ApiError::new(ErrorCode::Internal, "Invalid environment decision"))?;
    adopt(tx, new.network_id, &new.name, new.production)
}

fn adopt(
    tx: &mut impl WriteTransaction,
    network: NetworkId,
    name: &str,
    production: bool,
) -> Result<(), ApiError> {
    let live = production || matches!(name, "prod" | "production");
    if let Some((before, after)) = atoll_kraken::adopt_environment(tx, network, name, live)?
        && before != Some(after)
    {
        tracing::info!(
            %network,
            environment = name,
            before = ?before.map(|review| review.required_approvals),
            required_approvals = after.required_approvals,
            exclude_author = after.exclude_author,
            "Set the review rule of a content environment"
        );
    }
    Ok(())
}

async fn blocking<T: Send + 'static>(
    ctx: &Context,
    work: impl FnOnce(Store) -> Result<T, ApiError> + Send + 'static,
) -> Result<T, ApiError> {
    let store = ctx.service::<WriteServices>()?.store.clone();
    tokio::task::spawn_blocking(move || work(store))
        .await
        .map_err(|_| ApiError::new(ErrorCode::Internal, "Content worker stopped"))?
}

/// Open the content environment of every deployment environment from before
/// both were created together. Safe to repeat on each start.
pub async fn sync(ctx: &Context) -> Result<(), ApiError> {
    blocking(ctx, |store| {
        let missing = store.read(|tx| {
            let scope = Boundary::Installation;
            let mut found = Vec::new();
            for network in (ListNetworks {}).query(tx, scope)? {
                let network_id = network.id;
                for env in (ListEnvironments { network_id }).query(tx, scope)? {
                    found.push((network_id, env));
                }
            }
            Ok(found)
        })?;
        for (network, env) in missing {
            let known = Kraken::new(store.clone(), network)
                .environments()?
                .iter()
                .any(|known| known.name == env.name && (!env.production || known.protected()));
            if !known {
                store.write(|tx| Ok(adopt(tx, network, &env.name, env.production)?))?;
            }
        }
        Ok(())
    })
    .await
}

/// Install the built-in content types that this network does not have yet and
/// log them. Installed versions stay as they are. The log names those that
/// differ from this build.
pub async fn install_types(ctx: &Context, network: NetworkId) -> Result<(), ApiError> {
    let sync = blocking(ctx, move |store| {
        Kraken::new(store, network).install_missing_builtins(&BindingCatalog::default())
    })
    .await?;
    let added = sync.added();
    if !added.is_empty() {
        tracing::info!(%network, types = added.join(", "), "Installed built-in content types");
    }
    if !sync.differing.is_empty() {
        tracing::warn!(%network, types = sync.differing.join(", "), "Installed content types differ from this build and stay as they are");
    }
    Ok(())
}

/// Ends content gates that nobody decided about. The host keeps one for its
/// whole run, because the decision time counts from its creation.
pub struct Gates {
    started: Instant,
    controller: Controller,
}

impl Default for Gates {
    fn default() -> Self {
        Self {
            started: Instant::now(),
            controller: Controller::new(),
        }
    }
}

impl Gates {
    /// Check every open gate once and log the ones that ended.
    pub async fn pass(&mut self, ctx: &Context) -> Result<(), ApiError> {
        let mut controller = std::mem::take(&mut self.controller);
        let uptime = self.started.elapsed();
        let (controller, ended) = blocking(ctx, move |store| {
            let ended = controller.pass(&store, uptime, Timestamp::now());
            Ok((controller, ended))
        })
        .await?;
        self.controller = controller;
        for (network, environment, end) in ended? {
            match end {
                Ok(end) => {
                    tracing::info!(%network, environment, generation = end.generation, reason = ?end.reason, restored = ?end.restored, "Guarded content rollout ended by itself");
                }
                Err(error) => {
                    tracing::warn!(%network, environment, code = ?error.code, reason = error.message, "Guarded content rollout could not end, retrying");
                }
            }
        }
        Ok(())
    }
}
