use std::{
    fs,
    path::{Path, PathBuf},
    sync::RwLock,
};

use serde::{Deserialize, Serialize};
use tracing::{debug, error, warn};

const DATA_FOLDER: &str = "data/";

pub mod op;

pub mod advancement_data;
pub mod banlist_serializer;
pub mod banned_ip;
pub mod banned_player;
pub mod datapack;
pub mod player_server;
pub mod usercache;
pub mod whitelist;

#[derive(Default)]
pub struct VanillaData {
    pub banned_ip_list: RwLock<banned_ip::BannedIpList>,
    pub banned_player_list: RwLock<banned_player::BannedPlayerList>,
    pub operator_config: RwLock<op::OperatorConfig>,
    pub user_cache: RwLock<usercache::UserCache>,
    pub whitelist_config: RwLock<whitelist::WhitelistConfig>,
}

impl VanillaData {
    /// Honor pre-provisioned access lists without creating, repairing or
    /// expiring records on disk. A malformed list fails the launch.
    pub(crate) fn read_only(directory: &Path) -> std::io::Result<Self> {
        fn read<T: LoadJSONConfiguration + Default + for<'de> Deserialize<'de>>(
            directory: &Path,
        ) -> std::io::Result<RwLock<T>> {
            let mut list: T = match fs::read(directory.join(T::get_path())) {
                Ok(bytes) => serde_json::from_slice(&bytes)
                    .map_err(|_| std::io::Error::other("invalid server access list"))?,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => T::default(),
                Err(error) => return Err(error),
            };
            // An explicit empty directory disables automatic saves, including
            // ban-list expiry. None would fall back to the process directory.
            list.set_directory(PathBuf::new());
            Ok(RwLock::new(list))
        }
        Ok(Self {
            banned_ip_list: read(directory)?,
            banned_player_list: read(directory)?,
            operator_config: read(directory)?,
            whitelist_config: read(directory)?,
            user_cache: RwLock::default(),
        })
    }

    #[must_use]
    pub fn load() -> Self {
        Self::load_from(Path::new(DATA_FOLDER))
    }

    /// Keep the storage location with each list, including saves triggered by expiry.
    #[must_use]
    pub fn load_from(directory: &Path) -> Self {
        Self {
            banned_ip_list: RwLock::new(banned_ip::BannedIpList::load_from(directory)),
            banned_player_list: RwLock::new(banned_player::BannedPlayerList::load_from(directory)),
            operator_config: RwLock::new(op::OperatorConfig::load_from(directory)),
            user_cache: RwLock::new(usercache::UserCache::load_from(directory)),
            whitelist_config: RwLock::new(whitelist::WhitelistConfig::load_from(directory)),
        }
    }
}

pub trait LoadJSONConfiguration {
    #[must_use]
    fn load() -> Self
    where
        Self: Sized + Default + Serialize + for<'de> Deserialize<'de>,
    {
        Self::load_from(Path::new(DATA_FOLDER))
    }

    #[must_use]
    fn load_from(data_dir: &Path) -> Self
    where
        Self: Sized + Default + Serialize + for<'de> Deserialize<'de>,
    {
        if !data_dir.exists() {
            debug!("creating new data root folder");
            if let Err(err) = fs::create_dir_all(data_dir) {
                error!(%err, "Could not create data directory");
            }
        }
        let path = data_dir.join(Self::get_path());

        let mut config = if path.exists() {
            let file_content = match fs::read_to_string(&path) {
                Ok(c) => c,
                Err(err) => {
                    error!(
                        "Couldn't read configuration file at {}: {err}",
                        path.display()
                    );
                    let mut config = Self::default();
                    config.set_directory(data_dir.to_owned());
                    return config;
                }
            };

            match serde_json::from_str(&file_content) {
                Ok(c) => c,
                Err(err) => {
                    error!(
                        "Couldn't parse data config at {}. Reason: {err}. Falling back to default.",
                        path.display()
                    );
                    Self::default()
                }
            }
        } else {
            let content = Self::default();

            if let Ok(json_str) = serde_json::to_string_pretty(&content)
                && let Err(err) = fs::write(&path, json_str)
            {
                error!(%err, "Could not initialize access list");
            }

            content
        };

        config.set_directory(data_dir.to_owned());
        config.validate();
        config
    }

    fn get_path() -> &'static Path;

    fn set_directory(&mut self, directory: PathBuf);

    fn directory(&self) -> &Path;

    fn validate(&self);
}

pub trait SaveJSONConfiguration: LoadJSONConfiguration {
    fn save(&self)
    where
        Self: Sized + Default + Serialize + for<'de> Deserialize<'de>,
    {
        let data_dir = self.directory();
        if data_dir.as_os_str().is_empty() {
            return;
        }
        if let Err(err) = fs::create_dir_all(data_dir) {
            warn!(%err, "Could not create data directory");
            return;
        }
        let path = data_dir.join(Self::get_path());

        let content = match serde_json::to_string_pretty(self) {
            Ok(content) => content,
            Err(err) => {
                warn!(
                    "Couldn't serialize operator data config to {}. Reason: {err}",
                    path.display()
                );
                return;
            }
        };

        if let Err(err) = std::fs::write(&path, content) {
            warn!(
                "Couldn't write operator config to {}. Reason: {err}",
                path.display()
            );
        }
    }
}
