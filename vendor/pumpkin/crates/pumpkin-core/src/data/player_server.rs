use crate::{
    entity::{NBTStorage, player::Player},
    server::Server,
};
use crossbeam::atomic::AtomicCell;
use pumpkin_inventory::screen_handler::ScreenHandler;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_world::data::player_data::{PlayerDataError, PlayerDataStorage};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::{
    collections::HashSet,
    path::PathBuf,
    time::{Duration, Instant},
};
use tracing::{debug, error};

/// A session already serializes final writes for one UUID. Only snapshots
/// and shutdown need exclusive access across all UUIDs.
#[derive(Default)]
pub struct SaveBarrier(Arc<tokio::sync::RwLock<()>>, Arc<tokio::sync::Mutex<()>>);

impl SaveBarrier {
    // At most one periodic writer waits or runs. Tokio queues it ahead of
    // later departures, without blocking the simulation thread.
    fn queue_periodic(
        &self,
        runtime: &tokio::runtime::Handle,
        save: impl FnOnce() + Send + 'static,
    ) -> bool {
        let Ok(pending) = self.1.clone().try_lock_owned() else {
            return false;
        };
        let writes = self.0.clone();
        runtime.spawn(async move {
            let permit = writes.write_owned().await;
            tokio::task::spawn_blocking(move || {
                let _guards = (pending, permit);
                save();
            });
        });
        true
    }

    pub async fn lock(&self) -> tokio::sync::RwLockWriteGuard<'_, ()> {
        self.0.write().await
    }

    /// The same exclusive access for a thread that may wait.
    pub fn blocking_lock(&self) -> tokio::sync::RwLockWriteGuard<'_, ()> {
        self.0.blocking_write()
    }

    pub(crate) async fn departure(&self) -> tokio::sync::RwLockReadGuard<'_, ()> {
        self.0.read().await
    }
}

/// Helper for managing player data in the server context.
///
/// This struct provides server-wide access to the `PlayerDataStorage` and
/// convenience methods for player handling.
pub struct ServerPlayerData {
    /// Keeps background snapshots and coordinated saves clear of disconnects.
    pub writes: SaveBarrier,
    pub(crate) failed: Arc<AtomicBool>,
    storage: Arc<PlayerDataStorage>,
    save_interval: Duration,
    last_save: AtomicCell<Instant>,
    sessions: Arc<Mutex<HashSet<uuid::Uuid>>>,
    // Recorded before releasing the session. The last file may be stale
    // even if the storage error clears while this server is still running.
    unsaved: Mutex<HashSet<uuid::Uuid>>,
}

/// The place of one player on this server, from before their data is read until
/// their last save is on the disk. Dropping it lets the next login read.
pub(crate) struct Session {
    open: Arc<Mutex<HashSet<uuid::Uuid>>>,
    player: uuid::Uuid,
}

impl Drop for Session {
    fn drop(&mut self) {
        self.open
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.player);
    }
}

impl ServerPlayerData {
    /// Takes the place of a player. `None` while another session has it.
    pub(crate) fn open_session(&self, player: uuid::Uuid) -> Option<Session> {
        self.sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(player)
            .then(|| Session {
                open: self.sessions.clone(),
                player,
            })
    }

    /// Whether a session of this player is open or still being saved.
    pub(crate) fn has_session(&self, player: &uuid::Uuid) -> bool {
        self.sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains(player)
    }

    /// Creates a new `ServerPlayerData` with specified configuration.
    pub fn new(data_path: impl Into<PathBuf>, save_interval: Duration, enabled: bool) -> Self {
        Self::with_base(data_path, save_interval, enabled, None)
    }

    pub(crate) fn with_base(
        data_path: impl Into<PathBuf>,
        save_interval: Duration,
        enabled: bool,
        base: Option<PathBuf>,
    ) -> Self {
        Self {
            writes: SaveBarrier::default(),
            failed: Arc::default(),
            storage: Arc::new(PlayerDataStorage::new(data_path, enabled).with_base(base)),
            save_interval,
            last_save: AtomicCell::new(Instant::now()),
            sessions: Arc::default(),
            unsaved: Mutex::default(),
        }
    }

    /// Handles a player leaving the server.
    ///
    /// This function saves player data when they disconnect.
    ///
    /// # Arguments
    ///
    /// * `player` - The player who left.
    ///
    /// # Returns
    ///
    /// A Result indicating success or the error that occurred.
    pub fn handle_player_leave(&self, player: &Arc<Player>) -> Result<(), PlayerDataError> {
        player
            .player_screen_handler
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .on_closed(player.as_ref());
        player.on_handled_screen_closed();

        self.extract_data_and_save_player(player)
    }

    /// Performs periodic maintenance tasks.
    ///
    /// This function is called synchronously on the server tick loop to check
    /// if it is time to save player data.
    pub fn tick(&self, server: &Arc<Server>) {
        let now = Instant::now();

        // Only save players periodically based on save_interval
        let last_save = self.last_save.load();
        let should_save = now.duration_since(last_save) >= self.save_interval;

        if should_save && self.storage.is_save_enabled() {
            let owner = server.clone();
            if self.writes.queue_periodic(&server.runtime, move || {
                // A departing player may have completed their final save while
                // we waited. Only snapshot players still present under the permit.
                let data = &owner.player_data_storage;
                for world in owner.worlds.load().iter() {
                    for player in world.players.load().iter() {
                        if let Some((uuid, nbt)) = data.extract(player)
                            && let Err(e) = data.storage.save_player_data(&uuid, nbt)
                        {
                            data.failed.store(true, Ordering::Release);
                            error!(error = %e, "Failed to save player data");
                        }
                    }
                }
                debug!("Periodic player data save completed");
            }) {
                self.last_save.store(now);
            }
        }
    }

    /// Saves all players' data immediately.
    ///
    /// This function immediately saves all online players' data to disk.
    /// Useful for server shutdown or backup operations.
    pub fn save_all_players(&self, server: &Server) -> Result<(), PlayerDataError> {
        let mut total_players = 0;

        for player in server
            .get_all_players()
            .iter()
            .filter(|player| player.client.should_persist_player_data())
        {
            self.extract_data_and_save_player(player)?;
            total_players += 1;
        }
        if self.failed.load(Ordering::Acquire) {
            return Err(PlayerDataError::Io(std::io::Error::other(
                "a background player save failed",
            )));
        }

        debug!("Saved data for {total_players} online players");
        Ok(())
    }

    pub(crate) fn failed_disconnect(&self, id: uuid::Uuid) {
        self.unsaved
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(id);
        self.failed.store(true, Ordering::Release);
    }

    /// Reads a player's saved data. `None` is a player without data. Data that
    /// cannot be read is an error, and nobody may play and be saved over it.
    pub fn load_data(&self, uuid: &uuid::Uuid) -> Result<Option<NbtCompound>, PlayerDataError> {
        if self
            .unsaved
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains(uuid)
        {
            return Err(PlayerDataError::Io(std::io::Error::other(
                "last player save failed",
            )));
        }
        let (found, data) = self.storage.load_player_data(uuid)?;
        Ok(found.then_some(data))
    }

    /// Extracts and saves data from a player.
    ///
    /// This function extracts NBT data from a player and saves it to disk.
    ///
    /// # Arguments
    ///
    /// * `player` - The player to extract and save data for.
    ///
    /// # Returns
    ///
    /// A Result indicating success or the error that occurred.
    pub fn extract_data_and_save_player(&self, player: &Player) -> Result<(), PlayerDataError> {
        self.extract(player).map_or(Ok(()), |(uuid, nbt)| {
            self.storage.save_player_data(&uuid, nbt)
        })
    }

    /// [`Self::extract_data_and_save_player`] that returns once the data is on
    /// the disk.
    pub fn extract_data_and_save_player_synced(
        &self,
        player: &Player,
    ) -> Result<(), PlayerDataError> {
        self.extract(player).map_or(Ok(()), |(uuid, nbt)| {
            self.storage.save_player_data_synced(&uuid, nbt)
        })
    }

    fn extract(&self, player: &Player) -> Option<(uuid::Uuid, NbtCompound)> {
        if !self.storage.is_save_enabled()
            || !player.client.should_persist_player_data()
            || (player.client.bedrock().is_some()
                && !player.has_played_before.load(Ordering::Acquire))
        {
            return None;
        }
        let mut nbt = NbtCompound::new();
        player.write_nbt(&mut nbt);
        Some((player.gameprofile.id, nbt))
    }
}

#[cfg(test)]
mod test {
    use crate::data::player_server::ServerPlayerData;
    use pumpkin_nbt::compound::NbtCompound;
    use pumpkin_world::data::player_data::PlayerDataStorage;
    use std::time::Duration;
    use std::time::Instant;
    use tempfile::tempdir;
    use uuid::Uuid;

    #[tokio::test]
    async fn due_snapshot_gets_a_turn_before_later_departures() {
        let writes = super::SaveBarrier::default();
        let slow = writes.departure().await;
        let runtime = tokio::runtime::Handle::current();
        let (done, saved) = tokio::sync::oneshot::channel();
        assert!(writes.queue_periodic(&runtime, move || done.send(()).unwrap()));
        assert!(!writes.queue_periodic(&runtime, || panic!("duplicate snapshot")));
        tokio::time::timeout(Duration::from_secs(5), async {
            while writes.0.try_read().is_ok() {
                tokio::task::yield_now().await;
            }
            drop(slow);
            let _later = writes.departure().await;
            saved.await.unwrap();
        })
        .await
        .expect("periodic save never took its turn");
    }

    #[tokio::test]
    async fn independent_departures_do_not_delay_each_other_but_block_checkpoints() {
        let dir = tempdir().unwrap();
        let data = ServerPlayerData::new(dir.path(), Duration::from_secs(60), true);
        let id = Uuid::new_v4();
        let session = data.open_session(id).unwrap();
        let slow = data.writes.departure().await;
        let other = tokio::time::timeout(Duration::from_secs(1), data.writes.departure())
            .await
            .unwrap();
        assert!(data.open_session(id).is_none());
        assert!(data.writes.0.try_write().is_err());
        drop(other);
        assert!(data.writes.0.try_write().is_err());
        drop(slow);
        drop(session);
        assert!(data.writes.0.try_write().is_ok());
        assert!(data.open_session(id).is_some());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn interrupted_first_spawn_cannot_save_the_placeholder_position()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::{
            entity::{ai::test_support, player::Player},
            net::{ClientPlatform, GameProfile, PlayerConfig, bedrock::nethernet::test_client},
        };
        use pumpkin_data::dimension::Dimension;
        use pumpkin_util::GameMode;
        use std::sync::{Arc, atomic::Ordering};

        let dir = tempdir()?;
        let server = test_support::server(&dir).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let data = ServerPlayerData::new(dir.path(), Duration::from_secs(60), true);
        let id = Uuid::new_v4();
        let player = Player::new(
            Arc::new(ClientPlatform::Bedrock(test_client(&server).await?)),
            GameProfile {
                id,
                name: "Visitor".into(),
                properties: Default::default(),
                profile_actions: None,
            },
            PlayerConfig::default(),
            &world,
            GameMode::Survival,
        );
        data.extract_data_and_save_player(&player)?;
        assert!(data.load_data(&id)?.is_none());
        player.has_played_before.store(true, Ordering::Release);
        data.extract_data_and_save_player(&player)?;
        assert!(data.load_data(&id)?.is_some());
        Ok(())
    }

    #[tokio::test]
    async fn player_data_storage_new() {
        // Create a temporary directory for testing
        let temp_dir = tempdir().unwrap();
        let path = temp_dir.path().to_path_buf();

        let storage = PlayerDataStorage::new(path.clone(), true);

        assert_eq!(storage.get_data_path().as_path(), path.as_path());
        // Note: save_enabled might be configured differently in your actual code
    }

    #[tokio::test]
    async fn player_data_storage_get_player_data_path() {
        let temp_dir = tempdir().unwrap();
        let path = temp_dir.path().to_path_buf();

        let storage = PlayerDataStorage::new(path.clone(), true);

        let uuid = Uuid::new_v4();
        let expected_path = path.join(format!("{uuid}.dat"));

        assert_eq!(storage.get_player_data_path(&uuid), expected_path);
    }

    #[tokio::test]
    async fn player_data_storage_save_and_load() {
        let temp_dir = tempdir().unwrap();
        let path = temp_dir.path().to_path_buf();

        let storage = PlayerDataStorage::new(path, true); // Ensure saving is enabled for this test

        let uuid = Uuid::new_v4();

        // Create test data
        let mut nbt = NbtCompound::new();
        nbt.put_string("TestKey", "TestValue".to_string());
        nbt.put_int("TestInt", 42);

        // Save the data
        storage.save_player_data(&uuid, nbt).unwrap();

        // Load the data
        let (load_success, loaded_nbt) = storage.load_player_data(&uuid).unwrap();

        assert!(load_success);
        assert_eq!(loaded_nbt.get_string("TestKey").unwrap(), "TestValue");
        assert_eq!(loaded_nbt.get_int("TestInt").unwrap(), 42);
    }

    #[tokio::test]
    async fn player_data_storage_load_nonexistent() {
        let temp_dir = tempdir().unwrap();
        let path = temp_dir.path().to_path_buf();

        let storage = PlayerDataStorage::new(path, true); // Ensure saving is enabled for this test

        let uuid = Uuid::new_v4();

        // Try to load non-existent data
        let (load_success, empty_nbt) = storage.load_player_data(&uuid).unwrap();

        assert!(!load_success);
        assert_eq!(empty_nbt.child_tags.len(), 0);
    }

    #[tokio::test]
    async fn player_data_storage_disabled() {
        let temp_dir = tempdir().unwrap();
        let path = temp_dir.path().to_path_buf();

        let storage = PlayerDataStorage::new(path, false);

        let uuid = Uuid::new_v4();
        let mut nbt = NbtCompound::new();
        nbt.put_string("TestKey", "TestValue".to_string());

        // Save should succeed but do nothing
        let save_result = storage.save_player_data(&uuid, nbt);
        assert!(save_result.is_ok());

        // Load should return empty data
        let (load_success, empty_nbt) = storage.load_player_data(&uuid).unwrap();
        assert!(!load_success);
        assert_eq!(empty_nbt.child_tags.len(), 0);
    }

    #[tokio::test]
    async fn server_player_data_new() {
        let temp_dir = tempdir().unwrap();
        let path = temp_dir.path().to_path_buf();
        let save_interval = Duration::from_mins(5);

        let player_data = ServerPlayerData::new(path, save_interval, true);

        assert_eq!(player_data.save_interval, save_interval);
        assert!(
            Instant::now().duration_since(player_data.last_save.load()) < Duration::from_secs(1)
        );
    }

    #[tokio::test]
    async fn player_data_file_structure() {
        let temp_dir = tempdir().unwrap();
        let path = temp_dir.path().to_path_buf();

        let uuid = Uuid::new_v4();
        let storage = PlayerDataStorage::new(path, true);

        // Create and save player data
        let mut nbt = NbtCompound::new();
        nbt.put_string("name", "TestPlayer".to_string());
        nbt.put_int("level", 42);
        storage.save_player_data(&uuid, nbt).unwrap();

        // Verify the file exists
        let player_data_path = storage.get_player_data_path(&uuid);
        assert!(player_data_path.exists());

        // Load it again and verify content
        let (success, loaded_data) = storage.load_player_data(&uuid).unwrap();
        assert!(success);
        assert_eq!(loaded_data.get_string("name").unwrap(), "TestPlayer");
        assert_eq!(loaded_data.get_int("level").unwrap(), 42);
    }
}
