//! One scene clock and cursor per viewer, with no engine or wall-clock dependency.
//!
//! The caller supplies absolute server ticks. Read one due cue with `peek` and
//! commit only after applying it. A late destination can delay the entire clock
//! before attaching or moving the camera. Check for cancellation between commits,
//! even when two cues share a tick. The earlier track in the document goes first,
//! including at camera window boundaries and the inclusive final tick.

use std::{cmp::Reverse, collections::BinaryHeap, sync::Arc};

use atoll_content::{
    CameraPose, CancellationPolicy, ContentId, Cue, Fade, ParticleCue, RichText, Scene, SceneActor,
    SceneDisplay, Track,
};

/// One indivisible unit of work for the viewer's runtime.
#[derive(Clone, Debug, PartialEq)]
pub struct SceneCue {
    /// Tick relative to the start, excluding time spent waiting.
    pub tick: u32,
    /// Zero-based index in the authored scene. Each actor track owns its instance.
    pub track: usize,
    /// What to apply before committing the cue.
    pub action: Action,
}

/// A presentation change or a notification to the game.
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    /// Attach at the first pose and interpolate to the next window boundary.
    Camera {
        /// Starting pose, also the spawn pose for a new camera.
        from: CameraPose,
        /// Destination to prepare before dispatch.
        to: CameraPose,
        /// Java display teleport duration. Zero marks a final or solitary pose.
        duration_ticks: u8,
    },
    /// Start a clip on the private actor of this track.
    Actor {
        /// Definition to instantiate at the first cue.
        actor: SceneActor,
        /// Name in the actor's rig.
        clip: String,
    },
    /// Play a sound from the active release.
    Sound(ContentId),
    /// Emit one burst.
    Particle(ParticleCue),
    /// Replace this viewer's private scene displays.
    Display(Vec<SceneDisplay>),
    /// Show a title.
    Text(RichText),
    /// Cover and uncover this viewer's screen.
    Fade(Fade),
    /// Notify the game by name. This confers no permission to run an operation.
    Event(String),
}

/// Playback state for one viewer. The authored data is shared. Only one
/// upcoming time per track is stored, even for paths lasting billions of ticks.
#[derive(Debug)]
pub struct Timeline {
    scene: Arc<Scene>,
    start: u64,
    paused: Option<u64>,
    queue: BinaryHeap<Reverse<Head>>,
    prepared: Option<Advance>,
    cancelled: bool,
}

// Field order is the playback order. Only the head of each track is queued.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
struct Head {
    tick: u32,
    track: usize,
    key: usize,
}

#[derive(Debug)]
enum Advance {
    NextKey,
    ContinueCamera(u32),
}

impl Timeline {
    /// Start a validated scene on an absolute tick of the caller's clock.
    pub fn new(scene: Arc<Scene>, start_tick: u64) -> Self {
        let queue = (0..scene.tracks.len())
            .filter_map(|track| Head::at_key(&scene, track, 0).map(Reverse))
            .collect();
        Self {
            scene,
            start: start_tick,
            paused: None,
            queue,
            prepared: None,
            cancelled: false,
        }
    }

    /// Whether a viewer request may cancel this timeline.
    pub fn skippable(&self) -> bool {
        self.scene.cancellation == CancellationPolicy::Skippable
    }

    /// Scene tick to sample on this viewer's actors, including a stalled frame.
    pub fn elapsed(&self, now: u64) -> u32 {
        self.paused
            .unwrap_or(now)
            .saturating_sub(self.start)
            .min(u64::from(self.scene.duration_ticks)) as u32
    }

    /// Return just the first due cue. Repeating this without a commit returns
    /// the same work. After a delay, the clock resumes at that cue's tick.
    pub fn peek(&mut self, now: u64) -> Option<SceneCue> {
        if let Some(paused) = self.paused.take() {
            self.start = self.start.saturating_add(now.saturating_sub(paused));
        }
        let &Reverse(head) = self.queue.peek()?;
        if now.checked_sub(self.start)? < u64::from(head.tick) {
            return None;
        }
        let Some((action, advance)) = head.read(&self.scene) else {
            // A caller bypassed release validation. Never schedule a move
            // whose endpoints cannot fit in a single streamed view.
            self.cancel();
            return None;
        };
        self.prepared = Some(advance);
        Some(SceneCue {
            tick: head.tick,
            track: head.track,
            action,
        })
    }

    /// Consume exactly the cue just returned by `peek`. A second commit, or
    /// one after delay or cancellation, has no effect.
    pub fn commit(&mut self) {
        let Some(advance) = self.prepared.take() else {
            return;
        };
        let Some(Reverse(head)) = self.queue.pop() else {
            return;
        };
        let next = match advance {
            Advance::NextKey => Head::at_key(&self.scene, head.track, head.key + 1),
            Advance::ContinueCamera(tick) => Some(Head { tick, ..head }),
        };
        if let Some(next) = next {
            self.queue.push(Reverse(next));
        }
    }

    /// Hold the current cue and everything following it until the next `peek`.
    /// Call again on each unsuccessful retry. No presentation change is due
    /// while blocked, even if a large gap separates the retries.
    pub fn delay(&mut self, now: u64) {
        if self.prepared.take().is_some()
            && let Some(Reverse(head)) = self.queue.peek()
        {
            self.start = now.saturating_sub(u64::from(head.tick));
            self.paused = Some(now);
        }
    }

    /// Discard all work, including a prepared cue. Only the first call succeeds.
    pub fn cancel(&mut self) -> bool {
        if self.cancelled {
            return false;
        }
        self.cancelled = true;
        self.prepared = None;
        self.queue.clear();
        true
    }

    /// True on cancellation or after the duration and every final cue.
    pub fn finished(&self, now: u64) -> bool {
        self.cancelled || (self.queue.is_empty() && self.elapsed(now) >= self.scene.duration_ticks)
    }
}

impl Head {
    fn at_key(scene: &Scene, track: usize, key: usize) -> Option<Self> {
        let tick = match &scene.tracks[track] {
            Track::Camera { cues } => cues.get(key)?.tick,
            Track::Actor { cues, .. } | Track::Event { cues } => cues.get(key)?.tick,
            Track::Sound { cues } => cues.get(key)?.tick,
            Track::Particle { cues } => cues.get(key)?.tick,
            Track::Display { cues } => cues.get(key)?.tick,
            Track::Text { cues } => cues.get(key)?.tick,
            Track::Fade { cues } => cues.get(key)?.tick,
        };
        Some(Self { tick, track, key })
    }

    fn read(self, scene: &Scene) -> Option<(Action, Advance)> {
        let key = self.key;
        let action = match &scene.tracks[self.track] {
            Track::Camera { cues } => {
                return camera_window(&cues[key], cues.get(key + 1), self.tick);
            }
            Track::Actor { actor, cues } => Action::Actor {
                actor: actor.clone(),
                clip: cues[key].value.clone(),
            },
            Track::Sound { cues } => Action::Sound(cues[key].value),
            Track::Particle { cues } => Action::Particle(cues[key].value.clone()),
            Track::Display { cues } => Action::Display(cues[key].value.clone()),
            Track::Text { cues } => Action::Text(cues[key].value.clone()),
            Track::Fade { cues } => Action::Fade(cues[key].value),
            Track::Event { cues } => Action::Event(cues[key].value.clone()),
        };
        Some((action, Advance::NextKey))
    }
}

// Use the same window budget as release validation. Compute every sample
// from the original pair so rounding never accumulates across windows.
fn camera_window(
    a: &Cue<CameraPose>,
    next: Option<&Cue<CameraPose>>,
    tick: u32,
) -> Option<(Action, Advance)> {
    let Some(b) = next else {
        return Some((
            Action::Camera {
                from: a.value.clone(),
                to: a.value.clone(),
                duration_ticks: 0,
            },
            Advance::NextKey,
        ));
    };
    let span = b.tick.checked_sub(a.tick)?;
    let window = a.value.window_ticks(&b.value, span);
    if window == 0 {
        return None;
    }
    let duration = u32::from(window).min(b.tick - tick);
    let end = tick + duration;
    let sample = |at| {
        if at == a.tick {
            return a.value.clone();
        }
        if at == b.tick {
            return b.value.clone();
        }
        let fraction = f64::from(at - a.tick) / f64::from(span);
        let mix =
            |x: f32, y: f32| (f64::from(x) * (1.0 - fraction) + f64::from(y) * fraction) as f32;
        CameraPose {
            position: std::array::from_fn(|i| mix(a.value.position[i], b.value.position[i])),
            yaw: mix(a.value.yaw, b.value.yaw),
            pitch: mix(a.value.pitch, b.value.pitch),
        }
    };
    let advance = if end == b.tick {
        Advance::NextKey
    } else {
        Advance::ContinueCamera(end)
    };
    Some((
        Action::Camera {
            from: sample(tick),
            to: sample(end),
            duration_ticks: duration as u8,
        },
        advance,
    ))
}
