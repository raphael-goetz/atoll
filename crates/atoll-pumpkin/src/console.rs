//! Run operator lines as the server console, exactly like a line typed into
//! Pumpkin's own terminal: plugins see a cancellable `ServerCommandEvent`, the
//! normal dispatcher executes it with console permissions, and the console
//! sender prints any feedback to standard output, which the node captures as
//! the instance log.

use std::sync::Arc;

use pumpkin_core::{
    command::CommandSender, plugin::api::events::server::server_command::ServerCommandEvent,
};

use crate::{EngineError, RunningEngine};

impl RunningEngine {
    /// Execute one console line and wait until the dispatcher returns. The
    /// caller validates the line. A leading slash is accepted and ignored.
    pub async fn run_console_command(&self, line: &str) -> Result<(), EngineError> {
        let server = Arc::clone(&self.server);
        let line = line.to_owned();
        self.server
            .spawn_task(async move {
                let event = server
                    .plugin_manager
                    .fire(&server, ServerCommandEvent::new(line.clone()))
                    .await;
                if !event.cancelled {
                    server
                        .command_dispatcher
                        .load()
                        .handle_command(&CommandSender::Console.into_source(&server), &line);
                }
            })
            .await?;
        Ok(())
    }
}
