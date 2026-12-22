//! Install the sounds and emitters of the pinned content release.

use std::{
    hash::{BuildHasher, RandomState},
    sync::Arc,
};

use anyhow::{Context, Result};
use atoll_kraken::client::View;
use atoll_ops::actors::REGISTRY_ARTIFACT;
use atoll_pack::compiler::release_sound_registry;
use atoll_pumpkin::{RunningEngine, SoundClock, SoundContent, Sounds};
use atoll_types::{GroupId, ReleaseId};

/// Load sounds from the release's private registry artifact and start its
/// emitters. Viewers hear them only once the proxy reports the same release
/// applied. A release without sounds installs nothing.
pub(crate) fn install(
    engine: &RunningEngine,
    active: Option<&(View, ReleaseId)>,
    group: Option<GroupId>,
) -> Result<Option<Sounds>> {
    let Some((view, release)) = active else {
        return Ok(None);
    };
    let Some(bytes) = view.artifact(REGISTRY_ARTIFACT) else {
        return Ok(None);
    };
    let Some(registry) =
        release_sound_registry(bytes).map_err(|d| anyhow::anyhow!("{}", d.message))?
    else {
        tracing::warn!(
            %release,
            "This release was built before sound lengths were measured. Build its pack again to play sounds from the server"
        );
        return Ok(None);
    };
    if registry.is_empty() {
        return Ok(None);
    }
    if group.is_none() {
        tracing::warn!("Server group unknown. Sounds placed in a server group do not play");
    }
    engine
        .install_sounds(SoundContent {
            registry: Arc::new(registry),
            release: Some(*release),
            direct_pack: false,
            group,
            seed: RandomState::new().hash_one(release),
            clock: SoundClock::Server,
        })
        .context("installing sounds")
        .map(Some)
}
