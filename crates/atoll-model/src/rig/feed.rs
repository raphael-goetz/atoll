//! Which viewers learn about moved hitboxes, and when. Only a viewer that can
//! click soon needs every tick. The others follow the display cadence.

use std::collections::BTreeMap;

use super::{POSE_HISTORY, REACH_MARGIN, ViewerId, Volume};

/// Blocks a player covers while the pose history lasts, at 1.1 blocks per
/// tick. That is sprint-flying in creative mode. A faster player gets boxes on
/// the display cadence until close enough.
pub const APPROACH: f64 = POSE_HISTORY as f64 * 1.1;

/// Upright bounds of all clickable volumes of one actor.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ClickZone {
    min: [f64; 3],
    max: [f64; 3],
}

impl ClickZone {
    /// `None` without volumes.
    pub fn new(volumes: &[Volume]) -> Option<Self> {
        if volumes.is_empty() {
            return None;
        }
        let (mut min, mut max) = ([f64::INFINITY; 3], [f64::NEG_INFINITY; 3]);
        for volume in volumes {
            let half = f64::from(volume.width) / 2.;
            let [x, y, z] = volume.position;
            let low = [x - half, y, z - half];
            let high = [x + half, y + f64::from(volume.height), z + half];
            for i in 0..3 {
                min[i] = min[i].min(low[i]);
                max[i] = max[i].max(high[i]);
            }
        }
        Some(Self { min, max })
    }

    /// Whether a player with this eye position and reach attribute could
    /// click within the time the pose history covers.
    pub fn is_close(&self, eye: [f64; 3], reach: f64) -> bool {
        let limit = reach + REACH_MARGIN + APPROACH;
        let squared: f64 = (0..3)
            .map(|i| (self.min[i] - eye[i]).max(eye[i] - self.max[i]).max(0.))
            .map(|gap| gap * gap)
            .sum();
        squared <= limit * limit
    }
}

/// One volume that a group of viewers has to be told about.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VolumeChange {
    /// Index in the actor's list of boxes.
    pub hitbox: usize,
    /// New state.
    pub volume: Volume,
    /// Whether the size changed too, which costs a second packet.
    pub resized: bool,
}

/// Changes shared by viewers that hold the same earlier state.
#[derive(Clone, Debug, PartialEq)]
pub struct VolumeBatch {
    /// Receivers.
    pub viewers: Vec<ViewerId>,
    /// Changed volumes in box order. Never empty.
    pub changes: Vec<VolumeChange>,
}

/// Last sent volumes of one actor per cadence group. Every viewer holds
/// exactly the state of its group, also after changing groups.
#[derive(Debug, Default)]
pub struct VolumeFeed {
    close: Vec<Volume>,
    distant: Vec<Volume>,
    /// True for the close group.
    members: BTreeMap<ViewerId, bool>,
}

impl VolumeFeed {
    /// Advance one tick. `viewers` are all paired viewers, with true for those
    /// close enough to click. `due` marks a tick of the distant cadence. New
    /// viewers get no changes here, but need all of [`Self::current`].
    pub fn step(
        &mut self,
        latest: &[Volume],
        due: bool,
        viewers: &BTreeMap<ViewerId, bool>,
    ) -> Vec<VolumeBatch> {
        self.members
            .retain(|viewer, _| viewers.contains_key(viewer));
        if viewers.is_empty() {
            *self = Self::default();
            return Vec::new();
        }
        let before = self.close.clone();
        if self.close.len() == latest.len() {
            for (sent, volume) in self.close.iter_mut().zip(latest) {
                if volume.differs(sent) {
                    *sent = *volume;
                }
            }
        } else {
            self.close = latest.to_vec();
            self.distant = latest.to_vec();
        }

        let (mut every_tick, mut catching_up) = (Vec::new(), Vec::new());
        for (viewer, close) in &mut self.members {
            let near = viewers.get(viewer) == Some(&true);
            if *close {
                every_tick.push(*viewer);
            } else if near || due {
                catching_up.push(*viewer);
            } else {
                continue;
            }
            // Leave the close group only when both groups hold the same state.
            *close = near || !due;
        }
        let batches = [
            (every_tick, changes(&before, &self.close)),
            (catching_up, changes(&self.distant, &self.close)),
        ]
        .into_iter()
        .filter(|(viewers, changes)| !viewers.is_empty() && !changes.is_empty())
        .map(|(viewers, changes)| VolumeBatch { viewers, changes })
        .collect();
        if due {
            self.distant.clone_from(&self.close);
        }
        for (&viewer, &near) in viewers {
            self.members.entry(viewer).or_insert(near || !due);
        }
        batches
    }

    /// State a viewer that enters on this tick has to receive in full.
    pub fn current(&self) -> &[Volume] {
        &self.close
    }
}

fn changes(from: &[Volume], to: &[Volume]) -> Vec<VolumeChange> {
    from.iter()
        .zip(to)
        .enumerate()
        .filter(|(_, (old, new))| old != new)
        .map(|(hitbox, (old, new))| VolumeChange {
            hitbox,
            volume: *new,
            resized: (old.width, old.height) != (new.width, new.height),
        })
        .collect()
}
