use std::sync::Arc;

use atoll_content::Key;

use super::{DisplayTransform, Pose, RigError};

/// Optional light override. Both components must be in 0..=15.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Brightness {
    /// Block light.
    pub block: u8,
    /// Sky light.
    pub sky: u8,
}

/// Appearance metadata shared by an actor's item displays.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DisplayOptions {
    /// Positive client render-distance multiplier, independent of server tracking.
    pub view_range: f32,
    /// Use ambient lighting when absent.
    pub brightness: Option<Brightness>,
}

impl Default for DisplayOptions {
    fn default() -> Self {
        Self {
            view_range: 1.,
            brightness: None,
        }
    }
}

/// A fixed item display with no extra item transform. The adapter supplies the
/// carrier stack and sets its `minecraft:item_model` component to `item_model`.
#[derive(Clone, Debug, PartialEq)]
pub struct ItemDisplay {
    /// Node index in the immutable rig manifest.
    pub node: usize,
    /// Stable selector allocated by the pack compiler.
    pub item_model: Arc<Key>,
    /// Entity position in world blocks. Preserve double precision at the world border.
    pub anchor: [f64; 3],
    /// Local display metadata relative to the anchor.
    pub transform: DisplayTransform,
    /// Lighting and visibility metadata.
    pub options: DisplayOptions,
}

/// Client transformation interpolation. Force the start field on each changed
/// transform, even if the previous update also used a delay of zero.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InterpolationWindow {
    /// Ticks relative to receipt.
    pub start_delta: i32,
    /// Ticks to reach the new transform. Zero snaps to it immediately.
    pub duration: u8,
}

/// A single change in a viewer's representation of one actor.
#[derive(Clone, Debug, PartialEq)]
pub enum DisplayChange {
    /// Pair with all initial metadata, without interpolating from defaults.
    Spawn(ItemDisplay),
    /// Change an already paired display.
    Update {
        /// New target including anchor and appearance.
        display: ItemDisplay,
        /// Restart transformation interpolation with these settings.
        interpolation: InterpolationWindow,
    },
    /// Unpair this node.
    Remove(usize),
}

/// A complete visual snapshot in manifest order. Empty parents are absent.
#[derive(Debug, Default, PartialEq)]
pub struct DisplayPose(Vec<ItemDisplay>);

impl Pose<'_> {
    /// Convert only renderable nodes to client metadata, after applying each
    /// part's inverse bake scale to its own geometry.
    pub fn displays(&self, options: DisplayOptions) -> Result<DisplayPose, RigError> {
        if !options.view_range.is_finite()
            || options.view_range <= 0.
            || options
                .brightness
                .is_some_and(|b| b.sky > 15 || b.block > 15)
        {
            return Err(RigError::Invalid("invalid display range or brightness"));
        }
        let mut items = Vec::with_capacity(self.rig.displays);
        for (index, node) in self.rig.nodes.iter().enumerate() {
            if let Some((item_model, compensation)) = &node.display {
                let mut relative = self.bones[index];
                relative.linear = relative.linear.map(|row| row.map(|v| v * compensation));
                items.push(ItemDisplay {
                    node: index,
                    item_model: Arc::clone(item_model),
                    anchor: self.anchor,
                    transform: relative.decompose().ok_or(RigError::Node {
                        node: index,
                        reason: "display exceeds client precision",
                    })?,
                    options,
                });
            }
        }
        Ok(DisplayPose(items))
    }
}

impl DisplayPose {
    /// Complete spawn targets, indexed by draw order.
    pub fn items(&self) -> &[ItemDisplay] {
        &self.0
    }

    /// Merge two sorted snapshots by node in linear time. Compare at the
    /// precision actually sent, ignoring interpolation-only changes.
    pub fn diff(&self, next: &Self, window: InterpolationWindow) -> Vec<DisplayChange> {
        let mut changes = Vec::new();
        let mut old = self.0.iter().peekable();
        for item in &next.0 {
            while let Some(previous) = old.next_if(|p| p.node < item.node) {
                changes.push(DisplayChange::Remove(previous.node));
            }
            match old.next_if(|p| p.node == item.node) {
                None => changes.push(DisplayChange::Spawn(item.clone())),
                Some(previous) if previous != item => changes.push(DisplayChange::Update {
                    display: item.clone(),
                    interpolation: window,
                }),
                Some(_) => {}
            }
        }
        changes.extend(old.map(|p| DisplayChange::Remove(p.node)));
        changes
    }
}
