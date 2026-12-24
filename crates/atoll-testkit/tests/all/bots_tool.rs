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
    /// `error` event on the way fails, unless it is the one asked for.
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
                if what == "error" || what == "kicked" {
                    return Err(line.into());
                }
            }
        })
        .await
        .map_err(|_| format!("no {kind} of {name}"))?
    }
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
