//! Network runtime. No game tick, guest store or component is kept alive
//! between deliveries. The host resolves capabilities and the current set.
mod access;
mod deliver;
mod effects;
mod engine;
mod entries;
mod reads;
mod recipe;
mod worker;

#[cfg(test)]
mod tests;

use std::{
    collections::BTreeMap,
    sync::{Mutex, OnceLock, RwLock},
};

use atoll_control::settlement::{DeliveryRequest, FactRequest, PreparedDelivery, Service};
use atoll_game_host::service::{Sandbox, ServiceError};
use atoll_ops::Context;
use atoll_part::{ActiveSet, Kind};
use atoll_proxy::SwitchHandle;
use atoll_store::{Error, ReadTransaction, Result, Storage, Store, View, parts::SETS};
use atoll_types::{ApiError, ErrorCode, NetworkId};
use serde_json::Value;

use access::Access;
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
    switches: SwitchHandle,
    index: RwLock<Option<ActiveSet>>,
    sandbox: OnceLock<std::result::Result<Sandbox, ServiceError>>,
    running: Mutex<BTreeMap<String, usize>>,
}

impl Host {
    pub(super) fn new(
        store: Store,
        network: NetworkId,
        context: Context,
        switches: SwitchHandle,
    ) -> Self {
        Self {
            store,
            network,
            context,
            switches,
            index: RwLock::default(),
            sandbox: OnceLock::new(),
            running: Mutex::default(),
        }
    }

    fn active(&self) -> Result<ActiveSet> {
        let generation = self.store.read(|tx| {
            Ok(tx
                .get(SETS, &self.network)?
                .map_or(0, |r| r.value.generation))
        })?;
        if let Some(set) = self.index.read().map_err(|_| unavailable())?.as_ref()
            && set.generation() == generation
        {
            return Ok(set.clone());
        }
        let set = atoll_ops::parts::active(&self.store, self.network)?;
        let mut cache = self.index.write().map_err(|_| unavailable())?;
        if cache
            .as_ref()
            .is_none_or(|old| old.generation() <= set.generation())
        {
            *cache = Some(set.clone());
        }
        Ok(set)
    }

    // Never queue an unbounded number of compiling guests in a blocking
    // worker. The durable source retains the delivery when admission fails.
    fn admit<'a>(&'a self, part: &'a str) -> Result<Permit<'a>> {
        let mut running = self.running.lock().map_err(|_| unavailable())?;
        if running.values().sum::<usize>() >= 8
            || running.get(part).copied().unwrap_or_default() >= 2
        {
            return Err(
                ApiError::new(ErrorCode::RateLimited, "This part is busy. Try again").into(),
            );
        }
        *running.entry(part.to_owned()).or_default() += 1;
        Ok(Permit { host: self, part })
    }

    fn sandbox(&self) -> Result<&Sandbox> {
        self.sandbox
            .get_or_init(Sandbox::new)
            .as_ref()
            .map_err(|error| guest_error(*error))
    }
}

struct Permit<'a> {
    host: &'a Host,
    part: &'a str,
}

impl Drop for Permit<'_> {
    fn drop(&mut self) {
        if let Ok(mut running) = self.host.running.lock()
            && let Some(n) = running.get_mut(self.part)
        {
            *n -= 1;
            if *n == 0 {
                running.remove(self.part);
            }
        }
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
        self.prepare_in(&active, request).map_err(Into::into)
    }

    fn fact(&self, tx: View<'_>, request: &FactRequest) -> std::result::Result<Value, ApiError> {
        if request.network != self.network {
            return Err(denied().into());
        }
        let active = self.active()?;
        if active.generation() != request.generation {
            return Err(denied().into());
        }
        let (owner, _) = active.contribution(&request.fact).ok_or_else(denied)?;
        let fact = owner
            .documents
            .facts
            .get(&request.fact)
            .ok_or_else(invalid)?;
        let mut access = Access::default();
        access.require(owner, &fact.right)?;
        let check = |writer: &atoll_store::WriteTx| {
            access.check(&self.context, writer, self.network, request.generation)
        };
        if let Some(writer) = tx.writer() {
            check(writer)?
        } else {
            self.store.write(|writer| check(writer))?
        }
        Ok(Reads::default().fact(
            &tx,
            &active,
            self.network,
            &request.fact,
            &request.key,
            Some(request.caller),
        )?)
    }
}
