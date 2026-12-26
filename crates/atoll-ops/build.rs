//! Ship the same template folders with every operation surface. Only the
//! manifests select what can enter a network's library.

use std::{
    env, fs, io,
    path::{Path, PathBuf},
};

fn collect(root: &Path, files: &mut Vec<PathBuf>) -> io::Result<()> {
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let path = entry.path();
        if kind.is_dir() {
            collect(&path, files)?;
        } else if kind.is_file()
            && matches!(
                path.extension().and_then(|s| s.to_str()),
                Some("json" | "png" | "ogg")
            )
        {
            files.push(path);
        }
    }
    Ok(())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let examples = Path::new("../atoll-game-sdk/examples");
    println!("cargo:rerun-if-changed={}", examples.display());
    let mut files = Vec::new();
    for entry in fs::read_dir(examples)? {
        let entry = entry?;
        let root = entry.path().join("look");
        if entry.file_type()?.is_dir() && root.join("entries.json").is_file() {
            collect(&root, &mut files)?;
        }
    }
    files.sort_by_key(|path| path.to_string_lossy().replace('\\', "/"));
    let mut list = String::from("&[\n");
    for path in files {
        let name = path
            .strip_prefix(examples)?
            .to_string_lossy()
            .replace('\\', "/");
        list.push_str(&format!(
            "({name:?}, include_bytes!(concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/../atoll-game-sdk/examples/\", {name:?})) as &[u8]),\n"
        ));
    }
    list.push_str("]\n");
    fs::write(
        PathBuf::from(env::var("OUT_DIR")?).join("game_assets.rs"),
        list,
    )?;
    Ok(())
}
