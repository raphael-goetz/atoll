use crate::entity::player::Player;
use crate::entity::player::advancement::{AdvancementDataError, PlayerAdvancement};
use pumpkin_data::Advancement;
use pumpkin_util::identifier::Identifier;
use std::fs::create_dir_all;
use std::path::{Path, PathBuf};
use std::slice;
use std::sync::Arc;
use tracing::error;
use uuid::Uuid;

/// Manages player advancements, including data creation and saving.
pub struct AdvancementManager {
    pub advancement_path: PathBuf,
    pub enabled: bool,
    pub save_enabled: bool,
    /// One save at a time. Two of the same player would share a temporary file,
    /// and the older one could end last.
    pub(crate) writes: tokio::sync::Mutex<()>,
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
            writes: tokio::sync::Mutex::default(),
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

    /// Saves the advancements of all provided players.
    pub async fn save_all_players(
        &self,
        players: &[Arc<Player>],
    ) -> Result<(), AdvancementDataError> {
        if !self.save_enabled {
            return Ok(());
        }
        let _writes = self.writes.lock().await;
        let mut to_write = Vec::with_capacity(players.len());
        for player in players
            .iter()
            .filter(|player| player.client.should_persist_player_data())
        {
            let guard = player
                .advancements
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(json) = guard.serialize_for_save()? {
                to_write.push((guard.path.clone(), json));
            }
        }
        if to_write.is_empty() {
            return Ok(());
        }

        if let Err(e) = tokio::fs::create_dir_all(&self.advancement_path).await {
            error!("Failed to create player advancement directory : {e}");
            return Err(AdvancementDataError::Io(e));
        }
        for (path, json) in to_write {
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
