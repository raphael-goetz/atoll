//! A snapshot records only input changes and automatic transitions. Between
//! them every local clock can be evaluated directly, in either direction.

use std::{ops::RangeInclusive, sync::Arc};

use super::{
    AnimationError, CompiledLayer, Condition, FiredEvent, Interrupt, Machine, Parameter,
    Transition,
    blend::{Clock, Fade, Source, Track, Values},
    clips::{Time, duration},
};

#[derive(Debug)]
pub(super) struct Snapshot<'a> {
    pub at: Time,
    pub tracks: Vec<Track<'a>>,
    pub values: Arc<Values<'a>>,
}

impl Snapshot<'_> {
    pub(super) fn next(&self) -> Option<Time> {
        self.tracks.iter().filter_map(|track| track.next).min()
    }
}

impl Transition {
    // When will this edge be eligible if the inputs do not change?
    fn eligible(
        &self,
        track: &Track<'_>,
        values: &Values<'_>,
        pulses: &Values<'_>,
    ) -> Option<Time> {
        if self.to == track.current.state
            || self
                .from
                .as_deref()
                .is_some_and(|s| s != track.current.state)
        {
            return None;
        }
        let mut at = track.current.start;
        for condition in &self.conditions {
            let passed = match condition {
                Condition::Greater(name, x) => {
                    matches!(values[name.as_str()], Parameter::Float(v) if v > *x)
                }
                Condition::Less(name, x) => {
                    matches!(values[name.as_str()], Parameter::Float(v) if v < *x)
                }
                Condition::Bool(name, b) => values[name.as_str()] == Parameter::Bool(*b),
                Condition::Trigger(name) => pulses.contains_key(name.as_str()),
                Condition::After(delay) => {
                    at = at.max(track.current.start + delay.as_nanos());
                    true
                }
            };
            if !passed {
                return None;
            }
        }
        if let Some(fade) = &track.fade {
            let allowed = match fade.interrupt {
                Interrupt::Never => false,
                Interrupt::HigherPriority => self.priority > fade.priority,
                Interrupt::Always => true,
            };
            if !allowed {
                at = at.max(fade.end);
            }
        }
        Some(at)
    }
}

impl<'a> Machine<'a> {
    pub(super) fn snapshot(
        &'a self,
        previous: Option<&Snapshot<'a>>,
        at: Time,
        inputs: Option<&Values<'a>>,
    ) -> Result<Snapshot<'a>, AnimationError> {
        let mut values: Arc<Values<'a>> = previous.map_or_else(
            || {
                Arc::new(
                    self.parameters
                        .iter()
                        .map(|(name, &v)| (name.as_str(), v))
                        .collect(),
                )
            },
            |s| Arc::clone(&s.values),
        );
        let empty = Values::new();
        if let Some(inputs) = inputs
            && !inputs.is_empty()
        {
            Arc::make_mut(&mut values).extend(inputs);
        }
        let mut tracks = Vec::with_capacity(self.layers.len());
        for (i, layer) in self.layers.iter().enumerate() {
            let mut track = previous.map_or_else(
                || Track {
                    current: Clock {
                        state: &layer.def.initial,
                        start: 0,
                    },
                    fade: None,
                    entered: true,
                    next: None,
                },
                |s| s.tracks[i].clone(),
            );
            track.entered = previous.is_none();
            if track.fade.as_ref().is_some_and(|f| f.end <= at) {
                track.fade = None;
            }
            if inputs.is_some() || track.next == Some(at) {
                let edges = &layer.def.transitions;
                if let Some(edge) = edges.iter().find(|edge| {
                    edge.eligible(&track, &values, inputs.unwrap_or(&empty))
                        .is_some_and(|time| time <= at)
                }) {
                    track.fade = if edge.fade.is_zero() {
                        None
                    } else {
                        // Keep the outgoing blend point stable even when the
                        // input batch both changes a weight and leaves a state.
                        let before = previous.map_or(&values, |s| &s.values);
                        let source = if track.fade.is_some() {
                            let mut pose = vec![Default::default(); layer.bones.len()];
                            self.blend(layer, &track, before, at, &mut pose)?;
                            Source::Frozen(Arc::from(pose))
                        } else {
                            Source::Live {
                                clock: track.current,
                                values: Arc::clone(before),
                                initial: previous.is_none(),
                            }
                        };
                        Some(Fade {
                            source,
                            end: at + edge.fade.as_nanos(),
                            priority: edge.priority,
                            interrupt: edge.interrupt,
                        })
                    };
                    track.current = Clock {
                        state: &edge.to,
                        start: at,
                    };
                    track.entered = true;
                }
                // One edge per layer per input batch. Only a strictly later
                // deadline can advance again without another batch.
                track.next = edges
                    .iter()
                    .filter_map(|edge| edge.eligible(&track, &values, &empty))
                    .filter(|&time| time > at)
                    .min();
            }
            tracks.push(track);
        }
        Ok(Snapshot { at, tracks, values })
    }
}

/// Markers and discontinuities contributed by all segments of a single step.
pub(super) struct Crossings<'m, 'out> {
    pub events: Vec<FiredEvent<'m>>,
    pub jumps: Option<&'out mut [bool]>,
}

impl<'m> Crossings<'m, '_> {
    // Each segment owns (start, next start]. Entry markers are additional:
    // an outgoing terminal marker and an incoming zero can share a timestamp.
    pub(super) fn segment(
        &mut self,
        machine: &'m Machine<'m>,
        snapshot: &Snapshot<'m>,
        interval: RangeInclusive<Time>,
        entry: bool,
    ) -> Result<(), AnimationError> {
        let (lo, hi) = interval.into_inner();
        for (layer, track) in machine.layers.iter().zip(&snapshot.tracks) {
            if layer.def.weight == 0. {
                continue;
            }
            let entered = entry && track.entered;
            if entered
                && track.fade.is_none()
                && let Some(jumps) = &mut self.jumps
            {
                for &(i, _) in &layer.bones {
                    jumps[i] = true;
                }
            }
            if let Some(Fade {
                source:
                    Source::Live {
                        clock,
                        values,
                        initial,
                    },
                end,
                ..
            }) = &track.fade
            {
                let start = if entered && *initial { snapshot.at } else { lo };
                self.clock(machine, layer, values, *clock, start..=hi.min(*end - 1))?;
            }
            let first = if entered { snapshot.at } else { lo };
            self.clock(machine, layer, &snapshot.values, track.current, first..=hi)?;
        }
        Ok(())
    }

    fn clock(
        &mut self,
        machine: &'m Machine<'m>,
        layer: &'m CompiledLayer<'m>,
        values: &Values<'_>,
        clock: Clock<'m>,
        interval: RangeInclusive<Time>,
    ) -> Result<(), AnimationError> {
        if interval.is_empty() {
            return Ok(());
        }
        let from = interval.start().saturating_sub(clock.start + 1);
        let to = interval.end() - clock.start;
        for (voice, _) in machine.voices(layer, clock.state, values) {
            if let Some(jumps) = &mut self.jumps {
                for &(i, uuid) in &layer.bones {
                    jumps[i] |= voice.jumped(uuid, from, to);
                }
            }
            voice.crossings(clock.start, interval.clone(), |time, payload| {
                if self.events.len() >= 65_536 {
                    return Err(AnimationError::StepLimit);
                }
                self.events.push(FiredEvent {
                    time: duration(time),
                    layer: &layer.def.name,
                    state: clock.state,
                    clip: &voice.sampler.clip().name,
                    payload,
                });
                Ok(())
            })?;
        }
        Ok(())
    }
}
