//! Operator console lines relayed by the node monitor over the runtime link
//! (`instance.console.send`). Each line runs through Pumpkin's normal
//! dispatcher as the server console. Its feedback goes to standard output,
//! which the node keeps as the instance log.

use std::collections::BTreeSet;

use atoll_node::{CONSOLE_CAPABILITY, RuntimeLink};
use atoll_pumpkin::RunningEngine;
use tracing::warn;

/// Announce in every report that this runtime takes console lines.
pub(crate) fn announce(capabilities: &mut BTreeSet<String>) {
    capabilities.insert(CONSOLE_CAPABILITY.into());
}

/// Run the lines received with the last report, oldest first.
pub(crate) async fn run(engine: &RunningEngine, link: &mut RuntimeLink) {
    for line in link.take_commands() {
        // The line itself stays out of the log; only its output is visible.
        if let Err(error) = engine.run_console_command(&line).await {
            warn!(%error, "console command did not complete");
        }
    }
}
