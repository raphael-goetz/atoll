use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use super::{
    Affine, Audience, DisplayChange, DisplayOptions, DisplayPose, InterpolationWindow, Motion, Rig,
    RigError, Viewer, ViewerId, ViewerIndex, WorldId,
};

/// Opaque actor incarnation. Never reuse it across reloads or respawns.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct ActorId(pub u64);

/// Server-side interest range, in blocks, and presentation cadence.
#[derive(Clone, Copy, Debug)]
pub struct Tracking {
    /// Update every tick within this radius.
    pub near: f64,
    /// Unpair viewers outside this radius.
    pub range: f64,
    /// Maximum interval between visual samples beyond the near radius.
    pub far_ticks: u8,
}

impl Default for Tracking {
    fn default() -> Self {
        Self {
            near: 16.,
            range: 64.,
            far_ticks: 4,
        }
    }
}

impl Tracking {
    /// Validate the radii and cadence before accepting a new actor.
    pub fn validate(self) -> Result<(), RigError> {
        if !(0.0..=self.range).contains(&self.near)
            || !(self.range * self.range).is_finite()
            || self.far_ticks == 0
        {
            return Err(RigError::Invalid("invalid tracking range or cadence"));
        }
        Ok(())
    }
}

/// How much work the simulation still needs when visuals are not due.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Relevance {
    /// Skip hierarchy evaluation when no viewer needs a sample.
    Cosmetic,
    /// Return every bone's exact world transform every tick.
    Hitboxes,
}

/// One diff shared by sessions with the same prior pose and update interval.
#[derive(Debug)]
pub struct DisplayBatch {
    /// Only these connections may receive the changes.
    pub viewers: Vec<ViewerId>,
    /// Changed children, in manifest order.
    pub changes: Vec<DisplayChange>,
}

/// Presentation work and optional authoritative bone transforms for one tick.
#[derive(Debug)]
#[must_use = "apply each plan in order, retrying failed removals"]
pub struct TickPlan {
    /// Owning actor incarnation.
    pub actor: ActorId,
    /// Removals first, then full pairings and incremental changes.
    pub batches: Vec<DisplayBatch>,
    /// Present only on ticks that required a visual evaluation.
    pub visuals: Option<Arc<DisplayPose>>,
    /// Exact, uncompensated world matrices in manifest order for gameplay.
    pub hitboxes: Option<Vec<Affine>>,
}

#[derive(Debug)]
struct Sent {
    tick: u64,
    pose: Arc<DisplayPose>,
    skipped_degrees: f64,
}

#[derive(Debug, Default)]
enum Previous {
    #[default]
    Rest,
    Clip(String, f64),
    Local(Vec<[f64; 3]>),
}

/// Per-actor state. A viewer keeps a reference to the last snapshot it was
/// actually offered, so a distant viewer cannot miss a change sent only nearby.
#[derive(Debug)]
pub struct RigInstance {
    id: ActorId,
    world: WorldId,
    rig: Arc<Rig>,
    sent: BTreeMap<ViewerId, Sent>,
    last_tick: Option<u64>,
    previous: Previous,
    previous_actor: Affine,
    /// Current authoritative actor transform in blocks.
    pub transform: Affine,
    /// Current visibility policy, checked even on skipped animation ticks.
    pub audience: Audience,
    /// Spatial limits and distant cadence.
    pub tracking: Tracking,
    /// Client render settings.
    pub options: DisplayOptions,
    /// The host adds something clickable to the actor, so a graph without
    /// displays pairs with viewers as well.
    pub clickable: bool,
}

impl RigInstance {
    /// Instantiate the shared graph without allocating any displays.
    pub fn new(
        id: ActorId,
        world: WorldId,
        rig: Arc<Rig>,
        transform: Affine,
        audience: Audience,
    ) -> Self {
        Self {
            id,
            world,
            rig,
            transform,
            audience,
            sent: BTreeMap::new(),
            last_tick: None,
            previous: Previous::Rest,
            previous_actor: transform,
            tracking: Tracking::default(),
            options: DisplayOptions::default(),
            clickable: false,
        }
    }

    /// World the actor stands in.
    #[must_use]
    pub const fn world(&self) -> WorldId {
        self.world
    }

    /// Check eligibility before sampling a cosmetic pose. Hosts must still
    /// call [Self::plan_for] to release viewers that left on this tick.
    pub fn has_viewer(&self, viewers: &ViewerIndex, ready: impl Fn(&Viewer) -> bool) -> bool {
        (self.rig.displays != 0 || self.clickable)
            && self.tracking.validate().is_ok()
            && self.transform.is_finite()
            && viewers
                .nearby(self.world, self.transform.translation, self.tracking.range)
                .any(|(viewer, _)| self.audience.includes(viewer) && ready(viewer))
    }

    /// Plan in strictly increasing tick order for a prefiltered viewer index.
    /// Use [`Self::plan_for`] for actor-specific readiness checks.
    pub fn plan(
        &mut self,
        tick: u64,
        motion: Motion<'_>,
        viewers: &ViewerIndex,
        relevance: Relevance,
    ) -> Result<TickPlan, RigError> {
        self.plan_for(tick, motion, viewers, relevance, |_| true)
    }

    /// Intersect audience and distance with the host's pairing, chunk and
    /// applied-pack readiness. Revocations are immediate, even between samples.
    /// An evaluation error leaves all pairing baselines intact.
    pub fn plan_for(
        &mut self,
        tick: u64,
        motion: Motion<'_>,
        viewers: &ViewerIndex,
        relevance: Relevance,
        ready: impl Fn(&Viewer) -> bool,
    ) -> Result<TickPlan, RigError> {
        if self.last_tick.is_some_and(|last| tick <= last) {
            return Err(RigError::Invalid("expected an increasing tick"));
        }
        let Tracking {
            near,
            range,
            far_ticks,
        } = self.tracking;
        self.tracking.validate()?;
        if !self.transform.is_finite() {
            return Err(RigError::Invalid("invalid actor transform"));
        }
        self.rig.validate_motion(motion)?;
        let mut visible = BTreeSet::new();
        let mut due: BTreeMap<(Option<u64>, u8), Vec<ViewerId>> = BTreeMap::new();
        let mut jumps = Vec::new();
        let mut travel = None;
        if self.rig.displays != 0 || self.clickable {
            for (viewer, d2) in viewers.nearby(self.world, self.transform.translation, range) {
                if !self.audience.includes(viewer) || !ready(viewer) {
                    continue;
                }
                // Calculate clip timing only once, and only for visible actors.
                let degrees = *travel.get_or_insert_with(|| {
                    self.transform.turn_bound(self.previous_actor)
                        + self.motion_delta(motion, &mut jumps)
                });
                // Reserve a quarter turn for a possible rate change next tick.
                // Use both the current rate and accumulated travel since each
                // viewer's own baseline, even if the rate is decreasing.
                let far = if degrees > 0. {
                    far_ticks.min(((89. / degrees).ceil() as u8).max(1))
                } else {
                    far_ticks
                };
                let interval = if d2 <= near * near { 1 } else { far };
                visible.insert(viewer.id);
                let sent = self.sent.get(&viewer.id);
                if !jumps.is_empty()
                    || sent.is_none_or(|s| {
                        tick - s.tick >= u64::from(interval) || s.skipped_degrees + degrees >= 89.
                    })
                {
                    let last = sent.map(|s| s.tick);
                    let duration = if last.is_none() { 0 } else { interval };
                    due.entry((last, duration)).or_default().push(viewer.id);
                }
            }
        }

        let mut plan = TickPlan {
            actor: self.id,
            batches: vec![],
            visuals: None,
            hitboxes: None,
        };
        if !due.is_empty() || relevance == Relevance::Hitboxes {
            let pose = self.rig.pose(self.transform, motion)?;
            if relevance == Relevance::Hitboxes {
                plan.hitboxes = Some(pose.worlds().collect());
            }
            if !due.is_empty() {
                plan.visuals = Some(Arc::new(pose.displays(self.options)?));
            }
        }

        let mut leaving = Vec::new();
        self.sent.retain(|id, sent| {
            sent.skipped_degrees += travel.unwrap_or_default();
            let keep = visible.contains(id);
            if !keep {
                leaving.push(*id);
            }
            keep
        });
        if !leaving.is_empty() {
            plan.batches.push(self.removals(leaving));
        }
        if let Some(next) = &plan.visuals {
            let empty = DisplayPose::default();
            for ((_, duration), viewers) in due {
                // All sessions sampled in a given tick share one immutable snapshot.
                let previous = self
                    .sent
                    .get(&viewers[0])
                    .map_or(&empty, |s| s.pose.as_ref());
                let window = InterpolationWindow {
                    duration,
                    start_delta: 0,
                };
                let mut changes = previous.diff(next, window);
                for change in &mut changes {
                    if let DisplayChange::Update {
                        display,
                        interpolation,
                    } = change
                        && jumps.get(display.node) == Some(&true)
                    {
                        interpolation.duration = 0;
                    }
                }
                for &viewer in &viewers {
                    self.sent.insert(
                        viewer,
                        Sent {
                            tick,
                            pose: Arc::clone(next),
                            skipped_degrees: 0.,
                        },
                    );
                }
                if !changes.is_empty() {
                    plan.batches.push(DisplayBatch { viewers, changes });
                }
            }
        }
        self.last_tick = Some(tick);
        self.previous_actor = self.transform;
        self.record(if visible.is_empty() {
            Motion::Rest
        } else {
            motion
        });
        Ok(plan)
    }

    fn record(&mut self, motion: Motion<'_>) {
        match motion {
            Motion::Clip(sampler, time) => {
                let name = &sampler.clip().name;
                if let Previous::Clip(old, prev) = &mut self.previous
                    && old == name
                {
                    *prev = time;
                } else {
                    self.previous = Previous::Clip(name.clone(), time);
                }
            }
            Motion::Local(locals) | Motion::Animated(locals, _) => {
                let mut rotations = match std::mem::take(&mut self.previous) {
                    Previous::Local(rotations) => rotations,
                    _ => Vec::new(),
                };
                rotations.clear();
                rotations.extend(locals.iter().map(|p| p.rotation));
                self.previous = Previous::Local(rotations);
            }
            Motion::Rest => self.previous = Previous::Rest,
        }
    }

    // Measure unwrapped motion before converting to quaternions. A jump on
    // a parent snaps all its descendants on this tick.
    fn motion_delta(&self, motion: Motion<'_>, jumps: &mut Vec<bool>) -> f64 {
        if self.sent.is_empty() {
            return 0.;
        }
        let (sampler, now, prev) = match (motion, &self.previous) {
            (Motion::Rest, Previous::Rest) => return 0.,
            (Motion::Local(locals) | Motion::Animated(locals, _), Previous::Local(previous)) => {
                if let Motion::Animated(_, mask) = motion
                    && mask.contains(&true)
                {
                    for (node, &jump) in self.rig.nodes.iter().zip(mask) {
                        jumps.push(jump || node.parent.is_some_and(|i| jumps[i]));
                    }
                }
                return locals
                    .iter()
                    .zip(previous)
                    .flat_map(|(local, prev)| local.rotation.into_iter().zip(prev))
                    .map(|(a, b)| (a - b).abs())
                    .sum();
            }
            (Motion::Clip(sampler, now), Previous::Clip(name, prev))
                if name == &sampler.clip().name && now >= *prev =>
            {
                (sampler, now, *prev)
            }
            _ => {
                jumps.resize(self.rig.nodes.len(), true);
                return 0.;
            }
        };
        if sampler.has_discontinuity(prev, now) {
            for node in &self.rig.nodes {
                jumps.push(
                    node.parent.is_some_and(|i| jumps[i])
                        || node
                            .uuid
                            .as_ref()
                            .is_some_and(|id| sampler.discontinuous(id, prev, now)),
                );
            }
        }
        (now - prev) * sampler.max_rotation_speed()
    }

    fn removals(&self, viewers: Vec<ViewerId>) -> DisplayBatch {
        let changes = self
            .rig
            .nodes
            .iter()
            .enumerate()
            .filter(|(_, node)| node.display.is_some())
            .map(|(i, _)| DisplayChange::Remove(i))
            .collect();
        DisplayBatch { viewers, changes }
    }

    /// Viewers that have the displays after the last plan.
    pub fn paired(&self) -> impl Iterator<Item = ViewerId> + '_ {
        self.sent.keys().copied()
    }

    /// Reset a session after an unexpected engine-side child removal. Release
    /// the remaining siblings, then pair from scratch on the next eligible tick.
    pub fn unpair(&mut self, viewer: ViewerId) -> TickPlan {
        let mut batches = Vec::new();
        if self.sent.remove(&viewer).is_some() {
            batches.push(self.removals(vec![viewer]));
        }
        TickPlan {
            actor: self.id,
            batches,
            visuals: None,
            hitboxes: None,
        }
    }

    /// Drop every pairing on despawn or before replacing a world or rig.
    /// Calling twice produces no duplicate removals.
    pub fn clear(&mut self) -> TickPlan {
        let mut batches = Vec::new();
        if !self.sent.is_empty() {
            batches.push(self.removals(self.sent.keys().copied().collect()));
            self.sent.clear();
        }
        self.last_tick = None;
        self.previous = Previous::Rest;
        TickPlan {
            actor: self.id,
            batches,
            visuals: None,
            hitboxes: None,
        }
    }
}
