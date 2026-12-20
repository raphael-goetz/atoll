//! Transaction-versioned directory projection for managed admissions.

use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};

use atoll_routing::{CompiledPolicy, Replica, seats::SeatError};
use atoll_store::{ReadTransaction, Table, WriteTransaction, WriteTx};
use atoll_types::{ApiError, NetworkId, Timestamp};

use super::ResultSeat;
use crate::{Boundary, GetRoutingPolicy, Query};

// Commit a new row version with every change that can affect a directory
// capture. A cached view can never outlive a lease or cross this fence.
const DIRECTORY_HEAD: Table<NetworkId, ()> = Table::new("control.admission_directory", 1);

pub(crate) fn invalidate(tx: &mut WriteTx, network: NetworkId) -> Result<(), ApiError> {
    tx.put(DIRECTORY_HEAD, &network, &(), None)?;
    Ok(())
}

pub(super) struct Directory {
    version: u64,
    at: Timestamp,
    expires: Option<u64>,
    pub(super) policy: CompiledPolicy,
    pub(super) replicas: BTreeMap<String, Replica>,
}

#[derive(Default)]
pub(super) struct Cache(Mutex<Option<Arc<Directory>>>);

impl Cache {
    pub(super) fn get(
        &self,
        tx: &impl ReadTransaction,
        network_id: NetworkId,
        now: Timestamp,
    ) -> ResultSeat<Arc<Directory>> {
        let version = tx
            .get(DIRECTORY_HEAD, &network_id)
            .map_err(|_| SeatError::Unavailable)?
            .map_or(0, |row| row.version);
        let mut cached = self.0.lock().map_err(|_| SeatError::Unavailable)?;
        let seconds =
            u64::try_from(now.into_jiff().as_second()).map_err(|_| SeatError::Unavailable)?;
        if let Some(view) = &*cached
            && view.version == version
            && view.at <= now
            && view.expires.is_none_or(|end| seconds < end)
        {
            return Ok(view.clone());
        }
        let replicas = crate::queries::admission_directory(tx, network_id, now)
            .map_err(|_| SeatError::Unavailable)?;
        let policy = GetRoutingPolicy { network_id }
            .query(tx, Boundary::Network(network_id))
            .and_then(|p| p.compile())
            .map_err(|_| SeatError::Unavailable)?;
        let view = Arc::new(Directory {
            version,
            at: now,
            policy,
            expires: replicas
                .iter()
                .filter_map(|r| r.lease_until)
                .filter(|&end| end > seconds)
                .min(),
            replicas: replicas
                .into_iter()
                .map(|r| (r.replica.clone(), r))
                .collect(),
        });
        *cached = Some(view.clone());
        Ok(view)
    }
}
