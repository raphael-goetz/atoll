use pumpkin_macros::{Event, cancellable};
use std::sync::Arc;

use crate::entity::player::Player;

use super::PlayerEvent;

/// The chat command that produced a [`PlayerCommandChatEvent`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommandChatKind {
    /// `/me`: a narrative message about the player.
    Emote,
    /// `/say`: an announcement in the player's name.
    Announcement,
    /// `/teammsg` and `/tm`: a message to the player's scoreboard team.
    Team,
}

/// Chat a player authors through a command, fired before the command
/// delivers anything. A handler that cancels the event takes over delivery;
/// the command then sends and logs nothing. Commands run without a player
/// (console, command blocks) do not fire it.
#[cancellable]
#[derive(Event, Clone)]
pub struct PlayerCommandChatEvent {
    /// The player who authored the message.
    pub player: Arc<Player>,
    /// The command that produced the message.
    pub kind: CommandChatKind,
    /// The message body as typed, without decoration.
    pub message: String,
    /// The team's display name for [`CommandChatKind::Team`].
    pub team: Option<String>,
    /// The intended recipients. Empty means every player.
    pub recipients: Vec<Arc<Player>>,
}

impl PlayerCommandChatEvent {
    /// Creates a new, uncancelled `PlayerCommandChatEvent`.
    #[must_use]
    pub const fn new(
        player: Arc<Player>,
        kind: CommandChatKind,
        message: String,
        team: Option<String>,
        recipients: Vec<Arc<Player>>,
    ) -> Self {
        Self {
            player,
            kind,
            message,
            team,
            recipients,
            cancelled: false,
        }
    }
}

impl PlayerEvent for PlayerCommandChatEvent {
    fn get_player(&self) -> &Arc<Player> {
        &self.player
    }
}

/// Offer chat a command is about to produce to the handlers. Returns true
/// when a handler cancelled the event and so took over delivery. Sources
/// without a player never fire the event.
pub(crate) fn taken_over(
    source: &crate::command::context::command_source::CommandSource,
    kind: CommandChatKind,
    message: &str,
    team: Option<String>,
    recipients: Vec<Arc<Player>>,
) -> bool {
    let Some(author) = source.player_or_none() else {
        return false;
    };
    let Some(server) = source.server.as_ref() else {
        return false;
    };
    let Some(player) = server.get_player_by_uuid(author.gameprofile.id) else {
        return false;
    };
    let event = PlayerCommandChatEvent::new(player, kind, message.to_owned(), team, recipients);
    server.plugin_manager.fire_blocking(server, event).cancelled
}
