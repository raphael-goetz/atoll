//! Commands that players type and the host answers, such as the one that
//! opens the list of a part. They stand in the engine's own dispatcher, so
//! the chat completes them and a command that is gone gets the usual answer.

use std::{
    collections::BTreeSet,
    sync::{Arc, Weak},
};

use atoll_types::PlayerId;
use pumpkin_core::{
    command::{
        argument_builder::{ArgumentBuilder, command},
        client_suggestions::{send_bedrock_commands_packet, send_c_commands_packet},
        context::command_context::CommandContext,
        node::{CommandExecutor, CommandExecutorResult, dispatcher::CommandDispatcher},
    },
    net::ClientPlatform,
    server::Server,
};
use tokio::sync::mpsc;
use tracing::warn;

use crate::RunningEngine;

/// Typed commands that wait for the host. More at the same time are dropped.
const WAITING: usize = 256;

struct Typed {
    name: String,
    typed: mpsc::Sender<(PlayerId, String)>,
}

impl CommandExecutor for Typed {
    // This runs on the player's network task, so it only leaves a note.
    fn execute(&self, context: &CommandContext) -> CommandExecutorResult {
        if let Some(player) = context.source.as_player() {
            let note = (PlayerId(player.gameprofile.id), self.name.clone());
            let _ = self.typed.try_send(note);
        }
        Ok(1)
    }
}

/// The commands that a host adds to one engine.
pub struct PlayerCommands {
    server: Weak<Server>,
    /// What the engine itself offers.
    engine: Arc<CommandDispatcher>,
    names: BTreeSet<String>,
    typed: mpsc::Sender<(PlayerId, String)>,
}

impl std::fmt::Debug for PlayerCommands {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PlayerCommands")
            .field("names", &self.names)
            .finish_non_exhaustive()
    }
}

impl PlayerCommands {
    /// Offer exactly these commands, given in alphabetical order. A change
    /// reaches the chat of players who are here at once. A name that the
    /// engine uses itself stays with the engine.
    pub fn set<'a>(&mut self, names: impl Iterator<Item = &'a str> + Clone) {
        if self.names.iter().map(String::as_str).eq(names.clone()) {
            return;
        }
        self.names = names.map(str::to_owned).collect();
        let Some(server) = self.server.upgrade() else {
            return;
        };
        let mut dispatcher = CommandDispatcher::clone(&self.engine);
        for name in &self.names {
            if self.engine.has_command(name) {
                warn!(%name, "the engine has a command with this name");
                continue;
            }
            let typed = Typed {
                name: name.clone(),
                typed: self.typed.clone(),
            };
            dispatcher.register(command(name.clone(), "Open a list").executes(typed));
        }
        let dispatcher = Arc::new(dispatcher);
        server.command_dispatcher.store(Arc::clone(&dispatcher));
        for player in server.get_all_players() {
            if matches!(player.client.as_ref(), ClientPlatform::Bedrock(_)) {
                send_bedrock_commands_packet(&player, &server, &dispatcher);
            } else {
                send_c_commands_packet(&player, &server, &dispatcher);
            }
        }
    }
}

impl RunningEngine {
    /// Prepare commands of the host. Each one a player types arrives on the
    /// receiver with its name.
    pub fn install_commands(&self) -> (PlayerCommands, mpsc::Receiver<(PlayerId, String)>) {
        let (typed, receiver) = mpsc::channel(WAITING);
        let commands = PlayerCommands {
            server: Arc::downgrade(&self.server),
            engine: self.server.command_dispatcher.load_full(),
            names: BTreeSet::new(),
            typed,
        };
        (commands, receiver)
    }
}
