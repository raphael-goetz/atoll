//! Read the same component in the host budget test and the network trial.

use std::{fs, path::Path};

pub(super) fn bytes() -> anyhow::Result<Vec<u8>> {
    let guests = atoll_game_host::testing::fixtures(Path::new(env!("CARGO_TARGET_TMPDIR")))
        .map_err(anyhow::Error::msg)?;
    let library = guests.parkour.with_file_name("ghost_house.wasm");
    let path = if library.is_file() {
        library
    } else {
        guests.parkour.with_file_name("ghost-house.wasm")
    };
    Ok(fs::read(path)?)
}
