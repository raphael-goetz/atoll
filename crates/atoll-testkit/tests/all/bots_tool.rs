//! `atoll-bots` as a person at a terminal uses it: start it, append commands
//! to its file, read the printed events.
#![cfg(test)]

use std::{fs, io::Write as _, process::Stdio, time::Duration};

use atoll_testkit::{Bot, BotEvent, BotOptions, run_scenario};
use serde_json::Value;
use tokio::{
    io::{AsyncBufReadExt, BufReader, Lines},
    process::{ChildStdout, Command},
    time::timeout,
};

type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

const WAIT: Duration = Duration::from_secs(15);

struct Output(Lines<BufReader<ChildStdout>>);

impl Output {
    /// Read on to the event `kind` of `name` whose data `accept` takes. An
    /// unexpected error, kick or failed route ends the wait.
    async fn until(
        &mut self,
        name: &str,
        kind: &str,
        accept: impl Fn(&Value) -> bool,
    ) -> Result<Value> {
        timeout(WAIT, async {
            loop {
                let line = self.0.next_line().await?.ok_or("the output ended")?;
                let mut parts = line.splitn(4, ' ');
                let time = parts.next().ok_or("no time")?;
                assert_eq!(time.len(), "00:00:00.000".len(), "{line}");
                let (who, what) = (
                    parts.next().ok_or("no name")?,
                    parts.next().ok_or("no kind")?,
                );
                let data: Value = serde_json::from_str(parts.next().ok_or("no data")?)?;
                if (who, what) == (name, kind) && accept(&data) {
                    return Ok(data);
                }
                if matches!(what, "error" | "kicked" | "stuck") {
                    return Err(line.into());
                }
            }
        })
        .await
        .map_err(|_| format!("no {kind} of {name}"))?
    }
}

#[tokio::test]
async fn the_cli_keeps_the_host_name_in_the_handshake() -> Result {
    let listener = tokio::net::TcpListener::bind("localhost:0").await?;
    let host = format!("localhost:{}", listener.local_addr()?.port());
    let dir = tempfile::tempdir()?;
    let mut child = Command::new(env!("CARGO_BIN_EXE_atoll-bots"))
        .args(["--host", &host, "--names", "P1", "--commands"])
        .arg(dir.path().join("commands"))
        .kill_on_drop(true)
        .spawn()?;
    let (mut peer, _) = timeout(WAIT, listener.accept()).await??;
    let frame = timeout(WAIT, atoll_wire::read_frame(&mut peer, None)).await??;
    child.kill().await?;
    assert_eq!(
        atoll_wire::edge::handshake_with_host(&frame)?.1,
        "localhost"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bots_follow_the_command_file_and_print_what_they_see() -> Result {
    run_scenario(async |server| {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("commands");
        fs::write(&path, "")?;
        let append = |lines: &str| -> Result {
            fs::OpenOptions::new()
                .append(true)
                .open(&path)?
                .write_all(lines.as_bytes())?;
            Ok(())
        };
        let mut watcher = Bot::connect(server.local_addr(), BotOptions::named("Watcher")).await?;
        let mut child = Command::new(env!("CARGO_BIN_EXE_atoll-bots"))
            .args(["--host", &server.local_addr().to_string()])
            .args([
                "--text-filtering",
                "--names",
                "Staff1,Player1",
                "--commands",
            ])
            .arg(&path)
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()?;
        let stdout = child.stdout.take().ok_or("no output")?;
        let mut output = Output(BufReader::new(stdout).lines());
        for name in ["Staff1", "Player1"] {
            let joined = output.until(name, "joined", |_| true).await?;
            assert_eq!(joined["dimension"], "minecraft:overworld");
            assert_eq!(joined["position"].as_array().map(Vec::len), Some(3));
        }

        // Both bots ask for filtered text. Without filter rules it is unchanged.
        append("Staff1 say hello from the file\n")?;
        output
            .until("Player1", "chat", |data| {
                data["text"]
                    .as_str()
                    .is_some_and(|text| text.contains("hello from the file"))
            })
            .await?;
        append("Player1 command list\n")?;
        output
            .until("Player1", "system", |data| {
                data["text"]
                    .as_str()
                    .is_some_and(|text| text.contains("Staff1"))
            })
            .await?;

        // The walk is judged by what another player sees.
        append("Player1 walk 2 0\n")?;
        let walker = offline_uuid("Player1");
        let mut start = None;
        watcher
            .wait_for(
                |event| match event {
                    BotEvent::EntityMoved { uuid, position, .. } if *uuid == walker => {
                        position[0] - *start.get_or_insert(position[0]) > 1.5
                    }
                    _ => false,
                },
                WAIT,
            )
            .await?;

        append("Staff1 dance\n")?;
        output.until("-", "error", |_| true).await?;
        append("Staff1 leave\n")?;
        output.until("Staff1", "left", |_| true).await?;
        append("quit\n")?;
        output.until("Player1", "left", |_| true).await?;
        assert!(timeout(WAIT, child.wait()).await??.success());
        watcher.disconnect().await?;
        Ok(())
    })
    .await
}

fn offline_uuid(name: &str) -> uuid::Uuid {
    uuid::Builder::from_md5_bytes(md5::compute(format!("OfflinePlayer:{name}")).0).into_uuid()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn go_climbs_stairs_opens_a_door_and_recovers_from_a_blocked_route() -> Result {
    run_scenario(async |server| {
        // A single path in the void, outside spawn protection. The gap
        // beside it makes walking around the door impossible.
        let mut watcher = Bot::connect(server.local_addr(), BotOptions::named("Watcher")).await?;
        watcher.first_batch_at(WAIT).await?;
        server.load_chunk(1, 0, true).await?;
        let stair = "oak_stairs[facing=east,half=bottom,shape=straight]";
        for (x, y, state) in [
            (24, 95, "stone"),
            (25, 96, stair),
            (26, 97, stair),
            (27, 97, "stone"),
            (28, 97, "stone"),
            (29, 97, "stone"),
            (30, 97, "stone"),
            (28, 98, "oak_door[facing=east,half=lower,open=false]"),
            (28, 99, "oak_door[facing=east,half=upper,open=false]"),
        ] {
            let spec = format!("minecraft:{state}");
            server
                .run_console_command(&format!("setblock {x} {y} 8 {spec} strict"))
                .await?;
            let expected = atoll_pumpkin::game_block_state(&spec).ok_or("unknown fixture block")?;
            assert_eq!(
                server.loaded_block_state([x, y, 8]),
                Some(expected),
                "{spec}"
            );
        }

        let dir = tempfile::tempdir()?;
        let path = dir.path().join("commands");
        fs::write(&path, "")?;
        let mut file = fs::OpenOptions::new().append(true).open(&path)?;
        let mut child = Command::new(env!("CARGO_BIN_EXE_atoll-bots"))
            .args(["--host", &server.local_addr().to_string()])
            .args(["--names", "Walker", "--commands"])
            .arg(&path)
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()?;
        let stdout = child.stdout.take().ok_or("no output")?;
        let mut output = Output(BufReader::new(stdout).lines());
        output.until("Walker", "joined", |_| true).await?;
        // Wait for the server to process the initial teleport confirmation.
        writeln!(file, "Walker command list")?;
        output
            .until("Walker", "system", |data| {
                data["text"].as_str().is_some_and(|s| s.contains("Watcher"))
            })
            .await?;
        server.run_console_command("tp Walker 24.5 96 8.5").await?;
        output
            .until("Walker", "ground", |data| {
                data["position"] == serde_json::json!([24, 95, 8])
            })
            .await?;

        writeln!(file, "Walker go 30 98 8 run")?;
        output
            .until("Walker", "ground", |data| data["block"] == "oak_stairs")
            .await?;
        let arrived = output.until("Walker", "arrived", |_| true).await?;
        assert_eq!(arrived["position"], serde_json::json!([30.5, 98.0, 8.5]));
        // A client write can finish before the corresponding server tick.
        timeout(WAIT, async {
            while !server
                .online_players()
                .iter()
                .any(|p| p.name == "Walker" && [p.x, p.y, p.z] == [30.5, 98.0, 8.5])
            {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await?;
        for y in [98, 99] {
            let state = server
                .loaded_block_state([28, y, 8])
                .ok_or("door chunk unloaded")?;
            let name = atoll_pumpkin::state_name(state).ok_or("unknown door state")?;
            assert!(
                name.contains("oak_door[") && name.contains("open=true"),
                "{name}"
            );
        }

        writeln!(file, "Walker go 30 98 12\nWalker go 24 96 8")?;
        let stuck = output.until("Walker", "stuck", |_| true).await?;
        assert!(stuck["reason"].as_str().is_some_and(|s| !s.is_empty()));
        assert_eq!(stuck["position"], arrived["position"]);
        let back = output.until("Walker", "arrived", |_| true).await?;
        assert_eq!(back["position"], serde_json::json!([24.5, 96.0, 8.5]));

        // The next command for Walker takes over from the background walk.
        writeln!(file, "Walker wander run")?;
        output.until("Walker", "arrived", |_| true).await?;
        writeln!(file, "Walker face 28 98 8\nWalker say back in control")?;
        watcher
            .wait_for(
                |event| {
                    matches!(event, BotEvent::Chat { text, .. } if text.contains("back in control"))
                },
                WAIT,
            )
            .await?;
        writeln!(file, "quit")?;
        assert!(timeout(WAIT, child.wait()).await??.success());
        watcher.disconnect().await?;
        Ok(())
    })
    .await
}

#[tokio::test]
async fn a_stay_deadline_before_the_first_join_is_a_failure() -> Result {
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0))?;
    let host = listener.local_addr()?.to_string();
    let dir = tempfile::tempdir()?;
    let mut command = Command::new(env!("CARGO_BIN_EXE_atoll-bots"));
    command
        .args([
            "--host",
            &host,
            "--names",
            "P1",
            "--stay",
            "0.1",
            "--commands",
        ])
        .arg(dir.path().join("commands"))
        .kill_on_drop(true);
    let status = timeout(WAIT, command.status()).await??;
    assert_eq!(status.code(), Some(1));
    Ok(())
}

#[tokio::test]
async fn nobody_joined_is_a_failure() -> Result {
    let free = std::net::TcpListener::bind(("127.0.0.1", 0))?.local_addr()?;
    let output = Command::new(env!("CARGO_BIN_EXE_atoll-bots"))
        .args(["--host", &free.to_string(), "--names", "Lost"])
        .args(["--commands", "/nonexistent"])
        .output()
        .await?;
    assert!(!output.status.success());
    let text = String::from_utf8(output.stdout)?;
    assert!(text.contains(" Lost error "), "{text}");
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_bot_prints_the_block_under_its_feet() -> Result {
    let dir = tempfile::tempdir()?;
    let engine = atoll_pumpkin::Engine::start(atoll_pumpkin::EngineConfig {
        data_dir: dir.path().join("lobby"),
        port: 0,
        online_mode: false,
        ..atoll_pumpkin::Distro::Lobby.settings()
    })
    .await?;
    let path = dir.path().join("commands");
    fs::write(&path, "")?;
    let mut child = Command::new(env!("CARGO_BIN_EXE_atoll-bots"))
        .args(["--host", &engine.local_addr().to_string()])
        .args(["--names", "Player1", "--commands"])
        .arg(&path)
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    let stdout = child.stdout.take().ok_or("no output")?;
    let mut output = Output(BufReader::new(stdout).lines());
    let ground = output.until("Player1", "ground", |_| true).await?;
    assert_eq!(
        ground,
        serde_json::json!({"position": [0, 63, 0], "block": "stone"})
    );
    // The bot walks on through the air. A player would fall there.
    fs::write(&path, "Player1 walk 6 0\n")?;
    let edge = output.until("Player1", "ground", |_| true).await?;
    assert_eq!(
        edge,
        serde_json::json!({"position": [5, 63, 0], "block": null})
    );
    child.kill().await?;
    engine.shutdown().await?;
    Ok(())
}
