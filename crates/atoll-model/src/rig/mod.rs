//! Shared Studio and server rig evaluation. Compile a pack's [`RuntimeRig`]
//! once with [`Rig::new`]. Studio can inspect [`Rig::pose`] directly. The
//! server gives each actor a [`RigInstance`] and shares a [`ViewerIndex`].
//!
//! The caller owns the playback clock. Sample signed Euler channels before
//! constructing rotation matrices. All world distances are blocks. Only the
//! transform metadata relative to the actor's anchor is narrowed to floats.

mod adapter;
mod aim;
mod display;
mod feed;
mod furniture;
mod hitbox;
mod math;
mod sample;
mod tracking;
mod viewers;

use std::{collections::BTreeSet, sync::Arc};

use atoll_content::Key;

use crate::{BakedRig, RigNode, RuntimeDisplay, RuntimeRig};

pub use adapter::*;
pub use aim::*;
pub use display::*;
pub use feed::*;
pub use furniture::*;
pub use hitbox::*;
pub use math::*;
pub use sample::*;
pub use tracking::*;
pub use viewers::*;

/// Invalid manifest, pose or tracking input.
#[derive(Debug, thiserror::Error)]
pub enum RigError {
    /// A named node is invalid before the graph can be instantiated.
    #[error("rig node {node} ({id}): {reason}")]
    Manifest {
        /// Position in the manifest.
        node: usize,
        /// Authored bone or baked part ID.
        id: String,
        /// Failed invariant.
        reason: &'static str,
    },
    /// A node cannot be composed or converted to finite client metadata.
    #[error("rig node {node}: {reason}")]
    Node {
        /// Index in the manifest, including empty parents.
        node: usize,
        /// Failed invariant.
        reason: &'static str,
    },
    /// A caller supplied a bad configuration, clock or transform.
    #[error("{0}")]
    Invalid(&'static str),
    /// A clip cannot be evaluated.
    #[error(transparent)]
    Sample(#[from] SampleError),
}

#[derive(Debug)]
struct Node {
    parent: Option<usize>,
    uuid: Option<String>,
    rest: Affine,
    display: Option<(Arc<Key>, f64)>,
}

/// A validated parent-first graph, shared by every instance of one baked rig.
#[derive(Debug)]
pub struct Rig {
    nodes: Vec<Node>,
    displays: usize,
}

/// Input at one instant. Resolve clip playback, looping and blends upstream.
#[derive(Clone, Copy, Debug, Default)]
pub enum Motion<'a> {
    /// Bind pose.
    #[default]
    Rest,
    /// Clip-local time in seconds.
    Clip(&'a Sampler<'a>, f64),
    /// Local offsets in manifest order, including empty and split nodes.
    Local(&'a [LocalPose]),
    /// Blended local offsets and per-node discontinuities since the last frame.
    Animated(&'a [LocalPose], &'a [bool]),
}

impl Rig {
    /// Number of manifest nodes, including empty parents and split geometry.
    pub fn node_count(&self) -> usize {
        self.nodes.len()
    }

    /// Resolve a source bone UUID to its manifest index.
    pub fn bone_index(&self, uuid: &str) -> Option<usize> {
        self.nodes
            .iter()
            .position(|node| node.uuid.as_deref() == Some(uuid))
    }

    pub(crate) fn bone_uuid(&self, index: usize) -> Option<&str> {
        self.nodes[index].uuid.as_deref()
    }

    pub(crate) fn parent(&self, index: usize) -> Option<usize> {
        self.nodes[index].parent
    }

    pub(crate) fn rest(&self, index: usize) -> Affine {
        self.nodes[index].rest
    }

    /// Preview a bake before pack compilation. The resolver maps part IDs
    /// to item selectors, and is never called for transform-only parents.
    pub fn from_baked(
        baked: &BakedRig,
        mut selector: impl FnMut(&str) -> Option<Key>,
    ) -> Result<Self, RigError> {
        let mut nodes = Vec::with_capacity(baked.nodes.len());
        for (index, node) in baked.nodes.iter().enumerate() {
            let display = match &node.display {
                Some(part) => Some(RuntimeDisplay {
                    item_model: selector(&node.id).ok_or(RigError::Node {
                        node: index,
                        reason: "missing item selector",
                    })?,
                    scale: part.scale,
                    compensation: part.compensation,
                }),
                None => None,
            };
            nodes.push(RigNode {
                id: node.id.clone(),
                parent: node.parent,
                pivot: node.pivot,
                rotation: node.rotation,
                display,
            });
        }
        Self::new(RuntimeRig { nodes })
    }

    /// Prepare a graph from the pack registry. Reject forward references,
    /// duplicate IDs, invalid rest transforms and inconsistent bake scales.
    pub fn new(manifest: RuntimeRig) -> Result<Self, RigError> {
        let mut ids = BTreeSet::new();
        let mut nodes = Vec::with_capacity(manifest.nodes.len());
        let mut displays = 0;
        for (index, node) in manifest.nodes.into_iter().enumerate() {
            let invalid = |reason| RigError::Manifest {
                node: index,
                id: node.id.clone(),
                reason,
            };
            if node.parent.is_some_and(|p| p >= index) {
                return Err(invalid("expected a preceding parent"));
            }
            let uuid = node.id.strip_prefix("bone:").map(str::to_owned);
            if node.id.is_empty()
                || uuid.as_ref().is_some_and(|s| s.trim().is_empty())
                || !ids.insert(node.id.clone())
            {
                return Err(invalid("empty or duplicate ID"));
            }
            let rest = Affine::trs(node.pivot.map(|p| p / 16.), node.rotation, [1.; 3]);
            if !rest.is_finite() {
                return Err(invalid("invalid rest transform"));
            }
            let display = if let Some(part) = node.display {
                if !(part.scale > 0.
                    && part.scale <= 1.
                    && (part.scale * part.compensation - 1.).abs() <= f64::EPSILON)
                {
                    return Err(invalid("invalid display compensation"));
                }
                displays += 1;
                Some((Arc::new(part.item_model), part.compensation))
            } else {
                None
            };
            nodes.push(Node {
                parent: node.parent,
                uuid,
                rest,
                display,
            });
        }
        Ok(Self { nodes, displays })
    }

    fn validate_motion(&self, motion: Motion<'_>) -> Result<(), RigError> {
        match motion {
            Motion::Animated(_, jumps) if jumps.len() != self.nodes.len() => {
                Err(RigError::Invalid("jump mask length does not match rig"))
            }
            Motion::Local(locals) | Motion::Animated(locals, _)
                if locals.len() != self.nodes.len() =>
            {
                Err(RigError::Invalid("local pose length does not match rig"))
            }
            Motion::Clip(_, time) if !time.is_finite() => {
                Err(RigError::Invalid("non-finite sample time"))
            }
            _ => Ok(()),
        }
    }

    /// Compose an actor's pose once. No client metadata is generated here.
    pub fn pose(&self, actor: Affine, motion: Motion<'_>) -> Result<Pose<'_>, RigError> {
        if !actor.is_finite() {
            return Err(RigError::Invalid("invalid actor transform"));
        }
        self.validate_motion(motion)?;
        let root = Affine {
            translation: [0.; 3],
            ..actor
        };
        let mut bones: Vec<Affine> = Vec::with_capacity(self.nodes.len());
        let mut matched = 0;
        for (index, node) in self.nodes.iter().enumerate() {
            let offset = match motion {
                Motion::Rest => None,
                Motion::Local(locals) | Motion::Animated(locals, _) => Some(locals[index]),
                Motion::Clip(sampler, time) => {
                    if let Some(uuid) = &node.uuid
                        && sampler.clip().animators.contains_key(uuid)
                    {
                        matched += 1;
                        Some(sampler.sample(uuid, time)?)
                    } else {
                        None
                    }
                }
            };
            let mut local = node.rest;
            if let Some(offset) = offset {
                for (p, delta) in local.translation.iter_mut().zip(offset.position) {
                    *p += delta / 16.;
                }
                local = local.compose(Affine::trs([0.; 3], offset.rotation, offset.scale));
            }
            let bone = node.parent.map_or(root, |p| bones[p]).compose(local);
            if !bone.is_finite() || !world(bone, actor.translation).is_finite() {
                return Err(RigError::Node {
                    node: index,
                    reason: "world transform overflow",
                });
            }
            bones.push(bone);
        }
        if let Motion::Clip(sampler, _) = motion
            && matched != sampler.clip().animators.len()
        {
            return Err(RigError::Invalid(
                "animation targets a bone outside the rig",
            ));
        }
        Ok(Pose {
            rig: self,
            anchor: actor.translation,
            bones,
        })
    }
}

fn world(mut bone: Affine, anchor: [f64; 3]) -> Affine {
    for (p, a) in bone.translation.iter_mut().zip(anchor) {
        *p += a;
    }
    bone
}

/// One evaluated hierarchy, before display-only scale compensation.
#[derive(Debug)]
pub struct Pose<'a> {
    rig: &'a Rig,
    anchor: [f64; 3],
    bones: Vec<Affine>,
}

impl Pose<'_> {
    /// Exact world transforms in manifest order for hitboxes and attachments.
    pub fn worlds(&self) -> impl ExactSizeIterator<Item = Affine> + '_ {
        self.bones.iter().map(|&bone| world(bone, self.anchor))
    }
}
