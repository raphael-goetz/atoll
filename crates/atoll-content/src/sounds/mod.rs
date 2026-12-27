//! Placed sounds of a release and the schedule that plays them per viewer.
//!
//! A [`SoundEmitter`] belongs to one map or one server template. There it
//! plays a released [`Sound`](crate::Sound) or a vanilla event at a point,
//! in a region, in a biome or everywhere. [`SoundRegistry`] joins the emitters
//! of a release with the measured recordings and indexes them by chunk.
//! [`SoundDirector`] owns what each viewer hears. It has no clock of its own:
//! the caller advances it tick by tick, and a seed decides every random choice.

mod director;
mod registry;

use atoll_types::TemplateId;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub use director::{
    PlaybackId, SoundCommand, SoundDirector, SoundListener, SoundOrigin, SoundRequest, SoundWork,
};
pub use registry::{Recording, RegisteredEmitter, RegisteredSound, SoundError, SoundRegistry};

use crate::{ContentId, Inspect, Key, Kind};

/// Shortest time between two starts of one emitter, in ticks.
pub const MIN_SOUND_INTERVAL: u32 = 10;
/// Longest authored time between two starts of one emitter: one day in ticks.
pub const MAX_SOUND_INTERVAL: u32 = 1_728_000;
/// Largest radius of a point emitter in blocks.
pub const MAX_SOUND_RADIUS: f32 = 256.0;
/// Largest horizontal extent of a region in blocks. Use `everywhere` beyond it.
pub const MAX_SOUND_REGION: f64 = 1024.0;
/// Most placed sounds that a viewer in one chunk can be in reach of. Biome and
/// `everywhere` areas count in every chunk of their place.
pub const MAX_SOUNDS_PER_CHUNK: usize = 32;
/// Most chunks that the points and regions of one release cover, counting a
/// chunk once per placed sound.
pub const MAX_SOUND_CHUNKS: u64 = 131_072;
/// Most scheduled starts for one viewer in one tick. The rest follow in the
/// next ticks.
pub const MAX_SOUND_STARTS: usize = 16;

const WORLD_LIMIT: f64 = 30_000_000.0;
const MAX_VOLUME: f32 = 16.0;

/// Volume slider of the client that a sound belongs to.
#[derive(
    Clone,
    Copy,
    Debug,
    Default,
    Eq,
    PartialEq,
    Ord,
    PartialOrd,
    Hash,
    Serialize,
    Deserialize,
    JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum SoundChannel {
    /// Only the master volume applies.
    Master,
    /// Background music. A viewer hears one music emitter at a time.
    Music,
    /// Jukeboxes and note blocks.
    Records,
    /// Rain and thunder.
    Weather,
    /// Blocks.
    Blocks,
    /// Hostile creatures.
    Hostile,
    /// Friendly creatures.
    Neutral,
    /// Players.
    Players,
    /// Ambience.
    #[default]
    Ambient,
    /// Voice and speech.
    Voice,
    /// Interface sounds.
    Ui,
}

impl SoundChannel {
    /// The name the client uses for this slider.
    pub fn name(self) -> &'static str {
        match self {
            Self::Master => "master",
            Self::Music => "music",
            Self::Records => "records",
            Self::Weather => "weather",
            Self::Blocks => "blocks",
            Self::Hostile => "hostile",
            Self::Neutral => "neutral",
            Self::Players => "players",
            Self::Ambient => "ambient",
            Self::Voice => "voice",
            Self::Ui => "ui",
        }
    }
}

/// The one place of the network that a placed sound belongs to.
#[derive(
    Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SoundPlacement {
    /// Match worlds created from this map, on any server.
    Map {
        /// Permanent map ID, which all revisions of a published map share. A
        /// match created from a map without an ID is known by its map name.
        #[schemars(extend(
            "pattern" = "^(map_[0-7][0-9A-HJKMNP-TV-Z]{25}|[a-z0-9._-]{1,64})$"
        ))]
        map: String,
    },
    /// The own worlds of every server that runs this template, in any group
    /// and environment, but not the matches on it.
    Template {
        /// Server template.
        template: TemplateId,
    },
}

impl std::fmt::Display for SoundPlacement {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Map { map } => write!(f, "map {map}"),
            Self::Template { template } => write!(f, "template {template}"),
        }
    }
}

impl SoundPlacement {
    /// A map ID, or the rule that match templates apply to their map name.
    pub fn valid(&self) -> bool {
        match self {
            Self::Map { map } => {
                map_id(map)
                    || (1..=64).contains(&map.len())
                        && map.bytes().all(|c| {
                            c.is_ascii_lowercase() || c.is_ascii_digit() || b"._-".contains(&c)
                        })
            }
            Self::Template { .. } => true,
        }
    }
}

// Maps get their IDs from atoll-world, which browser code cannot depend on.
fn map_id(text: &str) -> bool {
    text.strip_prefix("map_").is_some_and(|ulid| {
        ulid.len() == 26
            && ulid.starts_with(|c| matches!(c, '0'..='7'))
            && ulid
                .bytes()
                .all(|c| b"0123456789ABCDEFGHJKMNPQRSTVWXYZ".contains(&c))
    })
}

/// Where an emitter is audible. Coordinates are absolute world blocks.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SoundArea {
    /// Plays at a position for viewers within the radius. The client fades it
    /// with distance, for mono recordings only.
    Point {
        /// Source position.
        position: [f64; 3],
        /// Distance at which a viewer starts and stops hearing it.
        #[schemars(range(min = 1, max = 256))]
        radius: f32,
    },
    /// Follows every viewer inside the box.
    Region {
        /// Lower corner, inclusive.
        min: [f64; 3],
        /// Upper corner, exclusive.
        max: [f64; 3],
    },
    /// Follows every viewer who stands in this biome.
    Biome {
        /// Biome key, such as `minecraft:plains`.
        biome: Key,
    },
    /// Follows every viewer in the place, or in its dimension `world`.
    Everywhere {},
}

impl SoundArea {
    /// Whether a viewer at this position is inside. A biome is decided by the
    /// index, from the biome the viewer stands in.
    pub fn contains(&self, at: [f64; 3]) -> bool {
        match self {
            Self::Point { position, radius } => {
                let distance: f64 = (0..3).map(|i| (at[i] - position[i]).powi(2)).sum();
                distance <= f64::from(*radius).powi(2)
            }
            Self::Region { min, max } => (0..3).all(|i| min[i] <= at[i] && at[i] < max[i]),
            Self::Biome { .. } | Self::Everywhere {} => true,
        }
    }
}

/// A released recording or an event built into the Java client.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged, deny_unknown_fields)]
pub enum EmitterSound {
    /// Permanent ID of a sound in this release.
    Released(ContentId),
    /// Play by name without shipping a recording.
    Vanilla {
        /// A `minecraft:` event known to the pinned Java client.
        event: Key,
        /// Estimated length at the selected pitch, for scheduling and stops.
        #[schemars(range(min = 1, max = 12_000))]
        duration_ticks: u32,
    },
}

impl EmitterSound {
    /// A vanilla event needs no recording from the release.
    pub fn content_id(&self) -> Option<ContentId> {
        match self {
            Self::Released(id) => Some(*id),
            Self::Vanilla { .. } => None,
        }
    }
}

fn vanilla_event(event: &Key) -> bool {
    use std::{collections::BTreeSet, sync::LazyLock};

    // The pinned registry contains event names only. Recordings stay on the client.
    static EVENTS: LazyLock<serde_json::Result<BTreeSet<&'static str>>> = LazyLock::new(|| {
        serde_json::from_str(include_str!(
            "../../../../vendor/pumpkin/assets/sounds.json"
        ))
    });
    event.namespace() == "minecraft"
        && EVENTS
            .as_ref()
            .is_ok_and(|names| names.contains(event.path()))
}

/// A placed sound with its own schedule per viewer. The schedule starts when
/// a viewer enters the area and stops when they leave.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SoundEmitter {
    /// Sound to play.
    pub sound: EmitterSound,
    /// Volume slider. On `music` only the emitter with the highest priority
    /// plays for a viewer.
    #[serde(default)]
    pub channel: SoundChannel,
    /// Map or server template that the coordinates belong to.
    pub place: SoundPlacement,
    /// Dimension such as `minecraft:overworld`, or every dimension of the
    /// place when absent.
    pub world: Option<Key>,
    /// Where the sound is audible.
    pub area: SoundArea,
    /// Start again for as long as the viewer stays.
    #[serde(default = "yes")]
    pub repeat: bool,
    /// Ticks between two starts. Defaults to the length of the recording.
    #[schemars(range(min = 10, max = 1_728_000))]
    pub interval_ticks: Option<u32>,
    /// If present, draw a fresh delay between `interval_ticks` and this value, inclusive.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 10, max = 1_728_000))]
    pub max_interval_ticks: Option<u32>,
    /// Wait one interval before the first start on entry.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub delay_first: bool,
    /// Probability of each start.
    #[serde(default = "unity")]
    #[schemars(extend("exclusiveMinimum" = 0, "maximum" = 1))]
    pub chance: f32,
    /// Volume multiplier. Above one it only extends the audible distance.
    #[serde(default = "unity")]
    #[schemars(extend("exclusiveMinimum" = 0, "maximum" = 16))]
    pub volume: f32,
    /// Pitch multiplier within the range of the client.
    #[serde(default = "unity")]
    #[schemars(extend("minimum" = 0.5, "maximum" = 2))]
    pub pitch: f32,
    /// Decides between music emitters that overlap. The highest one plays.
    #[serde(default)]
    pub priority: i32,
}

fn yes() -> bool {
    true
}

fn unity() -> f32 {
    1.0
}

pub(crate) fn valid_volume(volume: f32) -> bool {
    volume > 0.0 && volume <= MAX_VOLUME
}

pub(crate) fn valid_pitch(pitch: f32) -> bool {
    (0.5..=2.0).contains(&pitch)
}

pub(crate) fn valid_position(position: &[f64; 3]) -> bool {
    position.iter().all(|v| v.abs() <= WORLD_LIMIT)
}

impl SoundEmitter {
    pub(crate) fn inspect(&self, cx: &mut Inspect<'_>) {
        match &self.sound {
            EmitterSound::Released(id) => cx.reference("/sound", *id, Kind::Sound),
            EmitterSound::Vanilla {
                event,
                duration_ticks,
            } => {
                if !vanilla_event(event) {
                    cx.invalid("/sound/event", "Choose a known Minecraft sound event");
                }
                if !(1..=12_000).contains(duration_ticks) {
                    cx.invalid("/sound/duration_ticks", "Use a length of 1 to 12000 ticks");
                }
            }
        }
        if !self.place.valid() {
            cx.invalid(
                "/place/map",
                "Use a map ID or a map name of 1 to 64 lowercase letters, digits, '.', '_' or '-'",
            );
        }
        match &self.area {
            SoundArea::Point { position, radius } => {
                if !valid_position(position) {
                    cx.invalid("/area/position", "Position falls outside the world");
                }
                if !(1.0..=MAX_SOUND_RADIUS).contains(radius) {
                    cx.invalid("/area/radius", "Radius must be between 1 and 256 blocks");
                }
            }
            SoundArea::Region { min, max } => {
                for (path, corner) in [("/area/min", min), ("/area/max", max)] {
                    if !valid_position(corner) {
                        cx.invalid(path, "Corner falls outside the world");
                    }
                }
                for axis in 0..3 {
                    let extent = max[axis] - min[axis];
                    let path = format!("/area/max/{axis}");
                    if extent.is_nan() || extent <= 0.0 {
                        cx.invalid(&path, "Region must have positive extent along this axis");
                    } else if axis != 1 && extent > MAX_SOUND_REGION {
                        cx.invalid(
                            &path,
                            "Region is wider than 1024 blocks. Split it or use everywhere",
                        );
                    }
                }
            }
            SoundArea::Biome { .. } | SoundArea::Everywhere {} => {}
        }
        if self
            .interval_ticks
            .is_some_and(|ticks| !(MIN_SOUND_INTERVAL..=MAX_SOUND_INTERVAL).contains(&ticks))
        {
            cx.invalid(
                "/interval_ticks",
                "Interval must be between 10 and 1728000 ticks",
            );
        }
        if let Some(max) = self.max_interval_ticks
            && self
                .interval_ticks
                .is_none_or(|min| !(min..=MAX_SOUND_INTERVAL).contains(&max))
        {
            cx.invalid(
                "/max_interval_ticks",
                "Set interval_ticks first and choose a maximum between it and 1728000 ticks",
            );
        }
        if !(self.chance > 0.0 && self.chance <= 1.0) {
            cx.invalid("/chance", "Probability must be above 0 and at most 1");
        }
        if !valid_volume(self.volume) {
            cx.invalid("/volume", "Volume must be above 0 and at most 16");
        }
        if !valid_pitch(self.pitch) {
            cx.invalid("/pitch", "Pitch must be between 0.5 and 2");
        }
    }
}
