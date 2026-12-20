//! Optional connection checks with real clients. No model calls or user configuration.

use std::{
    fs,
    io::{BufRead, BufReader, Write},
    path::Path,
    process::{Command, Stdio},
    sync::mpsc,
    time::Duration,
};

use serde_json::{Value, json};

use super::{Server, issue, start_host};

const ATOLL: &str = env!("CARGO_BIN_EXE_atoll");

fn client(name: &str, home: &Path, token: &str) -> Command {
    let mut command = Command::new(name);
    command
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap())
        .env("HOME", home)
        .env("TMPDIR", home)
        .current_dir(home.join("project"))
        .env("CODEX_HOME", home.join(".codex"))
        .env("CLAUDE_CONFIG_DIR", home.join(".claude"))
        .env("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1")
        .env("DISABLE_AUTOUPDATER", "1")
        .env("ATOLL_BUILD_AGENT", token);
    command
}

fn claude_health(home: &Path, token: &str) {
    // A project-local entry avoids starting any user- or plugin-supplied server.
    let add = client("claude", home, token)
        .args([
            "mcp",
            "add",
            "--transport",
            "stdio",
            "--scope",
            "local",
            "atoll",
            "--",
            ATOLL,
            "mcp",
            "--profile",
            "build",
        ])
        .output()
        .unwrap();
    assert!(add.status.success(), "Claude Code configuration failed");
    let get = client("claude", home, token)
        .args(["mcp", "get", "atoll"])
        .output()
        .unwrap();
    assert!(get.status.success());
    assert!(String::from_utf8_lossy(&get.stdout).contains("Connected"));
}

fn codex_inventory(home: &Path, token: &str) {
    fs::write(
        home.join(".codex/config.toml"),
        format!(
            r#"
            [analytics]
            enabled = false
            [mcp_servers.atoll]
            command = {ATOLL:?}
            args = ["mcp", "--profile", "build"]
            env_vars = ["ATOLL_BUILD_AGENT"]
        "#
        ),
    )
    .unwrap();
    let mut process = Server(
        client("codex", home, token)
            .args(["app-server", "--stdio"])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .stdin(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut input = process.0.stdin.take().unwrap();
    let output = process.0.stdout.take().unwrap();
    let (send, receive) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(output).lines().map_while(Result::ok) {
            let Ok(reply) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            if reply.get("id").is_some() && send.send(reply).is_err() {
                break;
            }
        }
    });
    let init = json!({"method":"initialize", "id":1, "params":{
        "clientInfo":{"name":"atoll-fixture", "version":"0.1.0"}
    }});
    writeln!(input, "{init}").unwrap();
    let response = receive.recv_timeout(Duration::from_secs(30)).unwrap();
    assert!(response["id"] == 1 && response["result"].is_object());
    writeln!(input, "{}", json!({"method":"initialized"})).unwrap();
    let list = json!({"method":"mcpServerStatus/list", "id":2, "params":{"serverName":"atoll"}});
    writeln!(input, "{list}").unwrap();
    let response = receive.recv_timeout(Duration::from_secs(30)).unwrap();
    assert_eq!(response["id"], 2);
    let item = &response["result"]["data"][0];
    assert!(item["name"] == "atoll" && item["toolsError"].is_null());
    let tools = item["tools"].as_object().unwrap();
    assert!(tools.len() == 1 && tools.contains_key("system_info"));
    assert!(
        item["resources"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["uri"] == "atoll://v1/project")
    );
}

#[tokio::test]
#[ignore = "requires installed Claude Code and Codex CLIs"]
async fn installed_mcp_clients() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    for subdir in ["project", ".codex", ".claude", ".atoll/profiles"] {
        fs::create_dir_all(home.join(subdir)).unwrap();
    }
    let data = tempfile::tempdir().unwrap();
    let (_, _, token) = issue(data.path(), "agent", json!({"namespace":"build"})).await;
    let (_server, base) = start_host(data.path(), false, true);
    fs::write(
        home.join(".atoll/profiles/build.toml"),
        format!(
            r#"
            audience = "agent"
            token_env = "ATOLL_BUILD_AGENT"
            scope = {{ namespace = "build" }}
            server = {base:?}
        "#
        ),
    )
    .unwrap();
    claude_health(home, &token);
    codex_inventory(home, &token);
}
