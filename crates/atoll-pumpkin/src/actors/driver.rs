//! An owned animation clock for one actor.
//!
//! [`Machine`] and its live [`Player`] borrow the rig and the imported clips,
//! exactly as Studio uses them. The async block in [`Driver::new`] owns the
//! program and keeps both borrows inside one pinned future, so an actor can
//! hold its clock between ticks without unsafe code or leaked releases. The
//! runtime polls that future synchronously, once per request, with a no-op
//! waker. It never waits for I/O and never runs on an executor.

use std::{
    collections::BTreeMap,
    pin::Pin,
    sync::{Arc, Mutex, PoisonError},
    task::{Context, Poll, Waker},
    time::Duration,
};

use atoll_model::{
    AnimationClip, LoopMode,
    animation::{
        AnimationError, Clip, Condition, EventPayload, FiredEvent, Interrupt, Layer, LayerMode,
        Machine, Parameter, Player, State, TimedEvent, Transition,
    },
    rig::{Easing, LocalPose, Motion, Rig},
};

/// Synthetic empty clip for the bind pose. Blockbench names cannot collide
/// with it in practice, and [`Program::new`] rejects a clip that does.
pub(crate) const REST: &str = "atoll:rest";
/// The only layer of the default graph.
pub(crate) const LAYER: &str = "base";
const STOP: &str = "stop";

fn play_trigger(clip: &str) -> String {
    format!("play:{clip}")
}

/// Immutable animation graph for one rig revision, shared by its actors.
pub(crate) struct Program {
    rig: Arc<Rig>,
    clips: Vec<AnimationClip>,
    easing: BTreeMap<String, Easing>,
    events: BTreeMap<String, Vec<TimedEvent>>,
    parameters: BTreeMap<String, Parameter>,
    layers: Vec<Layer>,
}

impl Program {
    /// One override layer. It starts in the bind pose, every clip is reachable
    /// from any state through its own trigger and `stop` fades back to rest.
    /// Cross-fades last `blend` and may interrupt one another.
    pub(crate) fn new(
        rig: Arc<Rig>,
        mut clips: Vec<AnimationClip>,
        easing: BTreeMap<String, Easing>,
        events: BTreeMap<String, Vec<TimedEvent>>,
        blend: Duration,
    ) -> Result<Self, AnimationError> {
        if clips.iter().any(|clip| clip.name == REST) {
            return Err(AnimationError::Invalid {
                object: format!("clip {REST}"),
                reason: "reserved clip name",
            });
        }
        let edge = |to: &str, trigger: String| Transition {
            from: None,
            to: to.into(),
            conditions: vec![Condition::Trigger(trigger)],
            priority: 0,
            fade: blend,
            interrupt: Interrupt::Always,
        };
        let mut parameters = BTreeMap::from([(STOP.to_owned(), Parameter::Trigger)]);
        let mut transitions = vec![edge(REST, STOP.into())];
        let mut states = BTreeMap::from([(REST.to_owned(), State::Clip(REST.into()))]);
        for clip in &clips {
            let trigger = play_trigger(&clip.name);
            parameters.insert(trigger.clone(), Parameter::Trigger);
            transitions.push(edge(&clip.name, trigger));
            states.insert(clip.name.clone(), State::Clip(clip.name.clone()));
        }
        for name in events.keys().chain(easing.keys()) {
            if name == REST || !states.contains_key(name) {
                return Err(AnimationError::Invalid {
                    object: format!("clip {name}"),
                    reason: "annotation targets an unknown clip",
                });
            }
        }
        clips.push(AnimationClip {
            name: REST.into(),
            length: 0.,
            loop_mode: LoopMode::Hold,
            override_previous: false,
            blend_weight: 1.,
            start_delay: 0.,
            loop_delay: 0.,
            animators: BTreeMap::new(),
        });
        let program = Self {
            rig,
            clips,
            easing,
            events,
            parameters,
            layers: vec![Layer {
                transitions,
                mode: LayerMode::Override,
                ..Layer::new(LAYER, REST, states)
            }],
        };
        Ok(program)
    }

    fn machine(&self) -> Result<Machine<'_>, AnimationError> {
        let clips = self
            .clips
            .iter()
            .map(|source| Clip {
                source,
                easing: self.easing.get(&source.name).copied().unwrap_or_default(),
                events: self.events.get(&source.name).cloned().unwrap_or_default(),
            })
            .collect();
        Machine::new(
            &self.rig,
            clips,
            self.parameters.clone(),
            self.layers.clone(),
        )
    }

    /// Whether `play` accepts this clip.
    pub(crate) fn has_clip(&self, name: &str) -> bool {
        name != REST && self.clips.iter().any(|clip| clip.name == name)
    }

    pub(super) fn clip_ticks(&self, name: &str) -> Option<u64> {
        let clip = self.clips.iter().find(|c| c.name == name)?;
        Some(((clip.start_delay + clip.length) / super::TICK.as_secs_f64()).ceil() as u64)
    }

    /// Input that selects a clip, or the bind pose for `None`.
    pub(crate) fn input(clip: Option<&str>) -> (String, Parameter) {
        (
            clip.map_or_else(|| STOP.to_owned(), play_trigger),
            Parameter::Trigger,
        )
    }
}

/// One marker crossing, detached from the borrowed machine.
pub(crate) struct Fired {
    pub time: Duration,
    pub layer: String,
    pub state: String,
    pub clip: String,
    pub payload: EventPayload,
}

impl From<&FiredEvent<'_>> for Fired {
    fn from(event: &FiredEvent<'_>) -> Self {
        Self {
            time: event.time,
            layer: event.layer.into(),
            state: event.state.into(),
            clip: event.clip.into(),
            payload: event.payload.clone(),
        }
    }
}

/// Advance the clock by one step after applying the latest destination.
pub(crate) struct Request {
    pub delta: Duration,
    /// Sample the local pose, or only advance clocks and markers.
    pub sample: bool,
    pub input: Option<(String, Parameter)>,
}

/// Owned output of one step.
#[derive(Default)]
pub(crate) struct Reply {
    /// Local offsets in manifest order. Empty when not sampled.
    pub locals: Vec<LocalPose>,
    /// Per-node discontinuities since the previous step. Empty when not sampled.
    pub jumps: Vec<bool>,
    /// Marker crossings in travel order.
    pub events: Vec<Fired>,
    /// Destination state of the base layer.
    pub state: String,
}

impl Reply {
    /// The pose for the rig planner, or the bind pose when unsampled.
    pub(crate) fn motion(&self) -> Motion<'_> {
        if self.locals.is_empty() {
            Motion::Rest
        } else {
            Motion::Animated(&self.locals, &self.jumps)
        }
    }
}

#[derive(Default)]
struct Exchange {
    request: Option<Request>,
    reply: Option<Result<Reply, AnimationError>>,
}

fn lock(slot: &Mutex<Exchange>) -> std::sync::MutexGuard<'_, Exchange> {
    slot.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Resolves when the runtime has placed a request in the shared slot.
struct Next<'a>(&'a Mutex<Exchange>);

impl Future for Next<'_> {
    type Output = Request;

    fn poll(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Request> {
        lock(self.0)
            .request
            .take()
            .map_or(Poll::Pending, Poll::Ready)
    }
}

fn serve(player: &mut Player<'_>, request: Request) -> Result<Reply, AnimationError> {
    if let Some((name, value)) = request.input {
        player.set(&name, value)?;
    }
    let mut reply = Reply::default();
    if request.sample {
        let frame = player.advance(request.delta)?;
        if let Motion::Animated(locals, jumps) = frame.motion() {
            reply.locals = locals.to_vec();
            reply.jumps = jumps.to_vec();
        }
        reply.events = frame.events.iter().map(Fired::from).collect();
    } else {
        reply.events = player
            .advance_events(request.delta)?
            .iter()
            .map(Fired::from)
            .collect();
    }
    reply.state = player.state(LAYER).unwrap_or(REST).to_owned();
    Ok(reply)
}

/// A live player that owns its program.
pub(crate) struct Driver {
    slot: Arc<Mutex<Exchange>>,
    clock: Pin<Box<dyn Future<Output = AnimationError> + Send>>,
}

impl Driver {
    /// Validate and build the machine once, before the first tick.
    pub(crate) fn new(program: Arc<Program>) -> Result<Self, AnimationError> {
        let slot = Arc::new(Mutex::new(Exchange::default()));
        let inbox = Arc::clone(&slot);
        let mut clock = Box::pin(async move {
            let machine = match program.machine() {
                Ok(machine) => machine,
                Err(error) => return error,
            };
            let mut player = machine.actor();
            player.play();
            loop {
                let request = Next(&inbox).await;
                let reply = serve(&mut player, request);
                lock(&inbox).reply = Some(reply);
            }
        });
        if let Poll::Ready(error) = clock.as_mut().poll(&mut Context::from_waker(Waker::noop())) {
            return Err(error);
        }
        Ok(Self { slot, clock })
    }

    /// Run one step to completion on the calling thread.
    pub(crate) fn step(&mut self, request: Request) -> Result<Reply, AnimationError> {
        lock(&self.slot).request = Some(request);
        // The clock only returns after its loop ends, which never happens for a
        // valid program. A finished clock leaves the request unanswered.
        let _ = self
            .clock
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()));
        let mut exchange = lock(&self.slot);
        exchange.request = None;
        exchange.reply.take().unwrap_or(Err(AnimationError::Clock))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use atoll_model::{BoneAnimator, Interpolation, Keyframe, RigNode, RuntimeDisplay, RuntimeRig};

    use super::*;

    fn rig() -> Arc<Rig> {
        Arc::new(
            Rig::new(RuntimeRig {
                nodes: vec![RigNode {
                    id: "bone:arm".into(),
                    parent: None,
                    pivot: [0.; 3],
                    rotation: [0.; 3],
                    display: Some(RuntimeDisplay {
                        item_model: "test:arm".parse().unwrap(),
                        scale: 1.,
                        compensation: 1.,
                    }),
                }],
            })
            .unwrap(),
        )
    }

    fn swing() -> AnimationClip {
        let key = |time, angle| Keyframe {
            time,
            interpolation: Interpolation::Linear,
            data_points: vec![[angle, 0., 0.]],
        };
        AnimationClip {
            name: "swing".into(),
            length: 1.,
            loop_mode: LoopMode::Loop,
            override_previous: false,
            blend_weight: 1.,
            start_delay: 0.,
            loop_delay: 0.,
            animators: [(
                "arm".into(),
                BoneAnimator {
                    rotation: vec![key(0., 0.), key(1., 90.)],
                    ..BoneAnimator::default()
                },
            )]
            .into(),
        }
    }

    fn step(driver: &mut Driver, input: Option<(String, Parameter)>) -> Reply {
        driver
            .step(Request {
                delta: Duration::from_millis(250),
                sample: true,
                input,
            })
            .unwrap()
    }

    #[test]
    fn owned_clock_plays_stops_and_reports_markers_once() {
        let marker = TimedEvent {
            time: 0.5,
            payload: EventPayload::Sound("test:step".parse().unwrap()),
        };
        let program = Program::new(
            rig(),
            vec![swing()],
            BTreeMap::new(),
            BTreeMap::from([("swing".into(), vec![marker])]),
            Duration::ZERO,
        )
        .unwrap();
        assert!(program.has_clip("swing") && !program.has_clip(REST));
        let mut driver = Driver::new(Arc::new(program)).unwrap();
        let rest = step(&mut driver, None);
        assert_eq!(rest.state, REST);
        assert_eq!(rest.locals[0], LocalPose::default());
        let play = step(&mut driver, Some(Program::input(Some("swing"))));
        assert_eq!(play.state, "swing");
        let mut markers = 0;
        let mut angles = vec![play.locals[0].rotation[0]];
        for _ in 0..8 {
            let reply = step(&mut driver, None);
            markers += reply.events.len();
            angles.push(reply.locals[0].rotation[0]);
        }
        // The trigger applies at the cursor, before the first advance.
        // Two more seconds of a one-second loop cross the marker twice.
        assert_eq!(markers, 2);
        assert_eq!(angles[..5], [22.5, 45., 67.5, 0., 22.5]);
        let stop = step(&mut driver, Some(Program::input(None)));
        assert_eq!(stop.state, REST);
        assert_eq!(stop.locals[0], LocalPose::default());
    }

    #[test]
    fn reserved_names_and_unknown_markers_are_rejected() {
        let mut reserved = swing();
        reserved.name = REST.into();
        assert!(
            Program::new(
                rig(),
                vec![reserved],
                BTreeMap::new(),
                BTreeMap::new(),
                Duration::ZERO
            )
            .is_err()
        );
        for name in ["missing", REST] {
            assert!(
                Program::new(
                    rig(),
                    vec![swing()],
                    BTreeMap::new(),
                    BTreeMap::from([(name.into(), vec![])]),
                    Duration::ZERO,
                )
                .is_err()
            );
        }
        let late = TimedEvent {
            time: 5.,
            payload: EventPayload::Particle("test:dust".parse().unwrap()),
        };
        assert!(
            Program::new(
                rig(),
                vec![swing()],
                BTreeMap::new(),
                BTreeMap::from([("swing".into(), vec![late])]),
                Duration::ZERO,
            )
            .and_then(|program| Driver::new(Arc::new(program)))
            .is_err()
        );
    }
}
