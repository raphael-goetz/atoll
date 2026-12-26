//! Fixture guests for tests in this and other crates (feature `testing`).
//!
//! The fixtures are the examples of `atoll-game-sdk`, built once per process
//! for `wasm32-wasip2` into `game-guests` under the caller's target temporary
//! directory. That is a separate Cargo target directory, so the nested build
//! never waits on the lock of the build that runs the tests.

use std::{
    path::{Path, PathBuf},
    process::Command,
    sync::{Mutex, PoisonError},
};

/// Paths of the built fixture components.
#[derive(Clone, Debug)]
pub struct Fixtures {
    /// A component built against the contract before the events export.
    pub legacy: PathBuf,
    /// A component using each interactive capability.
    pub play: PathBuf,
    /// First build of the fixture game.
    pub first: PathBuf,
    /// Replacement build with a different version marker.
    pub next: PathBuf,
    /// The SDK's standard-library example game (`examples/skirmish.rs`).
    pub skirmish: PathBuf,
    /// The capture reference minigame (`examples/capture.rs`).
    pub capture: PathBuf,
    /// The ring elimination minigame (`examples/ring.rs`).
    pub ring: PathBuf,
    /// The lobby parkour course (`examples/parkour.rs`).
    pub parkour: PathBuf,
}

static BUILT: Mutex<Option<Fixtures>> = Mutex::new(None);

/// Build the SDK's fixture guests below `target_tmpdir` (pass
/// `env!("CARGO_TARGET_TMPDIR")` from an integration test).
pub fn fixtures(target_tmpdir: &Path) -> Result<Fixtures, String> {
    let mut built = BUILT.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(fixtures) = built.as_ref() {
        return Ok(fixtures.clone());
    }
    let target = target_tmpdir.join("game-guests");
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("../atoll-game-sdk/Cargo.toml");
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let status = Command::new(cargo)
        .args([
            "build",
            "--locked",
            "--examples",
            "--target",
            "wasm32-wasip2",
        ])
        .arg("--manifest-path")
        .arg(&manifest)
        .arg("--target-dir")
        .arg(&target)
        .status()
        .map_err(|error| format!("could not run cargo: {error}"))?;
    if !status.success() {
        return Err(format!("building the fixture guests failed: {status}"));
    }
    let examples = target.join("wasm32-wasip2/debug/examples");
    let fixtures = Fixtures {
        legacy: examples.join("legacy.wasm"),
        play: examples.join("play.wasm"),
        first: examples.join("test_game.wasm"),
        next: examples.join("test_game_next.wasm"),
        skirmish: examples.join("skirmish.wasm"),
        capture: examples.join("capture.wasm"),
        ring: examples.join("ring.wasm"),
        parkour: examples.join("parkour.wasm"),
    };
    *built = Some(fixtures.clone());
    Ok(fixtures)
}
