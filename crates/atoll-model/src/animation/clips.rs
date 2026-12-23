//! Clip-local time and event crossings use integral nanoseconds. Only the
//! continuous sampler needs seconds, so repeated additions cannot drift.

use std::{ops::RangeInclusive, time::Duration};

use atoll_content::Key;

use super::{AnimationClip, AnimationError, LoopMode};
use crate::rig::{Easing, Rig, Sampler};

pub(super) type Time = u128;

pub(super) fn duration(ns: Time) -> Duration {
    Duration::new((ns / 1_000_000_000) as u64, (ns % 1_000_000_000) as u32)
}

/// An inert reference. The host resolves and authorizes effects separately.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EventPayload {
    /// Play a namespaced sound.
    Sound(Key),
    /// Emit a named particle effect.
    Particle(Key),
    /// Invoke a registered script hook by ID.
    Script(Key),
}

/// An annotation on a source clip. Equal-time markers retain author order.
#[derive(Clone, Debug, PartialEq)]
pub struct TimedEvent {
    /// Seconds from clip start, including both endpoints.
    pub time: f64,
    /// Typed resource reference.
    pub payload: EventPayload,
}

/// Bind a Blockbench clip to easing and release-specific annotations.
#[derive(Clone, Debug)]
pub struct Clip<'a> {
    /// Numeric channels and playback settings from the import.
    pub source: &'a AnimationClip,
    /// Time remapping applied to each key interval.
    pub easing: Easing,
    /// Markers in local seconds. A loop can have both start and end markers.
    pub events: Vec<TimedEvent>,
}

impl<'a> From<&'a AnimationClip> for Clip<'a> {
    fn from(source: &'a AnimationClip) -> Self {
        Self {
            source,
            easing: Easing::Linear,
            events: vec![],
        }
    }
}

/// One marker crossing on the player's absolute clock.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FiredEvent<'a> {
    /// Absolute crossing time, independent of the sampling rate.
    pub time: Duration,
    /// Contributing layer.
    pub layer: &'a str,
    /// State owning the clock, including live outgoing states during fades.
    pub state: &'a str,
    /// Source clip name.
    pub clip: &'a str,
    /// Data only. Scrubbing never directly executes a hook.
    pub payload: &'a EventPayload,
}

/// Check that a [`Player`](super::Player) can run an imported clip on this rig.
/// [`Machine::new`](super::Machine::new) applies the same rules, so a build can
/// refuse a clip before any server meets it.
pub fn check_clip(rig: &Rig, clip: &AnimationClip) -> Result<(), AnimationError> {
    Prepared::new(rig, clip.into()).map(|_| ())
}

#[derive(Debug)]
pub(super) struct Prepared<'a> {
    pub sampler: Sampler<'a>,
    delay: Time,
    length: Time,
    period: Option<Time>,
    events: Vec<(Time, EventPayload)>,
}

impl<'a> Prepared<'a> {
    pub(super) fn new(rig: &Rig, clip: Clip<'a>) -> Result<Self, AnimationError> {
        let source = clip.source;
        let sampler = Sampler::new(source, clip.easing)?;
        let invalid = |reason| AnimationError::Invalid {
            object: format!("clip {}", source.name),
            reason,
        };
        for uuid in source.animators.keys() {
            if rig.bone_index(uuid).is_none() {
                return Err(AnimationError::Invalid {
                    object: format!("clip {}, bone {uuid}", source.name),
                    reason: "target outside this rig",
                });
            }
        }
        if !(0.0..=1.0).contains(&source.blend_weight) {
            return Err(invalid("expected a blend weight in 0..=1"));
        }
        let nanos = |t| {
            Duration::try_from_secs_f64(t)
                .map(|d| d.as_nanos())
                .map_err(|_| invalid("expected nonnegative, representable seconds"))
        };
        let delay = nanos(source.start_delay)?;
        let length = nanos(source.length)?;
        let repeat = length + nanos(source.loop_delay)?;
        let period = (source.loop_mode == LoopMode::Loop).then_some(repeat);
        if period == Some(0) {
            return Err(invalid("loop period must be at least one nanosecond"));
        }
        let mut events = Vec::with_capacity(clip.events.len());
        for marker in clip.events {
            if !(0.0..=source.length).contains(&marker.time) {
                return Err(invalid("event time outside clip"));
            }
            events.push((nanos(marker.time)?, marker.payload));
        }
        events.sort_by_key(|event| event.0);
        Ok(Self {
            sampler,
            delay,
            length,
            period,
            events,
        })
    }

    pub(super) fn local(&self, elapsed: Time) -> Option<f64> {
        let offset = elapsed.checked_sub(self.delay)?;
        let time = self.period.map_or(offset, |period| offset % period);
        if time >= self.length {
            // Hold the authored end pose through a loop gap. Use the actual
            // key time even if it falls between two clock nanoseconds.
            (self.sampler.clip().loop_mode != LoopMode::Once).then(|| self.sampler.clip().length)
        } else {
            Some(duration(time).as_secs_f64())
        }
    }

    pub(super) fn jumped(&self, bone: &str, from: Time, to: Time) -> bool {
        let Some(tracks) = self.sampler.clip().animators.get(bone) else {
            return false;
        };
        if tracks.position.is_empty() && tracks.rotation.is_empty() && tracks.scale.is_empty() {
            return false;
        }
        if from < self.delay {
            return to >= self.delay;
        }
        if let Some(period) = self.period
            && (from - self.delay) / period != (to - self.delay) / period
        {
            return true;
        }
        match (self.local(from), self.local(to)) {
            (Some(a), Some(b)) => self.sampler.discontinuous(bone, a, b),
            (None, None) => false,
            _ => true,
        }
    }

    // Only traverse cycles that can contain results. At a shared boundary,
    // the previous cycle's end precedes the next cycle's start.
    pub(super) fn crossings<'m>(
        &'m self,
        start: Time,
        interval: RangeInclusive<Time>,
        mut emit: impl FnMut(Time, &'m EventPayload) -> Result<(), AnimationError>,
    ) -> Result<(), AnimationError> {
        let origin = start + self.delay;
        let (lo, hi) = interval.into_inner();
        if self.events.is_empty() || hi < origin || lo > hi {
            return Ok(());
        }
        let mut base = origin;
        if let Some(period) = self.period {
            base += lo.saturating_sub(origin + self.length).div_ceil(period) * period;
        }
        while base <= hi {
            let first = self
                .events
                .partition_point(|(offset, _)| base + offset < lo);
            for (offset, payload) in &self.events[first..] {
                if base + offset > hi {
                    break;
                }
                emit(base + offset, payload)?;
            }
            let Some(period) = self.period else { break };
            base += period;
        }
        Ok(())
    }
}
