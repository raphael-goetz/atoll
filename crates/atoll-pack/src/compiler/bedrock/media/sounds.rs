//! Bedrock sound events contain recordings, never other events. Preserve the
//! choice at each branch when flattening a nested event onto one weighted list.

use std::collections::{BTreeMap, BTreeSet};

use atoll_content::{AssetRef, ContentId, Definition, Sound, SoundChannel, SoundSource};
use atoll_store::BlobId;
use serde_json::json;

use super::{Builder, Diagnostic, DiagnosticCode, Renderer, resource};

fn channels(
    out: &mut Builder<'_>,
    source: &Renderer<'_>,
) -> BTreeMap<ContentId, BTreeSet<SoundChannel>> {
    let mut channels = BTreeMap::<_, BTreeSet<_>>::new();
    for entry in &source.content.entries {
        match &entry.definition {
            Definition::SoundEmitter(emitter) => {
                if let Some(id) = emitter.sound.content_id() {
                    channels.entry(id).or_default().insert(emitter.channel);
                } else {
                    out.warn(
                        entry.id,
                        "This built-in Java sound may be missing on Bedrock.",
                    );
                }
            }
            Definition::Block(block) => {
                let s = &block.sounds;
                for id in [s.place, s.break_sound, s.step, s.hit, s.interact, s.fall]
                    .into_iter()
                    .flatten()
                {
                    channels.entry(id).or_default().insert(SoundChannel::Blocks);
                }
            }
            Definition::Item(item) => {
                if let Some(id) = item.components.equippable.as_ref().and_then(|e| e.sound) {
                    channels
                        .entry(id)
                        .or_default()
                        .insert(SoundChannel::Players);
                }
            }
            _ => {}
        }
    }
    channels
}

const CHANNELS: [SoundChannel; 11] = [
    SoundChannel::Master,
    SoundChannel::Music,
    SoundChannel::Records,
    SoundChannel::Weather,
    SoundChannel::Blocks,
    SoundChannel::Hostile,
    SoundChannel::Neutral,
    SoundChannel::Players,
    SoundChannel::Ambient,
    SoundChannel::Voice,
    SoundChannel::Ui,
];

fn category(channel: SoundChannel) -> &'static str {
    match channel {
        SoundChannel::Records => "record",
        SoundChannel::Blocks => "block",
        SoundChannel::Players => "player",
        SoundChannel::Ambient | SoundChannel::Master | SoundChannel::Voice => "neutral",
        other => other.name(),
    }
}

#[derive(Clone, Copy)]
struct Sample<'a> {
    asset: &'a AssetRef,
    stream: bool,
    range: u32,
    volume: f64,
    pitch: f64,
    weight: u32,
}

fn limit() -> Diagnostic {
    Diagnostic::error(
        DiagnosticCode::LimitExceeded,
        "/entries",
        "The sound events expand into too many recordings for one Bedrock pack.",
    )
}

fn gcd(mut a: u64, mut b: u64) -> u64 {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a
}

// A nested alternative of weight W with children a and b contributes
// W*a/(a+b) and W*b/(a+b). Multiply every alternative by the same common
// denominator. Only unusually large totals require rounded weights.
fn flatten<'a>(
    out: &mut Builder<'_>,
    id: ContentId,
    sound: &'a Sound,
    resolved: &BTreeMap<ContentId, Vec<Sample<'a>>>,
    remaining: &mut usize,
) -> Result<Vec<Sample<'a>>, Diagnostic> {
    let mut factor = 1_u64;
    let mut total = 0_u64;
    let mut alternatives = Vec::new();
    let mut preload = false;
    let mut adjusted = false;
    for variant in &sound.variants {
        let volume = f64::from(variant.volume);
        let pitch = f64::from(variant.pitch);
        let weight = variant.weight;
        total += u64::from(weight);
        match &variant.source {
            SoundSource::File {
                asset,
                stream,
                preload: load,
                attenuation_distance,
            } => {
                *remaining = remaining.checked_sub(1).ok_or_else(limit)?;
                preload |= load;
                alternatives.push((
                    Sample {
                        asset,
                        stream: *stream,
                        range: attenuation_distance.unwrap_or(16),
                        volume,
                        pitch,
                        weight,
                    },
                    f64::from(weight),
                ));
            }
            SoundSource::Event { sound } => {
                let children = &resolved[sound];
                *remaining = remaining.checked_sub(children.len()).ok_or_else(limit)?;
                let sum: u64 = children.iter().map(|sample| u64::from(sample.weight)).sum();
                factor = (factor / gcd(factor, sum)).saturating_mul(sum);
                for child in children {
                    let mut fit = |value: f64| {
                        let safe = value.clamp(f64::from(f32::MIN_POSITIVE), f64::from(f32::MAX));
                        adjusted |= value != safe;
                        safe
                    };
                    let sample = Sample {
                        volume: fit(volume * child.volume),
                        pitch: fit(pitch * child.pitch),
                        ..*child
                    };
                    alternatives.push((
                        sample,
                        f64::from(weight) * f64::from(child.weight) / sum as f64,
                    ));
                }
            }
        }
    }
    if sound.subtitle.is_some() {
        out.warn(id, "Bedrock leaves out this sound’s Java subtitle.");
    }
    if preload {
        out.warn(id, "Bedrock decides when to load this recording.");
    }
    if adjusted {
        out.warn(
            id,
            "Bedrock limits the combined pitch or volume of this sound.",
        );
    }
    let factor = if factor.saturating_mul(total) > i32::MAX as u64 {
        out.warn(
            id,
            "Bedrock rounds the chances of these sound alternatives.",
        );
        (i32::MAX as usize - alternatives.len()) as f64 / total as f64
    } else {
        factor as f64
    };
    Ok(alternatives
        .into_iter()
        .map(|(mut sample, chance)| {
            sample.weight = ((chance * factor).round() as u32).max(1);
            sample
        })
        .collect())
}

pub(super) fn generate(out: &mut Builder<'_>, source: &Renderer<'_>) -> Result<(), Diagnostic> {
    let channels = channels(out, source);
    let events: BTreeMap<_, _> = source
        .content
        .entries
        .iter()
        .filter_map(|entry| match &entry.definition {
            Definition::Sound(sound) => Some((entry.id, sound)),
            _ => None,
        })
        .collect();
    let mut resolved = BTreeMap::new();
    let mut remaining = source.profile.max_files;
    let mut definitions = BTreeMap::new();
    // Validation already ruled out cycles. Visit the dependencies first and
    // retain only bounded sample lists, even for branching graphs.
    for &root in events.keys() {
        let mut stack = vec![root];
        while let Some(id) = stack.pop() {
            if resolved.contains_key(&id) {
                continue;
            }
            let event = events[&id];
            let mut children = event
                .variants
                .iter()
                .filter_map(|v| match v.source {
                    SoundSource::Event { sound } if !resolved.contains_key(&sound) => Some(sound),
                    _ => None,
                })
                .peekable();
            if children.peek().is_some() {
                stack.push(id);
                stack.extend(children);
                continue;
            }
            let samples = flatten(out, id, event, &resolved, &mut remaining)?;
            let uses = channels.get(&id);
            let default = if uses.is_some_and(|set| set.contains(&SoundChannel::Music)) {
                SoundChannel::Music
            } else {
                uses.and_then(BTreeSet::first)
                    .copied()
                    .unwrap_or(SoundChannel::Neutral)
            };
            if uses.is_some_and(|set| {
                set.iter()
                    .any(|&c| c != SoundChannel::Neutral && category(c) == "neutral")
            }) {
                out.warn(
                    id,
                    "Bedrock uses the neutral slider for ambient, master and voice sounds.",
                );
            }
            let max = samples.iter().map(|s| s.range).max().ok_or_else(limit)?;
            if samples.iter().any(|s| s.range != max) {
                out.warn(
                    id,
                    "Bedrock uses the longest hearing distance for all alternatives of this sound.",
                );
            }
            let mut sounds = Vec::new();
            for sample in &samples {
                let asset = sample.asset;
                let name = format!("sounds/{}", asset.hash);
                let path = format!("{name}.ogg");
                if !out.files.contains_key(&path) {
                    let checked = resource(source, asset, "sounds", ".ogg")?;
                    // A Java overlay may replace a recording by path. The
                    // release measured the original, so ship only those bytes.
                    let bytes = if BlobId::digest(checked).to_string() == asset.hash.to_string() {
                        checked.to_vec()
                    } else {
                        out.warn(
                            id,
                            "Bedrock plays the original sound without its Java overlay.",
                        );
                        source.read(asset, "/assets", DiagnosticCode::MissingAsset)?
                    };
                    out.put(path, bytes)?;
                }
                let spatial = source.recordings[&asset.hash].channels == 1;
                sounds.push(json!({
                    "name": name, "stream": sample.stream, "is3D": spatial,
                    "volume": sample.volume, "pitch": sample.pitch, "weight": sample.weight
                }));
            }
            // A game can choose a channel at runtime, even without an emitter.
            // Only small definitions are repeated. All point at the same Oggs.
            let entry = &out.index.entries[&id];
            let mut names = BTreeMap::new();
            for channel in CHANNELS {
                let name = if channel == default {
                    entry.name.clone()
                } else {
                    format!("atoll:s{}.{}", entry.number, channel.name())
                };
                let mut variants = sounds.clone();
                if matches!(channel, SoundChannel::Music | SoundChannel::Ui) {
                    for variant in &mut variants {
                        variant["is3D"] = json!(false);
                    }
                }
                definitions.insert(name.clone(), json!({
                    "category": category(channel), "max_distance": f64::from(max), "sounds": variants
                }));
                names.insert(channel.name().to_owned(), name);
            }
            out.index.sound_channels.insert(entry.name.clone(), names);
            resolved.insert(id, samples);
        }
    }
    if !definitions.is_empty() {
        out.json(
            "sounds/sound_definitions.json".into(),
            &json!({
                "format_version": "1.20.20", "sound_definitions": definitions
            }),
        )?;
    }
    Ok(())
}
