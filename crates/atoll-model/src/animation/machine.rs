//! Authoring types and revision-time graph validation.

use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};

use super::{Clip, Player, clips::Prepared};
use crate::rig::{Rig, RigError, SampleError};

/// A playback definition or request that cannot be evaluated faithfully.
#[derive(Debug, thiserror::Error)]
pub enum AnimationError {
    /// A named object failed validation.
    #[error("{object}: {reason}")]
    Invalid {
        /// Object to highlight in the editor.
        object: String,
        /// Failed invariant, excluding expression bodies.
        reason: &'static str,
    },
    /// Invalid imported motion.
    #[error(transparent)]
    Sample(#[from] SampleError),
    /// Invalid graph or transform.
    #[error(transparent)]
    Rig(#[from] RigError),
    /// A single step exceeds the event or automatic transition limit.
    #[error("animation step too large, subdivide the interval")]
    StepLimit,
    /// The requested timestamp is unavailable.
    #[error("animation clock overflow or seek before retained history")]
    Clock,
}

fn invalid(object: impl Into<String>, reason: &'static str) -> AnimationError {
    AnimationError::Invalid {
        object: object.into(),
        reason,
    }
}

/// Default value and type declaration. Setting a trigger sends a one-shot pulse.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Parameter {
    /// Finite continuous value.
    Float(f64),
    /// Persistent switch.
    Bool(bool),
    /// Occurs only for the next input evaluation on every layer.
    Trigger,
}

impl Parameter {
    pub(super) fn check(self, name: &str, value: Self) -> Result<(), AnimationError> {
        if std::mem::discriminant(&self) != std::mem::discriminant(&value)
            || matches!(value, Self::Float(v) if !v.is_finite())
        {
            return Err(invalid(
                format!("parameter {name}"),
                "wrong type or non-finite value",
            ));
        }
        Ok(())
    }
}

/// All conditions on a transition must match.
#[derive(Clone, Debug)]
pub enum Condition {
    /// Strictly above the threshold.
    Greater(String, f64),
    /// Strictly below the threshold.
    Less(String, f64),
    /// Equals the required switch value.
    Bool(String, bool),
    /// Pulse in the current input batch.
    Trigger(String),
    /// Minimum time since entry. Also schedules automatic exits on skipped frames.
    After(Duration),
}

/// How a running fade responds to a competing transition.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Interrupt {
    /// Defer persistent conditions until completion. Pulses expire.
    Never,
    /// Only a strictly higher-priority transition may interrupt.
    HigherPriority,
    /// Any matching transition may interrupt.
    Always,
}

/// A directed edge. Higher priorities win, with declaration order breaking ties.
#[derive(Clone, Debug)]
pub struct Transition {
    /// Source state, or any state on this layer when absent.
    pub from: Option<String>,
    /// Destination. Transitions to the current state are ignored.
    pub to: String,
    /// Nonempty conjunction of typed tests.
    pub conditions: Vec<Condition>,
    /// Larger numbers run first, including any-state edges.
    pub priority: i32,
    /// Linear cross-fade duration. Zero switches instantly.
    pub fade: Duration,
    /// Rule in effect while this edge is fading.
    pub interrupt: Interrupt,
}

/// A state drives one clock. Blend children share elapsed time in seconds.
#[derive(Clone, Debug)]
pub enum State {
    /// An imported clip by name.
    Clip(String),
    /// Piecewise-linear interpolation, clamped outside the point range.
    Blend1D {
        /// Float parameter to read.
        parameter: String,
        /// At least two strictly increasing thresholds and their clip names.
        points: Vec<(f64, String)>,
    },
}

/// Composition relative to already evaluated layers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LayerMode {
    /// Interpolate toward the layer's local transform.
    Override,
    /// Add position, signed Euler and scale deltas relative to identity.
    Additive,
}

/// One independently transitioning layer, applied in declaration order.
#[derive(Clone, Debug)]
pub struct Layer {
    /// Unique layer name.
    pub name: String,
    /// State to enter at time zero.
    pub initial: String,
    /// Named states scoped to the layer.
    pub states: BTreeMap<String, State>,
    /// Ordered transition rules.
    pub transitions: Vec<Transition>,
    /// Exact source UUIDs. An absent mask selects every bone.
    pub mask: Option<Vec<String>>,
    /// Contribution in 0..=1.
    pub weight: f64,
    /// How to combine with lower layers.
    pub mode: LayerMode,
}

impl Layer {
    /// Full-weight override, all bones, no transitions.
    pub fn new(name: &str, initial: &str, states: BTreeMap<String, State>) -> Self {
        Self {
            name: name.into(),
            initial: initial.into(),
            states,
            transitions: vec![],
            mask: None,
            weight: 1.,
            mode: LayerMode::Override,
        }
    }
}

#[derive(Debug)]
pub(super) struct CompiledLayer<'a> {
    pub def: Layer,
    pub bones: Vec<(usize, &'a str)>,
}

/// A validated, immutable rig and animation graph shared by actors and previews.
#[derive(Debug)]
pub struct Machine<'a> {
    pub(super) rig: &'a Rig,
    pub(super) clips: BTreeMap<&'a str, Prepared<'a>>,
    pub(super) parameters: BTreeMap<String, Parameter>,
    pub(super) layers: Vec<CompiledLayer<'a>>,
}

impl<'a> Machine<'a> {
    /// Check every clip and reference, including currently unreachable states.
    /// No source expressions are executed.
    pub fn new(
        rig: &'a Rig,
        clips: Vec<Clip<'a>>,
        parameters: BTreeMap<String, Parameter>,
        layers: Vec<Layer>,
    ) -> Result<Self, AnimationError> {
        let mut prepared = BTreeMap::new();
        for clip in clips {
            let name = clip.source.name.as_str();
            if name.trim().is_empty() || prepared.contains_key(name) {
                return Err(invalid(format!("clip {name}"), "empty or duplicate name"));
            }
            prepared.insert(name, Prepared::new(rig, clip)?);
        }
        for (name, value) in &parameters {
            if name.trim().is_empty() {
                return Err(invalid("parameter", "empty name"));
            }
            value.check(name, *value)?;
        }
        if layers.is_empty() {
            return Err(invalid("machine", "expected at least one layer"));
        }
        let mut machine = Self {
            rig,
            clips: prepared,
            parameters,
            layers: vec![],
        };
        let mut names = BTreeSet::new();
        for mut layer in layers {
            if layer.name.trim().is_empty() || !names.insert(layer.name.clone()) {
                return Err(invalid(
                    format!("layer {}", layer.name),
                    "empty or duplicate name",
                ));
            }
            machine.validate(&layer)?;
            layer
                .transitions
                .sort_by_key(|edge| std::cmp::Reverse(edge.priority));
            let mut selected = vec![layer.mask.is_none(); rig.node_count()];
            for id in layer.mask.iter().flatten() {
                let object = || format!("layer {}, bone {id}", layer.name);
                let node = rig
                    .bone_index(id)
                    .ok_or_else(|| invalid(object(), "unknown masked bone"))?;
                if std::mem::replace(&mut selected[node], true) {
                    return Err(invalid(object(), "duplicate masked bone"));
                }
            }
            let bones = selected
                .into_iter()
                .enumerate()
                .filter(|(_, included)| *included)
                .filter_map(|(i, _)| Some((i, rig.bone_uuid(i)?)))
                .collect();
            machine.layers.push(CompiledLayer { def: layer, bones });
        }
        Ok(machine)
    }

    /// Start a paused, scrubbable preview at zero.
    pub fn player(&self) -> Player<'_> {
        Player::new(self, true)
    }

    /// Start a paused live player. Release past state changes after each step.
    pub fn actor(&self) -> Player<'_> {
        Player::new(self, false)
    }

    fn validate(&self, layer: &Layer) -> Result<(), AnimationError> {
        let object = || format!("layer {}", layer.name);
        if !(0.0..=1.).contains(&layer.weight) {
            return Err(invalid(object(), "expected weight in 0..=1"));
        }
        let state_ref = |id: &str| {
            if id.trim().is_empty() || !layer.states.contains_key(id) {
                return Err(invalid(
                    format!("{}, state {id}", object()),
                    "unknown or empty state",
                ));
            }
            Ok(())
        };
        let parameter = |name: &str, expected: Parameter| {
            self.parameters
                .get(name)
                .ok_or_else(|| {
                    invalid(
                        format!("{}, parameter {name}", object()),
                        "unknown parameter",
                    )
                })?
                .check(name, expected)
        };
        state_ref(&layer.initial)?;
        for (id, state) in &layer.states {
            state_ref(id)?;
            let check_clip = |name: &str| {
                if !self.clips.contains_key(name) {
                    return Err(invalid(
                        format!("{}, state {id}, clip {name}", object()),
                        "unknown clip",
                    ));
                }
                Ok(())
            };
            match state {
                State::Clip(name) => check_clip(name)?,
                State::Blend1D {
                    parameter: key,
                    points,
                } => {
                    parameter(key, Parameter::Float(0.))?;
                    if points.len() < 2
                        || points.iter().any(|(x, _)| !x.is_finite())
                        || points.windows(2).any(|p| {
                            p[0].0 >= p[1].0 || !(p[1].0 - p[0].0).is_finite() || p[0].1 == p[1].1
                        })
                    {
                        return Err(invalid(
                            format!("{}, state {id}", object()),
                            "expected distinct neighbors at increasing finite thresholds",
                        ));
                    }
                    for (_, name) in points {
                        check_clip(name)?;
                    }
                }
            }
        }
        for edge in &layer.transitions {
            if let Some(from) = &edge.from {
                state_ref(from)?;
            }
            state_ref(&edge.to)?;
            if edge.conditions.is_empty() {
                return Err(invalid(
                    format!("{}, transition to {}", object(), edge.to),
                    "missing condition",
                ));
            }
            for test in &edge.conditions {
                match test {
                    Condition::Greater(name, v) | Condition::Less(name, v) => {
                        parameter(name, Parameter::Float(*v))?
                    }
                    Condition::Bool(name, v) => parameter(name, Parameter::Bool(*v))?,
                    Condition::Trigger(name) => parameter(name, Parameter::Trigger)?,
                    Condition::After(d) if d.is_zero() => {
                        return Err(invalid(
                            format!("{}, transition to {}", object(), edge.to),
                            "expected positive exit time",
                        ));
                    }
                    Condition::After(_) => {}
                }
            }
        }
        Ok(())
    }
}
