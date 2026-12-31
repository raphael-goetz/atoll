//! Network runtime. No game tick, guest store or component is kept alive
//! between deliveries. The host resolves capabilities and the current set.
mod about;
mod access;
mod deliver;
mod effects;
mod engine;
mod entries;
mod gate;
mod list;
mod reads;
mod recipe;
mod worker;

#[cfg(test)]
mod tests;

use std::sync::{Arc, OnceLock, RwLock};

use atoll_auth::Authenticator;
use atoll_control::settlement::{DeliveryRequest, PreparedDelivery, Service};
use atoll_game_host::service::{Sandbox, ServiceError};
use atoll_ops::{Context, parts::Loaded};
use atoll_part::{ActiveSet, Kind};
use atoll_proxy::SwitchHandle;
use atoll_store::{Error, ReadTransaction, Result, Storage, Store, parts::SETS};
use atoll_types::{ApiError, ErrorCode, NetworkId, players::PlayerRef};

use access::Access;
use gate::{Gate, Turn};
use reads::Reads;

fn denied() -> Error {
    ApiError::new(
        ErrorCode::Forbidden,
        "This part cannot use that data or action",
    )
    .into()
}

fn invalid() -> Error {
    ApiError::new(
        ErrorCode::InvalidInput,
        "Check the delivery and the part's declarations",
    )
    .into()
}

fn unavailable() -> Error {
    ApiError::new(
        ErrorCode::Unavailable,
        "The part could not finish this delivery",
    )
    .into()
}

fn guest_error(error: ServiceError) -> Error {
    ApiError::new(ErrorCode::Unavailable, error.to_string()).into()
}

pub(super) struct Host {
    store: Store,
    network: NetworkId,
    context: Context,
    auth: Authenticator,
    switches: SwitchHandle,
    index: RwLock<Option<Arc<Loaded>>>,
    sandbox: OnceLock<std::result::Result<Sandbox, ServiceError>>,
    gate: Gate,
}

impl Host {
    pub(super) fn new(
        store: Store,
        network: NetworkId,
        context: Context,
        auth: Authenticator,
        switches: SwitchHandle,
    ) -> Self {
        Self {
            store,
            network,
            context,
            auth,
            switches,
            index: RwLock::default(),
            sandbox: OnceLock::new(),
            gate: Gate::default(),
        }
    }

    fn active(&self) -> Result<ActiveSet> {
        Ok(self.loaded()?.active.clone())
    }

    fn loaded(&self) -> Result<Arc<Loaded>> {
        let generation = self.store.read(|tx| {
            Ok(tx
                .get(SETS, &self.network)?
                .map_or(0, |r| r.value.generation))
        })?;
        if let Some(loaded) = self.index.read().map_err(|_| unavailable())?.as_ref()
            && loaded.current(generation)
        {
            return Ok(loaded.clone());
        }
        let loaded = Arc::new(atoll_ops::parts::loaded(&self.store, self.network)?);
        let mut cache = self.index.write().map_err(|_| unavailable())?;
        if cache
            .as_ref()
            .is_none_or(|old| old.active.generation() <= loaded.active.generation())
        {
            *cache = Some(loaded.clone());
        }
        Ok(loaded)
    }

    fn sandbox(&self) -> Result<&Sandbox> {
        self.sandbox
            .get_or_init(Sandbox::new)
            .as_ref()
            .map_err(|error| guest_error(*error))
    }
}

impl Service for Host {
    fn prepare(
        &self,
        request: &DeliveryRequest,
    ) -> std::result::Result<Box<dyn PreparedDelivery>, ApiError> {
        // Only the private event adapters below can supply proofs or start
        // recipes. The operation registry cannot turn input JSON into a win.
        let active = self.active()?;
        if !active
            .contribution(&request.consumer)
            .is_some_and(|(_, item)| matches!(item.kind, Kind::Operation {}))
        {
            return Err(denied().into());
        }
        let request = self
            .store
            .read(|tx| about::resolve(&self.store, tx, &active, request))?;
        self.prepare_in(&active, &request).map_err(Into::into)
    }

    fn tell(&self, player: PlayerRef, messages: &[String]) {
        if messages.is_empty() {
            return;
        }
        let subject = self
            .store
            .read(|tx| Ok(atoll_auth::players::resolve(tx, self.network, player)?));
        if let (Ok(active), Ok(subject)) = (self.active(), subject) {
            self.show(&active, subject.player, messages);
        }
    }
}
