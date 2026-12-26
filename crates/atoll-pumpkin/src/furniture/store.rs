//! The records of placed furniture, saved inside the world tree so that every
//! checkpoint has them together with the terrain. Unlike the block sidecar,
//! this file is written with every change: it is what a restart trusts.

use std::{collections::BTreeMap, fs, io, path::Path};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{Cell, FurnitureRecord};
use crate::EngineError;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Read {
    #[serde(rename = "format")]
    _format: Format,
    pieces: Vec<FurnitureRecord>,
    #[serde(default)]
    freed: Vec<Cell>,
}

#[derive(Serialize)]
struct Write<'a> {
    format: Format,
    /// Ordered by ID.
    pieces: Vec<&'a FurnitureRecord>,
    /// Cells of removed pieces that saved terrain may still block.
    freed: Vec<Cell>,
}

#[derive(Serialize, Deserialize)]
enum Format {
    #[serde(rename = "atoll:furniture-world/v1")]
    V1,
}

/// What the file holds.
#[derive(Default)]
pub(super) struct Saved {
    pub(super) pieces: BTreeMap<Uuid, FurnitureRecord>,
    pub(super) freed: Vec<Cell>,
}

pub(super) fn load(path: &Path) -> Result<Saved, EngineError> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Saved::default()),
        Err(error) => return Err(error.into()),
    };
    // A corrupt or newer file must never be replaced by an empty one.
    let read: Read = serde_json::from_slice(&bytes).map_err(|source| EngineError::Records {
        path: path.into(),
        source,
    })?;
    let mut pieces = BTreeMap::new();
    for piece in read.pieces {
        if pieces.insert(piece.id, piece).is_some() {
            return Err(EngineError::InvalidConfig("duplicate furniture record"));
        }
    }
    Ok(Saved {
        pieces,
        freed: read.freed,
    })
}

pub(super) fn save(
    path: &Path,
    pieces: &BTreeMap<Uuid, FurnitureRecord>,
    freed: Vec<Cell>,
) -> Result<(), EngineError> {
    if pieces.is_empty() && freed.is_empty() && !path.try_exists()? {
        return Ok(());
    }
    let bytes = serde_json::to_vec(&Write {
        format: Format::V1,
        pieces: pieces.values().collect(),
        freed,
    })
    .map_err(|_| EngineError::InvalidConfig("furniture records not serializable"))?;
    let directory = path
        .parent()
        .ok_or(EngineError::InvalidConfig("records without a directory"))?;
    let mut temp = tempfile::NamedTempFile::new_in(directory)?;
    io::Write::write_all(&mut temp, &bytes)?;
    temp.as_file().sync_all()?;
    temp.persist(path).map_err(|error| error.error)?;
    Ok(())
}
