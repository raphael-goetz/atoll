//! References of animated models and mobs. Bones and clips are inside the
//! model file, so only the pack compiler can check their names.

use atoll_content::{ContentId, Mob, Rig};
use serde::Deserialize;
use serde_json::Value;

use super::content;
use crate::{Dependency, Result, schema::field_error};

pub(super) fn rig_dependencies(id: ContentId, payload: &Value) -> Result<Vec<Dependency>> {
    let rig = Rig::deserialize(payload)
        .map_err(|_| field_error(id, "", "use the fields in the rig schema"))?;
    content::dependencies(id, rig.analyze())
}

pub(super) fn mob_dependencies(id: ContentId, payload: &Value) -> Result<Vec<Dependency>> {
    let mob = Mob::deserialize(payload)
        .map_err(|_| field_error(id, "", "use the fields in the mob schema"))?;
    content::dependencies(id, mob.analyze())
}
