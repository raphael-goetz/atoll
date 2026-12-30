use crate::entity::player::Player;
use crate::entity::player::advancement::{AdvancementDataError, PlayerAdvancement};
use pumpkin_data::Advancement;
use pumpkin_util::identifier::Identifier;
use std::collections::HashMap;
use std::fs::create_dir_all;
use std::path::{Path, PathBuf};
use std::slice;
use std::sync::{Arc, Mutex, Weak};
use tracing::error;
use uuid::Uuid;

/// Manages player advancements, including data creation and saving.
pub struct AdvancementManager {
    pub advancement_path: PathBuf,
    pub enabled: bool,
    pub save_enabled: bool,
    /// Only writers of the same file share a temporary name. Retain no
    /// strong references here, including when a waiting task is cancelled.
    writes: Mutex<HashMap<PathBuf, Weak<tokio::sync::Mutex<()>>>>,
}

impl AdvancementManager {
    /// Creates a new instance of `AdvancementManager` using the player data path.
    pub fn new(player_data_path: impl Into<PathBuf>, enabled: bool, save_enabled: bool) -> Self {
        let path = player_data_path.into().join("advancements");
        if enabled
            && save_enabled
            && !path.exists()
            && let Err(e) = create_dir_all(&path)
        {
            error!(
                "Failed to create player data directory at {}: {e}",
                path.display()
            );
        }
        Self {
            advancement_path: path,
            enabled,
            save_enabled: enabled && save_enabled,
            writes: Mutex::default(),
        }
    }

    /// Retrieves the list of all available advancements in the game.
    #[must_use]
    #[inline]
    pub fn get_advancements(&self) -> Vec<Identifier> {
        Advancement::get_identifier_list().to_vec()
    }

    /// Creates and returns a new instance of `PlayerAdvancement` with the configured path.
    #[inline]
    #[must_use]
    pub fn new_player_advancement(self: Arc<Self>, owner: Uuid) -> PlayerAdvancement {
        PlayerAdvancement::new(self, owner)
    }

    pub(crate) async fn write_for(&self, path: &Path) -> tokio::sync::OwnedMutexGuard<()> {
        let lock = {
            let mut active = self
                .writes
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(lock) = active.get(path).and_then(Weak::upgrade) {
                lock
            } else {
                active.retain(|_, entry| entry.strong_count() != 0);
                let lock = Arc::new(tokio::sync::Mutex::new(()));
                active.insert(path.to_owned(), Arc::downgrade(&lock));
                lock
            }
        };
        lock.lock_owned().await
    }

    /// Saves the advancements of all provided players.
    pub async fn save_all_players(
        &self,
        players: &[Arc<Player>],
    ) -> Result<(), AdvancementDataError> {
        if !self.save_enabled {
            return Ok(());
        }
        let mut directory_ready = false;
        for player in players
            .iter()
            .filter(|player| player.client.should_persist_player_data())
        {
            let path = player
                .advancements
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .path
                .clone();
            // Take the snapshot after earlier writes of this file finish.
            let _write = self.write_for(&path).await;
            let json = player
                .advancements
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .serialize_for_save()?;
            let Some(json) = json else { continue };
            if !directory_ready {
                tokio::fs::create_dir_all(&self.advancement_path)
                    .await
                    .map_err(AdvancementDataError::Io)?;
                directory_ready = true;
            }
            replace_file(&path, json)
                .await
                .map_err(AdvancementDataError::Io)?;
        }
        Ok(())
    }

    /// Saves the advancements of a specific player.
    pub async fn save_player(&self, player: &Arc<Player>) -> Result<(), AdvancementDataError> {
        self.save_all_players(slice::from_ref(player)).await
    }
}

/// Writes beside the file and then takes its place. A process that dies in
/// between must not leave half a file: its player could not log in again.
pub(crate) async fn replace_file(path: &Path, json: String) -> std::io::Result<()> {
    let new = path.with_extension("json.new");
    let result = match tokio::fs::write(&new, json).await {
        Ok(()) => tokio::fs::rename(&new, path).await,
        Err(error) => Err(error),
    };
    if result.is_err() {
        let _ = tokio::fs::remove_file(&new).await;
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[tokio::test]
    async fn a_busy_advancement_file_only_delays_its_own_player() {
        let dir = tempfile::tempdir().unwrap();
        let manager = Arc::new(AdvancementManager::new(dir.path(), true, true));
        let first = manager.clone().new_player_advancement(Uuid::new_v4());
        let second = manager.clone().new_player_advancement(Uuid::new_v4());
        let writing = manager.write_for(&first.path).await;
        let same = first.save();
        tokio::pin!(same);
        assert!(futures::poll!(&mut same).is_pending());
        tokio::time::timeout(std::time::Duration::from_secs(5), second.save())
            .await
            .unwrap()
            .unwrap();
        assert!(second.path.is_file());
        assert!(!first.path.exists());
        drop(writing);
        same.await.unwrap();
        assert!(first.path.is_file());
    }

    #[test]
    fn advancement_manager_new() {
        let path = PathBuf::from("test_data");
        let manager = AdvancementManager::new(path, true, true);
        assert_eq!(
            manager.advancement_path,
            PathBuf::from("test_data/advancements")
        );
    }

    #[test]
    fn get_advancement_path() {
        let path = PathBuf::from("world/playerdata");
        let manager = AdvancementManager::new(path, true, true);
        let advancement_path = manager.advancement_path;
        assert!(advancement_path.ends_with("advancements"));
    }
}
