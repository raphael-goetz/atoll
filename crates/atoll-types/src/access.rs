//! Who may join a network. The proxy enforces it, `network.access.set`
//! changes it, and `network.guest.*` keep the list of invited people.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::Timestamp;

/// The people a network lets in.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Access {
    /// Everybody who is not banned.
    #[default]
    Everyone,
    /// The invited people and the team.
    Invited,
    /// The team alone: people whose Minecraft account is linked to a Studio
    /// account with a role in the network.
    Team,
}

/// The longest sentence of the owner, in characters.
pub const MESSAGE_LENGTH: usize = 120;

/// The most people a network can invite.
pub const GUEST_LIMIT: usize = 1000;

/// The most names one call can add.
pub const GUEST_BATCH: usize = 100;

/// Whether this can be the name of a Java account.
pub fn is_player_name(name: &str) -> bool {
    (1..=16).contains(&name.len())
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

/// A marked Bedrock name, after the proxy has replaced spaces with underscores.
/// A directory search can start with just the mark. An invitation cannot.
pub fn marked_name(name: &str, prefix: bool) -> bool {
    name.strip_prefix(['.', '!', '~', '+', '-'])
        .is_some_and(|tag| {
            (prefix || !tag.is_empty())
                && tag.chars().nth(15).is_none()
                && tag
                    .chars()
                    .all(|c| c.is_alphanumeric() || matches!(c, '_' | '#'))
        })
}

/// Request of `network.access.set`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetAccess {
    /// Who may join from now on.
    pub access: Access,
    /// Only with `team`: the network then opens again by itself, for the
    /// people it let in before. Omit it to stay closed until the next change.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reopens_at: Option<Timestamp>,
    /// A sentence of your own that refused people read, as plain text. Not
    /// with `everyone`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(length(max = 120))]
    pub message: Option<String>,
    /// Also send home who is online and could not join again. Otherwise they
    /// stay until they leave.
    #[serde(default)]
    pub send_home: bool,
}

/// Answer of `network.access.get` and `network.access.set`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct AccessView {
    /// Who may join right now.
    pub access: Access,
    /// When a closed network opens again by itself.
    pub reopens_at: Option<Timestamp>,
    /// Whom it lets in then.
    pub reopens_for: Option<Access>,
    /// The owner's own sentence for refused people.
    pub message: Option<String>,
    /// Number of invited people, also while the setting does not ask for them.
    pub guests: u32,
    /// Whether the proxy on this host checks accounts with Mojang. If `false`,
    /// anybody can use any name, and names prove nothing. Absent if this host
    /// runs no proxy for the network.
    pub accounts_checked: Option<bool>,
}

/// One invited person.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Guest {
    /// Current Minecraft name, or the invited one as long as nobody joined.
    pub name: String,
    /// Time of the invitation.
    pub invited_at: Timestamp,
    /// Start of the last visit. Absent for somebody who never joined.
    pub joined_at: Option<Timestamp>,
    /// Whether the person is here now.
    pub online: bool,
}

/// Answer of `network.guest.list`, ordered by name.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Guests {
    /// Everybody who is invited.
    pub guests: Vec<Guest>,
    /// Whether you may see who has joined. That needs `players.read`. If
    /// `false`, `joined_at` and `online` say nothing.
    pub visits_shown: bool,
}

/// Request of `network.guest.add`.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AddGuests {
    /// Minecraft names. Upper and lower case do not matter.
    #[schemars(length(min = 1, max = 100))]
    pub names: Vec<String>,
}

/// Request of `network.guest.remove`.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RemoveGuest {
    /// The name as `network.guest.list` shows it.
    pub name: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_names_minecraft_allows_are_names() {
        for good in ["a", "Steve_99", "ABCDEFGHIJKLMNOP"] {
            assert!(is_player_name(good), "{good}");
        }
        for bad in [
            "",
            "ABCDEFGHIJKLMNOPQ",
            "two words",
            "müller",
            "a-b",
            ".bed",
        ] {
            assert!(!is_player_name(bad), "{bad}");
        }
    }
}
