use std::collections::BTreeMap;

use super::{ActorId, DisplayChange, InterpolationWindow, ItemDisplay, TickPlan, ViewerId};

/// Storage policy is explicit at the engine boundary.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum DisplayOwner {
    /// Never save to the world. Rebuild from the authoritative actor.
    Transient(ActorId),
    /// Host-owned persistent object. Save its complete stack across reloads.
    Persistent(u64),
}

/// Stable child identity within one owner incarnation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct DisplayId {
    /// Storage and lifecycle owner.
    pub owner: DisplayOwner,
    /// Node index scoped to this owner.
    pub node: usize,
}

/// Input observed by an adapter. Gameplay still has to authorize the action.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Interaction {
    /// Secondary interaction.
    Use,
    /// Primary interaction.
    Attack,
}

/// Ordered callbacks for one display pairing. Removal ends only this pairing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DisplayEvent {
    /// Full initial state established.
    Paired(ViewerId, DisplayId),
    /// Untrusted request targeting a paired child.
    Interaction(ViewerId, DisplayId, Interaction),
    /// This child is no longer visible to this connection.
    Removed(ViewerId, DisplayId),
}

/// Engine-side implementation point. Never broadcast a viewer-specific change.
/// Pair and remove idempotently so a failed batch can be replayed in order.
pub trait DisplayAdapter {
    /// Transport, readiness or engine failure.
    type Error;

    /// Pair and send the entire current pose without interpolation.
    fn spawn(
        &mut self,
        viewer: ViewerId,
        owner: DisplayOwner,
        display: &ItemDisplay,
    ) -> Result<(), Self::Error>;

    /// Apply a new target and force its interpolation start on this connection.
    fn update(
        &mut self,
        viewer: ViewerId,
        owner: DisplayOwner,
        display: &ItemDisplay,
        interpolation: InterpolationWindow,
    ) -> Result<(), Self::Error>;

    /// Unpair and release any transient child with no remaining viewers.
    fn remove(&mut self, viewer: ViewerId, id: DisplayId) -> Result<(), Self::Error>;

    /// Deliver callbacks once, in observation order, including engine-side removals.
    fn drain_events(&mut self) -> Vec<DisplayEvent>;
}

impl TickPlan {
    /// Dispatch to the host. Keep a failed plan and retry it before later
    /// plans. In particular, departed viewers are absent from later clears.
    /// The host must recheck session eligibility before sending visual data.
    pub fn apply<A: DisplayAdapter>(&self, adapter: &mut A) -> Result<(), A::Error> {
        let owner = DisplayOwner::Transient(self.actor);
        for batch in &self.batches {
            for &viewer in &batch.viewers {
                for change in &batch.changes {
                    match change {
                        DisplayChange::Spawn(display) => adapter.spawn(viewer, owner, display)?,
                        DisplayChange::Update {
                            display,
                            interpolation,
                        } => {
                            adapter.update(viewer, owner, display, *interpolation)?;
                        }
                        DisplayChange::Remove(node) => {
                            adapter.remove(viewer, DisplayId { owner, node: *node })?
                        }
                    }
                }
            }
        }
        Ok(())
    }
}

/// A missing or already removed child cannot receive updates or interactions.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("display is not paired with this viewer")]
pub struct NotPaired;

/// In-memory client targets and callback queue for deterministic integration tests.
#[derive(Debug, Default)]
pub struct MemoryAdapter {
    paired: BTreeMap<(ViewerId, DisplayId), (ItemDisplay, InterpolationWindow)>,
    events: Vec<DisplayEvent>,
}

impl MemoryAdapter {
    /// Inspect a session's most recent target and interpolation settings.
    pub fn get(
        &self,
        viewer: ViewerId,
        id: DisplayId,
    ) -> Option<&(ItemDisplay, InterpolationWindow)> {
        self.paired.get(&(viewer, id))
    }

    /// Simulate an interaction from an existing session pairing.
    pub fn interact(
        &mut self,
        viewer: ViewerId,
        id: DisplayId,
        action: Interaction,
    ) -> Result<(), NotPaired> {
        if self.get(viewer, id).is_none() {
            return Err(NotPaired);
        }
        self.events
            .push(DisplayEvent::Interaction(viewer, id, action));
        Ok(())
    }
}

impl DisplayAdapter for MemoryAdapter {
    type Error = NotPaired;

    fn spawn(
        &mut self,
        viewer: ViewerId,
        owner: DisplayOwner,
        display: &ItemDisplay,
    ) -> Result<(), NotPaired> {
        let id = DisplayId {
            owner,
            node: display.node,
        };
        if self
            .paired
            .insert(
                (viewer, id),
                (display.clone(), InterpolationWindow::default()),
            )
            .is_none()
        {
            self.events.push(DisplayEvent::Paired(viewer, id));
        }
        Ok(())
    }

    fn update(
        &mut self,
        viewer: ViewerId,
        owner: DisplayOwner,
        display: &ItemDisplay,
        interpolation: InterpolationWindow,
    ) -> Result<(), NotPaired> {
        let id = DisplayId {
            owner,
            node: display.node,
        };
        *self.paired.get_mut(&(viewer, id)).ok_or(NotPaired)? = (display.clone(), interpolation);
        Ok(())
    }

    fn remove(&mut self, viewer: ViewerId, id: DisplayId) -> Result<(), NotPaired> {
        if self.paired.remove(&(viewer, id)).is_some() {
            self.events.push(DisplayEvent::Removed(viewer, id));
        }
        Ok(())
    }

    fn drain_events(&mut self) -> Vec<DisplayEvent> {
        std::mem::take(&mut self.events)
    }
}
