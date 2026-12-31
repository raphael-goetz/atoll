//! The quest block comes ready to install. Its component, its lock and its
//! Rust source belong together. After a change, build the component and run
//! this test with `ATOLL_QUESTS_COMPONENT` set to it, as the README of the
//! block says.

#![cfg(test)]
#![cfg(unix)]

use std::{
    fs,
    path::{Path, PathBuf},
};

/// What the component was built from, as one digest beside it.
const BUILT: &str = "components/quests.sources";

fn block() -> PathBuf {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    root.join("parts/quests").canonicalize().unwrap()
}

/// Everything that ends up in the component. The tests of the service do not.
fn sources(block: &Path) -> String {
    let rust = block.join("rust");
    let mut files = vec![rust.join("Cargo.toml"), rust.join("Cargo.lock")];
    let code = fs::read_dir(rust.join("src")).unwrap();
    files.extend(code.map(|file| file.unwrap().path()));
    files.retain(|file| !file.ends_with("tests.rs"));
    files.sort();
    let mut digest = blake3::Hasher::new();
    for file in files {
        let bytes = fs::read(&file).unwrap();
        let name = file.strip_prefix(block).unwrap().to_str().unwrap();
        digest.update(blake3::hash(name.as_bytes()).as_bytes());
        digest.update(blake3::hash(&bytes).as_bytes());
    }
    format!("{}\n", digest.finalize())
}

/// Take a component that was just built, note its sources and write the lock.
fn refresh(block: &Path, component: &Path) {
    let bytes = fs::read(component).unwrap();
    fs::create_dir_all(block.join("components")).unwrap();
    fs::write(block.join("components/quests.wasm"), bytes).unwrap();
    fs::write(block.join(BUILT), sources(block)).unwrap();
    let lock = block.join("part.lock");
    let _ = fs::remove_file(&lock);
    let checked = atoll_part::check(block).unwrap();
    let text = serde_json::to_string_pretty(&checked.lock).unwrap();
    fs::write(lock, text + "\n").unwrap();
}

#[test]
fn the_component_the_lock_and_the_source_belong_together() {
    let block = block();
    if let Some(component) = std::env::var_os("ATOLL_QUESTS_COMPONENT") {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        refresh(&block, &root.join(component));
    }
    assert_eq!(
        fs::read_to_string(block.join(BUILT)).unwrap(),
        sources(&block),
        "The Rust source changed. Build the component again, see the README of the block"
    );
    let checked = atoll_part::check(&block).unwrap();
    let lock = fs::read(block.join("part.lock")).unwrap();
    let lock: atoll_part::Lock = serde_json::from_slice(&lock).unwrap();
    assert_eq!(lock, checked.lock);

    let component = fs::read(block.join("components/quests.wasm")).unwrap();
    for name in ["HOME", "CARGO_HOME", "CARGO_MANIFEST_DIR"] {
        let Some(path) = std::env::var_os(name) else {
            continue;
        };
        let path = path.as_encoded_bytes();
        assert!(
            path.len() < 2 || !component.windows(path.len()).any(|bytes| bytes == path),
            "Remap the build directory before sharing the component"
        );
    }
}
