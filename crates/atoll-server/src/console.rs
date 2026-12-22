//! Operator console lines relayed by the node monitor over the runtime link
//! (`instance.console.send`). Consume reserved actor operations here before
//! passing ordinary lines to Pumpkin's console dispatcher.

use std::collections::BTreeSet;

use atoll_node::CONSOLE_CAPABILITY;
use atoll_pumpkin::RunningEngine;
use tracing::warn;

use crate::actors::Commands;

/// Announce in every report that this runtime takes console lines.
pub(crate) fn announce(capabilities: &mut BTreeSet<String>) {
    capabilities.insert(CONSOLE_CAPABILITY.into());
}

/// Run the lines received with the last report, oldest first.
pub(crate) async fn run(engine: &RunningEngine, lines: Vec<String>, actors: &mut Commands) {
    for line in lines {
        // The line itself stays out of the log; only its output is visible.
        match actors
            .menu
            .handle(&line, |player| engine.player_locale(player))
        {
            Ok(true) => continue,
            Err(error) => {
                warn!(%error, "menu command rejected");
                continue;
            }
            Ok(false) => {}
        }
        match actors.hud.handle(&line) {
            Ok(true) => continue,
            Err(error) => {
                warn!(%error, "HUD command rejected");
                continue;
            }
            Ok(false) => {}
        }
        match actors.handle(&engine.actors(), &line).await {
            Ok(true) => continue,
            Err(error) => {
                warn!(%error, "actor command rejected");
                continue;
            }
            Ok(false) => {}
        }
        if let Err(error) = engine.run_console_command(&line).await {
            warn!(%error, "console command did not complete");
        }
    }
}
