//! Exercise the packaged CLI, including its JSON streams and process status.

#![cfg(test)]

mod support;

use std::io::Write;
use std::process::{Command, Output, Stdio};

use atoll_ops::SystemInfoOutput;
use atoll_types::{AccountId, ApiError, ErrorCode, OperationId, PlanId};
use serde_json::{Value, json};

fn run(args: &[&str]) -> Output {
    command().arg("--json").args(args).output().unwrap()
}

fn command() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_atoll"));
    command
        .env_remove("ATOLL_SERVER")
        .env_remove("ATOLL_TOKEN")
        .env_remove("ATOLL_SESSION")
        // A sign-in of the person who runs the tests must not reach them.
        .env("HOME", concat!(env!("CARGO_TARGET_TMPDIR"), "/signed-out"));
    command
}

#[cfg(unix)]
#[test]
fn cargo_success_without_a_game_artifact_is_not_a_build() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("hill");
    let new = command()
        .args(["game", "new"])
        .arg(&dir)
        .args(["--template", "ring"])
        .output()
        .unwrap();
    assert!(new.status.success(), "{new:?}");
    let old = dir.join("target/wasm32-wasip2/release/game.wasm");
    std::fs::create_dir_all(old.parent().unwrap()).unwrap();
    std::fs::write(&old, b"old").unwrap();
    let out = command()
        .env("CARGO", "true")
        .args(["--json", "game", "build"])
        .arg(&dir)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(7));
    assert!(String::from_utf8_lossy(&out.stderr).contains("game.wasm"));
    assert_eq!(std::fs::read(old).unwrap(), b"old");
}

#[test]
fn default_output_is_for_people() {
    let result = command().args(["ops", "list"]).output().unwrap();
    assert!(result.status.success());
    let text = String::from_utf8(result.stdout).unwrap();
    assert!(text.contains("system.info"));
    assert!(text.contains("Inspect the running Atoll installation"));
    assert!(!text.contains("input_schema"));
    let result = command()
        .args(["ops", "call", "missing.operation"])
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(4));
    let text = String::from_utf8(result.stderr).unwrap();
    assert!(text.contains("Unknown operation") && text.contains("Trace"));
}

#[test]
fn version_reports_build_metadata() {
    let output = command().arg("--version").output().unwrap();
    assert!(output.status.success(), "{output:?}");
    let text = String::from_utf8(output.stdout).unwrap();
    let mut lines = text.lines();
    assert_eq!(
        lines.next(),
        Some(format!("atoll {}", env!("CARGO_PKG_VERSION")).as_str())
    );
    let fields: Vec<_> = lines
        .map(|line| line.split_whitespace().collect::<Vec<_>>())
        .collect();
    let names: Vec<_> = fields.iter().map(|f| f[0]).collect();
    assert_eq!(names, ["revision", "date", "target", "studio", "license"]);
    assert!(fields.iter().all(|f| f.len() == 2), "{text}");
    assert_eq!(fields[4][1], "GPL-3.0-only");
    // `-V` stays a single line for scripts.
    let short = command().arg("-V").output().unwrap();
    assert_eq!(
        String::from_utf8(short.stdout).unwrap().trim(),
        format!("atoll {}", env!("CARGO_PKG_VERSION"))
    );
}

fn check_info(output: Output) {
    assert!(output.status.success(), "{output:?}");
    assert!(output.stderr.is_empty());
    let info: SystemInfoOutput = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(info.version, env!("CARGO_PKG_VERSION"));
    assert!(info.operation_count > 0);
}

#[test]
fn generic_and_generated_commands_return_typed_json() {
    check_info(run(&["ops", "call", "system.info"]));
    check_info(run(&["system", "info"]));
    check_info(run(&[
        "ops",
        "call",
        "system.info",
        "--input",
        "{}",
        "--dry-run",
    ]));
}

#[test]
fn discovers_the_same_descriptor_by_name() {
    let list = run(&["ops", "list"]);
    let describe = run(&["ops", "describe", "system.info"]);
    let operations: Vec<Value> = serde_json::from_slice(&list.stdout).unwrap();
    let descriptor: Value = serde_json::from_slice(&describe.stdout).unwrap();
    assert_eq!(descriptor["name"], "system.info");
    assert!(operations.contains(&descriptor));
}

#[test]
fn reads_json_from_stdin() {
    let mut child = command()
        .args(["ops", "call", "system.info", "--input", "-", "--json"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(b"{}").unwrap();
    check_info(child.wait_with_output().unwrap());
}

#[test]
fn operation_errors_go_to_stderr_with_stable_exit_categories() {
    for (args, category, code) in [
        (vec!["ops", "call", "unknown.name"], 4, ErrorCode::NotFound),
        (
            vec!["ops", "call", "system.info", "--input", "{"],
            7,
            ErrorCode::InvalidInput,
        ),
        (
            vec!["ops", "call", "system.info", "--input", r#"{"extra":true}"#],
            7,
            ErrorCode::InvalidInput,
        ),
        (
            vec!["ops", "call", "system.info", "--apply", "invalid"],
            7,
            ErrorCode::InvalidInput,
        ),
    ] {
        let output = run(&args);
        assert!(output.stdout.is_empty());
        assert_eq!(output.status.code(), Some(category));
        let error: ApiError = serde_json::from_slice(&output.stderr).unwrap();
        assert_eq!(error.code, code);
        assert!(error.details["trace_id"].is_string());
    }
}

#[test]
fn modes_are_mutually_exclusive() {
    let output = run(&["ops", "call", "system.info", "--dry-run", "--plan"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
}

#[test]
fn offline_restore_lists_recovery_candidates_without_a_key_or_host() -> anyhow::Result<()> {
    use atoll_store::{
        Store,
        backup::{BackupOptions, RecoveryKey, Repository},
    };

    let data = tempfile::tempdir()?;
    let root = tempfile::tempdir()?;
    let store = Store::open(data.path())?;
    let key = RecoveryKey::generate()?;
    let repo = Repository::init(root.path(), &key.recipient())?;
    let mut options = BackupOptions {
        dedup_key: [7; 32].into(),
        max_bytes: None,
        created_at: Some(1_000),
    };
    let first = store.backup(&repo, &options)?;
    options.created_at = Some(2_000);
    let damaged = store.backup(&repo, &options)?;
    drop(store);
    data.close()?;
    let broken = format!("{}.json", damaged.id);
    std::fs::write(root.path().join("generations").join(&broken), b"{")?;
    let restore = |args: &[&str]| {
        command()
            .args(["--json", "restore", "--repository"])
            .arg(root.path())
            .args(args)
            .output()
    };
    let listed = restore(&["--list"])?;
    assert!(listed.status.success(), "{listed:?}");
    assert_eq!(
        serde_json::from_slice::<Value>(&listed.stdout)?,
        json!({"generations": [first], "unreadable": [broken]})
    );
    assert_eq!(
        restore(&["--list", "--verify-only"])?.status.code(),
        Some(2)
    );
    assert_eq!(restore(&["--verify-only"])?.status.code(), Some(2));
    let key_file = tempfile::NamedTempFile::new()?;
    std::fs::write(key_file.path(), key.encode().as_bytes())?;
    let check = restore(&[
        "--verify-only",
        "--recovery-key",
        key_file.path().to_str().unwrap(),
    ])?;
    assert!(!check.status.success());
    let message = String::from_utf8_lossy(&check.stderr);
    assert!(
        message.contains(&broken) && message.contains(&first.id),
        "{check:?}"
    );
    assert_eq!(restore(&["--target", "unused"])?.status.code(), Some(2));
    Ok(())
}

#[test]
fn owner_bootstrap_is_local_single_use_and_redacts_credentials() {
    let data = tempfile::tempdir().unwrap();
    let bootstrap = |handle: &str| {
        let password = OperationId::generate().to_string();
        let mut child = Command::new(env!("CARGO_BIN_EXE_atoll"))
            .args(["auth", "bootstrap", "--data-dir"])
            .arg(data.path())
            .args([
                "--handle",
                handle,
                "--display-name",
                "Test Operator",
                "--json",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        writeln!(child.stdin.take().unwrap(), "{password}").unwrap();
        let output = child.wait_with_output().unwrap();
        for bytes in [&output.stdout, &output.stderr] {
            let text = String::from_utf8_lossy(bytes);
            assert!(!text.contains(&password));
            assert!(!text.contains(handle));
            assert!(!text.contains("Test Operator"));
        }
        output
    };

    let first = bootstrap("first_owner");
    assert!(first.status.success());
    assert!(first.stderr.is_empty());
    let result: Value = serde_json::from_slice(&first.stdout).unwrap();
    assert_eq!(result.as_object().unwrap().len(), 1);
    serde_json::from_value::<AccountId>(result["account_id"].clone()).unwrap();

    let second = bootstrap("other_owner");
    assert_eq!(second.status.code(), Some(5));
    assert!(second.stdout.is_empty());
    let error: ApiError = serde_json::from_slice(&second.stderr).unwrap();
    assert_eq!(error.code, ErrorCode::Conflict);
}

#[test]
fn a_lost_password_is_replaced_on_the_machine_while_atoll_is_stopped() {
    let dir = tempfile::tempdir().unwrap();
    let reset = |data: &std::path::Path, name: &str, password: &str| {
        let mut child = Command::new(env!("CARGO_BIN_EXE_atoll"))
            .args(["auth", "reset-password", name, "--json", "--data-dir"])
            .arg(data)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        // It can refuse before it reads the password.
        let _ = writeln!(child.stdin.take().unwrap(), "{password}");
        let output = child.wait_with_output().unwrap();
        for bytes in [&output.stdout, &output.stderr] {
            assert!(!String::from_utf8_lossy(bytes).contains(password));
        }
        output
    };
    let refusal = |output: std::process::Output| {
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        serde_json::from_slice::<ApiError>(&output.stderr).unwrap()
    };
    let lost = OperationId::generate().to_string();
    let chosen = OperationId::generate().to_string();
    let missing = dir.path().join("typo");
    let error = refusal(reset(&missing, "owner", &chosen));
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert!(!missing.exists());

    let store = atoll_store::Store::open(dir.path()).unwrap();
    let auth = atoll_auth::Authenticator::new(store);
    auth.bootstrap("owner", "Owner", &lost).unwrap();
    let error = refusal(reset(dir.path(), "owner", &chosen));
    assert!(error.message.contains("Stop it first"), "{error:?}");
    drop(auth);

    let error = refusal(reset(dir.path(), "nobody", &chosen));
    assert_eq!(error.code, ErrorCode::NotFound);
    let output = reset(dir.path(), "owner", &chosen);
    assert!(output.status.success(), "{output:?}");
    let store = atoll_store::Store::open(dir.path()).unwrap();
    let auth = atoll_auth::Authenticator::new(store);
    assert!(auth.login("owner", &lost, "test").is_err());
    auth.login("owner", &chosen, "test").unwrap();
}

struct Server(std::process::Child);

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn start_server(data: &std::path::Path, tls: bool) -> (Server, String) {
    start_host(data, tls, false)
}

fn start_host(data: &std::path::Path, tls: bool, mcp: bool) -> (Server, String) {
    start_host_with_studio(data, tls, mcp, None, 0)
}

fn start_host_with_studio(
    data: &std::path::Path,
    tls: bool,
    mcp: bool,
    studio: Option<&std::path::Path>,
    port: u16,
) -> (Server, String) {
    use std::{
        io::{BufRead, BufReader},
        net::Ipv4Addr,
    };
    let local = Ipv4Addr::LOCALHOST;
    let mut serve = command();
    serve
        .args([
            "api",
            "serve",
            "--listen",
            &format!("{local}:{port}"),
            "--json",
            "--data-dir",
        ])
        .arg(data);
    if mcp {
        serve.arg("--mcp");
    }
    if let Some(dir) = studio {
        serve.arg("--studio-dir").arg(dir);
    }
    if tls {
        serve
            .arg("--tls-cert")
            .arg(data.join("cert.pem"))
            .arg("--tls-key")
            .arg(data.join("key.pem"));
    }
    let mut child = Server(serve.stdout(Stdio::piped()).spawn().unwrap());
    let mut ready = String::new();
    BufReader::new(child.0.stdout.take().unwrap())
        .read_line(&mut ready)
        .unwrap();
    let ready: Value = serde_json::from_str(&ready).unwrap();
    assert_eq!(ready["tls"], tls);
    let port = ready["port"].as_u64().unwrap();
    let scheme = if tls { "https" } else { "http" };
    (child, format!("{scheme}://{local}:{port}"))
}

#[tokio::test]
async fn tls_serve_authenticates_the_listener_and_rejects_plaintext() {
    let data = tempfile::tempdir().unwrap();
    let issued =
        rcgen::generate_simple_self_signed(vec![std::net::Ipv4Addr::LOCALHOST.to_string()])
            .unwrap();
    std::fs::write(data.path().join("cert.pem"), issued.cert.pem()).unwrap();
    std::fs::write(
        data.path().join("key.pem"),
        issued.signing_key.serialize_pem(),
    )
    .unwrap();
    let (_server, base) = start_server(data.path(), true);
    let cert = reqwest::Certificate::from_der(issued.cert.der()).unwrap();
    let http = reqwest::Client::builder()
        .no_proxy()
        .tls_certs_only([cert])
        .timeout(std::time::Duration::from_secs(5))
        .build()
        .unwrap();
    let url = format!("{base}/v1/operations");
    let response = http.get(&url).send().await.unwrap();
    assert_eq!(response.status(), reqwest::StatusCode::UNAUTHORIZED);
    assert!(
        http.get(url.replace("https:", "http:"))
            .send()
            .await
            .is_err()
    );
}

async fn credentials(data: &std::path::Path) -> (AccountId, String, String) {
    issue(data, "api", Value::Null).await
}

async fn issue(data: &std::path::Path, kind: &str, scope: Value) -> (AccountId, String, String) {
    use atoll_ops::{Call, Mode, Plan, PrincipalKind};
    use atoll_types::Timestamp;
    use std::time::Duration;

    let auth = atoll_auth::Authenticator::new(atoll_store::Store::open(data).unwrap());
    let password = OperationId::generate().to_string();
    let owner = auth.bootstrap("owner", "Owner", &password).unwrap();
    let session = auth.login("owner", &password, "test").unwrap().token;
    let ctx = auth.context(
        auth.authenticate(&session, PrincipalKind::Staff, None)
            .unwrap(),
    );
    let registry = atoll_auth::registry().unwrap();
    let input = json!({
        "kind":kind, "scope":scope, "label":"test", "capabilities":["system.read"],
        "expires_at":Timestamp::now().checked_add(Duration::from_secs(300)).unwrap()
    });
    let plan = registry
        .dispatch(
            &ctx,
            "token.create",
            Call {
                input: input.clone(),
                mode: Mode::Plan,
                plan_id: None,
            },
        )
        .await
        .unwrap();
    let plan: Plan = serde_json::from_value(plan).unwrap();
    let apply = ctx.fresh().with_approval(&plan, &ctx.principal);
    let issued = registry
        .dispatch(
            &apply,
            "token.create",
            Call {
                input,
                mode: Mode::Apply,
                plan_id: Some(plan.plan_id),
            },
        )
        .await
        .unwrap();
    (owner, session, issued["token"].as_str().unwrap().to_owned())
}

#[tokio::test]
async fn studio_and_scoped_mcp_share_a_listener_without_sharing_response_policy() {
    let data = tempfile::tempdir().unwrap();
    let studio = tempfile::tempdir().unwrap();
    let (dir, marker) = if cfg!(feature = "embed-studio") {
        (None, "Atoll Studio".to_owned())
    } else {
        (Some(studio.path()), support::studio_fixture(studio.path()))
    };
    let scope = json!({"namespace":"build"});
    let (_, _, agent) = issue(data.path(), "agent", scope.clone()).await;
    let (_server, base) = start_host_with_studio(data.path(), false, true, dir, 0);
    let http = reqwest::Client::builder()
        .no_proxy()
        .timeout(std::time::Duration::from_secs(10))
        .build()
        .unwrap();
    let page = http.get(&base).send().await.unwrap();
    assert_eq!(page.status(), reqwest::StatusCode::OK);
    assert_eq!(page.headers()["content-type"], "text/html; charset=utf-8");
    assert_eq!(page.headers()["cache-control"], "no-cache");
    assert!(
        page.headers()["content-security-policy"]
            .to_str()
            .unwrap()
            .contains("'wasm-unsafe-eval'")
    );
    assert!(page.text().await.unwrap().contains(&marker));

    let response = http
        .post(format!("{base}/v1/mcp"))
        .header("origin", &base)
        .header("accept", "application/json, text/event-stream")
        .header("x-atoll-scope", scope.to_string())
        .bearer_auth(agent)
        .json(&json!({
            "jsonrpc":"2.0", "id":1, "method":"initialize", "params":{
                "protocolVersion":"2025-11-25", "capabilities":{},
                "clientInfo":{"name":"fixture","version":"1"}
            }
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), reqwest::StatusCode::OK);
    assert_eq!(response.headers()["cache-control"], "no-store");
    assert!(!response.headers().contains_key("content-security-policy"));
    let rpc = response.json::<Value>().await.unwrap();
    assert_eq!(rpc["result"]["serverInfo"]["name"], "atoll");
}

#[tokio::test]
async fn serve_and_remote_ops_share_the_authenticated_catalog() {
    let data = tempfile::tempdir().unwrap();
    let (owner, session, token) = credentials(data.path()).await;
    let (server, base) = start_server(data.path(), false);
    let as_token = |args: &[&str]| {
        command()
            .env("ATOLL_SERVER", &base)
            .env("ATOLL_TOKEN", &token)
            .args(["ops", "--json"])
            .args(args)
            .output()
            .unwrap()
    };
    let listed = as_token(&["list"]);
    assert!(listed.status.success());
    let listed: Vec<Value> = serde_json::from_slice(&listed.stdout).unwrap();
    assert_eq!(listed.len(), 1);
    let describe = as_token(&["describe", "system.info"]);
    assert_eq!(
        serde_json::from_slice::<Value>(&describe.stdout).unwrap(),
        listed[0]
    );
    let read = as_token(&["call", "system.info"]);
    let read: Value = serde_json::from_slice(&read.stdout).unwrap();
    assert_eq!(read["output"]["operation_count"], 1);
    let denied = as_token(&["call", "role.list"]);
    assert_eq!(denied.status.code(), Some(3));
    let failure: ApiError = serde_json::from_slice(&denied.stderr).unwrap();
    assert_eq!(failure.code, ErrorCode::Forbidden);
    assert!(failure.trace_id().is_some());
    assert!(!String::from_utf8_lossy(&denied.stderr).contains(&token));

    let mut input = tempfile::NamedTempFile::new().unwrap();
    let scope = json!({"namespace":"test"});
    write!(
        input,
        "{}",
        json!({"account_id":owner,"role":"builder","scope":scope})
    )
    .unwrap();
    let plan = command()
        .env("ATOLL_SESSION", &session)
        .args([
            "--server",
            &base,
            "ops",
            "call",
            "role.assign",
            "--plan",
            "--json",
            "--input",
        ])
        .arg(format!("@{}", input.path().display()))
        .output()
        .unwrap();
    assert!(plan.status.success());
    let plan: Value = serde_json::from_slice(&plan.stdout).unwrap();
    assert_eq!(
        plan["output"]["impact"]["changes"]["assignment"]["scope"],
        scope
    );

    // Non-interactive clients cannot approve a protected plan.
    let rejected = command()
        .env("ATOLL_SESSION", &session)
        .args([
            "ops",
            "call",
            "role.assign",
            "--server",
            &base,
            "--json",
            "--review",
        ])
        .output()
        .unwrap();
    assert_eq!(rejected.status.code(), Some(3));
    let conflict = command()
        .env("ATOLL_SESSION", &session)
        .args([
            "ops",
            "call",
            "role.assign",
            "--server",
            &base,
            "--json",
            "--input",
            &json!({"account_id":owner,"role":"owner"}).to_string(),
        ])
        .output()
        .unwrap();
    assert_eq!(conflict.status.code(), Some(5));

    let logout = |args: &[&str]| {
        command()
            .env("ATOLL_SESSION", &session)
            .args(["ops", "call", "auth.logout", "--server", &base, "--json"])
            .args(args)
            .output()
            .unwrap()
    };
    let plan = logout(&["--plan"]);
    let plan: Value = serde_json::from_slice(&plan.stdout).unwrap();
    let key = OperationId::generate().to_string();
    let apply = logout(&[
        "--apply",
        plan["output"]["plan_id"].as_str().unwrap(),
        "--idempotency-key",
        &key,
    ]);
    let applied: Value = serde_json::from_slice(&apply.stdout).unwrap();
    assert_eq!(applied["trace_id"], key);
    assert_eq!(logout(&["--plan"]).status.code(), Some(3));

    drop(server);
    let unavailable = as_token(&["list"]);
    assert_eq!(unavailable.status.code(), Some(6));
    let error: ApiError = serde_json::from_slice(&unavailable.stderr).unwrap();
    assert!(error.retryable);
}

fn stdio_session(path: &std::path::Path, token: &str) {
    use std::{
        io::{BufRead, BufReader},
        sync::mpsc,
        time::Duration,
    };

    let mut child = Server(
        command()
            .args(["mcp", "--stdio", "--profile"])
            .arg(path)
            .env("ATOLL_FIXTURE_TOKEN", token)
            .env("RUST_LOG", "debug")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut input = child.0.stdin.take().unwrap();
    let output = child.0.stdout.take().unwrap();
    let (writer, reader) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(output).lines() {
            if writer.send(line.unwrap()).is_err() {
                break;
            }
        }
    });
    let response = |id| {
        let line = reader.recv_timeout(Duration::from_secs(10)).unwrap();
        assert!(!line.contains(token));
        let frame: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(frame["jsonrpc"], "2.0");
        assert_eq!(frame["id"], id);
        assert!(frame.get("error").is_none());
        frame["result"].clone()
    };
    let init = json!({
        "jsonrpc":"2.0", "id":1, "method":"initialize", "params":{
            "protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"fixture","version":"1"}
        }
    });
    writeln!(input, "{init}").unwrap();
    assert!(response(1)["capabilities"]["prompts"].is_object());
    writeln!(
        input,
        "{}",
        json!({"jsonrpc":"2.0","method":"notifications/initialized"})
    )
    .unwrap();
    writeln!(
        input,
        "{}",
        json!({"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}})
    )
    .unwrap();
    let list = response(2);
    assert_eq!(list["tools"].as_array().unwrap().len(), 1);
    assert_eq!(list["tools"][0]["name"], "system_info");
    writeln!(
        input,
        "{}",
        json!({"jsonrpc":"2.0","id":3,"method":"tools/call",
        "params":{"name":"system_info","arguments":{}}})
    )
    .unwrap();
    assert_eq!(response(3)["structuredContent"]["operation_count"], 1);
    drop(input);
    assert!(child.0.wait().unwrap().success());
    assert!(
        reader
            .try_iter()
            .all(|line| serde_json::from_str::<Value>(&line).is_ok())
    );
    let mut diagnostics = String::new();
    std::io::Read::read_to_string(&mut child.0.stderr.take().unwrap(), &mut diagnostics).unwrap();
    assert!(!diagnostics.contains(token));
}

#[tokio::test]
async fn local_mcp_migrates_the_store_and_checks_newer_migrations_for_compatibility() {
    use atoll_auth::STORE_MIGRATIONS;
    use atoll_store::{Reversibility, Store, StoreMigration};

    let dir = tempfile::tempdir().unwrap();
    let data = dir.path();
    let (_, _, token) = issue(data, "agent", json!({"namespace":"build"})).await;
    let profile = data.join("client.toml");
    let settings = format!(
        "audience = \"agent\"\ntoken_env = \"ATOLL_FIXTURE_TOKEN\"\n\
         scope = {{ namespace = \"build\" }}\ndata_dir = {data:?}"
    );
    std::fs::write(&profile, settings).unwrap();
    stdio_session(&profile, &token);
    let store = Store::open(data).unwrap();
    let states = store.migration_status(STORE_MIGRATIONS).unwrap();
    assert!(states.iter().all(|state| state.done));

    let mut plan = STORE_MIGRATIONS.to_vec();
    plan.push(StoreMigration {
        id: "test.compatible-upgrade",
        summary: "Synthetic compatible migration",
        reversibility: Reversibility::Rollback,
        batch: |_, _| Ok(None),
    });
    store.run_migrations(&plan).unwrap();
    drop(store);
    // The real binary can still open the newer store with its own plan.
    stdio_session(&profile, &token);
    let store = Store::open(data).unwrap();
    assert!(store.run_migrations(&plan).unwrap().is_empty());
    plan.push(StoreMigration {
        id: "test.from-a-newer-version",
        summary: "Synthetic",
        reversibility: Reversibility::RequiresRestore,
        batch: |_, _| Ok(None),
    });
    store.run_migrations(&plan).unwrap();
    drop(store);
    let refused = command()
        .args(["mcp", "--stdio", "--profile"])
        .arg(&profile)
        .env("ATOLL_FIXTURE_TOKEN", &token)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(!refused.status.success());
    assert!(refused.stdout.is_empty());
}

#[tokio::test]
async fn authenticated_stdio_and_hosted_profiles_keep_stdout_protocol_only() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path();
    let (_, session, token) = issue(data, "agent", serde_json::json!({"namespace":"build"})).await;
    let profile = data.join("client.toml");
    let settings = r#"
        audience = "agent"
        token_env = "ATOLL_FIXTURE_TOKEN"
        scope = { namespace = "build" }
    "#;
    std::fs::write(&profile, format!("{settings}\ndata_dir = {data:?}")).unwrap();
    let run = |secret: &str| {
        command()
            .args(["mcp", "--profile"])
            .arg(&profile)
            .env("ATOLL_FIXTURE_TOKEN", secret)
            .output()
            .unwrap()
    };
    let bad = run(&session);
    assert_eq!(bad.status.code(), Some(3));
    assert!(bad.stdout.is_empty());
    assert!(!String::from_utf8_lossy(&bad.stderr).contains(&session));
    stdio_session(&profile, &token);

    let (_server, base) = start_host(data, false, true);
    std::fs::write(&profile, format!("{settings}\nserver = {base:?}")).unwrap();
    stdio_session(&profile, &token);
    let expired = atoll_types::Timestamp::now();
    let noninteractive = command()
        .env("ATOLL_SESSION", &session)
        .args([
            "agent",
            "token",
            "create",
            "--server",
            &base,
            "--scope",
            r#"{"namespace":"build"}"#,
            "--label",
            "fixture",
            "--expires-at",
            &expired.to_string(),
            "--capability",
            "system.read",
            "--capability",
            "jobs.read",
            "--json",
        ])
        .output()
        .unwrap();
    assert_eq!(noninteractive.status.code(), Some(3));
    assert!(noninteractive.stdout.is_empty());
    assert!(!String::from_utf8_lossy(&noninteractive.stderr).contains(&session));
}

#[cfg(unix)]
#[path = "cli/clients.rs"]
mod clients;
#[path = "cli/erasure.rs"]
mod erasure;
#[path = "cli/networks.rs"]
mod networks;
#[path = "cli/parts.rs"]
mod parts;
#[path = "cli/uploads.rs"]
mod uploads;

async fn change(client: &atoll_client::Client, name: &str, input: Value) -> Value {
    let plan = client.plan(name, &input).await.unwrap();
    client
        .clone()
        .confirm(&plan.digest)
        .apply::<Value>(name, &input, plan.plan_id, None)
        .await
        .unwrap()
        .output
}

#[test]
fn node_run_requires_a_private_identity_without_accepting_tokens_in_argv() {
    let output = command()
        .env_remove("ATOLL_NODE_TOKEN")
        .env_remove("ATOLL_ENROLLMENT_TOKEN")
        .args([
            "--json",
            "node",
            "run",
            "--control",
            "https://control.invalid",
            "--data-dir",
            ".",
        ])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(3));
    let failure: ApiError = serde_json::from_slice(&output.stderr).unwrap();
    assert_eq!(failure.code, ErrorCode::Unauthorized);
    let help = command().args(["node", "run", "--help"]).output().unwrap();
    assert!(help.status.success());
    let usage = String::from_utf8(help.stdout).unwrap();
    assert!(usage.contains("--control") && usage.contains("--data-dir"));
}

/// Run one command as a person with their own home directory.
fn person(home: &std::path::Path, input: &str, args: &[&str]) -> Output {
    let mut child = command()
        .env("HOME", home)
        .arg("--json")
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // A command that needs no input may be gone before this is written.
    let _ = child.stdin.take().unwrap().write_all(input.as_bytes());
    child.wait_with_output().unwrap()
}

fn printed(output: &Output) -> Value {
    assert!(output.status.success(), "{output:?}");
    serde_json::from_slice(&output.stdout).unwrap()
}

fn refused(output: &Output, status: i32) -> ApiError {
    assert_eq!(output.status.code(), Some(status), "{output:?}");
    serde_json::from_slice(&output.stderr).unwrap()
}

/// Create an owner whose password the test knows.
fn owner(data: &std::path::Path) -> String {
    let password = OperationId::generate().to_string();
    atoll_auth::Authenticator::new(atoll_store::Store::open(data).unwrap())
        .bootstrap("owner", "Owner", &password)
        .unwrap();
    password
}

#[test]
fn a_sign_in_serves_later_commands_until_logout() {
    let data = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let password = owner(data.path());
    let (_server, base) = start_server(data.path(), false);
    let run = |input: &str, args: &[&str]| person(home.path(), input, args);

    let error = refused(&run("", &["auth", "status", "--server", &base]), 3);
    assert!(
        error.details["guidance"]
            .as_str()
            .unwrap()
            .contains("atoll auth login")
    );
    let error = refused(
        &run("wrong password\n", &["auth", "login", "--server", &base]),
        3,
    );
    assert!(
        error.details["guidance"]
            .as_str()
            .unwrap()
            .contains("--handle")
    );

    let login = run(
        &format!("{password}\n"),
        &["auth", "login", "--server", &base],
    );
    let result = printed(&login);
    assert_eq!(result["signed_in"], true);
    assert_eq!(result["handle"], "owner");
    let path = home.path().join(".atoll/sessions.json");
    let saved: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let token = saved["sessions"][&base]["token"]
        .as_str()
        .unwrap()
        .to_owned();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    let status = run("", &["auth", "status"]);
    for output in [&login, &status] {
        for bytes in [&output.stdout, &output.stderr] {
            let text = String::from_utf8_lossy(bytes);
            assert!(!text.contains(&token) && !text.contains(&password));
        }
    }
    assert_eq!(printed(&status)["credential"], "saved session");

    // Neither command names the server, so both use the sign-in.
    let remote = printed(&run("", &["ops", "list"]));
    let remote = remote.as_array().unwrap();
    assert!(remote.iter().any(|op| op["name"] == "plan.list"));
    let info = printed(&run("", &["system", "info"]));
    // This machine alone would count fewer operations.
    assert_eq!(info["operation_count"], json!(remote.len()));
    let local = printed(
        &command()
            .args(["--json", "system", "info"])
            .output()
            .unwrap(),
    );
    assert_ne!(local["operation_count"], info["operation_count"]);

    // The variable wins over the saved session.
    let overridden = command()
        .env("HOME", home.path())
        .env("ATOLL_SESSION", OperationId::generate().to_string())
        .args(["--json", "ops", "list", "--server", &base])
        .output()
        .unwrap();
    refused(&overridden, 3);

    assert_eq!(
        printed(&run("", &["auth", "logout"]))["ended_on_host"],
        true
    );
    let left = std::fs::read_to_string(&path).unwrap();
    assert!(!left.contains(&token));
    refused(&run("", &["auth", "status", "--server", &base]), 3);
    let ended = command()
        .env("ATOLL_SESSION", token)
        .args(["--json", "ops", "list", "--server", &base])
        .output()
        .unwrap();
    refused(&ended, 3);
}

#[test]
fn a_script_confirms_the_plan_it_has_read() {
    let data = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let password = owner(data.path());
    let (_server, base) = start_server(data.path(), false);
    let run = |input: &str, args: &[&str]| person(home.path(), input, args);
    printed(&run(
        &format!("{password}\n"),
        &["auth", "login", "--server", &base],
    ));

    let call = [
        "ops",
        "call",
        "role.create",
        "--input",
        r#"{"name":"script-reader","capabilities":["system.read"]}"#,
    ];
    let planned = printed(&run("", &[&call[..], &["--plan"]].concat()));
    let plan = planned.get("output").unwrap_or(&planned);
    let id = plan["plan_id"].as_str().unwrap();
    let digest = plan["digest"].as_str().unwrap();

    // Unconfirmed, the answer names the missing step for every client.
    let error = refused(&run("", &[&call[..], &["--apply", id]].concat()), 3);
    assert_eq!(error.message, "Staff approval required");
    let guidance = error.details["guidance"].as_str().unwrap();
    assert!(guidance.contains("X-Atoll-Confirm-Plan"), "{guidance}");
    assert!(guidance.contains("--approve-plan"), "{guidance}");

    let other = "0".repeat(64);
    let wrong = run(
        "",
        &[&call[..], &["--apply", id, "--approve-plan", &other]].concat(),
    );
    let error = refused(&wrong, 3);
    assert_eq!(error.message, "Staff approval required");
    let guidance = error.details["guidance"].as_str().unwrap();
    assert!(guidance.contains("does not match this plan"), "{guidance}");
    let roles = || printed(&run("", &["ops", "call", "role.list"])).to_string();
    assert!(!roles().contains("script-reader"));
    let short = run(
        "",
        &[&call[..], &["--apply", id, "--approve-plan", "abc"]].concat(),
    );
    refused(&short, 7);

    let planned = printed(&run("", &[&call[..], &["--plan"]].concat()));
    let plan = planned.get("output").unwrap_or(&planned);
    let (id, new) = (
        plan["plan_id"].as_str().unwrap(),
        plan["digest"].as_str().unwrap(),
    );
    assert_ne!(new, digest);
    // The digest confirms exactly the input that was planned.
    let changed = [
        "ops",
        "call",
        "role.create",
        "--input",
        r#"{"name":"script-reader","capabilities":["system.read","plans.read"]}"#,
        "--apply",
        id,
        "--approve-plan",
        new,
    ];
    refused(&run("", &changed), 5);
    // An API token cannot confirm, not even with the right digest.
    let apply = [&call[..], &["--apply", id, "--approve-plan", new]].concat();
    let token = command()
        .env("ATOLL_SERVER", &base)
        .env("ATOLL_TOKEN", "not-a-token")
        .arg("--json")
        .args(&apply)
        .output()
        .unwrap();
    let error = refused(&token, 3);
    assert!(error.message.contains("staff session"), "{error}");
    assert!(!roles().contains("script-reader"));
    printed(&run(
        "",
        &[&call[..], &["--apply", id, "--approve-plan", new]].concat(),
    ));

    // The agent token command offers the same two steps.
    let expiry = atoll_types::Timestamp::now()
        .checked_add(std::time::Duration::from_secs(300))
        .unwrap()
        .to_string();
    let create = [
        "agent",
        "token",
        "create",
        "--scope",
        r#"{"namespace":"build"}"#,
        "--capability",
        "system.read",
        "--label",
        "workflow",
        "--expires-at",
        &expiry,
    ];
    let planned = printed(&run("", &[&create[..], &["--plan"]].concat()));
    let (id, digest) = (
        planned["plan_id"].as_str().unwrap(),
        planned["digest"].as_str().unwrap(),
    );
    let issued = run(
        "",
        &[&create[..], &["--apply", id, "--approve-plan", digest]].concat(),
    );
    assert!(printed(&issued)["token"].is_string());
}

#[test]
fn an_option_is_refused_where_it_would_do_nothing() {
    let output = run(&["up", "--server", "http://127.0.0.1:21700"]);
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    let leading = run(&["--server", "http://127.0.0.1:21700", "auth", "bootstrap"]);
    assert!(!leading.status.success());
}

/// Record the requests that reach a local port, and answer each with 401.
struct Listener {
    base: String,
    requests: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
}

impl Listener {
    fn start() -> Self {
        use std::io::Read;
        let socket = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
        let base = format!("http://{}", socket.local_addr().unwrap());
        let requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        // Answer as an Atoll host does that does not know the credential.
        let body = json_text(&ApiError::new(ErrorCode::Unauthorized, "Refused"));
        let answer = format!(
            "HTTP/1.1 401 Unauthorized\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        );
        let seen = requests.clone();
        // The thread ends with the test process.
        std::thread::spawn(move || {
            for stream in socket.incoming() {
                let mut stream = stream.unwrap();
                let mut buffer = [0; 4096];
                let length = stream.read(&mut buffer).unwrap_or_default();
                let text = String::from_utf8_lossy(&buffer[..length]).into_owned();
                seen.lock().unwrap().push(text);
                let _ = stream.write_all(answer.as_bytes());
            }
        });
        Self { base, requests }
    }

    fn seen(&self) -> Vec<String> {
        self.requests.lock().unwrap().clone()
    }
}

#[test]
fn a_credential_from_a_variable_goes_only_to_the_named_server() {
    let data = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let password = owner(data.path());
    let (_server, base) = start_server(data.path(), false);
    let session = signed_in(home.path(), &base, &password);
    // The saved sign-in now belongs to another host than the variables.
    let other = Listener::start();
    let path = home.path().join(".atoll/sessions.json");
    let saved = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, saved.replace(&base, &other.base)).unwrap();

    for name in ["ATOLL_SESSION", "ATOLL_TOKEN"] {
        for action in ["status", "logout"] {
            // Logout ends sessions only and does not look at a token.
            if (name, action) == ("ATOLL_TOKEN", "logout") {
                continue;
            }
            let output = command()
                .env("HOME", home.path())
                .env(name, &session)
                .args(["--json", "auth", action])
                .output()
                .unwrap();
            let error = refused(&output, 7);
            assert!(error.message.contains(name), "{error}");
            assert!(error.message.contains("--server"), "{error}");
            assert!(!json_text(&error).contains(&session));
        }
    }
    assert!(other.seen().is_empty(), "a secret went to the saved host");

    let with = |action: &str, server: &str| {
        command()
            .env("HOME", home.path())
            .env("ATOLL_SESSION", &session)
            .args(["--json", "auth", action, "--server", server])
            .output()
            .unwrap()
    };
    // A 401 for a credential from outside is an error, not "ended".
    let error = refused(&with("logout", &other.base), 3);
    assert!(error.message.contains("does not accept"), "{error}");
    assert_eq!(other.seen().len(), 1, "logout stops at the first refusal");
    assert_eq!(
        printed(&with("status", &base))["credential"],
        "ATOLL_SESSION"
    );
    assert_eq!(printed(&with("logout", &base))["ended_on_host"], true);
    refused(&with("logout", &base), 3);
}

fn json_text(error: &ApiError) -> String {
    serde_json::to_string(error).unwrap()
}

/// Sign in and return the saved session secret.
fn signed_in(home: &std::path::Path, base: &str, password: &str) -> String {
    let login = ["auth", "login", "--server", base];
    printed(&person(home, &format!("{password}\n"), &login));
    let saved = std::fs::read(home.join(".atoll/sessions.json")).unwrap();
    let saved: Value = serde_json::from_slice(&saved).unwrap();
    saved["sessions"][base]["token"]
        .as_str()
        .unwrap()
        .to_owned()
}

#[test]
fn a_configured_proxy_never_sees_plain_http() {
    let data = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let password = owner(data.path());
    let (_server, base) = start_server(data.path(), false);
    let proxy = Listener::start();
    let run = |args: &[&str]| {
        let mut command = command();
        for name in ["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY"] {
            command.env(name, &proxy.base);
            command.env(name.to_lowercase(), &proxy.base);
        }
        command.env_remove("NO_PROXY").env_remove("no_proxy");
        let mut child = command
            .env("HOME", home.path())
            .arg("--json")
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let _ = writeln!(child.stdin.take().unwrap(), "{password}");
        child.wait_with_output().unwrap()
    };
    let login = run(&["auth", "login", "--server", &base]);
    assert!(proxy.seen().is_empty(), "the proxy received the sign-in");
    printed(&login);
    printed(&run(&["ops", "list"]));
    assert!(proxy.seen().is_empty(), "the proxy received the session");

    // The same proxy does serve HTTPS, so the variables above took effect.
    let remote = run(&["ops", "list", "--server", "https://atoll.invalid"]);
    assert!(!remote.status.success());
    let seen = proxy.seen();
    assert!(!seen.is_empty(), "HTTPS did not use the proxy");
    assert!(
        seen.iter()
            .all(|r| r.starts_with("CONNECT atoll.invalid:443"))
    );
}

#[test]
fn a_second_sign_in_ends_the_session_it_replaces() {
    let data = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let password = owner(data.path());
    let (_server, base) = start_server(data.path(), false);
    let first = signed_in(home.path(), &base, &password);
    let second = signed_in(home.path(), &base, &password);
    assert_ne!(first, second);
    let list = |session: &str| {
        command()
            .env("ATOLL_SESSION", session)
            .args(["--json", "ops", "list", "--server", &base])
            .output()
            .unwrap()
    };
    refused(&list(&first), 3);
    printed(&list(&second));
}

#[test]
fn a_command_that_looks_local_names_the_host_it_could_not_reach() {
    let data = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let password = owner(data.path());
    let (server, base) = start_server(data.path(), false);
    signed_in(home.path(), &base, &password);
    let commands = [
        &["ops", "list"][..],
        &["ops", "describe", "system.info"],
        &["system", "info"],
    ];
    drop(server);
    for args in commands {
        let error = refused(&person(home.path(), "", args), 6);
        assert!(error.message.contains(&base), "{error}");
        let guidance = error.details["guidance"].as_str().unwrap();
        assert!(guidance.contains("--server"), "{guidance}");
    }
    std::fs::write(home.path().join(".atoll/sessions.json"), "{").unwrap();
    for args in commands {
        let error = refused(&person(home.path(), "", args), 7);
        assert!(error.message.contains("sessions.json"), "{error}");
    }
}

#[cfg(unix)]
#[test]
fn a_sign_in_never_guesses_the_server_when_the_file_cannot_be_trusted() {
    use std::os::unix::fs::PermissionsExt;

    let data = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let password = owner(data.path());
    let (_server, base) = start_server(data.path(), false);
    signed_in(home.path(), &base, &password);
    let path = home.path().join(".atoll/sessions.json");
    let login = |args: &[&str]| {
        let args = [&["auth", "login"][..], args].concat();
        person(home.path(), &format!("{password}\n"), &args)
    };

    // An exposed file still says where the last sign-in was.
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(printed(&login(&[]))["server"], json!(base));
    let mode = std::fs::metadata(&path).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);

    // A damaged one does not, and neither does one that cannot be read.
    std::fs::write(&path, "{").unwrap();
    let error = refused(&login(&[]), 7);
    assert!(error.message.contains("--server"), "{error}");
    assert!(error.message.contains("ATOLL_SERVER"), "{error}");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "{");
    std::fs::remove_file(&path).unwrap();
    std::fs::create_dir(&path).unwrap();
    let error = refused(&login(&[]), 7);
    assert!(error.message.contains("--server"), "{error}");
    std::fs::remove_dir(&path).unwrap();

    std::fs::write(&path, "{").unwrap();
    let result = printed(&login(&["--server", &base]));
    assert_eq!(result["server"], json!(base));
    let lost = result["sessions_not_kept"].as_str().unwrap();
    assert!(lost.contains("all other servers"), "{lost}");
}

#[test]
fn the_advice_for_a_refused_variable_does_not_lead_back_to_it() {
    let data = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let password = owner(data.path());
    let (_server, base) = start_server(data.path(), false);
    let expired = signed_in(home.path(), &base, &password);
    // The second sign-in ends the first session.
    signed_in(home.path(), &base, &password);
    let with = |name: &str, value: &str, args: &[&str]| {
        command()
            .env("HOME", home.path())
            .env("ATOLL_SERVER", &base)
            .env(name, value)
            .arg("--json")
            .args(args)
            .output()
            .unwrap()
    };
    let guidance = |output: &Output| {
        let error = refused(output, 3);
        error.details["guidance"].as_str().unwrap().to_owned()
    };
    for args in [
        &["auth", "status"][..],
        &["auth", "logout"],
        &["ops", "list"],
    ] {
        let text = guidance(&with("ATOLL_SESSION", &expired, args));
        assert!(
            text.contains("Replace the credential in ATOLL_SESSION"),
            "{text}"
        );
        assert!(text.contains("Unset it"), "{text}");
    }
    let id = PlanId::generate().to_string();
    let digest = "0".repeat(64);
    let apply = [
        "ops",
        "call",
        "role.create",
        "--input",
        "{}",
        "--apply",
        &id,
        "--approve-plan",
        &digest,
    ];
    let text = guidance(&with("ATOLL_TOKEN", "unused", &apply));
    assert!(text.starts_with("Unset ATOLL_TOKEN first"), "{text}");
    // Following the advice works: the saved sign-in is still good.
    printed(&person(home.path(), "", &["ops", "list"]));
}

#[test]
fn a_sign_in_that_waits_for_the_password_keeps_what_others_saved() {
    let (first, second) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let home = tempfile::tempdir().unwrap();
    let passwords = (owner(first.path()), owner(second.path()));
    let (_first, first) = start_server(first.path(), false);
    let (_second, second) = start_server(second.path(), false);
    let mut waiting = command()
        .env("HOME", home.path())
        .args(["--json", "auth", "login", "--server", &first])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // Let it get to the password. The result must be the same if it does not.
    std::thread::sleep(std::time::Duration::from_secs(1));
    signed_in(home.path(), &second, &passwords.1);
    writeln!(waiting.stdin.take().unwrap(), "{}", passwords.0).unwrap();
    printed(&waiting.wait_with_output().unwrap());
    for server in [&first, &second] {
        let status = person(home.path(), "", &["auth", "status", "--server", server]);
        assert_eq!(printed(&status)["server"], json!(server));
    }
}

#[test]
fn a_list_without_a_network_says_what_it_leaves_out() {
    let data = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let password = owner(data.path());
    let (_server, base) = start_server(data.path(), false);
    signed_in(home.path(), &base, &password);
    let run = |args: &[&str]| person(home.path(), "", args);
    let last = |args: &[&str]| {
        let output = command()
            .env("HOME", home.path())
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let text = String::from_utf8(output.stdout).unwrap();
        text.lines().last().unwrap().to_owned()
    };
    assert!(last(&["ops", "list"]).contains("network.create"));

    let input = r#"{"name":"list","budget":{"cpu_millis":1000,"memory_mib":1024}}"#;
    let create = ["ops", "call", "network.create", "--input", input];
    let plan = printed(&run(&[&create[..], &["--plan"]].concat()));
    let id = plan["output"]["plan_id"].as_str().unwrap();
    let digest = plan["output"]["digest"].as_str().unwrap();
    let apply = [&create[..], &["--apply", id, "--approve-plan", digest]].concat();
    let network = printed(&run(&apply))["output"]["id"].clone();
    let scope = json!({ "network": network }).to_string();

    let names = |args: &[&str]| -> Vec<String> {
        let list = printed(&run(args));
        let name = |op: &Value| op["name"].as_str().unwrap().to_owned();
        list.as_array().unwrap().iter().map(name).collect()
    };
    let all = names(&["ops", "list"]);
    let scoped = names(&["ops", "list", "--scope", &scope]);
    let hidden = scoped.iter().filter(|name| !all.contains(name)).count();
    assert!(scoped.iter().any(|name| name == "player.resolve"));
    assert!(!all.iter().any(|name| name == "player.resolve"));
    assert_eq!(
        last(&["ops", "list"]),
        format!("{hidden} more operations need a network. Add --scope '{scope}' to see them")
    );
    assert!(!last(&["ops", "list", "--scope", &scope]).contains("--scope"));

    let error = refused(&run(&["ops", "call", "instance.list"]), 7);
    assert_eq!(error.message, "Missing required field `network_id`");
    let form = error.details["guidance"].as_str().unwrap();
    assert!(form.contains(r#"{"network_id":"<string>"}"#), "{form}");
}

#[cfg(unix)]
#[test]
fn a_password_never_goes_to_a_server_that_others_could_have_named() {
    use std::os::unix::fs::PermissionsExt;

    let data = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let password = owner(data.path());
    let (_server, base) = start_server(data.path(), false);
    let other = Listener::start();
    let dir = home.path().join(".atoll");
    let path = dir.join("sessions.json");
    let mode = |path: &std::path::Path, mode: u32| {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    let login = |args: &[&str]| {
        let args = [&["auth", "login"][..], args].concat();
        person(home.path(), &format!("{password}\n"), &args)
    };
    std::fs::create_dir(&dir).unwrap();
    let planted = json!({"current": other.base, "sessions": {}}).to_string();
    for (of_dir, of_file) in [
        (0o700, 0o666),
        (0o700, 0o620),
        (0o777, 0o600),
        (0o770, 0o644),
    ] {
        std::fs::write(&path, &planted).unwrap();
        mode(&path, of_file);
        mode(&dir, of_dir);
        let error = refused(&login(&[]), 7);
        assert!(error.message.contains("Other users can change"), "{error}");
        assert!(error.message.contains("--server"), "{error}");
        assert!(error.message.contains("ATOLL_SERVER"), "{error}");
    }
    // Somebody may also have removed the file.
    std::fs::remove_file(&path).unwrap();
    refused(&login(&[]), 7);
    assert!(other.seen().is_empty());

    mode(&dir, 0o700);
    std::fs::write(&path, &planted).unwrap();
    mode(&path, 0o666);
    assert_eq!(printed(&login(&["--server", &base]))["server"], json!(base));
    // The new file is private, so its server counts again.
    assert_eq!(printed(&login(&[]))["server"], json!(base));
    assert!(other.seen().is_empty());
}

#[test]
fn beacon_quests_reports_exactly_what_is_still_missing() {
    let folder = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../examples/parts/beacon-quests"
    );
    let result = run(&["part", "check", folder]);
    assert!(result.status.success(), "{result:?}");
    let report: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(report["id"], "trail.beacon_quests");
    assert_eq!(
        report["available"],
        json!([
            "Check Studio page descriptions",
            "Check content schemas and reference paths",
            "Check recipe connections",
            "Check service component exports",
            "Check the folder and verify file digests",
            "Deliver custom types and nested references to servers",
            "Install, update and remove parts",
            "Load texts and pack files from parts",
            "Register operations from parts",
            "Subscribe to declared public events by name"
        ])
    );
    // Remove a line only with a passing acceptance test for that host path.
    assert_eq!(
        report["pending"],
        json!([
            "Deliver custom types to running games and services",
            "Evaluate facts from permitted records",
            "Open contributed pages and forms in Studio",
            "Publish events from running services",
            "Read records in bounded pages",
            "Run operations with part services",
            "Run recipes",
            "Run services on network events",
            "Store progress and settle rewards once per enrolment"
        ])
    );
    let human = command().args(["part", "check", folder]).output().unwrap();
    assert!(human.status.success(), "{human:?}");
    let text = String::from_utf8(human.stdout).unwrap();
    assert!(text.contains("Available now") && text.contains("Not yet available"));
    let lock = run(&["part", "check", folder, "--lock"]);
    assert!(lock.status.success(), "{lock:?}");
    assert_eq!(
        lock.stdout,
        std::fs::read(std::path::Path::new(folder).join("part.lock")).unwrap()
    );
}

#[test]
fn part_check_reports_each_file_and_line_and_fails_without_writing() {
    let folder = tempfile::tempdir().unwrap();
    let result = command()
        .args(["part", "check"])
        .arg(folder.path())
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(7));
    assert!(
        String::from_utf8(result.stderr)
            .unwrap()
            .contains("part.toml:1:")
    );
    let json = run(&["part", "check", folder.path().to_str().unwrap()]);
    assert_eq!(json.status.code(), Some(7));
    let problem: Value = serde_json::from_slice(&json.stderr).unwrap();
    assert_eq!(problem["problems"][0]["file"], "part.toml");
    assert_eq!(problem["problems"][0]["line"], 1);
    assert_eq!(std::fs::read_dir(folder.path()).unwrap().count(), 0);
}
