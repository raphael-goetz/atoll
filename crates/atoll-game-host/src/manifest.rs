//! What a game build declares and what the host grants it.

use std::{collections::BTreeMap, collections::BTreeSet, fmt};

use serde::{Deserialize, Serialize};

/// A host capability. Each one is a separate interface of `atoll:game@0.1`.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Capability {
    /// `atoll:game/messages`: system messages to players of the match.
    Messages,
    /// `atoll:game/teleport`: move players within the match world.
    Teleport,
    /// `atoll:game/blocks`: block changes in the match world.
    Blocks,
    /// `atoll:game/timers`: callbacks after a number of match ticks.
    Timers,
    /// `atoll:game/scores`: per-player scores of the match.
    Scores,
    /// `atoll:game/kits`: equip resolved kit layouts.
    Kits,
    /// `atoll:game/stats`: per-player statistics, committed with the round.
    Stats,
    /// `atoll:game/results`: the durable result of a round.
    Results,
    /// `atoll:game/positions`: where players of the match are.
    Positions,
    /// `atoll:game/figures`: NPCs and holograms of the release in the match.
    Figures,
    /// `atoll:game/secrets`: read a named credential granted by the server.
    Secrets,
    /// Play and stop sounds.
    Sounds,
    /// Titles, action bars and boss bars.
    Screen,
    /// Coloured dust at points or along lines.
    Particles,
    /// Player health, movement and status.
    Condition,
    /// Per-viewer hiding and glow.
    Visibility,
    /// Directional damage rules and lethal hit interception.
    Combat,
    /// Receive observed actions through the optional events export.
    Events,
    /// Spectate or rejoin play.
    Watching,
    /// Inspect blocks and free paths.
    WorldView,
    /// Lock kit slots and display cooldowns.
    Items,
    /// Place and move packet-only item displays.
    Props,
    /// Match restrictions, time and weather.
    Rules,
}

impl Capability {
    /// Every capability, in interface order.
    pub const ALL: [Self; 23] = [
        Self::Messages,
        Self::Teleport,
        Self::Blocks,
        Self::Timers,
        Self::Scores,
        Self::Kits,
        Self::Stats,
        Self::Results,
        Self::Positions,
        Self::Figures,
        Self::Secrets,
        Self::Sounds,
        Self::Screen,
        Self::Particles,
        Self::Condition,
        Self::Visibility,
        Self::Combat,
        Self::Events,
        Self::Watching,
        Self::WorldView,
        Self::Items,
        Self::Props,
        Self::Rules,
    ];

    /// The WIT interface name without package or version.
    pub fn interface(self) -> &'static str {
        match self {
            Self::Messages => "messages",
            Self::Teleport => "teleport",
            Self::Blocks => "blocks",
            Self::Timers => "timers",
            Self::Scores => "scores",
            Self::Kits => "kits",
            Self::Stats => "stats",
            Self::Results => "results",
            Self::Positions => "positions",
            Self::Figures => "figures",
            Self::Secrets => "secrets",
            Self::Sounds => "sounds",
            Self::Screen => "screen",
            Self::Particles => "particles",
            Self::Condition => "condition",
            Self::Visibility => "visibility",
            Self::Combat => "combat",
            Self::Events => "events",
            Self::Watching => "watching",
            Self::WorldView => "world-view",
            Self::Items => "items",
            Self::Props => "props",
            Self::Rules => "rules",
        }
    }

    pub(crate) fn from_interface(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|cap| cap.interface() == name)
    }
}

impl fmt::Display for Capability {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.interface())
    }
}

/// When a running match may move to a newer build of its game.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ReloadPolicy {
    /// Only matches created after activation use the new build. Running matches
    /// finish on their pinned build.
    #[default]
    NextMatch,
    /// Running matches also switch at their next round end.
    BetweenRounds,
}

/// The manifest shipped with a game component.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GameManifest {
    /// Stable game identifier: 1 to 64 lowercase letters, digits, `.`, `_` or `-`.
    pub game: String,
    /// Build label, 1 to 64 printable ASCII characters.
    pub version: String,
    /// Host capabilities the game calls. Calls to any other capability are refused.
    #[serde(default)]
    pub capabilities: BTreeSet<Capability>,
    /// Credential names requested from the server with the `secrets` capability.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub secrets: Vec<String>,
    /// Immutable settings passed to every match.
    #[serde(default)]
    pub settings: BTreeMap<String, String>,
    /// Whether running matches may switch to this build at a round end.
    #[serde(default)]
    pub reload: ReloadPolicy,
}

impl GameManifest {
    /// A manifest without capabilities or settings.
    pub fn new(game: impl Into<String>, version: impl Into<String>) -> Self {
        Self {
            game: game.into(),
            version: version.into(),
            capabilities: BTreeSet::new(),
            secrets: Vec::new(),
            settings: BTreeMap::new(),
            reload: ReloadPolicy::default(),
        }
    }

    /// Request a capability.
    pub fn with_capability(mut self, capability: Capability) -> Self {
        self.capabilities.insert(capability);
        self
    }

    /// Request the secrets capability and one named credential.
    pub fn with_secret(mut self, name: impl Into<String>) -> Self {
        self.capabilities.insert(Capability::Secrets);
        self.secrets.push(name.into());
        self
    }

    /// Add an immutable setting.
    pub fn with_setting(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.settings.insert(key.into(), value.into());
        self
    }

    /// Set the reload policy.
    pub fn with_reload(mut self, reload: ReloadPolicy) -> Self {
        self.reload = reload;
        self
    }

    pub(crate) fn check(&self) -> Result<(), &'static str> {
        let valid_name = |name: &str| {
            (1..=64).contains(&name.len())
                && name
                    .as_bytes()
                    .iter()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || b"._-".contains(c))
        };
        if !valid_name(&self.game) {
            return Err("game uses 1 to 64 lowercase letters, digits, '.', '_' or '-'");
        }
        if !self.secrets.is_empty() && !self.capabilities.contains(&Capability::Secrets) {
            return Err("request the secrets capability to name credentials");
        }
        if self.secrets.len() > 16
            || self.secrets.iter().any(|name| !valid_name(name))
            || self.secrets.iter().collect::<BTreeSet<_>>().len() != self.secrets.len()
        {
            return Err(
                "use up to 16 distinct secret names of 1 to 64 lowercase letters, digits, '.', '_' or '-'",
            );
        }
        if self.version.is_empty()
            || self.version.len() > 64
            || !self.version.bytes().all(|c| c.is_ascii_graphic())
        {
            return Err("version uses 1 to 64 printable ASCII characters");
        }
        if self.settings.len() > 64
            || self
                .settings
                .iter()
                .any(|(key, value)| key.is_empty() || key.len() > 64 || value.len() > 1024)
        {
            return Err("at most 64 settings with keys of 1 to 64 bytes and values up to 1 KiB");
        }
        Ok(())
    }
}
