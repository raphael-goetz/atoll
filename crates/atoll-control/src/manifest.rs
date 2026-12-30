//! Pinned inputs to one process lifetime. Stage immutable files with
//! `store.blobs().put(...)` or `put_reader(...)` before publishing a revision.
//! A content release must already have been published by Kraken in this network.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use atoll_kraken::Kraken;
use atoll_store::{BlobError, BlobId, Storage, Store};
use atoll_types::{ApiError, ErrorCode, NetworkId, ReleaseId};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::invalid;

/// Java 26.4.1, the engine pin in ADR-0003.
pub const JAVA_PROTOCOL: u32 = 779;

/// Match lighting that follows the map and subsequent block changes.
pub const DYNAMIC_LIGHT_CAPABILITY: &str = "dynamic_light";

/// Maximum number of credentials in one process bootstrap.
pub const MAX_SERVICE_SECRETS: usize = 16;

/// Maximum UTF-8 bytes per credential, before JSON escaping.
pub const MAX_SECRET_BYTES: usize = 8192;

/// Service secret names are literal keys. No paths or substitutions.
pub fn valid_secret_name(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"-_.".contains(&b))
}

/// Process budget in thousandths of a CPU and binary mebibytes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Resources {
    /// One core is 1000.
    pub cpu_millis: u32,
    /// Memory in MiB.
    pub memory_mib: u32,
}

/// One replica's total reservations at each stage of its lifetime.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ResourceProfile {
    /// Reservation once startup completes.
    pub steady: Resources,
    /// Peak including the steady reservation.
    pub startup: Resources,
}

/// Authoritative per-replica limits. An omitted counter contributes no capacity.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Capacity {
    /// Player seats.
    pub players: u32,
    /// Simultaneous matches in a shared process.
    pub matches: u32,
    /// Rounds that reserve the whole process.
    pub exclusive_rounds: u32,
    /// Additional units, keyed by stable lower-case names. The role limits
    /// `participants` and `spectators` can be zero to disable that role.
    pub custom: BTreeMap<String, u32>,
}

impl Capacity {
    pub(crate) fn participant_seats(&self) -> u32 {
        self.custom
            .get("participants")
            .copied()
            .unwrap_or(self.players)
            .min(self.players)
    }
}

/// Role of all processes managed by a group.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum GroupKind {
    /// Java network edge.
    Proxy,
    /// Proxy waiting room.
    Limbo,
    /// Read-only hub.
    Lobby,
    /// Minigame servers.
    Game,
    /// Shared match host.
    Arena,
    /// Persistent building sessions.
    Build,
    /// Persistent survival simulation.
    Survival,
    /// Development and hot reload.
    Dev,
}

/// World writes allowed by a template.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WorldPolicy {
    /// No world changes are persisted.
    #[default]
    ReadOnly,
    /// Discard a private overlay on exit.
    CopyOnWrite,
    /// Persist world changes.
    Writable,
}

/// Immutable process inputs. All file references are BLAKE3 addresses.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    /// Executable digest.
    #[schemars(with = "String", regex(pattern = "^[0-9a-f]{64}$"))]
    pub runtime_digest: BlobId,
    /// Java protocol number.
    pub protocol: u32,
    /// Runtime profile selected at boot.
    pub distro: String,
    /// Frozen configuration file.
    #[schemars(with = "String", regex(pattern = "^[0-9a-f]{64}$"))]
    pub configuration: BlobId,
    /// Exact Kraken publication, independent of the current environment head.
    pub content_release: Option<ReleaseId>,
    /// Game component digest.
    #[schemars(with = "Option<String>", regex(pattern = "^[0-9a-f]{64}$"))]
    pub game: Option<BlobId>,
    /// JSON game manifest of the `game` component: identifier, version,
    /// capabilities and settings. Requires `game`. A game without one is not
    /// started by the arena.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<String>", regex(pattern = "^[0-9a-f]{64}$"))]
    pub game_manifest: Option<BlobId>,
    /// Up to 16 distinct secret names. The group supplies the service and environment.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub secrets: Vec<String>,
    /// Resource pack digest.
    #[schemars(with = "Option<String>", regex(pattern = "^[0-9a-f]{64}$"))]
    pub pack: Option<BlobId>,
    /// Immutable base snapshot digest.
    #[schemars(with = "Option<String>", regex(pattern = "^[0-9a-f]{64}$"))]
    pub map: Option<BlobId>,
    /// Storage mode required by this workload.
    #[serde(default)]
    pub world: WorldPolicy,
    /// Subsystems required in addition to those required by the release.
    #[serde(default)]
    pub required_capabilities: BTreeSet<String>,
    /// Per-process reservations for placement and supervision.
    pub resources: ResourceProfile,
    /// Single source of truth for runtime and admission limits.
    pub capacity: Capacity,
}

/// Stable failure categories for incompatible or incomplete template revisions.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[serde(rename_all = "snake_case")]
pub enum ManifestError {
    /// No known runtime profile has this name.
    #[error("Select a supported distro")]
    UnknownDistro,
    /// The runtime uses a different Java protocol.
    #[error("Select a runtime supporting Java protocol {JAVA_PROTOCOL}")]
    ProtocolMismatch,
    /// The selected profile cannot supply this subsystem.
    #[error("Select a distro with the required runtime capability")]
    MissingCapability,
    /// The selected profile cannot implement this storage policy.
    #[error("World policy conflicts with the selected distro")]
    WorldPolicy,
    /// This network has no such release.
    #[error("Select a published content release in this network")]
    MissingRelease,
    /// The release requires a different runtime profile.
    #[error("Content release targets another distro")]
    ReleaseTarget,
    /// The template lacks a file declared by the release or pins a different version.
    #[error("Pin the exact artifact from this content release")]
    ArtifactMismatch,
    /// A referenced blob is missing or fails integrity verification.
    #[error("Stage and verify the referenced blob before scheduling")]
    MissingArtifact,
    /// The group requires a different runtime profile.
    #[error("Group kind conflicts with the selected distro")]
    GroupKind,
    /// A second authority disagrees with the immutable limits.
    #[error("Use the capacity limits from the published template revision")]
    CapacityMismatch,
}

impl ManifestError {
    fn at(self, path: &'static str) -> ApiError {
        let mut error = ApiError::new(ErrorCode::InvalidInput, self.to_string());
        error.details = json!({"path": path, "reason": self});
        error
    }
}

// Provisional capabilities from RT-031–037 until the distro catalog in step 23.
impl GroupKind {
    fn for_distro(name: &str) -> Result<Self, ApiError> {
        Ok(match name {
            "proxy" => Self::Proxy,
            "limbo" => Self::Limbo,
            "lobby" => Self::Lobby,
            "arena" => Self::Arena,
            "game" | "minigame" => Self::Game,
            "build" => Self::Build,
            "survival" => Self::Survival,
            "dev" => Self::Dev,
            _ => return Err(ManifestError::UnknownDistro.at("manifest.distro")),
        })
    }

    fn supports(self, capability: &str) -> bool {
        match capability {
            "displays" | "interactions" | "inventories" => {
                !matches!(self, Self::Proxy | Self::Limbo)
            }
            "games" => matches!(self, Self::Game | Self::Arena | Self::Dev),
            DYNAMIC_LIGHT_CAPABILITY => matches!(self, Self::Arena | Self::Dev),
            "saving" | "generation" | "redstone" => {
                matches!(self, Self::Build | Self::Survival | Self::Dev)
            }
            "mob_ai" | "natural_spawning" => matches!(self, Self::Survival | Self::Dev),
            "hot_reload"
            | crate::DEV_CAPABILITY
            | "java"
            | "velocity"
            | "commands"
            | "player_data"
            | "items"
            | "block_ticks"
            | "fluids"
            | "daylight_cycle"
            | "weather_cycle" => self == Self::Dev,
            _ => false,
        }
    }

    pub(crate) fn check_capabilities(
        self,
        required: &BTreeSet<String>,
        path: &'static str,
    ) -> Result<(), ApiError> {
        if let Some((index, name)) = required
            .iter()
            .enumerate()
            .find(|(_, name)| !self.supports(name))
        {
            let mut error = ManifestError::MissingCapability.at(path);
            if name == DYNAMIC_LIGHT_CAPABILITY {
                error.message =
                    "Choose Arena or Dev for match lighting that follows the map".into();
            }
            error.details["index"] = json!(index);
            return Err(error);
        }
        Ok(())
    }
}

impl Manifest {
    fn pins(&self) -> impl Iterator<Item = (&'static str, BlobId)> {
        [
            ("manifest.runtime_digest", Some(self.runtime_digest)),
            ("manifest.configuration", Some(self.configuration)),
            ("manifest.game", self.game),
            ("manifest.game_manifest", self.game_manifest),
            ("manifest.pack", self.pack),
            ("manifest.map", self.map),
        ]
        .into_iter()
        .filter_map(|(path, pin)| Some((path, pin?)))
    }

    /// Direct GC roots. Include these for every revision alongside the network's
    /// `Kraken::retained_blobs()` and in-flight publications before collection.
    pub fn retained_blobs(&self) -> impl Iterator<Item = BlobId> {
        self.pins().map(|(_, pin)| pin)
    }

    /// Validate the fully resolved runtime profile without fetching artifacts.
    pub fn check_profile(&self) -> Result<GroupKind, ApiError> {
        let distro = GroupKind::for_distro(&self.distro)?;
        if self.protocol != JAVA_PROTOCOL {
            return Err(ManifestError::ProtocolMismatch.at("manifest.protocol"));
        }
        if matches!(distro, GroupKind::Proxy | GroupKind::Limbo) && self.map.is_some() {
            return Err(ManifestError::WorldPolicy.at("manifest.map"));
        }
        let compatible = match distro {
            GroupKind::Proxy | GroupKind::Limbo | GroupKind::Lobby => {
                self.world == WorldPolicy::ReadOnly
            }
            GroupKind::Arena | GroupKind::Game => self.world != WorldPolicy::Writable,
            GroupKind::Build | GroupKind::Survival => self.world == WorldPolicy::Writable,
            GroupKind::Dev => true,
        };
        if !compatible {
            return Err(ManifestError::WorldPolicy.at("manifest.world"));
        }
        if distro == GroupKind::Dev {
            if self.capacity.matches > u32::from(crate::MAX_ARENA_MATCHES)
                || ((self.game.is_some() || self.map.is_some()) && self.capacity.matches == 0)
            {
                return Err(invalid(
                    "manifest.capacity.matches",
                    "Reserve 1 to 32 slots for development matches",
                ));
            }
            if self.capacity.matches > 0 && self.world == WorldPolicy::Writable {
                return Err(invalid(
                    "manifest.world",
                    "Development matches need a disposable world",
                ));
            }
            if self.game.is_some() && self.game_manifest.is_none() {
                return Err(invalid(
                    "manifest.game_manifest",
                    "Pin a manifest for the development game",
                ));
            }
        }
        if self.game.is_some() && !distro.supports("games") {
            return Err(ManifestError::MissingCapability.at("manifest.game"));
        }
        if self.game_manifest.is_some() && self.game.is_none() {
            return Err(invalid(
                "manifest.game_manifest",
                "A game manifest requires a game component",
            ));
        }
        let mut names = HashSet::new();
        if self.secrets.len() > MAX_SERVICE_SECRETS
            || self
                .secrets
                .iter()
                .any(|name| !valid_secret_name(name) || !names.insert(name))
        {
            return Err(invalid(
                "manifest.secrets",
                "Use up to 16 distinct secret names, each 1 to 64 lowercase letters, digits, dots, dashes or underscores",
            ));
        }
        distro.check_capabilities(
            &self.required_capabilities,
            "manifest.required_capabilities",
        )?;
        self.check_limits()?;
        Ok(distro)
    }

    /// Resolve immutable dependencies and verify each distinct blob. Call before
    /// publication and before scheduling a new process from this revision.
    pub fn validate(&self, store: &Store, network: NetworkId) -> Result<(), ApiError> {
        self.validate_runtime(store, network).map(drop)
    }

    pub(crate) fn validate_runtime(
        &self,
        store: &Store,
        network: NetworkId,
    ) -> Result<atoll_world::ReleaseRuntime, ApiError> {
        let distro = self.check_profile()?;
        // An arena refuses to start without it. Groups that already use such a template
        // can still be planned, so this is no part of the profile.
        if self.game.is_some() && self.game_manifest.is_none() {
            return Err(invalid(
                "manifest.game_manifest",
                "Pin a manifest for the game",
            ));
        }
        let mut registry = None;
        let mut verified = HashSet::new();
        let mut verify = |path, pin| {
            if verified.insert(pin) {
                match store.blobs().verify(pin) {
                    Ok(()) => (),
                    Err(BlobError::Io(e)) if e.kind() != std::io::ErrorKind::NotFound => {
                        return Err(atoll_store::Error::Io(e).into());
                    }
                    Err(_) => return Err(ManifestError::MissingArtifact.at(path)),
                }
            }
            Ok(())
        };
        for (path, pin) in self.pins() {
            verify(path, pin)?;
        }
        if let Some(id) = self.content_release {
            // Releases are append-only, so a concurrent promotion cannot change these pins.
            let release = Kraken::new(store.clone(), network)
                .release(id)
                .map_err(|error| {
                    if error.code == ErrorCode::NotFound {
                        ManifestError::MissingRelease.at("manifest.content_release")
                    } else {
                        error
                    }
                })?;
            let target = &release.compatibility.target;
            registry = release.artifacts.get("registry").copied();
            if target != "default" && target != &self.distro && distro != GroupKind::Dev {
                return Err(ManifestError::ReleaseTarget.at("manifest.content_release"));
            }
            distro.check_capabilities(
                &release.compatibility.required_capabilities,
                "manifest.content_release",
            )?;
            for (name, path, pin) in [
                ("pack", "manifest.pack", self.pack),
                ("game", "manifest.game", self.game),
                ("map", "manifest.map", self.map),
            ] {
                if let Some(required) = release.artifacts.get(name)
                    && Some(*required) != pin
                {
                    return Err(ManifestError::ArtifactMismatch.at(path));
                }
            }
            // The files of the asset library went into the pack. No server
            // loads them, so a damaged one must not stop a deployment.
            for pin in release
                .artifacts
                .iter()
                .filter(|(name, _)| atoll_kraken::library_file(name).is_none())
                .map(|(_, pin)| *pin)
                .chain(release.compatibility.allocation)
                .chain(release.content.values().map(|item| item.digest))
            {
                verify("manifest.content_release", pin)?;
            }
        }
        Ok(self.release_runtime(registry))
    }

    pub(crate) fn release_runtime(&self, registry: Option<BlobId>) -> atoll_world::ReleaseRuntime {
        atoll_world::ReleaseRuntime {
            runtime_digest: self.runtime_digest,
            game: self.game,
            pack: self.pack,
            registry,
        }
    }

    fn check_limits(&self) -> Result<(), ApiError> {
        let ResourceProfile { steady, startup } = self.resources;
        if steady.cpu_millis == 0 || steady.memory_mib == 0 {
            return Err(invalid(
                "manifest.resources.steady",
                "Reserve positive CPU and memory",
            ));
        }
        if startup.cpu_millis < steady.cpu_millis || startup.memory_mib < steady.memory_mib {
            return Err(invalid(
                "manifest.resources.startup",
                "Startup peaks must cover steady reservations",
            ));
        }
        if self.capacity.exclusive_rounds > 1 {
            return Err(invalid(
                "manifest.capacity.exclusive_rounds",
                "Only one round can reserve the entire process",
            ));
        }
        for (name, &limit) in &self.capacity.custom {
            if (limit == 0 && !matches!(name.as_str(), "participants" | "spectators"))
                || matches!(name.as_str(), "players" | "matches" | "exclusive_rounds")
                || name.len() > 64
                || !name.starts_with(|c: char| c.is_ascii_lowercase())
                || !name
                    .bytes()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || b"._-".contains(&c))
            {
                return Err(invalid(
                    "manifest.capacity.custom",
                    "Use a distinct lower-case unit name. Only participant and spectator limits may be zero",
                ));
            }
        }
        Ok(())
    }

    /// Check the group role and any runtime or admission limits against this revision.
    pub fn validate_group(&self, kind: GroupKind, capacity: &Capacity) -> Result<(), ApiError> {
        let distro = self.check_profile()?;
        if kind != distro && !(kind == GroupKind::Game && distro == GroupKind::Arena) {
            return Err(ManifestError::GroupKind.at("kind"));
        }
        if capacity != &self.capacity {
            return Err(ManifestError::CapacityMismatch.at("capacity"));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use atoll_kraken::{BuildOutput, DraftEdit, Schema};
    use atoll_types::AccountId;

    fn lobby(store: &Store) -> Manifest {
        serde_json::from_value(json!({
            "runtime_digest": store.blobs().put(b"runtime").unwrap(),
            "configuration": store.blobs().put(b"config").unwrap(),
            "distro": "lobby",
            "protocol": JAVA_PROTOCOL,
            "resources": {
                "steady": {"cpu_millis": 200, "memory_mib": 128},
                "startup": {"cpu_millis": 300, "memory_mib": 256}
            },
            "capacity": {"players": 16, "custom": {"teams": 4}}
        }))
        .unwrap()
    }

    #[test]
    fn an_arena_without_a_game_can_request_map_lighting() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let mut template = lobby(&store);
        template
            .required_capabilities
            .insert(DYNAMIC_LIGHT_CAPABILITY.into());
        let error = template.check_profile().unwrap_err();
        assert!(error.message.contains("match lighting"));
        assert_eq!(error.field_paths(), ["manifest.required_capabilities"]);
        template.distro = "arena".into();
        template.capacity.matches = 1;
        assert_eq!(template.check_profile().unwrap(), GroupKind::Arena);
        let runtime = crate::RuntimeRequirements::from(&template);
        assert!(!runtime.game);
        assert!(
            runtime
                .required_capabilities
                .contains(DYNAMIC_LIGHT_CAPABILITY)
        );
    }

    #[test]
    fn development_supports_persistent_worlds_or_isolated_matches() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let mut template = lobby(&store);
        template
            .required_capabilities
            .insert(crate::DEV_CAPABILITY.into());
        assert!(template.check_profile().is_err());
        template.distro = "dev".into();
        template.world = WorldPolicy::Writable;
        assert_eq!(template.check_profile().unwrap(), GroupKind::Dev);
        template.game = Some(BlobId::digest(b"game"));
        template.game_manifest = Some(BlobId::digest(b"manifest"));
        assert!(template.check_profile().is_err());
        template.capacity.matches = 1;
        assert!(template.check_profile().is_err());
        template.world = WorldPolicy::CopyOnWrite;
        assert_eq!(template.check_profile().unwrap(), GroupKind::Dev);
        template.capacity.matches = 33;
        assert!(template.check_profile().is_err());
    }

    #[test]
    fn templates_hold_only_bounded_unique_secret_names() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let mut template = lobby(&store);
        assert!(json!(template).get("secrets").is_none());
        template.secrets = vec!["scores.db".into(), "key-1".into()];
        template.check_profile().unwrap();
        assert_eq!(json!(template)["secrets"], json!(["scores.db", "key-1"]));
        let mut literal = json!(template);
        literal["secrets"] = json!([{"name":"key","value":"literal"}]);
        assert!(serde_json::from_value::<Manifest>(literal).is_err());
        for invalid in [
            vec![String::new()],
            vec!["a".repeat(65)],
            vec!["name=value".into()],
            vec!["key".into(), "key".into()],
            (0..=MAX_SERVICE_SECRETS).map(|i| i.to_string()).collect(),
        ] {
            template.secrets = invalid;
            assert_eq!(
                template.check_profile().unwrap_err().field_paths(),
                ["manifest.secrets"]
            );
        }
    }

    #[test]
    fn zero_role_caps_close_admission_independently_of_the_connection_limit() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let mut template = lobby(&store);
        for role in ["spectators", "participants"] {
            template.capacity.custom.insert(role.into(), 0);
            template.check_limits().unwrap();
        }
        let runtime = crate::RuntimeRequirements::from(&template);
        assert_eq!(runtime.connection_limit, 16);
        assert_eq!(runtime.participant_limit, 0);
        template.capacity.custom.insert("teams".into(), 0);
        assert!(template.check_limits().is_err());
    }

    #[test]
    fn reject_incompatible_profiles_and_competing_capacity_limits() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let network = NetworkId::generate();
        let manifest = lobby(&store);
        manifest.validate(&store, network).unwrap();
        manifest
            .validate_group(GroupKind::Lobby, &manifest.capacity)
            .unwrap();
        let mut proposed = manifest.capacity.clone();
        proposed.matches = 1;
        let error = manifest
            .validate_group(GroupKind::Lobby, &proposed)
            .unwrap_err();
        assert_eq!(error.details["reason"], "capacity_mismatch");
        assert!(
            manifest
                .validate_group(GroupKind::Survival, &manifest.capacity)
                .is_err()
        );
        for (field, bad) in [
            ("protocol", json!(1)),
            ("distro", json!("unknown")),
            ("world", json!("writable")),
            ("required_capabilities", json!(["generation"])),
            ("pack", json!(BlobId::digest(b"absent"))),
            ("content_release", json!(ReleaseId::generate())),
        ] {
            let mut input = json!(manifest);
            input[field] = bad;
            let invalid: Manifest = serde_json::from_value(input).unwrap();
            let error = invalid.validate(&store, network).unwrap_err();
            assert_eq!(error.code, ErrorCode::InvalidInput);
            assert_eq!(error.field_paths(), [format!("manifest.{field}")]);
        }
        for distro in ["arena", "game"] {
            let mut input = json!(manifest);
            input["distro"] = json!(distro);
            input["capacity"]["matches"] = json!(1);
            input["game"] = json!(manifest.configuration);
            let game: Manifest = serde_json::from_value(input).unwrap();
            let error = game.validate(&store, network).unwrap_err();
            assert_eq!(error.field_paths(), ["manifest.game_manifest"], "{distro}");
        }
        let mut invalid = manifest;
        invalid.capacity.custom.insert("players".into(), 1);
        assert!(invalid.validate(&store, network).is_err());
        invalid.capacity.custom.clear();
        invalid.resources.startup.cpu_millis = 10;
        assert!(invalid.validate(&store, network).is_err());
    }

    #[test]
    fn release_requires_matching_network_pack_and_verified_transitive_artifacts() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let network = NetworkId::generate();
        let cms = Kraken::new(store.clone(), network);
        let mut dev = cms.environment("dev").unwrap();
        dev.settings.target = "lobby".into();
        cms.configure_environment("dev", dev.settings_version, dev.settings)
            .unwrap();
        cms.register_schema(Schema::new("menu", 1, json!({"type": "string"})))
            .unwrap();
        let menu = cms
            .create("hub:menu".parse().unwrap(), "menu", 1, json!("Lobby"))
            .unwrap();
        let author = AccountId::generate();
        let draft = cms.create_draft("dev", "First menu", author).unwrap();
        let draft = cms
            .save_draft(
                draft.id,
                draft.edit_version,
                &[DraftEdit::Pin(menu.reference())],
            )
            .unwrap();
        let pack = store.blobs().put(b"pack").unwrap();
        let registry = store.blobs().put(b"registry").unwrap();
        let texture = store.blobs().put(b"texture").unwrap();
        let candidate = cms
            .submit_with(draft.id, draft.edit_version, |_| {
                Ok(BuildOutput {
                    artifacts: BTreeMap::from([
                        ("pack".into(), pack),
                        ("registry".into(), registry),
                    ]),
                    compatibility: atoll_kraken::Compatibility {
                        target: "lobby".into(),
                        ..Default::default()
                    },
                })
            })
            .unwrap();
        let published = cms.publish(draft.id, candidate.digest, author).unwrap();

        let mut manifest = lobby(&store);
        manifest.content_release = Some(published.release);
        for pin in [None, Some(registry)] {
            manifest.pack = pin;
            let error = manifest.validate(&store, network).unwrap_err();
            assert_eq!(error.field_paths(), ["manifest.pack"]);
            assert_eq!(error.details["reason"], "artifact_mismatch");
        }
        manifest.pack = Some(pack);
        let error = manifest
            .validate(&store, NetworkId::generate())
            .unwrap_err();
        assert_eq!(error.details["reason"], "missing_release");
        manifest.validate(&store, network).unwrap();
        // A sandbox can consume the same targeted release, but still needs
        // its dependencies and a runtime able to supply the requested features.
        let mut sandbox = manifest.clone();
        sandbox.distro = "arena".into();
        assert_eq!(
            sandbox.validate(&store, network).unwrap_err().details["reason"],
            "release_target"
        );
        sandbox.distro = "dev".into();
        sandbox.world = WorldPolicy::Writable;
        sandbox.required_capabilities = ["java", "commands", "player_data", "velocity"]
            .into_iter()
            .map(String::from)
            .collect();
        sandbox.validate(&store, network).unwrap();
        sandbox.required_capabilities.insert("unknown".into());
        assert!(sandbox.validate(&store, network).is_err());
        sandbox.required_capabilities.clear();
        sandbox.pack = None;
        assert_eq!(
            sandbox.validate(&store, network).unwrap_err().field_paths(),
            ["manifest.pack"]
        );
        // A server does not load the files that its pack was built from.
        let files = BTreeMap::from([("hub:textures/menu.png".to_owned(), texture)]);
        let checked = cms
            .clone()
            .with_release_check(move |_| Ok(Some(files.clone())));
        let draft = cms.create_draft("staging", "Files", author).unwrap();
        let edits = [DraftEdit::Pin(menu.reference())];
        let draft = cms
            .save_draft(draft.id, draft.edit_version, &edits)
            .unwrap();
        let candidate = checked.submit_draft(draft.id, draft.edit_version).unwrap();
        let bound = cms.publish(draft.id, candidate.digest, author).unwrap();
        let mut other = lobby(&store);
        other.content_release = Some(bound.release);
        let mut roots = cms.retained_blobs().unwrap();
        roots.extend(manifest.retained_blobs());
        assert!(roots.remove(&texture));
        store.blobs().gc(&roots, std::time::Duration::ZERO).unwrap();
        assert!(store.blobs().verify(texture).is_err());
        other.validate(&store, network).unwrap();
        manifest.validate(&store, network).unwrap();
        // Simulate an incomplete artifact cache by removing only the registry.
        roots.remove(&registry);
        store.blobs().gc(&roots, std::time::Duration::ZERO).unwrap();
        let error = manifest.validate(&store, network).unwrap_err();
        assert_eq!(error.details["reason"], "missing_artifact");
        assert_eq!(error.field_paths(), ["manifest.content_release"]);
    }
}
