//! Install the custom blocks of the pinned content release before play.

use std::sync::Arc;

use anyhow::{Context, Result, ensure};
use atoll_kraken::client::View;
use atoll_ops::actors::REGISTRY_ARTIFACT;
use atoll_pack::compiler::{Target, carrier_state, release_registries};
use atoll_pumpkin::{BlockContent, EngineError, RunningEngine};
use atoll_types::ReleaseId;
use tracing::warn;

/// Load the item and block registries from the release's private registry
/// artifact and install them for the overworld. Viewers see carriers only
/// once the proxy reports the same release applied. Returns whether blocks
/// were installed. A release without blocks installs nothing.
pub(crate) fn install(engine: &RunningEngine, active: Option<&(View, ReleaseId)>) -> Result<bool> {
    let Some((view, release)) = active else {
        return Ok(false);
    };
    let Some(bytes) = view.artifact(REGISTRY_ARTIFACT) else {
        return Ok(false);
    };
    let (target, items, blocks) =
        release_registries(bytes).map_err(|d| anyhow::anyhow!("{}", d.message))?;
    ensure!(
        target == Target::Java26_4_1.profile(),
        "unexpected block target"
    );
    if blocks.iter().next().is_none() {
        return Ok(false);
    }
    let content = BlockContent {
        registry: Arc::new(blocks),
        items: Arc::new(items),
        states: carrier_state,
        release: Some(*release),
        direct_pack: false,
        locale: "en".into(),
    };
    match engine.install_blocks(content) {
        Ok(()) => Ok(true),
        // Published snapshots stay vanilla until display-backed blocks exist.
        Err(EngineError::InvalidConfig("custom blocks need writable terrain")) => {
            warn!("Custom blocks skipped on read-only terrain");
            Ok(false)
        }
        Err(error) => Err(error).context("installing custom blocks"),
    }
}
