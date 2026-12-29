//! Sounds of one release with measured lengths, and emitters by chunk.

use std::collections::{BTreeMap, HashMap};

use atoll_types::ContentId;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{
    EmitterSound, MAX_SOUND_CHUNKS, MAX_SOUNDS_PER_CHUNK, MIN_SOUND_INTERVAL, SoundArea,
    SoundEmitter, SoundPlacement,
};
use crate::{AssetHash, ContentSet, Definition, Key, Severity, Sound, SoundSource};

/// Attenuation distance the client uses when a variant names none.
const DEFAULT_RANGE: f64 = 16.0;
const TICK_MS: f64 = 50.0;

/// Properties of one OGG recording, measured by the pack compiler.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Recording {
    /// Length in milliseconds, rounded up.
    pub duration_ms: u64,
    /// Audio channels. The client places only mono recordings in the world.
    pub channels: u8,
}

/// A sound cannot be resolved or played.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum SoundError {
    /// The release content did not pass validation.
    #[error("The sounds of this release failed validation")]
    Definition,
    /// A recording has no measured length.
    #[error("A recording of this release was not measured. Build the pack again")]
    Recording,
    /// Too many placed sounds reach one chunk.
    #[error("{count} placed sounds reach {chunk} of {place}. The limit is {limit}")]
    Crowded {
        /// Map or server template.
        place: SoundPlacement,
        /// The chunk by its chunk coordinates, or every chunk.
        chunk: String,
        /// Placed sounds in reach, with the biome that has the most.
        count: usize,
        /// [`MAX_SOUNDS_PER_CHUNK`].
        limit: usize,
    },
    /// The areas of the release are too large in total.
    #[error(
        "The points and regions of this release cover {count} chunks in total. The limit is {limit}. Use `everywhere` or smaller areas"
    )]
    Chunks {
        /// Covered chunks, once per placed sound.
        count: u64,
        /// [`MAX_SOUND_CHUNKS`].
        limit: u64,
    },
    /// No active sound with this identity.
    #[error("Unknown sound")]
    Unknown,
    /// Volume, pitch or position is out of range.
    #[error("Use a volume up to 16, a pitch from 0.5 to 2 and a position in the world")]
    Request,
}

/// One sound event of the release's pack.
#[derive(Clone, Debug, PartialEq)]
pub struct RegisteredSound {
    /// Permanent identity.
    pub id: ContentId,
    /// Event name in the pack.
    pub key: Key,
    /// Longest variant at its own pitch, in milliseconds.
    pub duration_ms: f64,
    /// Distance in blocks at which it fades out at volume one.
    pub range: f64,
    /// Whether any variant has more than one channel.
    pub stereo: bool,
}

impl RegisteredSound {
    /// Ticks until the longest variant ends at this pitch, at least one.
    pub fn ticks(&self, pitch: f32) -> u32 {
        // The client never plays below half speed.
        let ticks = (self.duration_ms / f64::from(pitch.max(0.5)) / TICK_MS).ceil();
        // The conversion saturates. Recordings are limited to minutes.
        (ticks as u32).max(1)
    }
}

/// An emitter with its resolved schedule.
#[derive(Clone, Debug, PartialEq)]
pub struct RegisteredEmitter {
    /// Permanent identity.
    pub id: ContentId,
    /// Editable name at this revision.
    pub key: Key,
    /// Authored settings.
    pub emitter: SoundEmitter,
    /// Event name of the sound.
    pub event: Key,
    /// Length of the sound at the emitter's pitch, in ticks.
    pub duration: u32,
    /// Minimum ticks between two starts.
    pub interval: u32,
}

#[derive(Clone, Debug, Default)]
struct Index {
    cells: HashMap<[i32; 2], Vec<usize>>,
    biomes: HashMap<String, Vec<usize>>,
    everywhere: Vec<usize>,
}

/// First and last chunk of a bounded area, inclusive.
fn cells(area: &SoundArea) -> Option<([i32; 2], [i32; 2])> {
    let (min, max) = match area {
        SoundArea::Point { position, radius } => {
            let r = f64::from(*radius);
            (position.map(|v| v - r), position.map(|v| v + r))
        }
        // The last block touched by a half-open region ends at ceil(max).
        SoundArea::Region { min, max } => (*min, max.map(|v| v.ceil() - 1.0)),
        SoundArea::Biome { .. } | SoundArea::Everywhere {} => return None,
    };
    Some((
        [chunk(min[0]), chunk(min[2])],
        [chunk(max[0]), chunk(max[2])],
    ))
}

/// Number of chunks that [`cells`] spans.
fn covered(area: &SoundArea) -> u64 {
    cells(area).map_or(0, |(min, max)| {
        (0..2)
            .map(|axis| u64::from(max[axis].abs_diff(min[axis])) + 1)
            .product()
    })
}

impl Index {
    fn insert(&mut self, slot: usize, area: &SoundArea) {
        if let Some((min, max)) = cells(area) {
            for x in min[0]..=max[0] {
                for z in min[1]..=max[1] {
                    self.cells.entry([x, z]).or_default().push(slot);
                }
            }
        } else if let SoundArea::Biome { biome } = area {
            let name = short(biome.as_str()).to_owned();
            self.biomes.entry(name).or_default().push(slot);
        } else {
            self.everywhere.push(slot);
        }
    }

    fn at(&self, cell: [i32; 2], biome: Option<&str>) -> impl Iterator<Item = usize> + '_ {
        let near = self.cells.get(&cell).into_iter().flatten();
        let biome = biome.and_then(|name| self.biomes.get(short(name)));
        near.chain(biome.into_iter().flatten())
            .chain(&self.everywhere)
            .copied()
    }
}

fn chunk(v: f64) -> i32 {
    (v / 16.0).floor() as i32
}

// The engine names vanilla biomes and dimensions with or without a namespace.
fn short(name: &str) -> &str {
    name.strip_prefix("minecraft:").unwrap_or(name)
}

/// Emitters of one place, by dimension.
#[derive(Clone, Debug, Default)]
struct Site {
    any: Index,
    worlds: HashMap<String, Index>,
}

impl Site {
    /// The most emitters in reach of one chunk, and that chunk unless none has
    /// a point or region. Every named dimension adds to the emitters without.
    fn busiest(&self) -> (usize, Option<[i32; 2]>) {
        let any = &self.any;
        let cell = any.cells.iter().map(|(at, near)| (near.len(), *at)).max();
        let biome = any.biomes.values().map(Vec::len).max();
        let none = Index::default();
        std::iter::once(&none)
            .chain(self.worlds.values())
            .map(|own| {
                let shared = |at: &[i32; 2]| any.cells.get(at).map_or(0, Vec::len);
                // The coordinates make the reported chunk deterministic.
                let cell = own
                    .cells
                    .iter()
                    .map(|(at, near)| (near.len() + shared(at), *at))
                    .max()
                    .max(cell);
                let shared = |name: &str| any.biomes.get(name).map_or(0, Vec::len);
                let biome = own
                    .biomes
                    .iter()
                    .map(|(name, inside)| inside.len() + shared(name))
                    .max()
                    .max(biome);
                let near = cell.map_or(0, |(near, _)| near) + biome.unwrap_or(0);
                (
                    near + any.everywhere.len() + own.everywhere.len(),
                    cell.map(|(_, at)| at),
                )
            })
            .max()
            .unwrap_or_default()
    }
}

/// Immutable sounds and emitters of one release.
#[derive(Clone, Debug, Default)]
pub struct SoundRegistry {
    sounds: BTreeMap<ContentId, RegisteredSound>,
    emitters: Vec<RegisteredEmitter>,
    sites: BTreeMap<SoundPlacement, Site>,
}

impl SoundRegistry {
    /// Resolve every sound and index every emitter. `recordings` holds the
    /// measured properties of each OGG file by its digest.
    pub fn compile(
        content: &ContentSet,
        recordings: &BTreeMap<AssetHash, Recording>,
    ) -> Result<Self, SoundError> {
        if content
            .validate()
            .iter()
            .any(|d| d.severity == Severity::Error)
        {
            return Err(SoundError::Definition);
        }
        let mut entries: Vec<_> = content.entries.iter().collect();
        entries.sort_by_key(|entry| entry.id);
        let authored: BTreeMap<_, _> = entries
            .iter()
            .filter_map(|entry| match &entry.definition {
                Definition::Sound(sound) => Some((entry.id, (&entry.key, sound))),
                _ => None,
            })
            .collect();
        let mut sounds = BTreeMap::new();
        // Nested events form a tree without cycles, which validation checked.
        // An explicit stack keeps long chains off the native and WASM stacks.
        for &root in authored.keys() {
            let mut stack = vec![root];
            while let Some(&id) = stack.last() {
                if sounds.contains_key(&id) {
                    stack.pop();
                    continue;
                }
                let (key, sound) = authored.get(&id).ok_or(SoundError::Unknown)?;
                let missing = nested(sound).find(|id| !sounds.contains_key(id));
                if let Some(child) = missing {
                    stack.push(child);
                    continue;
                }
                let resolved = resolve(id, key, sound, &sounds, recordings)?;
                sounds.insert(id, resolved);
                stack.pop();
            }
        }

        let count: u64 = entries
            .iter()
            .filter_map(|entry| match &entry.definition {
                Definition::SoundEmitter(emitter) => Some(covered(&emitter.area)),
                _ => None,
            })
            .sum();
        // Checked before the index allocates anything.
        if count > MAX_SOUND_CHUNKS {
            return Err(SoundError::Chunks {
                count,
                limit: MAX_SOUND_CHUNKS,
            });
        }

        let mut registry = Self {
            sounds,
            ..Self::default()
        };
        for entry in entries {
            let Definition::SoundEmitter(emitter) = &entry.definition else {
                continue;
            };
            let (event, duration) = match &emitter.sound {
                EmitterSound::Released(id) => {
                    let sound = registry.sounds.get(id).ok_or(SoundError::Unknown)?;
                    (sound.key.clone(), sound.ticks(emitter.pitch))
                }
                EmitterSound::Vanilla {
                    event,
                    duration_ticks,
                } => (event.clone(), *duration_ticks),
            };
            let site = registry.sites.entry(emitter.place.clone()).or_default();
            let index = match &emitter.world {
                Some(world) => site
                    .worlds
                    .entry(short(world.as_str()).to_owned())
                    .or_default(),
                None => &mut site.any,
            };
            index.insert(registry.emitters.len(), &emitter.area);
            registry.emitters.push(RegisteredEmitter {
                id: entry.id,
                key: entry.key.clone(),
                emitter: emitter.clone(),
                event,
                duration,
                interval: emitter
                    .interval_ticks
                    .unwrap_or(duration)
                    .max(MIN_SOUND_INTERVAL),
            });
        }
        for (place, site) in &registry.sites {
            let (count, chunk) = site.busiest();
            if count > MAX_SOUNDS_PER_CHUNK {
                return Err(SoundError::Crowded {
                    place: place.clone(),
                    chunk: chunk.map_or_else(
                        || "every chunk".to_owned(),
                        |[x, z]| format!("chunk {x}, {z}"),
                    ),
                    count,
                    limit: MAX_SOUNDS_PER_CHUNK,
                });
            }
        }
        Ok(registry)
    }

    /// Whether the release has neither sounds nor emitters.
    pub fn is_empty(&self) -> bool {
        self.sounds.is_empty() && self.emitters.is_empty()
    }

    /// Whether any emitter needs the biome of its listeners.
    pub fn uses_biomes(&self) -> bool {
        self.sites.values().any(|site| {
            !site.any.biomes.is_empty() || site.worlds.values().any(|w| !w.biomes.is_empty())
        })
    }

    /// Find a sound by its permanent identity.
    pub fn sound(&self, id: ContentId) -> Option<&RegisteredSound> {
        self.sounds.get(&id)
    }

    /// Sounds in permanent ID order.
    pub fn sounds(&self) -> impl Iterator<Item = &RegisteredSound> {
        self.sounds.values()
    }

    /// Emitters in permanent ID order.
    pub fn emitters(&self) -> impl Iterator<Item = &RegisteredEmitter> {
        self.emitters.iter()
    }

    /// Emitters of this place whose chunks, biome or dimension include the
    /// position. Only these need an exact check, however many the release has
    /// elsewhere. A world without a known place has none.
    pub fn candidates<'a>(
        &'a self,
        place: Option<&SoundPlacement>,
        world: &str,
        position: [f64; 3],
        biome: Option<&'a str>,
    ) -> impl Iterator<Item = &'a RegisteredEmitter> {
        let cell = [chunk(position[0]), chunk(position[2])];
        let site = place.and_then(|place| self.sites.get(place));
        let own = site.and_then(|site| site.worlds.get(short(world)));
        site.into_iter()
            .flat_map(move |site| site.any.at(cell, biome))
            .chain(own.into_iter().flat_map(move |index| index.at(cell, biome)))
            .filter_map(|slot| self.emitters.get(slot))
    }
}

fn nested(sound: &Sound) -> impl Iterator<Item = ContentId> + '_ {
    sound.variants.iter().filter_map(|v| match &v.source {
        SoundSource::Event { sound } => Some(*sound),
        SoundSource::File { .. } => None,
    })
}

fn resolve(
    id: ContentId,
    key: &Key,
    sound: &Sound,
    done: &BTreeMap<ContentId, RegisteredSound>,
    recordings: &BTreeMap<AssetHash, Recording>,
) -> Result<RegisteredSound, SoundError> {
    let mut resolved = RegisteredSound {
        id,
        key: key.clone(),
        duration_ms: 0.0,
        range: 0.0,
        stereo: false,
    };
    for variant in &sound.variants {
        let (duration, range, stereo) = match &variant.source {
            SoundSource::File {
                asset,
                attenuation_distance,
                ..
            } => {
                let recording = recordings.get(&asset.hash).ok_or(SoundError::Recording)?;
                (
                    recording.duration_ms as f64,
                    attenuation_distance.map_or(DEFAULT_RANGE, f64::from),
                    recording.channels > 1,
                )
            }
            SoundSource::Event { sound } => {
                let inner = done.get(sound).ok_or(SoundError::Unknown)?;
                (inner.duration_ms, inner.range, inner.stereo)
            }
        };
        let pitch = f64::from(variant.pitch).clamp(0.5, 2.0);
        resolved.duration_ms = resolved.duration_ms.max(duration / pitch);
        resolved.range = resolved
            .range
            .max(range * f64::from(variant.volume).max(1.0));
        resolved.stereo |= stereo;
    }
    Ok(resolved)
}
