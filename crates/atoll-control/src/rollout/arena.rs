//! A game launch changes one room. Other rooms and network queue settings can
//! change independently while replacement servers are being checked.

use super::*;
use crate::queues::{PendingSettings, RoomPolicy};

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) struct ArenaLaunch {
    pub(crate) room: Option<RoomPolicy>,
    pub(super) policy: Option<crate::Policy>,
}

pub(super) fn activate(
    s: &mut Snapshot,
    env: &Env<'_, impl ReadTransaction>,
    id: GroupId,
    effects: &mut Effects,
) -> Result<Option<Box<PendingSettings>>, ApiError> {
    let Some(launch) = s.desired.arena_launches.remove(&id) else {
        return Ok(None);
    };
    if let Some(policy) = launch.policy {
        group_mut(s, id)?.policy = policy;
    }
    effects
        .events
        .push(json!({"arena": id, "room": launch.room, "policy": launch.policy}));
    launch
        .room
        .map(|room| {
            PendingSettings::activate_room(env.tx, s.desired.network.id, room, env.now)
                .map(Box::new)
        })
        .transpose()
}
