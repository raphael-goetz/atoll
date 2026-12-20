use atoll_store::{EventStream, ReadTransaction, Storage, WriteTransaction};
use atoll_types::{ApiError, ErrorCode};
use serde::Deserialize;
use tokio::task::spawn_blocking;

use super::{CATALOG, Catalog};
use crate::{Kraken, Result, storage::SCHEMAS};

#[derive(Deserialize)]
struct Registration {
    schema: String,
    schema_version: u32,
}

impl<S: Storage> Kraken<S> {
    /// One-time upgrade for a network created before the schema index.
    /// Run off the request path with the complete registration outbox retained.
    /// Returns the number of versions added. Repeating the upgrade is safe.
    pub async fn rebuild_schema_index(&self) -> Result<usize> {
        let store = self.store.clone();
        let tail = spawn_blocking(move || store.read(ReadTransaction::outbox_tail))
            .await
            .map_err(atoll_store::Error::from)??;
        let network = self.network;
        let owner = serde_json::json!(network);
        let mut events = self.store.subscribe_from(0);
        let mut found = Catalog::new();
        for expected in 1..=tail {
            let event = events
                .recv()
                .await?
                .filter(|e| e.seq == expected)
                .ok_or_else(|| {
                    ApiError::new(
                        ErrorCode::Unavailable,
                        "incomplete schema registration history",
                    )
                })?;
            if event.topic == "kraken.schema.registered" && event.payload["network"] == owner {
                let record: Registration =
                    serde_json::from_value(event.payload).map_err(atoll_store::Error::from)?;
                found.insert((record.schema, record.schema_version));
            }
        }
        if found.is_empty() {
            return Ok(0);
        }

        let store = self.store.clone();
        let attribution = self.attribution.clone();
        let added = spawn_blocking(move || {
            // Schema rows are immutable. Verify them before taking the writer,
            // then merge with registrations committed during replay.
            store.read(|tx| {
                for (id, version) in &found {
                    let row = tx.get(SCHEMAS, &(network, id.clone(), *version))?;
                    if row.is_none_or(|r| r.value.id != *id || r.value.version != *version) {
                        return Err(ApiError::new(
                            ErrorCode::Internal,
                            "schema registration does not match stored definition",
                        )
                        .into());
                    }
                }
                Ok(())
            })?;
            store.write(|tx| {
                let mut catalog = tx
                    .get(CATALOG, &network)?
                    .map(|r| r.value)
                    .unwrap_or_default();
                let before = catalog.clone();
                catalog.extend(found);
                let added = catalog.len() - before.len();
                if added > 0 {
                    tx.put(CATALOG, &network, &catalog, None)?;
                    crate::history::record(
                        tx,
                        network,
                        attribution,
                        "kraken.schema.reindex",
                        &network,
                        &before,
                        &catalog,
                    )?;
                }
                Ok(added)
            })
        })
        .await
        .map_err(atoll_store::Error::from)??;
        Ok(added)
    }
}

#[cfg(test)]
mod tests {
    use atoll_store::Store;
    use atoll_types::NetworkId;
    use serde_json::json;

    use super::*;
    use crate::Schema;

    #[tokio::test]
    async fn backfills_only_this_network_and_preserves_new_registrations() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let network = NetworkId::generate();
        let cms = Kraken::new(store.clone(), network);
        assert_eq!(cms.rebuild_schema_index().await.unwrap(), 0);
        let schema = |name| Schema::new(name, 1, json!({"type":"string"}));
        cms.register_schema(schema("old")).unwrap();
        Kraken::new(store.clone(), NetworkId::generate())
            .register_schema(schema("other"))
            .unwrap();
        store
            .write(|tx| tx.delete(CATALOG, &network, None))
            .unwrap();

        let (added, registered) = tokio::join!(cms.rebuild_schema_index(), async {
            cms.register_schema(schema("new"))
        });
        registered.unwrap();
        assert_eq!(added.unwrap(), 1);
        let catalog = || store.read(|tx| tx.get(CATALOG, &network)).unwrap().unwrap();
        let complete = catalog();
        assert_eq!(
            complete.value,
            Catalog::from([("old".into(), 1), ("new".into(), 1)])
        );
        assert_eq!(cms.rebuild_schema_index().await.unwrap(), 0);
        assert_eq!(catalog(), complete);

        store
            .write(|tx| {
                tx.append(
                    "kraken.schema.registered",
                    json!({
                        "network":network, "schema":"missing", "schema_version":1
                    }),
                )
            })
            .unwrap();
        assert!(cms.rebuild_schema_index().await.is_err());
        assert_eq!(catalog(), complete);
    }
}
