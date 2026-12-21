//! The world's custom block sidecar, saved inside the world tree so each
//! checkpoint and the final save publish it with the terrain it describes.

use std::{collections::HashMap, fs, io, path::Path};

use atoll_content::BlockChunk;
use serde::{Deserialize, Serialize};

use crate::EngineError;

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Sidecar {
    format: Format,
    /// Non-empty chunks ordered by X, then Z.
    chunks: Vec<Row>,
}

#[derive(Clone, Copy, Default, Serialize, Deserialize)]
enum Format {
    #[default]
    #[serde(rename = "atoll:block-world/v1")]
    V1,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Row {
    x: i32,
    z: i32,
    blocks: BlockChunk,
}

pub(super) fn load(path: &Path) -> Result<HashMap<(i32, i32), BlockChunk>, EngineError> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(HashMap::new()),
        Err(error) => return Err(error.into()),
    };
    // Corrupt or newer sidecars must never be replaced by an empty save.
    let sidecar: Sidecar = serde_json::from_slice(&bytes)
        .map_err(|_| EngineError::InvalidConfig("unreadable custom block sidecar"))?;
    let mut chunks = HashMap::new();
    for row in sidecar.chunks {
        if chunks.insert((row.x, row.z), row.blocks).is_some() {
            return Err(EngineError::InvalidConfig(
                "duplicate chunk in block sidecar",
            ));
        }
    }
    Ok(chunks)
}

pub(super) fn save(
    path: &Path,
    chunks: &HashMap<(i32, i32), BlockChunk>,
) -> Result<(), EngineError> {
    let mut rows: Vec<_> = chunks
        .iter()
        .filter(|(_, chunk)| chunk.iter().next().is_some())
        .map(|(&(x, z), blocks)| Row {
            x,
            z,
            blocks: blocks.clone(),
        })
        .collect();
    rows.sort_by_key(|row| (row.x, row.z));
    if rows.is_empty() && !path.try_exists()? {
        return Ok(());
    }
    let bytes = serde_json::to_vec(&Sidecar {
        format: Format::V1,
        chunks: rows,
    })
    .map_err(|_| EngineError::InvalidConfig("custom block sidecar not serializable"))?;
    let directory = path
        .parent()
        .ok_or(EngineError::InvalidConfig("sidecar without a directory"))?;
    let mut temp = tempfile::NamedTempFile::new_in(directory)?;
    io::Write::write_all(&mut temp, &bytes)?;
    temp.as_file().sync_all()?;
    temp.persist(path).map_err(|error| error.error)?;
    Ok(())
}
