//! What each viewer hears, advanced tick by tick.
//!
//! The client can stop a sound only by event name and channel, never one of
//! several instances. The director therefore counts the uses of each pair per
//! viewer. Ending one use sends a stop only when no other use of that pair is
//! audible. Sounds that follow the viewer share one instance: a second region
//! with the same music joins the running track instead of doubling it.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use atoll_types::{ContentId, PlayerId};

use super::{
    MAX_SOUND_STARTS, MIN_SOUND_INTERVAL, RegisteredEmitter, SoundArea, SoundChannel, SoundError,
    SoundPlacement, SoundRegistry, valid_pitch, valid_position, valid_volume,
};
use crate::Key;

/// One explicit playback, shared by its whole audience.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct PlaybackId(u64);

/// Where a viewer hears a sound.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SoundOrigin {
    /// At a fixed position. The client fades it with distance.
    At([f64; 3]),
    /// At the viewer, wherever they go.
    Follow,
}

/// A sound started by the server or a game instead of an emitter.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SoundRequest {
    /// Sound of the active release.
    pub sound: ContentId,
    /// Volume slider. Music started this way replaces the music of emitters.
    pub channel: SoundChannel,
    /// Fixed position or the viewer.
    pub origin: SoundOrigin,
    /// Volume multiplier up to 16.
    pub volume: f32,
    /// Pitch multiplier from 0.5 to 2.
    pub pitch: f32,
    /// Start again whenever it ends, until it is stopped.
    pub repeat: bool,
}

impl SoundRequest {
    /// Play once at the viewer at normal volume and pitch.
    pub fn new(sound: ContentId, channel: SoundChannel) -> Self {
        Self {
            sound,
            channel,
            origin: SoundOrigin::Follow,
            volume: 1.0,
            pitch: 1.0,
            repeat: false,
        }
    }
}

/// An online viewer who can hear the release's sounds, at one tick.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SoundListener<'a> {
    /// Viewer.
    pub viewer: PlayerId,
    /// Map or server template that the viewer's world belongs to. Without one the
    /// viewer hears no emitter.
    pub place: Option<&'a SoundPlacement>,
    /// Dimension name, such as `minecraft:overworld`.
    pub world: &'a str,
    /// Position of the feet in blocks.
    pub position: [f64; 3],
    /// Biome at that position. Needed only for biome emitters.
    pub biome: Option<&'a str>,
}

/// One packet for one viewer.
#[derive(Clone, Debug, PartialEq)]
pub enum SoundCommand {
    /// Start an instance.
    Play {
        /// Only recipient.
        viewer: PlayerId,
        /// Event name in the pack.
        event: Key,
        /// Volume slider.
        channel: SoundChannel,
        /// Fixed position or the viewer.
        origin: SoundOrigin,
        /// Volume multiplier.
        volume: f32,
        /// Pitch multiplier.
        pitch: f32,
        /// Selects the variant on the client.
        seed: i64,
    },
    /// Stop every instance of this event on this channel.
    Stop {
        /// Only recipient.
        viewer: PlayerId,
        /// Event name in the pack.
        event: Key,
        /// Volume slider it was played on.
        channel: SoundChannel,
    },
}

impl SoundCommand {
    /// The only viewer who gets this packet.
    pub fn viewer(&self) -> PlayerId {
        match self {
            Self::Play { viewer, .. } | Self::Stop { viewer, .. } => *viewer,
        }
    }
}

/// Work done since the start. Independent of emitters far from any viewer.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct SoundWork {
    /// Viewers evaluated, summed over all ticks.
    pub viewers: u64,
    /// Emitters checked against a viewer's position.
    pub candidates: u64,
    /// Starts that were due, including those that chance or sharing skipped.
    pub due: u64,
    /// Instances started.
    pub started: u64,
    /// Stop commands issued.
    pub stopped: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
enum Owner {
    Emitter(ContentId),
    Playback(PlaybackId),
}

#[derive(Clone, Debug)]
struct Use {
    event: Key,
    channel: SoundChannel,
    origin: SoundOrigin,
    volume: f32,
    pitch: f32,
    chance: f32,
    duration: u64,
    /// Inclusive delay range between starts, or none to start once.
    interval: Option<(u64, u64)>,
    /// Tick of the next start.
    next: Option<u64>,
    /// First tick at which the last instance is silent.
    until: u64,
}

impl Use {
    fn emitter(source: &RegisteredEmitter, clock: &Clock) -> Self {
        let emitter = &source.emitter;
        let interval = (
            u64::from(source.interval),
            u64::from(emitter.max_interval_ticks.unwrap_or(source.interval)),
        );
        Self {
            event: source.event.clone(),
            channel: emitter.channel,
            origin: match emitter.area {
                SoundArea::Point { position, .. } => SoundOrigin::At(position),
                _ => SoundOrigin::Follow,
            },
            volume: emitter.volume,
            pitch: emitter.pitch,
            chance: emitter.chance,
            duration: source.duration.into(),
            interval: emitter.repeat.then_some(interval),
            next: Some(if emitter.delay_first {
                clock.after(Owner::Emitter(source.id), interval)
            } else {
                clock.tick
            }),
            until: 0,
        }
    }

    fn follows(&self) -> bool {
        self.origin == SoundOrigin::Follow
    }

    fn start(&self, viewer: PlayerId, seed: i64) -> SoundCommand {
        SoundCommand::Play {
            viewer,
            event: self.event.clone(),
            channel: self.channel,
            origin: self.origin,
            volume: self.volume,
            pitch: self.pitch,
            seed,
        }
    }
}

#[derive(Debug, Default)]
struct Viewer {
    uses: BTreeMap<Owner, Use>,
    /// Ended uses that still sound, because a stop would also silence another
    /// use of the same event and channel. An emitter that starts again takes
    /// its own back instead of adding a copy.
    orphans: BTreeMap<Owner, Use>,
    /// First tick at which this viewer hears anything again.
    quiet: u64,
}

impl Viewer {
    /// End one use and leave its instance to [`Self::reap`].
    fn end(&mut self, owner: Owner, tick: u64) {
        if let Some(ended) = self.uses.remove(&owner)
            && ended.until > tick
        {
            self.orphans.insert(owner, ended);
        }
    }

    /// Stop ended instances once nothing else needs their event and channel.
    fn reap(&mut self, viewer: PlayerId, tick: u64, out: &mut Vec<SoundCommand>) {
        if self.orphans.is_empty() {
            return;
        }
        let audible: BTreeSet<_> = self
            .uses
            .values()
            .filter(|u| u.until > tick)
            .map(|u| (&u.event, u.channel))
            .collect();
        let mut stopped = BTreeSet::new();
        self.orphans.retain(|_, u| {
            if u.until <= tick {
                return false;
            }
            let kept = audible.contains(&(&u.event, u.channel));
            if !kept {
                stopped.insert((u.event.clone(), u.channel));
            }
            kept
        });
        out.extend(
            stopped
                .into_iter()
                .map(|(event, channel)| SoundCommand::Stop {
                    viewer,
                    event,
                    channel,
                }),
        );
    }
}

/// Music and ambience of every viewer on one server.
///
/// Call [`Self::advance`] once per tick with everyone who can hear the
/// release. A viewer who is missing from a tick is forgotten without a packet
/// and starts afresh when they return. Use [`Self::hold`] for a client that
/// stays connected.
#[derive(Debug)]
pub struct SoundDirector {
    registry: Arc<SoundRegistry>,
    seed: u64,
    tick: u64,
    playbacks: u64,
    viewers: BTreeMap<PlayerId, Viewer>,
    work: SoundWork,
}

impl SoundDirector {
    /// Start at tick zero. The seed decides chances and variants.
    pub fn new(registry: Arc<SoundRegistry>, seed: u64) -> Self {
        Self {
            registry,
            seed,
            tick: 0,
            playbacks: 0,
            viewers: BTreeMap::new(),
            work: SoundWork::default(),
        }
    }

    /// The release's sounds.
    pub fn registry(&self) -> &SoundRegistry {
        &self.registry
    }

    /// Keep a snapshot of the installed registry across a release change.
    pub fn snapshot(&self) -> Arc<SoundRegistry> {
        Arc::clone(&self.registry)
    }

    /// Stop the previous release, including repeats. The new emitters start
    /// on the next advance for listeners who have applied the pack. Keep
    /// playback IDs monotonic so a late stop cannot affect a new sound.
    #[must_use = "send the stop commands before advancing the new schedule"]
    pub fn replace(&mut self, registry: Arc<SoundRegistry>, seed: u64) -> Vec<SoundCommand> {
        let viewers: Vec<_> = self.viewers.keys().copied().collect();
        let mut stops = Vec::new();
        for viewer in viewers {
            stops.extend(self.hold(viewer, 1, false));
        }
        self.viewers.clear();
        self.registry = registry;
        self.seed = seed;
        stops
    }

    /// Ticks advanced so far.
    pub fn tick(&self) -> u64 {
        self.tick
    }

    /// Counters since the start.
    pub fn work(&self) -> SoundWork {
        self.work
    }

    /// Emitters and explicit playbacks that are active for one viewer.
    pub fn active(&self, viewer: PlayerId) -> usize {
        self.viewers.get(&viewer).map_or(0, |v| v.uses.len())
    }

    /// Advance by one tick and return the packets to send, in order.
    pub fn advance(&mut self, listeners: &[SoundListener<'_>]) -> Vec<SoundCommand> {
        self.tick += 1;
        let present: BTreeSet<_> = listeners.iter().map(|l| l.viewer).collect();
        let tick = self.tick;
        self.viewers
            .retain(|viewer, state| present.contains(viewer) || state.quiet > tick);
        let mut out = Vec::new();
        for listener in listeners {
            self.evaluate(listener, &mut out);
        }
        self.count(&out);
        out
    }

    fn evaluate(&mut self, listener: &SoundListener<'_>, out: &mut Vec<SoundCommand>) {
        let tick = self.tick;
        let viewer = listener.viewer;
        let state = self.viewers.entry(viewer).or_default();
        if state.quiet > tick {
            return;
        }
        self.work.viewers += 1;

        let mut wanted = BTreeMap::new();
        let mut music: Option<&RegisteredEmitter> = None;
        for source in self.registry.candidates(
            listener.place,
            listener.world,
            listener.position,
            listener.biome,
        ) {
            self.work.candidates += 1;
            if !source.emitter.area.contains(listener.position) {
                continue;
            }
            if source.emitter.channel != SoundChannel::Music {
                wanted.insert(source.id, source);
            } else if music.is_none_or(|best| {
                // The older entry wins a tie, whatever order the index has.
                let (a, b) = (source.emitter.priority, best.emitter.priority);
                a > b || (a == b && source.id < best.id)
            }) {
                music = Some(source);
            }
        }
        let requested = state.uses.iter().any(|(owner, u)| {
            matches!(owner, Owner::Playback(_)) && u.channel == SoundChannel::Music
        });
        if let Some(source) = music.filter(|_| !requested) {
            wanted.insert(source.id, source);
        }

        let left: BTreeSet<_> = state
            .uses
            .keys()
            .filter(|owner| matches!(owner, Owner::Emitter(id) if !wanted.contains_key(id)))
            .copied()
            .collect();
        let clock = Clock {
            seed: self.seed,
            tick,
            viewer,
        };
        for (id, source) in wanted {
            let owner = Owner::Emitter(id);
            state.uses.entry(owner).or_insert_with(|| {
                state
                    .orphans
                    .remove(&owner)
                    .filter(|ended| ended.until > tick)
                    .unwrap_or_else(|| Use::emitter(source, &clock))
            });
        }
        // A track that continues in the next region is joined before the old
        // region ends, so it plays on. A positioned sound with the same event
        // starts after the stop, which would silence it too.
        let mut budget = MAX_SOUND_STARTS;
        self.work.due += clock.start(state, true, &left, &mut budget, out);
        for owner in &left {
            state.end(*owner, tick);
        }
        state.reap(viewer, tick, out);
        self.work.due += clock.start(state, false, &left, &mut budget, out);
        // An explicit playback without another start is over once silent.
        state.uses.retain(|owner, u| {
            matches!(owner, Owner::Emitter(_)) || u.next.is_some() || u.until > tick
        });
    }

    fn count(&mut self, commands: &[SoundCommand]) {
        for command in commands {
            match command {
                SoundCommand::Play { .. } => self.work.started += 1,
                SoundCommand::Stop { .. } => self.work.stopped += 1,
            }
        }
    }

    /// A scene skips an already audible event on the same slider. It gains
    /// no ownership of that playback and cannot stop it on cancellation.
    pub fn play_scene(
        &mut self,
        viewer: PlayerId,
        request: &SoundRequest,
    ) -> Result<(Option<PlaybackId>, Vec<SoundCommand>), SoundError> {
        let sound = self
            .registry
            .sound(request.sound)
            .ok_or(SoundError::Unknown)?;
        if self.viewers.get(&viewer).is_some_and(|state| {
            state.uses.values().any(|u| {
                u.until > self.tick && u.event == sound.key && u.channel == request.channel
            })
        }) {
            return Ok((None, Vec::new()));
        }
        self.play(&[viewer], request)
            .map(|(id, commands)| (Some(id), commands))
    }

    /// Play a sound at once for exactly these viewers. Nobody else gets a
    /// packet. Duplicate viewers count once. A viewer on [`Self::hold`] hears
    /// the sound when the hold ends.
    pub fn play(
        &mut self,
        audience: &[PlayerId],
        request: &SoundRequest,
    ) -> Result<(PlaybackId, Vec<SoundCommand>), SoundError> {
        let sound = self
            .registry
            .sound(request.sound)
            .ok_or(SoundError::Unknown)?;
        let placed = match &request.origin {
            SoundOrigin::At(position) => valid_position(position),
            SoundOrigin::Follow => true,
        };
        if !placed || !valid_volume(request.volume) || !valid_pitch(request.pitch) {
            return Err(SoundError::Request);
        }
        self.playbacks += 1;
        let id = PlaybackId(self.playbacks);
        let duration = sound.ticks(request.pitch);
        let interval = u64::from(duration.max(MIN_SOUND_INTERVAL));
        let playing = Use {
            event: sound.key.clone(),
            channel: request.channel,
            origin: request.origin,
            volume: request.volume,
            pitch: request.pitch,
            chance: 1.0,
            duration: duration.into(),
            interval: request.repeat.then_some((interval, interval)),
            next: request.repeat.then_some(self.tick + interval),
            until: self.tick + u64::from(duration),
        };
        let mut out = Vec::new();
        for viewer in audience.iter().copied().collect::<BTreeSet<_>>() {
            let owner = Owner::Playback(id);
            let state = self.viewers.entry(viewer).or_default();
            let mut playing = playing.clone();
            if state.quiet > self.tick {
                playing.next = Some(state.quiet);
                playing.until = 0;
            } else {
                let clock = Clock {
                    seed: self.seed,
                    tick: self.tick,
                    viewer,
                };
                out.push(playing.start(viewer, clock.variant(owner)));
            }
            state.uses.insert(owner, playing);
        }
        self.count(&out);
        Ok((id, out))
    }

    /// Stop one playback for its whole audience. Other uses of the same sound
    /// keep playing. A finished or unknown playback needs no packet.
    pub fn stop(&mut self, id: PlaybackId) -> Vec<SoundCommand> {
        let viewers: Vec<_> = self.viewers.keys().copied().collect();
        viewers
            .into_iter()
            .flat_map(|viewer| self.stop_for(id, viewer))
            .collect()
    }

    /// Stop one playback for one member of its audience.
    pub fn stop_for(&mut self, id: PlaybackId, viewer: PlayerId) -> Vec<SoundCommand> {
        self.stop_many_for([id], viewer)
    }

    /// End one viewer's playbacks together. Check which event and channel
    /// pairs are still needed once, even when a scene owned many cues.
    pub fn stop_many_for(
        &mut self,
        ids: impl IntoIterator<Item = PlaybackId>,
        viewer: PlayerId,
    ) -> Vec<SoundCommand> {
        let mut out = Vec::new();
        let tick = self.tick;
        if let Some(state) = self.viewers.get_mut(&viewer) {
            for id in ids {
                state.end(Owner::Playback(id), tick);
            }
            state.reap(viewer, tick, &mut out);
        }
        self.count(&out);
        out
    }

    /// Stop everything a connected viewer hears and start nothing for the
    /// next `ticks` ticks, while their client changes worlds or respawns.
    /// Emitters start afresh afterwards. With `keep`, explicit playbacks that
    /// repeat start again too. Otherwise every playback ends for this viewer.
    pub fn hold(&mut self, viewer: PlayerId, ticks: u32, keep: bool) -> Vec<SoundCommand> {
        let tick = self.tick;
        let quiet = tick + u64::from(ticks.max(1));
        let state = self.viewers.entry(viewer).or_default();
        let mut audible: BTreeSet<_> = std::mem::take(&mut state.orphans)
            .into_values()
            .filter(|u| u.until > tick)
            .map(|u| (u.event, u.channel))
            .collect();
        audible.extend(
            state
                .uses
                .values()
                .filter(|u| u.until > tick)
                .map(|u| (u.event.clone(), u.channel)),
        );
        state
            .uses
            .retain(|owner, u| keep && matches!(owner, Owner::Playback(_)) && u.next.is_some());
        for kept in state.uses.values_mut() {
            kept.next = Some(quiet);
            kept.until = 0;
        }
        state.quiet = quiet;
        let out: Vec<_> = audible
            .into_iter()
            .map(|(event, channel)| SoundCommand::Stop {
                viewer,
                event,
                channel,
            })
            .collect();
        self.count(&out);
        out
    }

    /// Drop a viewer who disconnected.
    pub fn forget(&mut self, viewer: PlayerId) {
        self.viewers.remove(&viewer);
    }
}

/// Random choices of one viewer at one tick. They depend on nothing else, so
/// another viewer or emitter cannot shift them.
struct Clock {
    seed: u64,
    tick: u64,
    viewer: PlayerId,
}

impl Clock {
    /// Start the due uses of one kind while the budget lasts. Returns how many
    /// were handled. The others stay due.
    fn start(
        &self,
        state: &mut Viewer,
        follow: bool,
        left: &BTreeSet<Owner>,
        budget: &mut usize,
        out: &mut Vec<SoundCommand>,
    ) -> u64 {
        let due: Vec<_> = state
            .uses
            .iter()
            .filter(|(owner, u)| {
                u.next.is_some_and(|next| next <= self.tick)
                    && u.follows() == follow
                    && !left.contains(*owner)
            })
            .map(|(owner, _)| *owner)
            .collect();
        // Running instances of sounds that follow the viewer, including those
        // that ring on after their use ended. One pass here replaces a search
        // through all of them for every due sound.
        let mut running: BTreeMap<_, BTreeSet<_>> = BTreeMap::new();
        if follow && !due.is_empty() {
            for (owner, u) in state.uses.iter().chain(&state.orphans) {
                if u.follows() && u.until > self.tick {
                    running
                        .entry((u.event.clone(), u.channel))
                        .or_default()
                        .insert((u.until, u.next, *owner));
                }
            }
        }
        let mut handled = 0;
        for owner in &due {
            let Some(own) = state.uses.get_mut(owner) else {
                continue;
            };
            let shared = running.get(&(own.event.clone(), own.channel));
            // Every owner appears once, so this looks at two entries at most.
            let other = shared.and_then(|shared| {
                shared
                    .iter()
                    .rev()
                    .find(|(_, _, other)| other != owner)
                    .map(|(until, next, _)| (*until, *next))
            });
            let plays = self.unit(*owner) < f64::from(own.chance);
            if plays && other.is_none() {
                if *budget == 0 {
                    // Still due in the next tick.
                    continue;
                }
                *budget -= 1;
            }
            handled += 1;
            let before = (own.until, own.next, *owner);
            own.next = own.interval.map(|interval| self.after(*owner, interval));
            if plays {
                if let Some((until, next)) = other {
                    own.until = until;
                    // Start again together with the instance this use joined.
                    own.next = own.interval.map(|_| next.unwrap_or(until).max(until));
                } else {
                    own.until = self.tick + own.duration;
                    out.push(own.start(self.viewer, self.variant(*owner)));
                }
            }
            if follow {
                let after = (own.until, own.next, *owner);
                let pair = (own.event.clone(), own.channel);
                let shared = running.entry(pair).or_default();
                shared.remove(&before);
                if after.0 > self.tick {
                    shared.insert(after);
                }
            }
        }
        handled
    }

    fn after(&self, owner: Owner, (min, max): (u64, u64)) -> u64 {
        let extra = if max == min {
            0
        } else {
            self.draw(owner, 2) % (max - min + 1)
        };
        self.tick.saturating_add(min + extra)
    }

    fn unit(&self, owner: Owner) -> f64 {
        // The top 53 bits fill the mantissa of a number below one.
        (self.draw(owner, 0) >> 11) as f64 / (1_u64 << 53) as f64
    }

    fn variant(&self, owner: Owner) -> i64 {
        self.draw(owner, 1).cast_signed()
    }

    fn draw(&self, owner: Owner, purpose: u64) -> u64 {
        let source = match owner {
            Owner::Emitter(id) => text(&id.to_string()),
            Owner::Playback(PlaybackId(id)) => mix(id),
        };
        [text(&self.viewer.to_string()), source, self.tick, purpose]
            .into_iter()
            .fold(mix(self.seed), |state, value| mix(state ^ value))
    }
}

// FNV-1a, stable across platforms and versions.
fn text(value: &str) -> u64 {
    value.bytes().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

// One step of SplitMix64.
fn mix(state: u64) -> u64 {
    let mut z = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}
