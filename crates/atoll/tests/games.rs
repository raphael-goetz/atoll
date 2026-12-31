//! The process that plays foreign components: a good game passes, and every
//! hostile or broken one ends at its limit with the right level.
#![cfg(test)]

#[path = "games/bedrock.rs"]
mod bedrock;
#[path = "support/ghost_guest.rs"]
mod ghost_guest;
#[path = "games/ghost_house.rs"]
mod ghost_house;

use std::{
    fs,
    io::{BufRead, BufReader},
    path::Path,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

use atoll_game_host::testing;
use atoll_store::Store;
use atoll_world::{Cuboid, MapMetadata, MapStore, Platform, PlayerLimits, Position, Spawn};
use serde_json::{Value, json};

fn world(dir: &Path) {
    let mut metadata = MapMetadata {
        players: PlayerLimits { min: 1, max: 8 },
        ..MapMetadata::default()
    };
    metadata.spawns.insert(
        "spawn".into(),
        Spawn {
            position: Position {
                dimension: "minecraft:overworld".into(),
                xyz: [0.5, 64.0, 0.5],
            },
            yaw: 0.0,
            pitch: 0.0,
            purpose: "start".into(),
            team: None,
        },
    );
    let platform = Platform {
        blocks: vec![Cuboid {
            min: [-24, 63, -24],
            max: [24, 63, 24],
            block: "minecraft:stone",
        }],
        metadata,
        spawn: [0, 64, 0],
    };
    let store = tempfile::tempdir().unwrap();
    let maps = MapStore::new(Store::open(store.path()).unwrap());
    let revision = maps.stage_platform(&platform).unwrap().id();
    maps.export(revision, &dir.join("world")).unwrap();
}

/// Run a job in its own process as the host does.
fn probe(component: &Path, job: &Value) -> Value {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("job.json"), job.to_string()).unwrap();
    fs::copy(component, dir.path().join("game.wasm")).unwrap();
    world(dir.path());
    let mut child = Command::new(env!("CARGO_BIN_EXE_atoll"))
        .arg("game-probe")
        .arg(dir.path())
        .env_clear()
        .env("TMPDIR", dir.path())
        .current_dir(dir.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let last = BufReader::new(child.stdout.take().unwrap())
        .lines()
        .map(|line| serde_json::from_str::<Value>(&line.unwrap()).unwrap())
        .find(|line| line["done"].is_object());
    child.kill().unwrap();
    child.wait().unwrap();
    last.expect("the process gave no answer")["done"].take()
}

fn capture(change: &[(&str, &str)]) -> Value {
    let mut settings = json!({
        "zone": "5 64 -2 9 70 2",
        "base.red": "0.5 64 0.5",
        "base.blue": "-8.5 64 0.5",
        "target": "3",
        "interval": "10",
        "time_limit": "300",
        "kit.red": "e1=minecraft:iron_sword*1@0",
        "kit.blue": "e1=minecraft:iron_sword*1@0",
        "text.team": "You are team {team}",
        "text.win": "{team} wins",
    });
    for (name, value) in change {
        settings[*name] = json!(value);
    }
    json!({"play": {
        "manifest": {
            "game": "capture", "version": "1",
            "capabilities": ["messages", "teleport", "scores", "kits", "stats", "results", "positions"],
            "settings": settings,
        },
        "scenario": {
            "players": 2,
            "steps": [
                {"act": {"do": "hear", "text": "team "}},
                {"told": "team red", "act": {"do": "walk", "to": {"setting": "zone"}}},
                {"act": {"do": "hear", "text": "red wins"}},
            ],
            "expect": {"end": "winner", "name": "red"},
        },
        "seed": 1,
    }})
}

/// The fixture game with one of its modes. It never ends its round.
fn fixture(mode: &str) -> Value {
    json!({"play": {
        "manifest": {
            "game": "fixture", "version": "1",
            "capabilities": ["messages", "timers", "scores"],
            "settings": {"mode": mode},
        },
        "scenario": {
            "players": 1,
            "steps": [{"act": {"do": "wait", "ticks": 5}}],
            "expect": {"end": "winner"},
        },
        "seed": 1,
    }})
}

fn guests() -> testing::Fixtures {
    testing::fixtures(Path::new(env!("CARGO_TARGET_TMPDIR"))).unwrap()
}

#[test]
fn a_game_that_can_be_won_passes_on_a_server_with_its_timeline() {
    let found = probe(&guests().capture, &capture(&[]));
    assert_eq!(found["startup"]["passed"], true, "{found}");
    assert_eq!(found["playability"]["passed"], true, "{found}");
    assert_eq!(found["limit"], Value::Null);
    let timeline = found["timeline"].as_array().unwrap();
    for part in ["objective", "failure", "server"] {
        assert!(
            timeline
                .iter()
                .any(|moment| moment["part"] == part && moment["kind"] == "transition"),
            "{part}: {found}"
        );
    }
    assert!(timeline.iter().any(|moment| moment["kind"] == "kit"));
}

#[test]
fn a_game_that_cannot_be_won_starts_and_is_not_playable() {
    // Nobody reaches the hill before the time limit. With one point the leader
    // would win then, whatever the target is.
    let far = capture(&[("zone", "900 64 900 902 70 902")]);
    let found = probe(&guests().capture, &far);
    assert_eq!(found["startup"]["passed"], true, "{found}");
    assert_eq!(found["playability"]["passed"], false, "{found}");
}

#[test]
fn hostile_components_end_at_a_named_limit() {
    let guests = guests();
    for (mode, limit) in [
        ("spin", Some("fuel budget")),
        ("bomb", Some("memory limit")),
        ("trap", None),
        ("sleep", None),
    ] {
        let begun = Instant::now();
        let found = probe(&guests.first, &fixture(mode));
        assert_eq!(found["startup"]["passed"], false, "{mode}: {found}");
        assert_eq!(found["playability"]["passed"], false, "{mode}: {found}");
        match limit {
            Some(limit) => assert!(
                found["limit"].as_str().unwrap().contains(limit),
                "{mode}: {found}"
            ),
            None => assert!(
                found["startup"]["detail"]
                    .as_str()
                    .unwrap()
                    .contains("trap"),
                "{mode}: {found}"
            ),
        }
        assert!(begun.elapsed() < Duration::from_secs(120), "{mode}");
    }
}

#[test]
fn a_round_that_never_ends_stops_at_the_tick_limit() {
    let found = probe(&guests().first, &fixture("normal"));
    assert_eq!(found["startup"]["passed"], true, "{found}");
    assert_eq!(found["playability"]["passed"], false);
    assert_eq!(found["limit"], "ticks: 250000");
}

#[test]
fn a_timer_that_outlives_its_round_fails_the_suite() {
    let found = probe(&guests().first, &fixture("leak"));
    assert_eq!(found["playability"]["passed"], false);
    let detail = found["playability"]["detail"].as_str().unwrap();
    assert!(detail.contains("timers still run"), "{found}");
}

#[test]
fn a_component_check_starts_one_match() {
    let guests = guests();
    let manifest = |capability: &str| {
        json!({"check": {"manifest": {
            "game": "fixture", "version": "1",
            "capabilities": [capability], "settings": {},
        }}})
    };
    let good = probe(&guests.first, &manifest("messages"));
    assert_eq!(good["startup"]["passed"], true, "{good}");
    let unknown = probe(&guests.first, &manifest("network"));
    assert_eq!(unknown["startup"]["passed"], false, "{unknown}");

    let text = tempfile::NamedTempFile::new().unwrap();
    fs::write(text.path(), "no component").unwrap();
    let bad = probe(text.path(), &manifest("messages"));
    assert_eq!(bad["startup"]["passed"], false, "{bad}");
}

fn game(args: &[&str], dir: &Path) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_atoll"))
        .args(["--json", "game"])
        .args(args)
        .arg(dir)
        .output()
        .unwrap()
}

#[test]
fn a_project_plays_its_suite_locally_and_a_broken_objective_fails_it() {
    let guests = guests();
    let root = tempfile::tempdir().unwrap();
    for (name, component, breaks) in [
        ("capture", &guests.capture, "zone"),
        ("ring", &guests.ring, "ring"),
        ("parkour", &guests.parkour, "finish"),
    ] {
        let dir = root.path().join(name);
        let made = game(&["new", "--template", name], &dir);
        assert!(made.status.success(), "{made:?}");
        let release = dir.join("target/wasm32-wasip2/release");
        fs::create_dir_all(&release).unwrap();
        fs::copy(component, release.join("game.wasm")).unwrap();
        let checked = game(&["check"], &dir);
        assert!(checked.status.success(), "{name}: {checked:?}");
        let found: Value = serde_json::from_slice(&checked.stdout).unwrap();
        assert_eq!(found["playability"]["passed"], true, "{name}: {found}");

        // An objective out of reach: an area where nobody can lose, or one
        // that nobody reaches in time.
        let path = dir.join("game.json");
        let mut project: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        project["settings"][breaks] = json!(match breaks {
            "ring" => "-200 64 -200 200 200 200",
            _ => "900 64 900 902 70 902",
        });
        if breaks == "finish" {
            // The bots keep walking to where the finish was.
            project["settings"]["old"] = json!("26 64 0 28 70 2");
            let steps = project["scenario"]["steps"].as_array_mut().unwrap();
            for step in steps {
                if step["act"]["to"]["setting"] == "finish" {
                    step["act"]["to"]["setting"] = json!("old");
                }
            }
        }
        fs::write(&path, project.to_string()).unwrap();
        let checked = game(&["check"], &dir);
        assert!(!checked.status.success(), "{name}: {checked:?}");
    }
}

#[test]
#[ignore = "downloads wit-bindgen for the new project"]
fn a_new_project_compiles_and_passes_its_own_tests() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("capture");
    assert!(
        game(&["new", "--template", "capture"], &dir)
            .status
            .success()
    );
    let tested = Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()))
        .arg("test")
        .current_dir(&dir)
        .env("ATOLL", env!("CARGO_BIN_EXE_atoll"))
        .env("CARGO_TARGET_DIR", dir.join("target"))
        .output()
        .unwrap();
    assert!(tested.status.success(), "{tested:?}");
}
