use std::time::Duration;

use super::{
    AnimationError, Controller, ControllerReport, FiredEvent, Machine, Parameter,
    blend::{Contribution, Values},
    clips::{Time, duration},
    controllers::apply_controllers,
    timeline::{Crossings, Snapshot},
};
use crate::rig::{LocalPose, Motion};

/// One evaluation. Borrowed pose buffers are reused on the next frame.
#[derive(Debug)]
#[must_use = "consume the pose and any crossed events"]
pub struct Frame<'a> {
    /// Local offsets in manifest order, after optional controllers.
    pub locals: &'a [LocalPose],
    /// Marker crossings in travel order.
    pub events: Vec<FiredEvent<'a>>,
    /// Procedural budget use for this evaluation.
    pub controllers: ControllerReport,
    jumps: &'a [bool],
}

impl Frame<'_> {
    /// Input to [`crate::rig::Rig::pose`] or [`crate::rig::RigInstance::plan_for`].
    pub fn motion(&self) -> Motion<'_> {
        Motion::Animated(self.locals, self.jumps)
    }
}

/// One actor's clock and transition history. Preview players retain input
/// changes for reversible scrubbing. [`Machine::actor`] keeps only live clocks.
#[derive(Debug)]
pub struct Player<'a> {
    machine: &'a Machine<'a>,
    now: Time,
    playing: bool,
    retain: bool,
    history: Vec<Snapshot<'a>>,
    pending: Values<'a>,
    locals: Vec<LocalPose>,
    layer: Vec<Contribution>,
    jumps: Vec<bool>,
    /// Optional actor-space corrections, in priority order.
    pub controllers: Vec<Controller>,
    /// Maximum driven joints per evaluation. Defaults to zero.
    pub budget: usize,
}

impl<'m> Player<'m> {
    pub(super) fn new(machine: &'m Machine<'m>, retain: bool) -> Self {
        let n = machine.rig.node_count();
        Self {
            machine,
            now: 0,
            playing: false,
            retain,
            history: vec![],
            pending: Values::new(),
            locals: vec![LocalPose::default(); n],
            layer: vec![Contribution::default(); n],
            jumps: vec![false; n],
            controllers: vec![],
            budget: 0,
        }
    }

    /// Resume relative advances.
    pub fn play(&mut self) {
        self.playing = true;
    }

    /// Freeze relative advances. Explicit seeks and parameter edits still work.
    pub fn pause(&mut self) {
        self.playing = false;
    }

    /// Current absolute playback time.
    pub fn time(&self) -> Duration {
        duration(self.now)
    }

    /// Active destination state on the named layer.
    pub fn state(&self, layer: &str) -> Option<&str> {
        let i = self
            .machine
            .layers
            .iter()
            .position(|l| l.def.name == layer)?;
        Some(
            self.history
                .get(self.current_index())
                .map_or(self.machine.layers[i].def.initial.as_str(), |s| {
                    s.tracks[i].current.state
                }),
        )
    }

    /// Queue a typed input at the current cursor. Edits before the next
    /// evaluation form one batch. The last write to a parameter wins.
    pub fn set(&mut self, name: &str, value: Parameter) -> Result<(), AnimationError> {
        let (key, default) =
            self.machine
                .parameters
                .get_key_value(name)
                .ok_or_else(|| AnimationError::Invalid {
                    object: format!("parameter {name}"),
                    reason: "unknown parameter",
                })?;
        default.check(name, value)?;
        self.pending.insert(key, value);
        Ok(())
    }

    fn current_index(&self) -> usize {
        self.history
            .partition_point(|s| s.at <= self.now)
            .saturating_sub(1)
    }

    fn target(&self, delta: Duration) -> Result<Duration, AnimationError> {
        let time = self.time();
        if self.playing {
            time.checked_add(delta).ok_or(AnimationError::Clock)
        } else {
            Ok(time)
        }
    }

    /// Process pending inputs, then advance by a nonnegative interval if playing.
    pub fn advance(&mut self, delta: Duration) -> Result<Frame<'_>, AnimationError> {
        self.scrub(self.target(delta)?)
    }

    /// Advance clocks and deliver effects without sampling a cosmetic pose.
    /// Use while unpaired. The next pairing receives a complete rig baseline.
    pub fn advance_events(
        &mut self,
        delta: Duration,
    ) -> Result<Vec<FiredEvent<'m>>, AnimationError> {
        let target = self.target(delta)?.as_nanos();
        self.evaluate(target, false).map(|(events, _)| events)
    }

    /// Seek to an absolute time even when paused. Forward crossings include the
    /// destination and exclude the origin, as do reverse crossings. The first
    /// evaluation also enters time zero. An edit after a rewind replaces the
    /// future of that preview. Live actors cannot rewind.
    pub fn scrub(&mut self, time: Duration) -> Result<Frame<'_>, AnimationError> {
        let (events, controllers) = self.evaluate(time.as_nanos(), true)?;
        Ok(Frame {
            locals: &self.locals,
            events,
            controllers,
            jumps: &self.jumps,
        })
    }

    fn evaluate(
        &mut self,
        target: Time,
        sample: bool,
    ) -> Result<(Vec<FiredEvent<'m>>, ControllerReport), AnimationError> {
        if !self.retain && target < self.now {
            return Err(AnimationError::Clock);
        }
        let edit = self.history.is_empty() || !self.pending.is_empty();
        let future = if edit && !self.history.is_empty() {
            self.history.split_off(self.current_index() + 1)
        } else {
            vec![]
        };
        let retained = self.history.len();
        let result = self.step(target, edit, sample);
        if result.is_err() {
            // An invalid target, controller or event overflow cannot partially
            // consume a pulse, drop markers or invalidate a future replay.
            self.history.truncate(retained);
            self.history.extend(future);
            return result;
        }
        self.now = target;
        self.pending.clear();
        if !self.retain && self.history.len() > 1 {
            self.history.drain(..self.history.len() - 1);
        }
        result
    }

    fn step(
        &mut self,
        target: Time,
        edit: bool,
        sample: bool,
    ) -> Result<(Vec<FiredEvent<'m>>, ControllerReport), AnimationError> {
        let machine = self.machine;
        if sample {
            self.jumps.fill(target < self.now);
        }
        let mut crossings = Crossings {
            events: vec![],
            jumps: sample.then_some(&mut self.jumps),
        };
        if edit {
            let input = machine.snapshot(self.history.last(), self.now, Some(&self.pending))?;
            crossings.segment(machine, &input, self.now + 1..=self.now, true)?;
            self.history.push(input);
        }
        let mut steps = 0;
        while let Some(last) = self.history.last()
            && let Some(at) = last.next()
            && at <= target
        {
            if steps == 4096 {
                return Err(AnimationError::StepLimit);
            }
            self.history.push(machine.snapshot(Some(last), at, None)?);
            steps += 1;
        }

        if target != self.now {
            let (lo, hi) = if target > self.now {
                (self.now + 1, target)
            } else {
                (target, self.now - 1)
            };
            let first = self
                .history
                .partition_point(|s| s.at < lo)
                .saturating_sub(1);
            for (i, segment) in self.history.iter().enumerate().skip(first) {
                if segment.at > hi {
                    break;
                }
                let end = self.history.get(i + 1).map_or(hi, |s| hi.min(s.at));
                let start = lo.max(segment.at + 1);
                crossings.segment(machine, segment, start..=end, segment.at >= lo)?;
            }
        }
        // Traversal order resolves ties: outgoing before incoming, layer order,
        // ascending blend points and then author order within each clip.
        crossings.events.sort_by_key(|event| event.time);
        if target < self.now {
            crossings.events.reverse();
        }
        let mut report = ControllerReport::default();
        if sample {
            let index = self.history.partition_point(|s| s.at <= target) - 1;
            let snapshot = &self.history[index];
            self.locals.fill(LocalPose::default());
            for (layer, track) in machine.layers.iter().zip(&snapshot.tracks) {
                if layer.def.weight == 0. {
                    continue;
                }
                let output = &mut self.layer[..layer.bones.len()];
                machine.blend(layer, track, &snapshot.values, target, output)?;
                for (&(i, uuid), contribution) in layer.bones.iter().zip(output) {
                    let local = &mut self.locals[i];
                    contribution.apply(local, layer.def.weight);
                    if !local
                        .position
                        .into_iter()
                        .chain(local.rotation)
                        .chain(local.scale)
                        .all(f64::is_finite)
                    {
                        return Err(AnimationError::Invalid {
                            object: format!("layer {}, bone {uuid}", layer.def.name),
                            reason: "blend overflow",
                        });
                    }
                }
            }
            report = apply_controllers(
                machine.rig,
                &mut self.locals,
                &self.controllers,
                self.budget,
            )?;
        }
        Ok((crossings.events, report))
    }
}
