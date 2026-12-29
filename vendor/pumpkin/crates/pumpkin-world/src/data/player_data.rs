use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};
use std::fs::{File, create_dir_all, remove_file, rename, symlink_metadata};
use std::io;
use std::path::{Path, PathBuf};
use tracing::{debug, error};
use uuid::Uuid;

/// Manages the storage and retrieval of player data from disk and memory cache.
///
/// This struct provides functions to load and save player data to/from NBT files,
/// with a memory cache to handle player disconnections temporarily.
pub struct PlayerDataStorage {
    base: Option<PathBuf>,
    /// Path to the directory where player data is stored
    data_path: PathBuf,
    /// Whether player data saving is enabled
    save_enabled: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum PlayerDataError {
    #[error("IO error: {0}")]
    Io(#[from] io::Error),
    #[error("NBT error: {0}")]
    Nbt(String),
}

impl PlayerDataStorage {
    /// Creates a new `PlayerDataStorage` with the specified data path and cache expiration time.
    pub fn new(data_path: impl Into<PathBuf>, enabled: bool) -> Self {
        let path = data_path.into();
        if cfg!(feature = "world-write")
            && enabled
            && !path.exists()
            && let Err(e) = create_dir_all(&path)
        {
            error!(
                "Failed to create player data directory at {}: {e}",
                path.display()
            );
        }

        Self {
            base: None,
            data_path: path,
            save_enabled: enabled,
        }
    }

    #[must_use]
    pub fn with_base(mut self, base: Option<PathBuf>) -> Self {
        self.base = base;
        self
    }

    #[must_use]
    pub const fn get_data_path(&self) -> &PathBuf {
        &self.data_path
    }

    #[must_use]
    pub const fn is_save_enabled(&self) -> bool {
        cfg!(feature = "world-write") && self.save_enabled
    }

    pub const fn set_save_enabled(&mut self, enabled: bool) {
        self.save_enabled = enabled;
    }

    /// Returns the path for a player's data file based on their UUID.
    #[must_use]
    pub fn get_player_data_path(&self, uuid: &Uuid) -> PathBuf {
        self.get_data_path().join(format!("{uuid}.dat"))
    }

    /// Loads player data from NBT file or cache.
    ///
    /// This function first checks if player data exists in the cache.
    /// If not, it attempts to load the data from a .dat file on disk.
    ///
    /// # Arguments
    ///
    /// * `uuid` - The UUID of the player to load data for.
    ///
    /// # Returns
    ///
    /// A Result containing either the player's NBT data or an error.
    pub fn load_player_data(&self, uuid: &Uuid) -> Result<(bool, NbtCompound), PlayerDataError> {
        // If player data saving is disabled, return empty data
        if !self.is_save_enabled() {
            return Ok((false, NbtCompound::new()));
        }

        // The base answers only for a player without a file of their own.
        let own = self.get_player_data_path(uuid);
        let base = self.base.as_ref().map(|b| b.join(format!("{uuid}.dat")));
        for (layer, path) in [("own", Some(own)), ("base", base)] {
            let Some(path) = path else { continue };
            match read_player_data(&path) {
                Ok(Some(nbt)) => {
                    debug!("Loaded player data for {uuid} from disk");
                    return Ok((true, nbt));
                }
                Ok(None) => {}
                Err(e) => {
                    // The path names the player and the host's folders.
                    error!(layer, "Cannot read a player data file: {e}");
                    return Err(e);
                }
            }
        }
        debug!("No player data file found for {uuid}");
        Ok((false, NbtCompound::new()))
    }

    /// Saves player data to NBT file and updates cache.
    ///
    /// The data is written to a file beside the .dat file, which then takes its
    /// place. A process that dies in between leaves the old file or the new one.
    /// After a power loss the file can be older than this save, see
    /// [`Self::save_player_data_synced`].
    ///
    /// # Arguments
    ///
    /// * `uuid` - The UUID of the player to save data for.
    /// * `data` - The NBT compound data to save.
    ///
    /// # Returns
    ///
    /// A Result indicating success or the error that occurred.
    pub fn save_player_data(&self, uuid: &Uuid, data: NbtCompound) -> Result<(), PlayerDataError> {
        self.replace_player_data(uuid, data, false)
    }

    /// [`Self::save_player_data`] that returns once the data is on the disk.
    pub fn save_player_data_synced(
        &self,
        uuid: &Uuid,
        data: NbtCompound,
    ) -> Result<(), PlayerDataError> {
        self.replace_player_data(uuid, data, true)
    }

    fn replace_player_data(
        &self,
        uuid: &Uuid,
        data: NbtCompound,
        sync: bool,
    ) -> Result<(), PlayerDataError> {
        // Skip saving if disabled in config
        if !cfg!(feature = "world-write") || !self.is_save_enabled() {
            return Ok(());
        }

        let path = self.get_player_data_path(uuid);

        // Ensure parent directory exists
        if let Some(parent) = path.parent()
            && let Err(e) = create_dir_all(parent)
        {
            error!("Failed to create player data directory: {e}");
            return Err(PlayerDataError::Io(e));
        }

        // The next save overwrites what a killed process left under this name.
        let new = path.with_extension("dat.new");
        let result = write_player_data(&new, data, sync)
            .and_then(|()| rename(&new, &path).map_err(PlayerDataError::Io));
        match &result {
            Ok(()) => debug!("Saved player data for {uuid} to disk"),
            Err(e) => {
                error!("Failed to save player data: {e}");
                let _ = remove_file(&new);
            }
        }
        result
    }
}

/// `None` only if there is no file. A link to a missing file is a failed read:
/// a save would replace the link.
fn read_player_data(path: &Path) -> Result<Option<NbtCompound>, PlayerDataError> {
    match symlink_metadata(path) {
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    }
    let data = pumpkin_nbt::nbt_compress::read_gzip_compound_tag(File::open(path)?)
        .map_err(|e| PlayerDataError::Nbt(e.to_string()))?;
    check_sections(&data)
        .map_err(|section| PlayerDataError::Nbt(format!("{section} is damaged")))?;
    Ok(Some(data))
}

/// Names the first section that is there but does not have the shape that is saved.
/// Loading skips what it does not understand, and the next save would drop it. An
/// item of the right shape that this version does not know is not found here.
fn check_sections(data: &NbtCompound) -> Result<(), &'static str> {
    let item = |item: &NbtCompound| {
        item.get_string("id").is_some_and(|id| !id.is_empty())
            && item.get("count").is_none_or(|_| {
                item.get_numeric_int("count")
                    .is_some_and(|count| (1..=99).contains(&count))
            })
            && (item.get("components").is_none() || item.get_compound("components").is_some())
    };
    let list = |name, slots: fn(i8) -> bool| {
        data.get(name).is_none_or(|_| {
            data.get_list(name).is_some_and(|items| {
                let mut seen = [false; 41];
                items.iter().all(|tag| {
                    let Some(tag) = tag.extract_compound() else {
                        return false;
                    };
                    let Some(slot) = tag.get_byte("Slot").filter(|s| slots(*s)) else {
                        return false;
                    };
                    // Legacy and current equipment numbers name the same slots.
                    let index = match slot {
                        100..=103 => slot - 64,
                        -106 => 40,
                        other => other,
                    };
                    !std::mem::replace(&mut seen[index as usize], true) && item(tag)
                })
            })
        })
    };
    if !list(
        "Inventory",
        |slot| matches!(slot, 0..=40 | 100..=103 | -106),
    ) {
        return Err("Inventory");
    }
    if !list("EnderItems", |slot| (0..27).contains(&slot)) {
        return Err("EnderItems");
    }
    let worn = |equipment: &NbtCompound| {
        ["head", "chest", "legs", "feet", "offhand"]
            .iter()
            .all(|slot| {
                equipment.get(slot).is_none() || equipment.get_compound(slot).is_some_and(item)
            })
    };
    if data.get("equipment").is_some() && !data.get_compound("equipment").is_some_and(worn) {
        return Err("equipment");
    }
    let counted = |stats: &NbtCompound| {
        stats.child_tags.iter().all(|(key, value)| {
            matches!(value, NbtTag::Int(_))
                && key.split_once(':').is_some_and(|(category, stat)| {
                    category.parse::<i32>().is_ok() && stat.parse::<i32>().is_ok()
                })
        })
    };
    if data.get("Statistics").is_some() && !data.get_compound("Statistics").is_some_and(counted) {
        return Err("Statistics");
    }
    Ok(())
}

fn write_player_data(path: &Path, data: NbtCompound, sync: bool) -> Result<(), PlayerDataError> {
    let file = File::create(path)?;
    pumpkin_nbt::nbt_compress::write_gzip_compound_tag(data, &file)
        .map_err(|e| PlayerDataError::Nbt(e.to_string()))?;
    if sync {
        file.sync_all()?;
    }
    Ok(())
}

#[cfg(all(test, feature = "world-write"))]
mod tests {
    use super::*;

    fn data(level: i32) -> NbtCompound {
        let mut data = NbtCompound::new();
        data.put_int("level", level);
        data
    }

    fn level(storage: &PlayerDataStorage, uuid: &Uuid) -> Option<i32> {
        let (found, data) = storage.load_player_data(uuid).unwrap();
        found.then(|| data.get_int("level")).flatten()
    }

    /// A save writes beside the file, so whoever dies in it leaves this.
    #[test]
    fn a_save_that_was_cut_short_changes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let storage = PlayerDataStorage::new(dir.path(), true);
        let uuid = Uuid::from_u128(1);
        let cut = dir.path().join(format!("{uuid}.dat.new"));

        std::fs::write(&cut, [0x1f, 0x8b, 8]).unwrap();
        assert_eq!(level(&storage, &uuid), None);
        storage.save_player_data(&uuid, data(1)).unwrap();
        assert!(!cut.exists());

        std::fs::write(&cut, [0x1f, 0x8b, 8]).unwrap();
        assert_eq!(level(&storage, &uuid), Some(1));
        storage.save_player_data_synced(&uuid, data(2)).unwrap();
        assert_eq!(level(&storage, &uuid), Some(2));
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn a_save_that_fails_keeps_the_last_one() {
        let dir = tempfile::tempdir().unwrap();
        let storage = PlayerDataStorage::new(dir.path(), true);
        let uuid = Uuid::from_u128(1);
        storage.save_player_data(&uuid, data(1)).unwrap();
        // Nothing can be written under the name of the new file.
        std::fs::create_dir(dir.path().join(format!("{uuid}.dat.new"))).unwrap();
        assert!(storage.save_player_data(&uuid, data(2)).is_err());
        assert!(storage.save_player_data_synced(&uuid, data(2)).is_err());
        assert_eq!(level(&storage, &uuid), Some(1));
    }
}
