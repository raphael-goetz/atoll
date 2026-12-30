//! A retired draft can still be live in production. Read immutable manifests
//! while staging and fence the decision with their environment heads.
use std::collections::{BTreeMap, BTreeSet};

use atoll_kraken::{
    Kraken,
    builtin::GAME,
    operations::{GetRelease, ListEnvironments, Query},
};
use atoll_store::{BlobId, ReadTransaction};
use atoll_types::{ApiError, ReleaseId};
use serde_json::json;

use super::active::digest;
use crate::Context;

fn heads(tx: &impl ReadTransaction, cms: &Kraken) -> Result<BTreeMap<String, ReleaseId>, ApiError> {
    let mut result = BTreeMap::new();
    let mut cursor = None;
    loop {
        let query: ListEnvironments = serde_json::from_value(json!({"limit":32,"cursor":cursor}))
            .map_err(atoll_store::Error::from)?;
        let page = query.query(tx, cms, None)?;
        for env in page.items {
            if let Some(release) = env.active {
                result.insert(env.name, release);
            }
        }
        cursor = page.next_cursor;
        if cursor.is_none() {
            return Ok(result);
        }
    }
}

pub(super) fn check(
    tx: &impl ReadTransaction,
    cms: &Kraken,
    expected: BlobId,
) -> Result<(), ApiError> {
    if digest(&heads(tx, cms)?)? != expected {
        return Err(ApiError::new(
            atoll_types::ErrorCode::Conflict,
            "The published content changed. Review the part again",
        ));
    }
    Ok(())
}

pub(super) fn released(
    ctx: &Context,
    tx: &impl ReadTransaction,
    cms: &Kraken,
    types: &[String],
    visible: bool,
) -> Result<(BlobId, Vec<String>), ApiError> {
    let heads = heads(tx, cms)?;
    let wanted = types.iter().collect::<BTreeSet<_>>();
    let mut affected = BTreeSet::new();
    for (name, id) in &heads {
        ctx.check_deadline()?;
        let query: GetRelease =
            serde_json::from_value(json!({"release_id":id})).map_err(atoll_store::Error::from)?;
        let manifest = query.query(tx, cms, None)?;
        for entry in manifest.content.values().filter(|row| !row.tombstone) {
            let family = if wanted.contains(&entry.schema) {
                &entry.schema
            } else if let Some(edge) = entry
                .dependencies
                .iter()
                .find(|e| wanted.contains(&e.schema))
            {
                &edge.schema
            } else {
                continue;
            };
            if !visible {
                return Ok((
                    digest(&heads)?,
                    vec![format!(
                        "Published content outside your view needs {family}"
                    )],
                ));
            }
            let kind = if entry.schema == GAME {
                "Game"
            } else {
                "Entry"
            };
            affected.insert(format!("{kind} {} in {name} needs {family}", entry.key));
            if affected.len() >= 32 {
                affected.insert("Check the remaining published references".into());
                return Ok((digest(&heads)?, affected.into_iter().collect()));
            }
        }
    }
    Ok((digest(&heads)?, affected.into_iter().collect()))
}
