//! Drops what an earlier linking flow stored.
//!
//! That flow took the Discord account from whoever held a grant, so none of
//! its links proves who owns the Discord account. Players link again with a
//! signed interaction, which `atoll-auth` verifies and stores as an external
//! account link.

use atoll_store::{
    ReadTransaction, Reversibility, StoreMigration, Table, WriteTransaction, WriteTx,
};
use atoll_types::{NetworkId, players::PlayerRef};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::Value;

const CODES: Table<String, Value> = Table::new("discord.codes", 1);
const PLAYER_CODES: Table<(NetworkId, PlayerRef), Value> = Table::new("discord.player_codes", 1);
const LINKS: Table<(NetworkId, PlayerRef), Value> = Table::new("discord.links", 1);
const ACCOUNTS: Table<(NetworkId, String), Value> = Table::new("discord.accounts", 1);

/// Deletes every code and link of the earlier flow.
pub(crate) const DROP_UNVERIFIED: StoreMigration = StoreMigration {
    id: "discord.drop-unverified-links",
    summary: "Drop Discord links that never proved who owns the Discord account",
    // The previous binary could read the data, but it refuses a store that
    // records a migration it does not know.
    reversibility: Reversibility::RequiresRestore,
    // One batch: codes could only be issued through a player session that no
    // route creates, so these tables are empty or tiny.
    batch: |tx, _| {
        clear(tx, CODES)?;
        clear(tx, PLAYER_CODES)?;
        clear(tx, LINKS)?;
        clear(tx, ACCOUNTS)?;
        Ok(None)
    },
};

fn clear<K: Clone + Serialize + DeserializeOwned>(
    tx: &mut WriteTx,
    table: Table<K, Value>,
) -> atoll_store::Result<()> {
    for (key, _) in tx.scan(table)? {
        tx.delete(table, &key, None)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use atoll_store::{Storage, Store};
    use serde_json::json;

    use super::*;

    #[test]
    fn the_upgrade_drops_every_unverified_link_once() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let network = NetworkId::generate();
        let player = PlayerRef::generate();
        let user = "123456789012345678".to_owned();
        store
            .write(|tx| {
                tx.put(
                    CODES,
                    &"digest".to_owned(),
                    &json!({"player": player}),
                    None,
                )?;
                tx.put(PLAYER_CODES, &(network, player), &json!("digest"), None)?;
                tx.put(
                    LINKS,
                    &(network, player),
                    &json!({"discord_user": user}),
                    None,
                )?;
                tx.put(ACCOUNTS, &(network, user), &json!(player), None)?;
                Ok(())
            })
            .unwrap();
        let ran = store.run_migrations(crate::STORE_MIGRATIONS).unwrap();
        assert_eq!(
            ran,
            [
                DROP_UNVERIFIED.id,
                crate::mutation::PRIVATE_AUDIENCES.id,
                atoll_store::backup::REPLAY_MIGRATION.id
            ]
        );
        store
            .read(|tx| {
                assert!(tx.scan(CODES)?.is_empty());
                assert!(tx.scan(PLAYER_CODES)?.is_empty());
                assert!(tx.scan(LINKS)?.is_empty());
                assert!(tx.scan(ACCOUNTS)?.is_empty());
                Ok(())
            })
            .unwrap();
        assert!(
            store
                .run_migrations(crate::STORE_MIGRATIONS)
                .unwrap()
                .is_empty()
        );
    }
}
