use std::collections::{BTreeMap, BTreeSet};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{AssetRef, ContentId, Inspect, Key, Kind, RichText, Vec3, escape};

mod particles;

/// A sound event. Its entry key supplies the event name in the pack.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Sound {
    /// Translation key displayed when the viewer enables subtitles.
    pub subtitle: Option<String>,
    /// Weighted alternatives, in declaration order.
    #[schemars(length(min = 1))]
    pub variants: Vec<SoundVariant>,
}

/// One playable alternative of a sound event.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SoundVariant {
    /// Audio asset or another event.
    pub source: SoundSource,
    /// Relative selection weight.
    #[serde(default = "one")]
    #[schemars(range(min = 1))]
    pub weight: u32,
    /// Positive volume multiplier.
    #[serde(default = "unity")]
    #[schemars(extend("exclusiveMinimum" = 0))]
    pub volume: f32,
    /// Positive pitch multiplier.
    #[serde(default = "unity")]
    #[schemars(extend("exclusiveMinimum" = 0))]
    pub pitch: f32,
}

fn one() -> u32 {
    1
}

fn unity() -> f32 {
    1.0
}

// Logical paths may omit extensions. Reject conflicting media suffixes here,
// leaving verification of the bytes to the importer.
fn media_asset(cx: &mut Inspect<'_>, path: &str, asset: &AssetRef, format: &str) {
    cx.asset(path, asset);
    if let Some((_, suffix)) = asset.path.path().rsplit_once('.')
        && matches!(
            suffix,
            "ogg" | "wav" | "mp3" | "flac" | "png" | "jpg" | "jpeg" | "webp" | "gif"
        )
        && suffix != format
    {
        cx.unsupported(
            &format!("{path}/path"),
            format!("Expected a {format} asset"),
        );
    }
}

/// Per-file settings apply only to audio files. Event references remain logical.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SoundSource {
    /// A content-addressed OGG recording.
    File {
        /// Recording to decode in the asset pipeline.
        asset: AssetRef,
        /// Stream the recording during playback.
        #[serde(default)]
        stream: bool,
        /// Request client preloading.
        #[serde(default)]
        preload: bool,
        /// Attenuation distance in blocks, or the target default.
        #[schemars(range(min = 1))]
        attenuation_distance: Option<u32>,
    },
    /// Resolve another sound event when this variant is selected.
    Event {
        /// Permanent identity of the nested sound.
        sound: ContentId,
    },
}

impl Sound {
    pub(crate) fn inspect(&self, cx: &mut Inspect<'_>) {
        if self.subtitle.as_ref().is_some_and(|s| s.trim().is_empty()) {
            cx.invalid("/subtitle", "Subtitle translation key cannot be blank");
        }
        if self.variants.is_empty() {
            cx.invalid("/variants", "A sound needs at least one variant");
        }
        for (i, variant) in self.variants.iter().enumerate() {
            cx.at(&format!("/variants/{i}"), |cx| {
                if variant.weight == 0 {
                    cx.invalid("/weight", "Sound weight must be positive");
                }
                for (field, value) in [("/volume", variant.volume), ("/pitch", variant.pitch)] {
                    if !value.is_finite() || value <= 0.0 {
                        cx.invalid(field, "Sound multiplier must be finite and positive");
                    }
                }
                match &variant.source {
                    SoundSource::File {
                        asset,
                        attenuation_distance,
                        ..
                    } => {
                        media_asset(cx, "/source/asset", asset, "ogg");
                        if *attenuation_distance == Some(0) {
                            cx.invalid("/source/attenuation_distance", "Distance must be positive");
                        }
                    }
                    SoundSource::Event { sound } => {
                        cx.reference("/source/sound", *sound, Kind::Sound);
                    }
                }
            });
        }
    }
}

/// Glyph names are local to the font. Code points are assigned during compilation.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Font {
    /// Named bitmaps and cursor movements.
    #[schemars(extend("minProperties" = 1))]
    pub glyphs: BTreeMap<String, Glyph>,
}

/// Metrics use signed vertical offsets and support moving the cursor backwards.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Glyph {
    /// A single image rendered relative to the text baseline.
    Bitmap {
        /// Image containing this glyph.
        source: AssetRef,
        /// Pixels above the baseline. Negative values lower the glyph.
        ascent: i16,
        /// Rendered pixel height.
        #[schemars(range(min = 1))]
        height: u16,
        /// Legacy author hint. The compiler always measures the image.
        #[serde(default)]
        advance: u16,
    },
    /// Horizontal cursor movement without drawing pixels.
    Space {
        /// Signed advance in pixels.
        advance: i16,
    },
}

impl Font {
    pub(crate) fn has_glyph(&self, glyph: &str) -> bool {
        self.glyphs.contains_key(glyph)
    }

    pub(crate) fn inspect(&self, cx: &mut Inspect<'_>) {
        if self.glyphs.is_empty() {
            cx.invalid("/glyphs", "A font needs at least one glyph");
        }
        for (name, glyph) in &self.glyphs {
            let path = format!("/glyphs/{}", escape(name));
            if name.trim().is_empty() {
                cx.invalid(&path, "Glyph name cannot be blank");
            }
            if let Glyph::Bitmap {
                source,
                ascent,
                height,
                ..
            } = glyph
            {
                cx.at(&path, |cx| {
                    media_asset(cx, "/source", source, "png");
                    if *height == 0 {
                        cx.invalid("/height", "Bitmap height must be positive");
                    }
                    if i32::from(*ascent) > i32::from(*height) {
                        cx.invalid("/ascent", "Bitmap ascent cannot exceed its height");
                    }
                });
            }
        }
    }
}

/// A named glyph in a particular font, independent of assigned code points.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GlyphRef {
    /// Font definition.
    pub font: ContentId,
    /// Name in the font's glyph map.
    pub glyph: String,
}

/// Inventory grid with optional glyph background and named operations.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Menu {
    /// Localizable inventory title.
    pub title: RichText,
    /// Width of the container grid, excluding the player's inventory.
    #[schemars(extend("enum" = [3, 5, 9]))]
    pub columns: u8,
    /// Height of the grid.
    #[schemars(range(min = 1, max = 6))]
    pub rows: u8,
    /// Texture rendered via the title font.
    pub background: Option<GlyphRef>,
    /// Occupied cells in the grid.
    pub slots: Vec<MenuSlot>,
}

/// A displayed stack and optional click binding.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MenuSlot {
    /// Zero-based row-major cell index.
    pub index: u8,
    /// Item definition supplying the displayed stack.
    pub item: ContentId,
    /// Registered operation name. The runtime authorizes each invocation.
    pub action: Option<String>,
}

impl Menu {
    pub(crate) fn inspect(&self, cx: &mut Inspect<'_>) {
        cx.rich_text("/title", &self.title);
        if let Some(background) = &self.background {
            cx.bitmap("/background", background);
        }
        // Java generic containers and the hopper layout.
        match (self.columns, self.rows) {
            (9, 1..=6) | (3, 3) | (5, 1) => {}
            (9 | 3 | 5, _) => {
                cx.unsupported("/rows", "Row count does not match the inventory width")
            }
            _ => cx.unsupported("/columns", "Expected a width of 9, 3 or 5 slots"),
        }
        let capacity = u16::from(self.columns) * u16::from(self.rows);
        let mut occupied = BTreeSet::new();
        for (i, slot) in self.slots.iter().enumerate() {
            cx.at(&format!("/slots/{i}"), |cx| {
                if u16::from(slot.index) >= capacity {
                    cx.invalid("/index", "Slot falls outside the menu grid");
                } else if !occupied.insert(slot.index) {
                    cx.invalid("/index", "Slot is already occupied");
                }
                cx.reference("/item", slot.item, Kind::Item);
                if let Some(action) = &slot.action {
                    cx.operation("/action", action);
                }
            });
        }
    }
}

const MAX_TRACKS: usize = 32;
const MAX_CUES: usize = 4096;
const MAX_DISPLAYS: usize = 8;
/// Largest particle burst allowed in a published scene.
pub const MAX_SCENE_PARTICLES: u32 = 1024;
/// Twenty seconds at the normal server tick rate, including any stalled cues.
pub const MAX_AUTOMATIC_SCENE_TICKS: u32 = 400;
/// Maximum number of distinct timelines polled for each viewer in a release.
pub const MAX_AUTOMATIC_SCENES: usize = 32;

/// A per-viewer timeline. Cues at the same tick run in track order.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Scene {
    /// Last tick of the timeline, measured from tick zero.
    #[schemars(range(min = 1))]
    pub duration_ticks: u32,
    /// Whether a viewer may request an early exit.
    pub cancellation: CancellationPolicy,
    /// Optional fixed world origin for all tracks. Omit for the viewer's feet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<Vec3>,
    /// Automatic starts. Omit for playback only by a game or an operator.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub starts: Option<SceneStarts>,
    /// Parallel, ordered tracks.
    #[schemars(length(min = 1, max = MAX_TRACKS))]
    pub tracks: Vec<Track>,
}

/// Independent ways to start the same timeline on an idle viewer.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SceneStarts {
    /// Restrict automatic starts to this immutable world.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub map_revision: Option<crate::AssetHash>,
    /// Fire when a viewer joins the world and their pack is ready.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arrival: Option<SceneArrival>,
    /// Fire when the viewer steps into this named region of the active map.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enter: Option<String>,
    /// Fire for all eligible viewers together, on the server clock.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interval: Option<SceneInterval>,
}

/// Whether returning to a world starts the arrival scene again.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SceneArrival {
    /// Play once per player and scene.
    Once,
    /// Play on each arrival.
    Always,
}

/// Inclusive range. Draw a new delay after each start.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SceneInterval {
    /// Shortest delay in server ticks.
    #[schemars(range(min = 1))]
    pub min_ticks: u32,
    /// Longest delay in server ticks.
    #[schemars(range(min = 1))]
    pub max_ticks: u32,
}

impl SceneStarts {
    fn inspect(&self, cx: &mut Inspect<'_>) {
        if self.arrival.is_none() && self.enter.is_none() && self.interval.is_none() {
            cx.invalid("/starts", "Choose arrival, a region or an interval");
        }
        if let Some(id) = &self.enter
            && (id.is_empty() || id.trim() != id || id.chars().any(char::is_control))
        {
            cx.invalid(
                "/starts/enter",
                "Use a region ID without surrounding spaces or control characters",
            );
        }
        if let Some(interval) = self.interval {
            if interval.min_ticks == 0 {
                cx.invalid("/starts/interval/min_ticks", "Wait at least one tick");
            }
            if interval.max_ticks < interval.min_ticks {
                cx.invalid(
                    "/starts/interval/max_ticks",
                    "The longest wait must cover the shortest wait",
                );
            }
        }
    }
}

/// Runtime interruptions always end a scene and release its resources.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CancellationPolicy {
    /// Also allow the viewer to request a skip.
    Skippable,
    /// Only the runtime can interrupt playback.
    RuntimeOnly,
}

/// An event or keyframe at a scene-relative tick.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Cue<T> {
    /// Tick in the inclusive range from zero to the scene duration.
    pub tick: u32,
    /// Typed data for this track.
    pub value: T,
}

/// Each track has strictly increasing cue times. Use parallel tracks for simultaneous events.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Track {
    /// Camera path in scene-local coordinates.
    Camera {
        /// Poses to interpolate between.
        #[schemars(length(min = 1, max = MAX_CUES))]
        cues: Vec<Cue<CameraPose>>,
    },
    /// Animation playback on one actor.
    Actor {
        /// Actor definition to instantiate.
        actor: SceneActor,
        /// Animation clip names.
        #[schemars(length(min = 1, max = MAX_CUES))]
        cues: Vec<Cue<String>>,
    },
    /// Audio events for this viewer.
    Sound {
        /// Sound definition IDs.
        #[schemars(length(min = 1, max = MAX_CUES))]
        cues: Vec<Cue<ContentId>>,
    },
    /// Particle bursts.
    Particle {
        /// Particle parameters and origins.
        #[schemars(length(min = 1, max = MAX_CUES))]
        cues: Vec<Cue<ParticleCue>>,
    },
    /// Replace the private, non-interactive displays of this scene.
    Display {
        /// Each frame lists up to eight pieces. An empty frame clears them.
        #[schemars(length(min = 1, max = MAX_CUES))]
        cues: Vec<Cue<Vec<SceneDisplay>>>,
    },
    /// Localizable text overlays.
    Text {
        /// Text to display at each tick.
        #[schemars(length(min = 1, max = MAX_CUES))]
        cues: Vec<Cue<RichText>>,
    },
    /// Cover and uncover this viewer's screen.
    Fade {
        /// Timings for each fade.
        #[schemars(length(min = 1, max = MAX_CUES))]
        cues: Vec<Cue<Fade>>,
    },
    /// Named gameplay events delivered on behalf of this viewer.
    Event {
        /// Game event names, each up to 64 characters.
        #[schemars(length(min = 1, max = MAX_CUES))]
        cues: Vec<Cue<String>>,
    },
}

/// One picture drawn only for the viewer, with no change to the world.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SceneDisplay {
    /// A vanilla block at its default state.
    Block {
        /// Namespaced Minecraft block name.
        block: Key,
        /// Scene-local minimum corner, in blocks.
        position: Vec3,
        /// Positive size in blocks, up to eight per axis.
        scale: Vec3,
        /// Fixed light level for this picture. Omit for local lighting.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[schemars(range(max = 15))]
        brightness: Option<u8>,
    },
    /// An item of the active release.
    Item {
        /// Released item with its pack model.
        item: ContentId,
        /// Scene-local anchor, in blocks.
        position: Vec3,
        /// Uniform scale.
        #[serde(default = "unity")]
        #[schemars(range(min = 0.001, max = 8))]
        scale: f32,
        /// Minecraft yaw, in degrees.
        #[serde(default)]
        yaw: f32,
        /// Vertical tilt, in degrees.
        #[serde(default)]
        #[schemars(range(min = -90, max = 90))]
        pitch: f32,
        /// Use the model's worn head transform instead of the item frame transform.
        #[serde(default)]
        head: bool,
        /// Fixed light level for this picture. Omit for local lighting.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[schemars(range(max = 15))]
        brightness: Option<u8>,
    },
}

impl SceneDisplay {
    fn inspect(&self, cx: &mut Inspect<'_>) {
        let (position, scale, brightness) = match self {
            Self::Block {
                block,
                position,
                scale,
                brightness,
            } => {
                if block.namespace() != "minecraft" {
                    cx.invalid("/block", "Use a vanilla Minecraft block");
                }
                (position, *scale, brightness)
            }
            Self::Item {
                item,
                position,
                scale,
                yaw,
                pitch,
                brightness,
                ..
            } => {
                cx.reference("/item", *item, Kind::Item);
                if !yaw.is_finite() {
                    cx.invalid("/yaw", "Use a finite angle");
                }
                if !(-90.0..=90.0).contains(pitch) {
                    cx.invalid("/pitch", "Use an angle between -90 and 90 degrees");
                }
                (position, [*scale; 3], brightness)
            }
        };
        cx.position("/position", position);
        if scale.iter().any(|v| !(0.001..=8.0).contains(v)) {
            cx.invalid("/scale", "Use a scale between 0.001 and 8");
        }
        if brightness.is_some_and(|level| level > 15) {
            cx.invalid("/brightness", "Use a light level from 0 to 15");
        }
    }
}

/// Pack font used only by the viewer's title during a fade.
pub const SCENE_FADE_FONT: &str = "atoll:scene/fade";
/// A solid black square, centered by the client's title renderer.
pub const SCENE_FADE_GLYPH: char = '\u{e000}';

/// One fade must have positive total duration and end within the scene.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Fade {
    /// Ticks spent covering the screen.
    #[schemars(range(max = i32::MAX))]
    pub fade_in_ticks: u32,
    /// Ticks at full cover.
    #[schemars(range(max = i32::MAX))]
    pub stay_ticks: u32,
    /// Ticks spent uncovering the screen.
    #[schemars(range(max = i32::MAX))]
    pub fade_out_ticks: u32,
}

/// A scene may animate a live actor type or a standalone rig.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    content = "id",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum SceneActor {
    /// A mob definition.
    Mob(ContentId),
    /// A non-player character.
    Npc(ContentId),
    /// A rig without gameplay behavior.
    Rig(ContentId),
}

/// Position and viewing angles for one camera keyframe.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CameraPose {
    /// Scene-local coordinates in blocks.
    pub position: Vec3,
    /// Horizontal angle, preserving full rotations.
    pub yaw: f32,
    /// Vertical angle in degrees.
    #[schemars(range(min = -90, max = 90))]
    pub pitch: f32,
}

impl CameraPose {
    /// Longest whole-tick window on the linear move to `next` over `span`
    /// ticks. Zero means the author needs to allow more time. The Java
    /// display limit is 59 ticks. Keep both ends within a chunk's width
    /// horizontally and vertically. Leave room below a half-turn for the
    /// Java spawn packet's quantized angle so full turns keep their direction.
    #[must_use]
    pub fn window_ticks(&self, next: &Self, span: u32) -> u8 {
        let delta = |axis: usize| f64::from(next.position[axis]) - f64::from(self.position[axis]);
        let distance = delta(0).hypot(delta(2)).max(delta(1).abs());
        let turn = (f64::from(next.yaw) - f64::from(self.yaw)).abs();
        let ticks = f64::from(span);
        // A stationary axis imposes no extra limit (positive infinity).
        ticks
            .min(59.0)
            .min(16.0 * ticks / distance)
            .min(170.0 * ticks / turn) as u8
    }

    fn inspect(&self, cx: &mut Inspect<'_>) {
        cx.position("/position", &self.position);
        // Local offsets can span at most the full world. The server checks
        // the absolute destination again with the actual viewer's origin.
        for (axis, limit) in [59_999_968.0, 40_000_000.0, 59_999_968.0]
            .into_iter()
            .enumerate()
        {
            if self.position[axis].abs() > limit {
                cx.invalid(
                    &format!("/position/{axis}"),
                    "Camera offset exceeds the world size",
                );
            }
        }
        // Beyond 2^24 even a one-degree step is lost in the Java float.
        if !self.yaw.is_finite() || self.yaw.abs() > 16_777_216.0 {
            cx.invalid(
                "/yaw",
                "Camera yaw must be between -16777216 and 16777216 degrees",
            );
        }
        if !(-90.0..=90.0).contains(&self.pitch) {
            cx.invalid("/pitch", "Camera pitch must be between -90 and 90 degrees");
        }
    }
}

/// A burst of particles at a scene-local position.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ParticleCue {
    /// Namespaced particle type in the target registry.
    pub particle: Key,
    /// Scene-local coordinates in blocks.
    pub position: Vec3,
    /// Number of particles to emit in one burst.
    #[schemars(range(min = 1, max = MAX_SCENE_PARTICLES))]
    pub count: u32,
}

impl Scene {
    /// One short title, including translation keys and all styled runs.
    /// Even supplementary characters use at most six bytes each in Java NBT.
    pub fn title_fits(text: &[crate::TextSpan]) -> bool {
        text.len() <= 32
            && text
                .iter()
                .flat_map(|span| {
                    span.text
                        .iter()
                        .chain(&span.translate)
                        .flat_map(|value| value.chars())
                })
                .take(81)
                .count()
                <= 80
    }

    pub(crate) fn inspect(&self, cx: &mut Inspect<'_>) {
        if let Some(starts) = &self.starts {
            starts.inspect(cx);
            if self.cancellation != CancellationPolicy::Skippable {
                cx.invalid(
                    "/cancellation",
                    "Players must be able to skip an automatic scene",
                );
            }
            if self.duration_ticks > MAX_AUTOMATIC_SCENE_TICKS {
                cx.invalid(
                    "/duration_ticks",
                    "An automatic scene can last up to 20 seconds (400 ticks)",
                );
            }
        }
        if let Some(origin) = &self.origin {
            cx.position("/origin", origin);
        }
        if self.duration_ticks == 0 {
            cx.invalid("/duration_ticks", "Scene duration must be positive");
        }
        if !(1..=MAX_TRACKS).contains(&self.tracks.len()) {
            cx.invalid("/tracks", format!("A scene needs 1 to {MAX_TRACKS} tracks"));
        }
        let mut has_camera = false;
        let mut has_displays = false;
        for (i, track) in self.tracks.iter().enumerate() {
            cx.at(&format!("/tracks/{i}"), |cx| match track {
                Track::Camera { cues } => {
                    if has_camera {
                        cx.invalid("/kind", "A scene can have only one camera track");
                    }
                    has_camera = true;
                    self.inspect_cues(cx, cues, |cx, _, pose| pose.inspect(cx));
                    for (n, [from, to]) in cues.array_windows::<2>().enumerate() {
                        if to.tick > from.tick
                            && from.value.window_ticks(&to.value, to.tick - from.tick) == 0
                        {
                            cx.invalid(
                                &format!("/cues/{}/tick", n + 1),
                                "Allow more time for this move. Each tick allows 16 blocks of \
                                 horizontal travel, 16 vertically and 170 degrees of yaw.",
                            );
                        }
                    }
                }
                Track::Actor { actor, cues } => {
                    let (id, kind) = match actor {
                        SceneActor::Mob(id) => (*id, Kind::Mob),
                        SceneActor::Npc(id) => (*id, Kind::Npc),
                        SceneActor::Rig(id) => (*id, Kind::Rig),
                    };
                    cx.reference("/actor/id", id, kind);
                    if cues.last().is_some_and(|cue| cue.tick == self.duration_ticks) {
                        cx.invalid(&format!("/cues/{}/tick", cues.len() - 1),
                            "Start an actor clip before the last tick so it can be shown");
                    }
                    self.inspect_cues(cx, cues, |cx, _, clip| {
                        if clip.trim().is_empty() {
                            cx.invalid("", "Animation clip name cannot be blank");
                        }
                    });
                }
                Track::Sound { cues } => self.inspect_cues(cx, cues, |cx, _, sound| {
                    cx.reference("", *sound, Kind::Sound);
                }),
                Track::Particle { cues } => self.inspect_cues(cx, cues, |cx, _, burst| {
                    if !particles::supported(&burst.particle) {
                        cx.unsupported("/particle", "Choose a particle with default options such as minecraft:flame");
                    }
                    cx.position("/position", &burst.position);
                    if !(1..=MAX_SCENE_PARTICLES).contains(&burst.count) {
                        cx.invalid("/count", format!("Particle count must be between 1 and {MAX_SCENE_PARTICLES}"));
                    }
                }),
                Track::Display { cues } => {
                    if has_displays {
                        cx.invalid("/kind", "A scene can have only one display track");
                    }
                    has_displays = true;
                    self.inspect_cues(cx, cues, |cx, _, pieces| {
                        if pieces.len() > MAX_DISPLAYS {
                            cx.invalid("", format!("Show at most {MAX_DISPLAYS} displays at once"));
                        }
                        for (index, piece) in pieces.iter().enumerate() {
                            cx.at(&format!("/{index}"), |cx| piece.inspect(cx));
                        }
                    });
                }
                Track::Text { cues } => self.inspect_cues(cx, cues, |cx, _, text| {
                    if !Self::title_fits(text) {
                        cx.invalid("", "Use at most 80 characters across 32 title spans");
                    }
                    cx.rich_text("", text);
                }),
                Track::Fade { cues } => self.inspect_cues(cx, cues, |cx, tick, fade| {
                    let duration = fade.fade_in_ticks
                        .saturating_add(fade.stay_ticks)
                        .saturating_add(fade.fade_out_ticks);
                    if duration == 0 || duration > i32::MAX as u32 {
                        cx.invalid("", "Fade duration must be between 1 and 2147483647 ticks");
                    } else if duration > self.duration_ticks.saturating_sub(tick) {
                        cx.invalid("", "The fade must finish within the scene");
                    }
                }),
                Track::Event { cues } => self.inspect_cues(cx, cues, |cx, _, name| {
                    // Same grammar as Kraken's declared game event names.
                    if matches!(name.as_str(), "" | "." | "..")
                        || name.len() > 64
                        || !name.bytes().all(|c| {
                            c.is_ascii_lowercase() || c.is_ascii_digit() || b"_.-".contains(&c)
                        })
                    {
                        cx.invalid("", "Use a game event name of 1 to 64 lowercase letters, digits, dots, hyphens or underscores");
                    }
                }),
            });
        }
    }

    fn inspect_cues<T>(
        &self,
        cx: &mut Inspect<'_>,
        cues: &[Cue<T>],
        inspect: impl Fn(&mut Inspect<'_>, u32, &T),
    ) {
        if !(1..=MAX_CUES).contains(&cues.len()) {
            cx.invalid("/cues", format!("A track needs 1 to {MAX_CUES} cues"));
        }
        let mut previous = None;
        for (i, cue) in cues.iter().enumerate() {
            if cue.tick > self.duration_ticks {
                cx.invalid(&format!("/cues/{i}/tick"), "Cue exceeds the scene duration");
            } else if previous.is_some_and(|tick| tick >= cue.tick) {
                cx.invalid(
                    &format!("/cues/{i}/tick"),
                    "Cue times must increase strictly",
                );
            }
            previous = Some(cue.tick);
            cx.at(&format!("/cues/{i}/value"), |cx| {
                inspect(cx, cue.tick, &cue.value)
            });
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::{ContentSet, Definition, DiagnosticCode, Entry};
    use serde_json::{Value, json};

    const OTHER: &str = "cnt_00000000000000000000000002";

    fn set(definition: Definition) -> ContentSet {
        ContentSet {
            entries: vec![Entry {
                id: "cnt_00000000000000000000000001".parse().unwrap(),
                key: "harbor:example".parse().unwrap(),
                schema_version: 1,
                definition,
            }],
            ..Default::default()
        }
    }

    fn check_paths(set: &ContentSet, code: DiagnosticCode, paths: &[&str]) {
        let document = serde_json::to_value(set).unwrap();
        let diagnostics = set.validate();
        for path in paths {
            let pointer = format!("/entries/0/definition/data{path}");
            assert!(document.pointer(&pointer).is_some(), "{pointer}");
            assert!(
                diagnostics
                    .iter()
                    .any(|d| d.path == pointer && d.code == code),
                "expected {code:?} at {pointer}, got {diagnostics:?}"
            );
        }
    }

    fn asset(path: &str) -> Value {
        json!({"path": path, "hash": "a".repeat(64)})
    }

    #[test]
    fn displays_are_bounded_and_keep_typed_item_references() {
        let frame = |value: Vec<Value>| -> Scene {
            serde_json::from_value(json!({
                "duration_ticks":10, "cancellation":"skippable",
                "tracks":[{"kind":"display","cues":[{"tick":1,"value":value}]}]
            }))
            .unwrap()
        };
        let item = json!({"kind":"item","item":OTHER,"position":[1,2,3],"head":true});
        let (deps, problems) = frame(vec![item.clone()]).analyze();
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(deps.references.len(), 1);
        assert_eq!(deps.references[0].expected, Kind::Item);
        assert_eq!(deps.references[0].path, "/tracks/0/cues/0/value/0/item");
        assert!(!frame(vec![item; MAX_DISPLAYS + 1]).analyze().1.is_empty());
        let bad = frame(vec![json!({"kind":"block","block":"port:stone",
            "position":[1,2,3],"scale":[1,0,1],"brightness":16})]);
        check_paths(
            &set(Definition::Scene(bad)),
            DiagnosticCode::InvalidRange,
            &[
                "/tracks/0/cues/0/value/0/block",
                "/tracks/0/cues/0/value/0/scale",
                "/tracks/0/cues/0/value/0/brightness",
            ],
        );
    }

    #[test]
    fn sound_file_and_event_options_are_distinct() {
        let file = json!({
            "kind": "file", "asset": asset("harbor:sounds/bell.ogg"),
            "stream": true, "attenuation_distance": 0
        });
        let sound = serde_json::from_value(json!({
            "variants": [{"source": file, "volume": -1, "pitch": 0, "weight": 0}]
        }))
        .unwrap();
        check_paths(
            &set(Definition::Sound(sound)),
            DiagnosticCode::InvalidRange,
            &[
                "/variants/0/volume",
                "/variants/0/pitch",
                "/variants/0/weight",
                "/variants/0/source/attenuation_distance",
            ],
        );
        assert!(
            serde_json::from_value::<SoundSource>(json!({
                "kind": "event", "sound": OTHER, "preload": true
            }))
            .is_err()
        );
    }

    #[test]
    fn media_paths_can_be_extensionless_but_cannot_claim_an_incompatible_format() {
        let sound = serde_json::from_value(json!({"variants": [
            {"source":{"kind":"file", "asset":asset("harbor:sounds/bell")}},
            {"source":{"kind":"file", "asset":asset("harbor:sounds/bell.mp3")}}
        ]}))
        .unwrap();
        let set = set(Definition::Sound(sound));
        check_paths(
            &set,
            DiagnosticCode::UnsupportedCombination,
            &["/variants/1/source/asset/path"],
        );
        assert!(
            set.validate()
                .iter()
                .all(|d| d.code != DiagnosticCode::UnsupportedCombination
                    || !d.path.contains("/variants/0/"))
        );
    }

    #[test]
    fn negative_spacing_and_escaped_glyph_names() {
        let font = serde_json::from_value(json!({"glyphs": {
            "back": {"kind": "space", "advance": -512},
            "icon~/left": {
                "kind": "bitmap", "source": asset("harbor:textures/left.png"),
                "ascent": 10, "height": 0, "advance": 16
            }
        }}))
        .unwrap();
        let set = set(Definition::Font(font));
        check_paths(
            &set,
            DiagnosticCode::InvalidRange,
            &["/glyphs/icon~0~1left/ascent", "/glyphs/icon~0~1left/height"],
        );
        assert!(set.validate().iter().all(|d| !d.path.contains("/back")));
    }

    #[test]
    fn menu_checks_grid_shape_bounds_and_slot_collisions() {
        let mut menu: Menu = serde_json::from_value(json!({
            "title": [{"text": "Inventory"}], "columns": 9, "rows": 6,
            "slots": [{"item": OTHER, "index": 53, "action": "menu..open"}, {"item": OTHER, "index": 53},
                      {"item": OTHER, "index": 54}]
        })).unwrap();
        check_paths(
            &set(Definition::Menu(menu.clone())),
            DiagnosticCode::InvalidRange,
            &["/slots/0/action", "/slots/1/index", "/slots/2/index"],
        );
        menu.slots.clear();
        for (columns, rows) in [(9, 1), (9, 6), (3, 3), (5, 1)] {
            menu.columns = columns;
            menu.rows = rows;
            assert!(set(Definition::Menu(menu.clone())).validate().is_empty());
        }
        menu.rows = 7;
        check_paths(
            &set(Definition::Menu(menu)),
            DiagnosticCode::UnsupportedCombination,
            &["/rows"],
        );
    }

    #[test]
    fn all_track_kinds_round_trip_and_validate_at_the_cue() {
        let scene: Scene = serde_json::from_value(json!({
            "duration_ticks": 40, "cancellation": "skippable", "tracks": [
                {"kind":"camera", "cues":[{"tick":0, "value":{
                    "position":[0,1,2], "yaw":720, "pitch":91
                }}]},
                {"kind":"actor", "actor":{"kind":"mob", "id":OTHER},
                    "cues":[{"tick":0, "value":" "}]},
                {"kind":"sound", "cues":[{"tick":41, "value":OTHER}]},
                {"kind":"particle", "cues":[
                    {"tick":10, "value":{"particle":"minecraft:flame", "position":[0,2,0], "count":0}},
                    {"tick":11, "value":{"particle":"minecraft:flame", "position":[0,2,0], "count":2147483648_u32}}
                ]},
                {"kind":"text", "cues":[{"tick":40, "value":[{"text":"End"}]},
                    {"tick":39, "value":[{"text":"Late"}]}]},
                {"kind":"fade", "cues":[
                    {"tick":0, "value":{"fade_in_ticks":0, "stay_ticks":0, "fade_out_ticks":0}},
                    {"tick":1, "value":{"fade_in_ticks":1, "stay_ticks":4294967295_u32, "fade_out_ticks":2}},
                    {"tick":39, "value":{"fade_in_ticks":1, "stay_ticks":0, "fade_out_ticks":1}}
                ]},
                {"kind":"event", "cues":[{"tick":1,"value":".."},{"tick":2,"value":"bad name"}]},
                {"kind":"camera", "cues":[{"tick":0,"value":{
                    "position":[0,1,2], "yaw":0, "pitch":0
                }}]}
            ]
        }))
        .unwrap();
        let encoded = serde_json::to_vec(&scene).unwrap();
        assert_eq!(serde_json::from_slice::<Scene>(&encoded).unwrap(), scene);
        check_paths(
            &set(Definition::Scene(scene)),
            DiagnosticCode::InvalidRange,
            &[
                "/tracks/0/cues/0/value/pitch",
                "/tracks/1/cues/0/value",
                "/tracks/2/cues/0/tick",
                "/tracks/3/cues/0/value/count",
                "/tracks/3/cues/1/value/count",
                "/tracks/4/cues/1/tick",
                "/tracks/5/cues/0/value",
                "/tracks/5/cues/1/value",
                "/tracks/5/cues/2/value",
                "/tracks/6/cues/0/value",
                "/tracks/6/cues/1/value",
                "/tracks/7/kind",
            ],
        );
    }

    #[test]
    fn scene_actor_needs_a_render_tick_before_release() {
        let scene = |tick| -> Scene {
            serde_json::from_value(json!({
                "duration_ticks": 40, "cancellation": "skippable",
                "tracks":[{"kind":"actor","actor":{"kind":"rig","id":OTHER},
                    "cues":[{"tick":0,"value":"idle"},{"tick":tick,"value":"wave"}]}]
            }))
            .unwrap()
        };
        assert!(scene(39).analyze().1.is_empty());
        assert_eq!(scene(40).analyze().1[0].path, "/tracks/0/cues/1/tick");
    }

    #[test]
    fn scene_title_limits_cover_all_runs_and_translation_keys() {
        let scene = |spans: Value| -> Scene {
            serde_json::from_value(json!({
                "duration_ticks": 40, "cancellation": "skippable",
                "tracks":[{"kind":"text","cues":[{"tick":0,"value":spans}]}]
            }))
            .unwrap()
        };
        let valid = scene(json!([{"text":"🌊".repeat(79)}, {"translate":"x"}]));
        assert!(valid.analyze().1.is_empty());
        for spans in [
            json!([{"text":"x".repeat(65536)}]),
            json!([{"text":"🌊".repeat(79)}, {"translate":"xx"}]),
            json!(vec![json!({"text":""}); 33]),
        ] {
            let invalid = scene(spans);
            assert_eq!(invalid.analyze().1[0].path, "/tracks/0/cues/0/value");
            check_paths(
                &set(Definition::Scene(invalid)),
                DiagnosticCode::InvalidRange,
                &["/tracks/0/cues/0/value"],
            );
        }
    }

    #[test]
    fn scene_particle_errors_name_the_cue_in_the_draft_and_release() {
        let scene = |particle: &str| -> Scene {
            serde_json::from_value(json!({
                "duration_ticks": 10, "cancellation": "skippable",
                "tracks": [{"kind": "particle", "cues": [
                    {"tick": 0, "value": {"particle": "minecraft:flame", "position": [0,1,0], "count": 2}},
                    {"tick": 5, "value": {"particle": particle, "position": [0,2,0], "count": 3}}
                ]}]
            }))
            .unwrap()
        };
        // The client has a default power for dragon breath, but no default
        // colour and scale for dust. The cue supplies no extra options.
        let valid = scene("minecraft:dragon_breath");
        assert!(valid.analyze().1.is_empty());
        assert!(set(Definition::Scene(valid)).validate().is_empty());
        for name in ["minecraft:dust", "minecraft:missing", "demo:flame"] {
            let invalid = scene(name);
            let errors = invalid.analyze().1;
            assert_eq!(errors.len(), 1, "{name}");
            let path = "/tracks/0/cues/1/value/particle";
            assert_eq!(errors[0].path, path);
            check_paths(
                &set(Definition::Scene(invalid)),
                DiagnosticCode::UnsupportedCombination,
                &[path],
            );
        }
    }

    #[test]
    fn automatic_starts_validate_the_trigger_and_leave_old_scenes_unchanged() {
        let mut data = json!({
            "duration_ticks": 40, "cancellation": "skippable",
            "tracks": [{"kind":"event","cues":[{"tick":1,"value":"greet"}]}]
        });
        let old: Scene = serde_json::from_value(data.clone()).unwrap();
        assert_eq!(serde_json::to_value(old).unwrap(), data);
        data["starts"] = json!({"arrival":"once", "enter":"gate",
            "interval":{"min_ticks":10,"max_ticks":10}, "map_revision":"a".repeat(64)});
        let scene: Scene = serde_json::from_value(data.clone()).unwrap();
        assert!(scene.analyze().1.is_empty());
        assert_eq!(serde_json::to_value(scene).unwrap(), data);
        for (starts, path) in [
            (json!({}), "/starts"),
            (json!({"enter":" "}), "/starts/enter"),
            (
                json!({"interval":{"min_ticks":0,"max_ticks":10}}),
                "/starts/interval/min_ticks",
            ),
            (
                json!({"interval":{"min_ticks":10,"max_ticks":9}}),
                "/starts/interval/max_ticks",
            ),
        ] {
            data["starts"] = starts;
            let invalid: Scene = serde_json::from_value(data.clone()).unwrap();
            assert_eq!(invalid.analyze().1[0].path, path);
        }
    }

    #[test]
    fn only_short_skippable_scenes_can_start_automatically() {
        let mut scene: Scene = serde_json::from_value(json!({
            "duration_ticks":400,"cancellation":"skippable","starts":{"arrival":"always"},
            "tracks":[{"kind":"text","cues":[{"tick":0,"value":[{"text":"Welcome"}]}]}]
        }))
        .unwrap();
        assert!(scene.analyze().1.is_empty());
        scene.duration_ticks = 401;
        scene.cancellation = CancellationPolicy::RuntimeOnly;
        let issues = scene.analyze().1;
        assert!(
            issues
                .iter()
                .any(|d| d.path == "/cancellation" && d.message.contains("skip"))
        );
        assert!(
            issues
                .iter()
                .any(|d| d.path == "/duration_ticks" && d.message.contains("20 seconds"))
        );
        scene.starts = None;
        assert!(scene.analyze().1.is_empty());
    }

    #[test]
    fn camera_rejects_impossible_offsets_and_sub_tick_moves_at_their_source() {
        let camera = |position: Vec3, yaw: f32, tick| Scene {
            origin: None,
            starts: None,
            duration_ticks: 100,
            cancellation: CancellationPolicy::RuntimeOnly,
            tracks: vec![Track::Camera {
                cues: vec![
                    Cue {
                        tick: 3,
                        value: CameraPose {
                            position: [0.; 3],
                            yaw: 0.,
                            pitch: 0.,
                        },
                    },
                    Cue {
                        tick,
                        value: CameraPose {
                            position,
                            yaw,
                            pitch: 0.,
                        },
                    },
                ],
            }],
        };
        assert!(camera([16., -16., 0.], -170., 4).analyze().1.is_empty());
        for (position, yaw) in [([12., 0., -12.], 0.), ([0., -17., 0.], 0.), ([0.; 3], 171.)] {
            let errors = camera(position, yaw, 4).analyze().1;
            assert_eq!(errors.len(), 1);
            assert_eq!(errors[0].path, "/tracks/0/cues/1/tick");
            assert!(camera(position, yaw, 5).analyze().1.is_empty());
        }
        let impossible = camera([f32::MAX, 0., 0.], f32::MAX, 4);
        check_paths(
            &set(Definition::Scene(impossible)),
            DiagnosticCode::InvalidRange,
            &[
                "/tracks/0/cues/1/value/position/0",
                "/tracks/0/cues/1/value/yaw",
            ],
        );
    }

    #[test]
    fn scene_limits_apply_to_each_track_and_to_the_whole_draft() {
        let track = Track::Event {
            cues: (0..=MAX_CUES as u32)
                .map(|tick| Cue {
                    tick,
                    value: "intro_done".into(),
                })
                .collect(),
        };
        let mut scene = Scene {
            origin: None,
            starts: None,
            duration_ticks: MAX_CUES as u32,
            cancellation: CancellationPolicy::RuntimeOnly,
            tracks: vec![track],
        };
        assert_eq!(scene.analyze().1[0].path, "/tracks/0/cues");
        let event = Track::Event {
            cues: vec![Cue {
                tick: 0,
                value: "a".repeat(64),
            }],
        };
        scene.tracks = vec![event.clone(); MAX_TRACKS];
        assert!(scene.analyze().1.is_empty());
        scene.tracks.push(event);
        assert_eq!(scene.analyze().1[0].path, "/tracks");
    }
}
