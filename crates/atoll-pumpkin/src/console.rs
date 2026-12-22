//! Run operator lines as the server console, exactly like a line typed into
//! Pumpkin's own terminal: plugins see a cancellable `ServerCommandEvent`, the
//! normal dispatcher executes it with console permissions, and the console
//! sender prints any feedback to standard output, which the node captures as
//! the instance log. An engine without built-in commands still answers `list`
//! and `say` here, so every managed server has a usable console.

use std::sync::Arc;

use pumpkin_core::{
    command::CommandSender, plugin::api::events::server::server_command::ServerCommandEvent,
    server::Server,
};
use pumpkin_data::world::SAY_COMMAND;
use pumpkin_util::text::TextComponent;

use crate::{EngineError, RunningEngine};

impl RunningEngine {
    /// Execute one console line and wait until the dispatcher returns. The
    /// caller validates the line. A leading slash is accepted and ignored.
    pub async fn run_console_command(&self, line: &str) -> Result<(), EngineError> {
        let server = Arc::clone(&self.server);
        let line = line.to_owned();
        let built_in = self.capabilities().commands;
        self.server
            .spawn_task(async move {
                let event = server
                    .plugin_manager
                    .fire(&server, ServerCommandEvent::new(line.clone()))
                    .await;
                if !event.cancelled && (built_in || !answer_without_commands(&server, &line)) {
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

/// Answer `list` and `say` when the dispatcher has no built-in commands.
/// Returns false for every other line, which the dispatcher then refuses.
fn answer_without_commands(server: &Arc<Server>, line: &str) -> bool {
    let line = line.trim();
    let line = line.strip_prefix('/').unwrap_or(line);
    let answer = match line.split_once(char::is_whitespace) {
        None if line == "list" => Some(online(server)),
        Some(("say", message)) => announce(server, message.trim()),
        _ => return false,
    };
    if let Some(answer) = answer {
        CommandSender::Console.send_message(answer);
    }
    true
}

fn online(server: &Server) -> TextComponent {
    let names: Vec<_> = server
        .get_all_players()
        .iter()
        .map(|player| player.gameprofile.name.clone())
        .collect();
    TextComponent::text(format!(
        "There are {} of a max of {} players online: {}",
        names.len(),
        server.advanced_config.networking.java.max_players,
        names.join(", ")
    ))
}

/// Announce to every player. A plugin can cancel or change the broadcast.
fn announce(server: &Arc<Server>, message: &str) -> Option<TextComponent> {
    let (message, sender) = server.broadcast_message(
        &TextComponent::text(message.to_owned()),
        &TextComponent::text("Server"),
        SAY_COMMAND,
        None,
    )?;
    Some(TextComponent::text(format!(
        "[{}] {}",
        sender.get_text(),
        message.get_text()
    )))
}
