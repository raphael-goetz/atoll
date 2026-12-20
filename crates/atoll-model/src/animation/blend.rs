//! A layer is an affine operation on the pose below it. Keep the amount
//! replaced separate from the added offsets so a finished one-shot, an
//! unkeyed bone or a delayed clip reveals the underlying animation.

use std::{collections::BTreeMap, sync::Arc};

use super::{
    AnimationError, CompiledLayer, Interrupt, LayerMode, Machine, Parameter, State,
    clips::{Prepared, Time},
};
use crate::rig::LocalPose;

pub(super) type Values<'a> = BTreeMap<&'a str, Parameter>;

#[derive(Clone, Copy, Default, Debug)]
pub(super) struct Contribution {
    replace: [f64; 3],
    position: [f64; 3],
    rotation: [f64; 3],
    scale_delta: [f64; 3],
}

impl Contribution {
    fn add(&mut self, other: Self, weight: f64) {
        for i in 0..3 {
            self.replace[i] += weight * other.replace[i];
            self.position[i] += weight * other.position[i];
            self.rotation[i] += weight * other.rotation[i];
            self.scale_delta[i] += weight * other.scale_delta[i];
        }
    }

    pub(super) fn apply(self, local: &mut LocalPose, weight: f64) {
        let [position, rotation, scale] = self.replace.map(|r| 1. - weight * r);
        for i in 0..3 {
            local.position[i] = position * local.position[i] + weight * self.position[i];
            local.rotation[i] = rotation * local.rotation[i] + weight * self.rotation[i];
            local.scale[i] = 1. + (scale * (local.scale[i] - 1.) + weight * self.scale_delta[i]);
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Clock<'a> {
    pub state: &'a str,
    pub start: Time,
}

#[derive(Clone, Debug)]
pub(super) enum Source<'a> {
    Live {
        clock: Clock<'a>,
        values: Arc<Values<'a>>,
        initial: bool,
    },
    // Freeze the interrupted mixture at the exact interruption instant.
    // Successive interruptions never grow an unbounded tree of active clocks.
    Frozen(Arc<[Contribution]>),
}

#[derive(Clone, Debug)]
pub(super) struct Fade<'a> {
    pub source: Source<'a>,
    pub end: Time,
    pub priority: i32,
    pub interrupt: Interrupt,
}

#[derive(Clone, Debug)]
pub(super) struct Track<'a> {
    pub current: Clock<'a>,
    pub fade: Option<Fade<'a>>,
    pub entered: bool,
    pub next: Option<Time>,
}

impl<'a> Machine<'a> {
    // At an exact threshold only one voice participates, including its events.
    pub(super) fn voices(
        &'a self,
        layer: &'a CompiledLayer<'a>,
        state: &str,
        values: &Values<'_>,
    ) -> impl Iterator<Item = (&'a Prepared<'a>, f64)> {
        let single = |name: &str| [Some((&self.clips[name], 1.)), None];
        let voices = match &layer.def.states[state] {
            State::Clip(name) => single(name),
            State::Blend1D { parameter, points } => {
                let Parameter::Float(x) = values[parameter.as_str()] else {
                    unreachable!("blend parameter type checked at compile time")
                };
                let right = points.partition_point(|(value, _)| *value < x);
                if right == points.len() {
                    single(&points[right - 1].1)
                } else if right == 0 || points[right].0 == x {
                    single(&points[right].1)
                } else {
                    let (lo, a) = &points[right - 1];
                    let (hi, b) = &points[right];
                    let t = (x - lo) / (hi - lo);
                    [
                        Some((&self.clips[a.as_str()], 1. - t)),
                        Some((&self.clips[b.as_str()], t)),
                    ]
                }
            }
        };
        voices
            .into_iter()
            .flatten()
            .filter(|(clip, w)| *w > 0. && clip.sampler.clip().blend_weight > 0.)
    }

    pub(super) fn blend(
        &'a self,
        layer: &'a CompiledLayer<'a>,
        track: &Track<'_>,
        values: &Values<'_>,
        now: Time,
        output: &mut [Contribution],
    ) -> Result<(), AnimationError> {
        output.fill(Contribution::default());
        let mut current_weight = 1.;
        let mut source = None;
        if let Some(fade) = &track.fade
            && now < fade.end
        {
            current_weight =
                (now - track.current.start) as f64 / (fade.end - track.current.start) as f64;
            match &fade.source {
                Source::Live { clock, values, .. } => {
                    source = Some((*clock, 1. - current_weight, values.as_ref()));
                }
                Source::Frozen(pose) => {
                    for (dst, src) in output.iter_mut().zip(pose.iter()) {
                        dst.add(*src, 1. - current_weight);
                    }
                }
            }
        }
        for (clock, gain, values) in
            source
                .into_iter()
                .chain([(track.current, current_weight, values)])
        {
            if gain == 0. {
                continue;
            }
            for (voice, fraction) in self.voices(layer, clock.state, values) {
                let Some(local) = voice.local(now - clock.start) else {
                    continue;
                };
                let clip = voice.sampler.clip();
                let replace = layer.def.mode == LayerMode::Override || clip.override_previous;
                let weight = gain * fraction * clip.blend_weight;
                for (&(_, uuid), dst) in layer.bones.iter().zip(output.iter_mut()) {
                    let Some(tracks) = clip.animators.get(uuid) else {
                        continue;
                    };
                    let pose = voice.sampler.sample(uuid, local)?;
                    dst.add(
                        Contribution {
                            replace: [&tracks.position, &tracks.rotation, &tracks.scale]
                                .map(|keys| if replace && !keys.is_empty() { 1. } else { 0. }),
                            position: pose.position,
                            rotation: pose.rotation,
                            scale_delta: pose.scale.map(|x| x - 1.),
                        },
                        weight,
                    );
                }
            }
        }
        Ok(())
    }
}
