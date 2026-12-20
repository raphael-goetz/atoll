//! Keep the mob construction API without a registry, locks or tick callbacks.

use super::{Controls, Goal, GoalReach};
use crate::entity::mob::Mob;
use std::any::TypeId;

#[derive(Default)]
pub struct GoalSelector;

impl GoalSelector {
    pub(crate) const fn for_host(_enabled: bool) -> Self {
        Self
    }

    pub fn add_goal<G: Goal + 'static>(&self, _priority: u8, _goal: Box<G>) {}

    pub fn remove_goal<G: Goal + 'static>(&self, _mob: &dyn Mob) {}

    pub fn remove_goal_by_type_id(&self, _type_id: TypeId, _mob: &dyn Mob) {}

    pub fn clear(&self, _mob: &dyn Mob) {}

    pub(in crate::entity) fn tick_reach(
        _selector: &Self,
        _mob: &dyn Mob,
        _reach: &mut GoalReach,
    ) -> Option<()> {
        Some(())
    }

    pub const fn is_running<G: Goal + 'static>(&self) -> bool {
        false
    }

    #[must_use]
    pub const fn is_empty(&self) -> bool {
        true
    }

    pub fn disable_control(&self, _control: Controls) {}

    pub fn enable_control(&self, _control: Controls) {}

    pub fn set_control_enabled(&self, _control: Controls, _enabled: bool) {}
}
