//! The world's mob file, saved inside the world tree so that each checkpoint
//! and the final save publish it with the terrain. The engine never saves
//! these mobs itself, so this file is their only copy.

use std::{fs, io, path::Path};

use atoll_types::ContentId;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::EngineError;

/// File name inside the world directory.
pub(super) const FILE: &str = "atoll-mobs.json";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Sidecar {
    format: Format,
    mobs: Vec<Row>,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
enum Format {
    #[serde(rename = "atoll:mobs/v1")]
    V1,
}

/// One saved mob.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Row {
    pub(super) id: Uuid,
    pub(super) kind: ContentId,
    pub(super) position: [f64; 3],
    pub(super) yaw: f64,
    pub(super) home: [f64; 3],
    pub(super) health: f32,
    pub(super) natural: bool,
}

impl Row {
    fn valid(&self) -> bool {
        let finite = |point: &[f64; 3]| point.iter().all(|v| v.is_finite());
        finite(&self.position)
            && finite(&self.home)
            && self.yaw.is_finite()
            && self.health.is_finite()
            && self.health > 0.
    }
}

pub(super) fn load(path: &Path) -> Result<Vec<Row>, EngineError> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.into()),
    };
    // A damaged or newer file must never be replaced by an empty save.
    let sidecar: Sidecar = serde_json::from_slice(&bytes)
        .map_err(|_| EngineError::InvalidConfig("unreadable mob file"))?;
    let mut ids = std::collections::BTreeSet::new();
    if !sidecar
        .mobs
        .iter()
        .all(|row| row.valid() && ids.insert(row.id))
    {
        return Err(EngineError::InvalidConfig("invalid mob in the mob file"));
    }
    Ok(sidecar.mobs)
}

pub(super) fn save(path: &Path, mut mobs: Vec<Row>) -> Result<(), EngineError> {
    if mobs.is_empty() && !path.try_exists()? {
        return Ok(());
    }
    mobs.sort_by_key(|row| row.id);
    let bytes = serde_json::to_vec(&Sidecar {
        format: Format::V1,
        mobs,
    })
    .map_err(|_| EngineError::InvalidConfig("mobs not serializable"))?;
    let directory = path
        .parent()
        .ok_or(EngineError::InvalidConfig("mob file without a directory"))?;
    let mut temp = tempfile::NamedTempFile::new_in(directory)?;
    io::Write::write_all(&mut temp, &bytes)?;
    temp.as_file().sync_all()?;
    temp.persist(path).map_err(|error| error.error)?;
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn mobs_survive_a_round_trip_and_a_damaged_file_is_never_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE);
        assert!(load(&path).unwrap().is_empty());
        save(&path, Vec::new()).unwrap();
        assert!(!path.exists());
        let row = Row {
            id: Uuid::from_u128(7),
            kind: ContentId::generate(),
            position: [0.1, -63.5, 1e7],
            yaw: -12.25,
            home: [1., 2., 3.],
            health: 7.3,
            natural: true,
        };
        save(&path, vec![row.clone()]).unwrap();
        assert_eq!(load(&path).unwrap(), std::slice::from_ref(&row));
        save(&path, Vec::new()).unwrap();
        assert!(load(&path).unwrap().is_empty());

        save(&path, vec![row.clone(), row.clone()]).unwrap();
        assert!(load(&path).is_err());
        let dead = Row { health: 0., ..row };
        save(&path, vec![dead]).unwrap();
        assert!(load(&path).is_err());
        fs::write(&path, b"{}").unwrap();
        assert!(load(&path).is_err());
    }
}
