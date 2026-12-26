//! The node checks each local registration against the immutable launch inputs.
//! Control checks the same contract before retaining observations.

use std::collections::{BTreeMap, BTreeSet};

use atoll_observe::RuntimeMetrics;
use atoll_store::BlobId;
use atoll_types::{ApiError, ContentId, ReleaseId};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{Manifest, WorldPolicy, invalid};

/// Advertised by servers that can switch a verified content release in play.
pub const RELOAD_CAPABILITY: &str = "content.reload";

/// A live release that failed before it could replace the running snapshot.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReloadFailure {
    /// Attempted release. The runtime still reports the one it serves.
    pub release: ReleaseId,
    /// Public diagnostic without file paths, personal data or log output.
    pub message: String,
}

/// Non-secret launch requirements for a single template revision.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RuntimeRequirements {
    /// Only a development assignment can start the dev profile.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub development: bool,
    /// Connection seats, including spectators.
    pub connection_limit: u32,
    /// Seats available for participation in gameplay.
    pub participant_limit: u32,
    /// Pinned publication that must be active before readiness.
    pub release: Option<ReleaseId>,
    /// World revision pinned to this generation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<String>")]
    pub map: Option<BlobId>,
    /// Subsystems required by the template.
    pub required_capabilities: BTreeSet<String>,
    /// Persistent worlds require a verified checkpoint on shutdown.
    pub writable: bool,
    /// A game component must be available before readiness.
    pub game: bool,
    /// A resource pack must be available before readiness.
    pub pack: bool,
}

impl From<&Manifest> for RuntimeRequirements {
    fn from(manifest: &Manifest) -> Self {
        let capacity = &manifest.capacity;
        Self {
            development: manifest.distro == "dev",
            connection_limit: capacity.players,
            participant_limit: capacity
                .custom
                .get("participants")
                .copied()
                .unwrap_or(capacity.players),
            release: manifest.content_release,
            map: manifest.map,
            required_capabilities: manifest.required_capabilities.clone(),
            writable: manifest.world == WorldPolicy::Writable,
            game: manifest.game.is_some(),
            pack: manifest.pack.is_some(),
        }
    }
}

/// Phase observed inside the child, distinct from the node's process state.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RuntimePhase {
    /// Registered and still starting.
    #[default]
    Preparing,
    /// Initial ticks completed and accepting new work.
    Ready,
    /// Currently serving players.
    Serving,
    /// New admissions have been closed.
    Draining,
    /// Finishing world and player writes or discarding ephemeral changes.
    Saving,
    /// Engine teardown complete. The monitor confirms process exit separately.
    Stopped,
    /// Startup, execution or shutdown failed.
    Failed,
}

impl RuntimePhase {
    /// Whether this engine phase allows new sessions, subject to node health.
    pub fn accepting(self) -> bool {
        matches!(self, Self::Ready | Self::Serving)
    }
}

/// Final engine acknowledgement, retained with its process generation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum RuntimeOutcome {
    /// The coordinated checkpoint was committed and verified.
    Saved {
        /// World writer generation, independent of the assignment generation.
        generation: u64,
        /// BLAKE3 digest of the published checkpoint.
        digest: String,
    },
    /// The world policy explicitly discarded changes.
    Discarded,
    /// Content, world or initial tick checks failed.
    StartupFailed,
    /// The running engine stopped abnormally.
    EngineFailed,
    /// The required final checkpoint could not be verified.
    SaveFailed,
}

impl RuntimeOutcome {
    pub(crate) fn valid_for(&self, phase: RuntimePhase, writable: bool) -> bool {
        match self {
            Self::Saved { generation, digest } => {
                phase == RuntimePhase::Stopped
                    && writable
                    && *generation > 0
                    && digest.parse::<BlobId>().is_ok()
            }
            Self::Discarded => phase == RuntimePhase::Stopped && !writable,
            Self::StartupFailed | Self::EngineFailed | Self::SaveFailed => {
                phase == RuntimePhase::Failed
            }
        }
    }
}

/// Most matches one arena report may list. Keeps the report within a link frame.
pub const MAX_ARENA_MATCHES: u16 = 32;

/// Match slots of an arena generation, for matchmaking and the instance list.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ArenaReport {
    /// Matches this generation can host at once.
    pub capacity: u16,
    /// Current matches in creation order.
    pub matches: Vec<MatchReport>,
    /// Outcome of the most recently completed managed operation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_command: Option<crate::ArenaAck>,
}

impl ArenaReport {
    /// Slots that can take another match.
    pub fn free_slots(&self) -> u16 {
        let used = u16::try_from(self.matches.len()).unwrap_or(u16::MAX);
        self.capacity.saturating_sub(used)
    }
}

/// One match of an arena generation. Contains no player identities.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MatchReport {
    /// Number, unique within the generation.
    pub id: u32,
    /// Published map of the match template.
    pub map: String,
    /// Immutable map revision.
    pub revision: u64,
    /// `ready`, `running` or `resetting`.
    pub state: String,
    /// Completed resets since the match was created.
    pub resets: u64,
    /// Players in the match.
    pub players: u32,
}

/// Most kinds of mobs one report may list. The link leaves them out of a
/// report that would exceed its frame with them.
pub const MAX_MOB_KINDS: usize = 128;

/// Custom mobs of one kind on one server.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MobTally {
    /// In the world now.
    pub live: u32,
    /// Kept in the world's file until a release has their kind again.
    pub saved: u32,
}

/// One observation on an authenticated, generation-specific runtime link.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RuntimeReport {
    /// Latest engine acknowledgement.
    pub phase: RuntimePhase,
    /// Gameplay state, such as `waiting`. Occupancy alone cannot establish this.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub game_phase: Option<String>,
    /// Fixed-size sample for this instance.
    pub metrics: RuntimeMetrics,
    /// Subsystems available in the running engine.
    pub capabilities: BTreeSet<String>,
    /// Effective content publication, if one is active.
    pub release: Option<ReleaseId>,
    /// Last unsuccessful attempt to switch the running release.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reload_failure: Option<ReloadFailure>,
    /// Rollback instruction processed on this generation's ordered server link.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub withdrawn: Option<u64>,
    /// World revision pinned to this generation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<String>")]
    pub map: Option<BlobId>,
    /// Maximum simultaneous connections advertised to routing.
    pub connection_limit: u32,
    /// Maximum simultaneous participants.
    pub participant_limit: u32,
    /// Connected players including spectators. Missing means unknown.
    pub connections: Option<u32>,
    /// Confirmed participants. Zero is distinct from unknown occupancy.
    pub participants: Option<u32>,
    /// Present exactly in the stopped and failed phases.
    pub outcome: Option<RuntimeOutcome>,
    /// Match slots, reported only by arena generations.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arena: Option<ArenaReport>,
    /// Acknowledgement and diagnostic capture for a development assignment only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dev: Option<crate::DevReport>,
    /// Custom mobs by permanent identity. Missing means unknown: the release
    /// and the world have none, more than 128 kinds are present, or the report has no room
    /// for them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mobs: Option<BTreeMap<ContentId, MobTally>>,
}

fn runtime_tag(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || b"._-".contains(&c))
}

impl RuntimeReport {
    // General network.read discovery must not grant access to profile data.
    pub(crate) fn hide_profile(&mut self) {
        if let Some(dev) = &mut self.dev {
            dev.profile = None;
            dev.viewers.clear();
        }
    }

    /// Reject mismatched limits, premature readiness and invalid save receipts.
    pub fn validate(&self, expected: &RuntimeRequirements) -> Result<(), ApiError> {
        if self.reload_failure.as_ref().is_some_and(|failure| {
            failure.message.trim().is_empty()
                || failure.message.len() > 256
                || failure.message.chars().any(char::is_control)
        }) {
            return Err(invalid("reload_failure", "Give a short reason on one line"));
        }
        if (!expected.development
            && (self.dev.is_some() || self.capabilities.contains(crate::DEV_CAPABILITY)))
            || self.dev.as_ref().is_some_and(|dev| {
                dev.build
                    .as_ref()
                    .is_some_and(|id| id.parse::<BlobId>().is_err())
                    || dev.profile.as_ref().is_some_and(|p| !p.valid())
                    || dev.viewers.len() > crate::MAX_DEV_VIEWERS
                    || dev.rounds.len() > usize::from(MAX_ARENA_MATCHES)
                    || {
                        let mut seen = BTreeSet::new();
                        dev.rounds
                            .iter()
                            .any(|r| r.match_id == 0 || r.round == 0 || !seen.insert(r.match_id))
                    }
            })
        {
            return Err(invalid(
                "dev",
                "Report bounded diagnostics only for a development assignment",
            ));
        }
        if self
            .game_phase
            .as_ref()
            .is_some_and(|phase| !runtime_tag(phase))
        {
            return Err(invalid("game_phase", "Use a short lowercase game phase"));
        }
        if self.capabilities.len() > 32 || self.capabilities.iter().any(|name| !runtime_tag(name)) {
            return Err(invalid(
                "capabilities",
                "Report up to 32 short subsystem names",
            ));
        }
        if let Some(arena) = &self.arena {
            let pin = expected.map.map(|id| id.to_string());
            let mut ids = BTreeSet::new();
            if arena
                .last_command
                .is_some_and(|ack| ack.sequence == 0 || ack.match_id == Some(0))
                || !(1..=MAX_ARENA_MATCHES).contains(&arena.capacity)
                || arena.matches.len() > usize::from(arena.capacity)
                || arena.matches.iter().any(|m| {
                    m.id == 0
                        || !ids.insert(m.id)
                        || !runtime_tag(&m.map)
                        || pin.as_ref().is_some_and(|id| id != &m.map)
                        || !matches!(m.state.as_str(), "ready" | "running" | "resetting")
                })
            {
                return Err(invalid(
                    "arena",
                    "Report 1 to 32 slots and at most that many matches with unique numbers, map names and states",
                ));
            }
        }
        if self.mobs.as_ref().is_some_and(|m| m.len() > MAX_MOB_KINDS) {
            return Err(invalid("mobs", "Report up to 128 kinds of mobs"));
        }
        let valid_outcome = match &self.outcome {
            Some(outcome) => outcome.valid_for(self.phase, expected.writable),
            None => !matches!(self.phase, RuntimePhase::Stopped | RuntimePhase::Failed),
        };
        if !valid_outcome {
            return Err(invalid(
                "outcome",
                "Check the engine phase and world save policy",
            ));
        }
        if self.phase.accepting()
            && (self.metrics.tick_count < 2
                || self.connection_limit != expected.connection_limit
                || self.participant_limit != expected.participant_limit
                || self.release != expected.release
                || self.map != expected.map
                || !expected.required_capabilities.is_subset(&self.capabilities))
        {
            return Err(invalid(
                "runtime",
                "Confirm initial ticks, release, capabilities and assigned limits",
            ));
        }
        // Keep accurate over-limit samples for diagnostics. A full generation
        // cannot be routed to, but is still a valid observation.
        if self.metrics.participants > self.metrics.players
            || self
                .connections
                .is_some_and(|count| count != self.metrics.players)
            || self
                .participants
                .is_some_and(|count| count != self.metrics.participants)
        {
            return Err(invalid(
                "runtime",
                "Check connection and participant counts",
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn duel(id: u32) -> MatchReport {
        MatchReport {
            id,
            map: BlobId::digest(b"assigned map").to_string(),
            revision: 3,
            state: "running".into(),
            resets: 1,
            players: 0,
        }
    }

    #[test]
    fn readiness_requires_complete_ticks_and_the_published_inputs() {
        let expected = RuntimeRequirements {
            release: Some(ReleaseId::generate()),
            map: Some(BlobId::digest(b"assigned map")),
            connection_limit: 12,
            participant_limit: 8,
            required_capabilities: BTreeSet::from(["inventories".into()]),
            ..RuntimeRequirements::default()
        };
        let mut report = RuntimeReport {
            phase: RuntimePhase::Ready,
            connections: Some(0),
            participants: Some(0),
            connection_limit: 12,
            participant_limit: 8,
            release: expected.release,
            map: expected.map,
            capabilities: expected.required_capabilities.clone(),
            ..RuntimeReport::default()
        };
        report.metrics.tick_count = 1;
        assert!(report.validate(&expected).is_err());
        report.metrics.tick_count = 2;
        report.validate(&expected).unwrap();
        for invalid in [
            RuntimeReport {
                map: None,
                ..report.clone()
            },
            RuntimeReport {
                map: Some(BlobId::digest(b"another generation")),
                ..report.clone()
            },
            RuntimeReport {
                arena: Some(ArenaReport {
                    last_command: None,
                    capacity: 1,
                    matches: vec![MatchReport {
                        map: "empty".into(),
                        ..duel(1)
                    }],
                }),
                ..report.clone()
            },
            RuntimeReport {
                game_phase: Some("invalid phase".into()),
                ..report.clone()
            },
            RuntimeReport {
                release: None,
                ..report.clone()
            },
            RuntimeReport {
                capabilities: BTreeSet::new(),
                ..report.clone()
            },
            RuntimeReport {
                connection_limit: 10,
                ..report.clone()
            },
            RuntimeReport {
                participant_limit: 10,
                ..report.clone()
            },
            RuntimeReport {
                participants: Some(1),
                ..report.clone()
            },
            RuntimeReport {
                outcome: Some(RuntimeOutcome::Discarded),
                ..report.clone()
            },
            RuntimeReport {
                arena: Some(ArenaReport::default()),
                ..report.clone()
            },
            RuntimeReport {
                arena: Some(ArenaReport {
                    last_command: None,
                    capacity: 1,
                    matches: vec![duel(1), duel(2)],
                }),
                ..report.clone()
            },
            RuntimeReport {
                arena: Some(ArenaReport {
                    last_command: None,
                    capacity: 2,
                    matches: vec![duel(1), duel(1)],
                }),
                ..report.clone()
            },
            RuntimeReport {
                arena: Some(ArenaReport {
                    last_command: None,
                    capacity: 2,
                    matches: vec![MatchReport {
                        state: "Lost".into(),
                        ..duel(1)
                    }],
                }),
                ..report.clone()
            },
        ] {
            assert!(invalid.validate(&expected).is_err());
        }
        let arena = ArenaReport {
            last_command: None,
            capacity: 4,
            matches: vec![duel(1), duel(3)],
        };
        assert_eq!(arena.free_slots(), 2);
        report.arena = Some(arena);
        for participants in [Some(0), None] {
            report.participants = participants;
            let bytes = serde_json::to_vec(&report).unwrap();
            let decoded: RuntimeReport = serde_json::from_slice(&bytes).unwrap();
            decoded.validate(&expected).unwrap();
            assert_eq!(decoded, report);
        }
    }

    #[test]
    fn shutdown_requires_a_receipt_matching_the_world_policy() {
        let mut expected = RuntimeRequirements::default();
        let mut report = RuntimeReport {
            phase: RuntimePhase::Stopped,
            ..RuntimeReport::default()
        };
        assert!(report.validate(&expected).is_err());
        report.outcome = Some(RuntimeOutcome::Discarded);
        report.validate(&expected).unwrap();
        expected.writable = true;
        assert!(report.validate(&expected).is_err());
        report.outcome = Some(RuntimeOutcome::Saved {
            generation: 1,
            digest: "invalid".into(),
        });
        assert!(report.validate(&expected).is_err());
        report.outcome = Some(RuntimeOutcome::Saved {
            generation: 1,
            digest: BlobId::digest(b"checkpoint").to_string(),
        });
        report.validate(&expected).unwrap();
        report.phase = RuntimePhase::Failed;
        assert!(report.validate(&expected).is_err());
        report.outcome = Some(RuntimeOutcome::SaveFailed);
        report.validate(&expected).unwrap();
    }
}
