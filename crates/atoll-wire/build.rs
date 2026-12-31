//! Fingerprint the pinned Bedrock number tables without linking the source
//! files into the proxy. The game server builds against the same inputs.
use sha2::{Digest, Sha256};
use std::{env, fs, io, path::PathBuf};
fn fingerprint(names: &[&str]) -> io::Result<[u8; 32]> {
    let mut hash = Sha256::new();
    for name in names {
        let path = format!("../../vendor/pumpkin/assets/bedrock/{name}");
        println!("cargo:rerun-if-changed={path}");
        let bytes = fs::read(path)?;
        hash.update((bytes.len() as u64).to_be_bytes());
        hash.update(bytes);
    }
    Ok(hash.finalize().into())
}
fn main() -> io::Result<()> {
    let out =
        PathBuf::from(env::var_os("OUT_DIR").ok_or_else(|| io::Error::other("missing OUT_DIR"))?);
    fs::write(
        out.join("blocks.sha256"),
        fingerprint(&["block_states.nbt", "blocks.nbt", "data_driven_blocks.nbt"])?,
    )?;
    fs::write(
        out.join("items.sha256"),
        fingerprint(&[
            "runtime_item_states.json",
            "item_components.nbt",
            "item_data_overrides.json",
        ])?,
    )
}
