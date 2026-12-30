//! A game with its author's own code: `atoll game new`, `build`, `check` and
//! `push`. The author's cargo compiles it on the author's machine.

use std::{
    ffi::OsString,
    fs, io,
    path::{Path, PathBuf},
    process::{Command as Process, Stdio},
};

use atoll_ops::games::{COMPONENT_BYTES, GuestManifest, Scenario, Template, Trial, starter};
use atoll_store::{BlobId, Storage, Store};
use atoll_types::{ApiError, ErrorCode};
use clap::{Arg, ArgMatches, Command, arg, value_parser};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{invalid, remote};

/// The part of a project that Atoll reads.
const GAME: &str = "game.json";

macro_rules! ghost_sources {
    ($($file:literal),+ $(,)?) => {
        &[$((concat!("src/", $file), include_str!(concat!("../../../atoll-game-sdk/examples/ghost-house/", $file)))),+]
    };
}

/// Keep the same module tree in a project so the native rule tests run too.
const GHOST_SOURCES: &[(&str, &str)] = ghost_sources![
    "abilities.rs",
    "abilities/cast.rs",
    "abilities/tests.rs",
    "assets.rs",
    "body.rs",
    "camp.rs",
    "combat.rs",
    "gear.rs",
    "haunting.rs",
    "haunting/fixtures.rs",
    "haunting/tests.rs",
    "house.rs",
    "house/tests.rs",
    "manor.rs",
    "objectives.rs",
    "pursuit.rs",
    "route.rs",
    "rules.rs",
    "screen.rs",
    "tests.rs",
    "tests/arrival.rs",
    "tests/balance.rs",
    "tests/body.rs",
    "tests/wishes.rs",
    "tuning.rs",
];

/// Sources that every project gets. The SDK is `MIT OR Apache-2.0`.
const SDK: [(&str, &str); 12] = [
    (
        "sdk/src/play.rs",
        include_str!("../../../atoll-game-sdk/src/play.rs"),
    ),
    (
        "sdk/src/lib.rs",
        include_str!("../../../atoll-game-sdk/src/lib.rs"),
    ),
    (
        "sdk/src/cooldowns.rs",
        include_str!("../../../atoll-game-sdk/src/cooldowns.rs"),
    ),
    (
        "sdk/src/game.rs",
        include_str!("../../../atoll-game-sdk/src/game.rs"),
    ),
    (
        "sdk/src/kits.rs",
        include_str!("../../../atoll-game-sdk/src/kits.rs"),
    ),
    (
        "sdk/src/objectives.rs",
        include_str!("../../../atoll-game-sdk/src/objectives.rs"),
    ),
    (
        "sdk/src/progress.rs",
        include_str!("../../../atoll-game-sdk/src/progress.rs"),
    ),
    (
        "sdk/src/rng.rs",
        include_str!("../../../atoll-game-sdk/src/rng.rs"),
    ),
    (
        "sdk/src/teams.rs",
        include_str!("../../../atoll-game-sdk/src/teams.rs"),
    ),
    (
        "sdk/src/zones.rs",
        include_str!("../../../atoll-game-sdk/src/zones.rs"),
    ),
    (
        "sdk/wit/game.wit",
        include_str!("../../../atoll-game-sdk/wit/game.wit"),
    ),
    (
        "sdk/wit/service/service.wit",
        include_str!("../../../atoll-game-sdk/wit/service/service.wit"),
    ),
];

/// The workspace's requirement, as a test checks.
const BINDGEN: &str = r#"wit-bindgen = { version = "0.64.1", default-features = false, features = ["macros", "realloc"] }"#;

const MANIFEST: &str = r#"[package]
name = "{name}"
version = "0.1.0"
edition = "2024"
license = "MIT OR Apache-2.0"
publish = false

[lib]
name = "game"
crate-type = ["cdylib"]

[dependencies]
atoll-game-sdk = { path = "sdk" }

[workspace]
"#;

const TOOLCHAIN: &str = r#"[toolchain]
channel = "stable"
targets = ["wasm32-wasip2"]
"#;

const SUITE: &str = r#"//! Bots play the suite in `game.json`: the objective, the failure path, and a
//! replay of both. A broken objective or a timer that outlives its round fails.

use std::process::Command;

#[test]
fn bots_play_the_suite() {
    let atoll = std::env::var_os("ATOLL").unwrap_or_else(|| "atoll".into());
    for step in ["build", "check"] {
        let status = Command::new(&atoll)
            .args(["game", step, env!("CARGO_MANIFEST_DIR")])
            .status()
            .expect("install atoll, or name its executable in ATOLL");
        assert!(status.success(), "atoll game {step} failed");
    }
}
"#;

const README: &str = r"# {name}

A game for Atoll, made from the template `{template}`.

- `src/lib.rs` is the game. `sdk/` holds the bindings and the game SDK.
- `game.json` holds the capabilities, the settings of a local test, and the
  suite: what the bots do, how the round must end, and the failure path.

```sh
atoll game build .             # compile, and print the digest
atoll game check .             # let bots play the suite on this machine
cargo test                     # both
atoll game push . --key <key>  # make it the development build of a game
```

The key belongs to a game on your network, made from the same template in
Studio or with `game.scaffold`. On the network the settings come from that
game, not from this file.

## License

The starter code in `src/`, the SDK and its WIT bindings are available under
[MIT](sdk/LICENSE-MIT) or [Apache-2.0](sdk/LICENSE-APACHE), at your choice.
Copyright (c) 2026 Atoll contributors.
";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Project {
    /// Template whose map the local test uses.
    template: Template,
    /// Host capabilities the component calls.
    capabilities: std::collections::BTreeSet<String>,
    /// Credential names the game requests. The local suite grants none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    secrets: Vec<String>,
    /// Settings of the local test.
    settings: std::collections::BTreeMap<String, String>,
    /// Bots, their steps and the expected end.
    scenario: Scenario,
}

pub(crate) fn command() -> Command {
    let dir = || {
        arg!([dir] "Project directory")
            .default_value(".")
            .value_parser(value_parser!(PathBuf))
    };
    Command::new("game")
        .about("Make games: from a template, or with your own code")
        .subcommand_required(true)
        .subcommand(
            Command::new("new")
                .about("Write a Rust project for a game to a new directory")
                .arg(arg!(<dir> "Directory to create").value_parser(value_parser!(PathBuf)))
                .arg(
                    Arg::new("template")
                        .long("template")
                        .value_name("NAME")
                        .required(true)
                        .value_parser(Template::ALL.map(Template::name)),
                ),
        )
        .subcommand(
            Command::new("build")
                .about("Compile a game project with your own cargo and print its digest")
                .arg(dir())
                .args_conflicts_with_subcommands(true),
        )
        .subcommand(
            Command::new("check")
                .about("Let bots play the suite of a built project on this machine")
                .arg(dir()),
        )
        .subcommand(remote::options(
            Command::new("push")
                .about("Upload a built project as the development build of a game")
                .arg(dir())
                .arg(arg!(--key <KEY> "Key of the game on the network").required(true)),
            &remote::OPTIONS,
        ))
}

/// Run one of the project commands. `None` if another one was chosen.
pub(crate) async fn run(matches: &ArgMatches) -> Option<Result<Value, ApiError>> {
    let (name, args) = matches.subcommand_matches("game")?.subcommand()?;
    // `game build push` is the operation of that name.
    if !matches!(name, "new" | "build" | "check" | "push") || args.subcommand_name().is_some() {
        return None;
    }
    let dir = args.get_one::<PathBuf>("dir")?.clone();
    if name == "push" {
        return Some(push(matches, args, &dir).await);
    }
    let template = args.try_get_one::<String>("template").ok().flatten();
    let template = template.and_then(|name| Template::from_name(name));
    let check = name == "check";
    let done = tokio::task::spawn_blocking(move || match template {
        Some(template) => create(&dir, template),
        None if check => play(&dir),
        None => build(&dir),
    })
    .await
    .unwrap_or_else(|_| Err(ApiError::new(ErrorCode::Internal, "The command stopped")));
    Some(done)
}

fn unwritable(_: io::Error) -> ApiError {
    ApiError::new(ErrorCode::Unavailable, "Cannot write the project")
}

fn encode(value: &impl Serialize) -> Result<String, ApiError> {
    let mut text = serde_json::to_string_pretty(value)
        .map_err(|_| ApiError::new(ErrorCode::Internal, "Cannot encode the project"))?;
    text.push('\n');
    Ok(text)
}

fn scratch() -> Result<(tempfile::TempDir, Store), ApiError> {
    let dir = tempfile::tempdir().map_err(unwritable)?;
    let store = Store::open(dir.path())?;
    Ok((dir, store))
}

fn create(dir: &Path, template: Template) -> Result<Value, ApiError> {
    let name = dir
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| {
            name.starts_with(|c: char| c.is_ascii_lowercase())
                && name.len() <= 32
                && name
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
        })
        .ok_or_else(|| {
            invalid("Name the directory with lowercase letters, digits, - or _, and a letter first")
        })?;
    if dir.symlink_metadata().is_ok() {
        return Err(ApiError::new(
            ErrorCode::Conflict,
            "This directory exists. Name a new one",
        ));
    }
    let (_scratch, store) = scratch()?;
    let start = starter(&store, template)?;
    let project = Project {
        template,
        capabilities: start.guest.capabilities,
        secrets: start.guest.secrets,
        settings: start.guest.settings,
        scenario: start.scenario,
    };
    let source = match template {
        Template::Capture => include_str!("../../../atoll-game-sdk/examples/capture.rs"),
        Template::Ring => include_str!("../../../atoll-game-sdk/examples/ring.rs"),
        Template::Parkour => include_str!("../../../atoll-game-sdk/examples/parkour.rs"),
        Template::GhostHouse => {
            include_str!("../../../atoll-game-sdk/examples/ghost-house/main.rs")
        }
    };
    let modules = if template == Template::GhostHouse {
        GHOST_SOURCES
    } else {
        &[]
    };
    let sdk = format!(
        "[package]\nname = \"atoll-game-sdk\"\nversion = \"{}\"\nedition = \"2024\"\nlicense = \"MIT OR Apache-2.0\"\npublish = false\n\n[dependencies]\n{BINDGEN}\n",
        env!("CARGO_PKG_VERSION")
    );
    let fill = |text: &str| {
        text.replace("{name}", name)
            .replace("{template}", template.name())
    };
    // Write both notices before any of the sources that they cover.
    let written = [
        (
            "sdk/LICENSE-MIT",
            include_str!("../../../atoll-game-sdk/LICENSE-MIT").to_owned(),
        ),
        (
            "sdk/LICENSE-APACHE",
            include_str!("../../../atoll-game-sdk/LICENSE-APACHE").to_owned(),
        ),
        ("Cargo.toml", fill(MANIFEST)),
        ("rust-toolchain.toml", TOOLCHAIN.to_owned()),
        (".gitignore", "/target\n".to_owned()),
        ("README.md", fill(README)),
        (GAME, encode(&project)?),
        ("src/lib.rs", source.to_owned()),
        ("tests/suite.rs", SUITE.to_owned()),
        ("sdk/Cargo.toml", sdk),
    ]
    .into_iter()
    .chain(SDK.map(|(path, text)| (path, text.to_owned())))
    .chain(modules.iter().map(|&(path, text)| (path, text.to_owned())));
    let files = write_project(dir, written)?;
    Ok(json!({"template": template.name(), "files": files}))
}

fn write_project(
    dir: &Path,
    written: impl IntoIterator<Item = (&'static str, String)>,
) -> Result<Vec<&'static str>, ApiError> {
    let parent = dir
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).map_err(unwritable)?;
    let stage = tempfile::tempdir_in(parent).map_err(unwritable)?;
    let mut files = Vec::new();
    for (path, text) in written {
        let to = stage.path().join(path);
        if let Some(parent) = to.parent() {
            fs::create_dir_all(parent).map_err(unwritable)?;
        }
        fs::write(to, text).map_err(unwritable)?;
        files.push(path);
    }
    // On Linux and macOS tempfile uses a no-replace rename. If the
    // filesystem cannot publish the directory exclusively, fail closed.
    tempfile::TempPath::try_from_path(stage.path())
        .map_err(unwritable)?
        .persist_noclobber(dir)
        .map_err(|error| match error.error.kind() {
            io::ErrorKind::AlreadyExists | io::ErrorKind::DirectoryNotEmpty => {
                ApiError::new(ErrorCode::Conflict, "This directory exists. Name a new one")
            }
            _ => unwritable(error.error),
        })?;
    let _ = stage.keep();
    Ok(files)
}

fn component(dir: &Path) -> PathBuf {
    dir.join("target/wasm32-wasip2/release/game.wasm")
}

fn read_project(dir: &Path) -> Result<Project, ApiError> {
    let bytes = fs::read(dir.join(GAME))
        .map_err(|_| invalid("There is no game.json here. Start with atoll game new"))?;
    serde_json::from_slice(&bytes).map_err(|error| invalid(&format!("game.json: {error}")))
}

fn read_component(dir: &Path) -> Result<Vec<u8>, ApiError> {
    let path = component(dir);
    let found = fs::symlink_metadata(&path).map_err(|_| invalid("Run atoll game build first"))?;
    // A push uploads this file. A link could name any other file of its author.
    if !found.is_file() {
        return Err(invalid(
            "The component is a link. Run atoll game build again",
        ));
    }
    if found.len() > COMPONENT_BYTES as u64 {
        return Err(invalid("The component is larger than 8 MiB"));
    }
    fs::read(path).map_err(|_| invalid("Cannot read the component"))
}

fn reports_game(output: impl io::BufRead, dir: &Path) -> io::Result<bool> {
    let manifest = dir.join("Cargo.toml");
    let expected = component(dir);
    let mut found = false;
    for line in output.split(b'\n') {
        let line = line?;
        let Ok(msg) = serde_json::from_slice::<Value>(&line) else {
            continue;
        };
        found |= msg["reason"] == "compiler-artifact"
            && msg["manifest_path"].as_str().map(Path::new) == Some(manifest.as_path())
            && msg["filenames"].as_array().is_some_and(|files| {
                files
                    .iter()
                    .filter_map(Value::as_str)
                    .any(|s| Path::new(s) == expected)
            });
    }
    Ok(found)
}

/// Compile with the author's Cargo. Keep diagnostics on stderr and read
/// artifact messages to distinguish this build from an old game.wasm.
fn build(dir: &Path) -> Result<Value, ApiError> {
    read_project(dir)?;
    let dir = fs::canonicalize(dir).map_err(|_| invalid("Cannot open the project"))?;
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| OsString::from("cargo"));
    let mut child = Process::new(cargo)
        .args(["build", "--release", "--lib", "--target", "wasm32-wasip2"])
        .arg("--target-dir")
        .arg(dir.join("target"))
        .current_dir(&dir)
        .arg("--message-format=json-render-diagnostics")
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|_| {
            ApiError::new(ErrorCode::Unavailable, "Cannot run cargo")
                .with_guidance("Install Rust from rustup.rs, with the target wasm32-wasip2.")
        })?;
    let report = child
        .stdout
        .take()
        .map(|s| reports_game(io::BufReader::new(s), &dir))
        .transpose();
    let status = child
        .wait()
        .map_err(|_| ApiError::new(ErrorCode::Unavailable, "Cannot wait for cargo"))?;
    if !status.success() {
        return Err(invalid("The game does not compile"));
    }
    if report
        .map_err(|_| ApiError::new(ErrorCode::Unavailable, "Cannot read the Cargo build report"))?
        != Some(true)
    {
        return Err(invalid("Cargo did not report game.wasm for this project"));
    }
    let bytes = read_component(&dir)?;
    Ok(json!({
        "component": component(Path::new(".")),
        "digest": BlobId::digest(&bytes),
        "size": bytes.len(),
    }))
}

/// Play the suite in the same process, world and limits as `game.test`.
fn play(dir: &Path) -> Result<Value, ApiError> {
    let project = read_project(dir)?;
    let bytes = read_component(dir)?;
    project
        .scenario
        .check(&project.settings)
        .map_err(|issues| {
            let first = issues
                .first()
                .map(|issue| format!("{}: {}", issue.path, issue.message));
            invalid(&format!("game.json: {}", first.unwrap_or_default()))
        })?;
    let (_scratch, store) = scratch()?;
    let start = starter(&store, project.template)?;
    let trial = Trial {
        component: store
            .blobs()
            .put(&bytes)
            .map_err(atoll_store::Error::from)?,
        manifest: GuestManifest {
            game: start.guest.game,
            version: "local".into(),
            capabilities: project.capabilities,
            secrets: project.secrets,
            settings: project.settings,
        },
        world: start.world,
        items: None,
        dynamic_light: project
            .template
            .info()
            .values
            .dynamic_light
            .unwrap_or_default(),
        scenario: project.scenario,
        seed: start.seed,
    };
    let failed = |_| ApiError::new(ErrorCode::Unavailable, "Cannot run the test here");
    let exe = std::env::current_exe().map_err(failed)?;
    let finding = super::test(&exe, &store, trial, |_| true).map_err(|error| {
        tracing::warn!(%error, "cannot run a game test");
        ApiError::new(ErrorCode::Unavailable, "Cannot run the test here")
    })?;
    let passed = finding.startup.passed && finding.playability.passed;
    let shown = serde_json::to_value(&finding)
        .map_err(|_| ApiError::new(ErrorCode::Internal, "Cannot encode the result"))?;
    if passed {
        return Ok(shown);
    }
    let why = if finding.startup.passed {
        &finding.playability.detail
    } else {
        &finding.startup.detail
    };
    let mut error = ApiError::new(ErrorCode::Conflict, format!("The suite failed: {why}"));
    error.details = shown;
    Err(error)
}

async fn push(matches: &ArgMatches, args: &ArgMatches, dir: &Path) -> Result<Value, ApiError> {
    let project = read_project(dir)?;
    let bytes = read_component(dir)?;
    let key = args
        .get_one::<String>("key")
        .ok_or_else(|| invalid("Add --key"))?;
    let remote = remote::Remote::from_args(matches)?
        .ok_or_else(|| invalid("Supply --server or run atoll auth login; a push goes to a host"))?;
    remote
        .push_game(
            &component(dir),
            push_input(key, BlobId::digest(&bytes), &project),
        )
        .await
}

fn push_input(key: &str, digest: BlobId, project: &Project) -> Value {
    let mut input = json!({
        "key": key,
        "digest": digest,
        "capabilities": project.capabilities,
        "scenario": project.scenario,
    });
    if !project.secrets.is_empty() {
        input["secrets"] = json!(project.secrets);
    }
    input
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_project_artifact_counts_even_on_a_cached_build() {
        let dir = Path::new("hill");
        let artifact = |root: &Path, file: &Path| {
            json!({
                "reason": "compiler-artifact",
                "manifest_path": root.join("Cargo.toml"),
                "filenames": [file], "fresh": true,
            })
        };
        let other = Path::new("other");
        let mut lines = format!(
            "{}\n{}\n",
            artifact(other, &component(dir)),
            artifact(dir, &component(other))
        );
        assert!(!reports_game(lines.as_bytes(), dir).unwrap());
        lines.push_str(&artifact(dir, &component(dir)).to_string());
        assert!(reports_game(lines.as_bytes(), dir).unwrap());
    }

    #[test]
    fn project_failure_and_competing_publish_are_safe() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("hill");
        let bad = [("a", "first".into()), ("a/b", "second".into())];
        assert!(write_project(&dir, bad).is_err());
        assert!(!dir.exists());
        fs::create_dir(&dir).unwrap();
        let empty = write_project(&dir, [("a", "loser".into())]);
        assert_eq!(empty.unwrap_err().code, ErrorCode::Conflict);
        assert!(fs::read_dir(&dir).unwrap().next().is_none());
        fs::remove_dir(&dir).unwrap();
        write_project(&dir, [("a", "winner".into())]).unwrap();
        let loser = write_project(&dir, [("a", "loser".into())]);
        assert_eq!(loser.unwrap_err().code, ErrorCode::Conflict);
        assert_eq!(fs::read(dir.join("a")).unwrap(), b"winner");
    }

    #[test]
    fn a_project_has_the_template_the_sdk_and_a_suite() {
        let root = tempfile::tempdir().unwrap();
        let workspace = include_str!("../../../../Cargo.toml");
        assert!(workspace.contains(BINDGEN));
        for template in Template::ALL {
            let dir = root.path().join(template.name());
            let created = create(&dir, template).unwrap();
            let files = created["files"].as_array().unwrap();
            let readme = fs::read_to_string(dir.join("README.md")).unwrap();
            assert!(readme.contains("starter code"));
            for name in ["LICENSE-MIT", "LICENSE-APACHE"] {
                let path = format!("sdk/{name}");
                assert!(files.contains(&json!(path)));
                assert!(readme.contains(&format!("({path})")));
                let original = Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../atoll-game-sdk")
                    .join(name);
                assert_eq!(
                    fs::read(dir.join(path)).unwrap(),
                    fs::read(original).unwrap()
                );
            }
            let project = read_project(&dir).unwrap();
            assert!(project.scenario.check(&project.settings).is_ok());
            assert!(json!(project).get("secrets").is_none());
            assert!(
                push_input("game", BlobId::digest(b"game"), &project)
                    .get("secrets")
                    .is_none()
            );
            for (path, text) in SDK {
                assert_eq!(fs::read_to_string(dir.join(path)).unwrap(), text);
            }
            if template == Template::GhostHouse {
                for &(path, text) in GHOST_SOURCES {
                    assert_eq!(fs::read_to_string(dir.join(path)).unwrap(), text);
                }
            }
            let manifest: toml::Table =
                toml::from_str(&fs::read_to_string(dir.join("Cargo.toml")).unwrap()).unwrap();
            assert_eq!(manifest["package"]["name"].as_str(), Some(template.name()));
            assert_eq!(
                manifest["package"]["license"].as_str(),
                Some("MIT OR Apache-2.0")
            );
            #[cfg(unix)]
            {
                let built = component(&dir);
                fs::create_dir_all(built.parent().unwrap()).unwrap();
                std::os::unix::fs::symlink(dir.join("README.md"), &built).unwrap();
                let error = read_component(&dir).unwrap_err();
                assert!(error.message.contains("link"), "{error}");
                fs::remove_file(&built).unwrap();
                fs::write(&built, "component").unwrap();
                assert_eq!(read_component(&dir).unwrap(), b"component");
            }
            // An existing project is never overwritten.
            assert_eq!(
                create(&dir, template).unwrap_err().code,
                ErrorCode::Conflict
            );
        }
        assert!(create(&root.path().join("Bad Name"), Template::Ring).is_err());
        let sources =
            fs::read_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../atoll-game-sdk/src"))
                .unwrap()
                .count();
        assert_eq!(
            sources + 2,
            SDK.len(),
            "a source of the SDK is missing here"
        );
    }
}
