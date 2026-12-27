//! The immutable part of destination counts. Only the route selection is
//! cached. Visibility and session counts come from each new exchange.

use std::{
    collections::{BTreeMap, BTreeSet, btree_map::Entry},
    sync::{Arc, Mutex, PoisonError},
};

use atoll_control::LiveInstance;
use atoll_kraken::{
    Kraken,
    builtin::{HOLOGRAM, Hologram, NETWORK_SETTINGS, NetworkSettings},
};
use atoll_types::{ApiError, GroupId, NetworkId, ReleaseId};

use super::released_entry;

type Groups = Arc<BTreeSet<GroupId>>;

#[derive(Default)]
pub(super) struct Destinations {
    releases: Mutex<BTreeMap<(NetworkId, ReleaseId), Groups>>,
}

impl Destinations {
    pub(super) fn counts(
        &self,
        cms: &Kraken,
        network: NetworkId,
        server: &LiveInstance,
        online: &BTreeMap<GroupId, u32>,
    ) -> BTreeMap<GroupId, u32> {
        let Some(release) = server.release else {
            return BTreeMap::new();
        };
        let groups = match self.groups(cms, network, release) {
            Ok(groups) => groups,
            Err(error) => {
                // A missing value shows as a dash and must not break clicks.
                tracing::warn!(code = ?error.code, %release, "sign destinations not read");
                return BTreeMap::new();
            }
        };
        groups
            .intersection(&server.destinations)
            .map(|&id| (id, online.get(&id).copied().unwrap_or_default()))
            .collect()
    }

    fn groups(
        &self,
        cms: &Kraken,
        network: NetworkId,
        release: ReleaseId,
    ) -> Result<Groups, ApiError> {
        let key = (network, release);
        let lock = || self.releases.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(groups) = lock().get(&key).cloned() {
            return Ok(groups);
        }
        let manifest = cms.release(release)?;
        let mut groups = BTreeSet::new();
        let mut settings = BTreeMap::new();
        for row in manifest.content.values().filter(|row| {
            row.schema == HOLOGRAM
                && row
                    .dependencies
                    .iter()
                    .any(|d| d.path == "/destination/network")
        }) {
            let Some(destination) = released_entry(cms, &manifest, row.id, HOLOGRAM)?
                .and_then(|value| serde_json::from_value::<Hologram>(value).ok())
                .filter(|board| !board.placements.is_empty())
                .and_then(|board| board.destination)
            else {
                continue;
            };
            let routes = match settings.entry(destination.network) {
                Entry::Occupied(entry) => entry.into_mut(),
                Entry::Vacant(entry) => {
                    let Some(policy) =
                        released_entry(cms, &manifest, destination.network, NETWORK_SETTINGS)?
                            .and_then(|value| {
                                serde_json::from_value::<NetworkSettings>(value).ok()
                            })
                    else {
                        continue;
                    };
                    entry.insert(policy.routes)
                }
            };
            if let Some(&group) = routes.get(&destination.route) {
                groups.insert(group);
            }
        }
        let mut cache = lock();
        if cache.len() >= 128 {
            cache.pop_first();
        }
        Ok(cache.entry(key).or_insert_with(|| Arc::new(groups)).clone())
    }
}
