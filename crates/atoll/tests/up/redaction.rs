//! PL-026. A single set of synthetic markers crosses the packaged adapters.
//! Do not put a rejected value or an unfiltered transcript in a test failure.

use std::collections::BTreeSet;

use super::*;

struct Markers {
    line: String,
    protected: Vec<String>,
}

impl Markers {
    fn new() -> Self {
        let token = format!("{}{}", OperationId::generate(), OperationId::generate());
        let mail = format!("{}{}example.invalid", OperationId::generate(), '@');
        let peer = Ipv4Addr::new(192, 0, 2, 41).to_string();
        let chat = format!("private words {}", OperationId::generate());
        Self {
            line: format!("token={token} {mail} {peer} chat={chat}"),
            protected: vec![token, mail, peer, chat],
        }
    }

    fn check(&self, source: &'static str, text: &str) -> Result<()> {
        for (index, marker) in self.protected.iter().enumerate() {
            ensure!(
                !text.contains(marker),
                "protected value {index} in {source}"
            );
        }
        Ok(())
    }

    fn invalid(&self, source: &'static str, reply: &Value) -> Result<()> {
        self.check(source, &reply.to_string())?;
        ensure!(
            reply["code"] == "invalid_input",
            "expected validation failure from {source}"
        );
        ensure!(
            reply["details"]["trace_id"].is_string(),
            "missing trace from {source}"
        );
        Ok(())
    }

    fn mcp(&self, source: &'static str, reply: &Value) -> Result<()> {
        self.check(source, &reply.to_string())?;
        ensure!(
            reply["id"] == 2 && reply["result"]["isError"] == true,
            "expected tool failure from {source}"
        );
        self.invalid(source, &reply["result"]["structuredContent"])
    }
}

// Discover production dependencies independently of the exercises below.
// Include both direct operation adapters and clients of the wire protocols.
// A new adapter crate must route these markers and name itself at that call.
fn coverage(exercised: BTreeSet<&str>) -> Result<()> {
    let mut adapters = BTreeSet::new();
    for entry in fs::read_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join(".."))? {
        let path = entry?.path().join("Cargo.toml");
        if !path.is_file() {
            continue;
        }
        let manifest: toml::Table = toml::from_str(&fs::read_to_string(path)?)?;
        let name = manifest["package"]["name"]
            .as_str()
            .context("missing crate name")?;
        // These supply registry handlers only, without an external transport.
        if matches!(name, "atoll-auth" | "atoll-build") {
            continue;
        }
        let targets = manifest
            .get("target")
            .and_then(toml::Value::as_table)
            .into_iter()
            .flat_map(|targets| targets.values())
            .filter_map(toml::Value::as_table);
        let mut deps = std::iter::once(&manifest)
            .chain(targets)
            .filter_map(|table| table.get("dependencies")?.as_table())
            .flat_map(|table| table.iter());
        if deps.any(|(key, dep)| {
            let dependency = dep
                .get("package")
                .and_then(toml::Value::as_str)
                .unwrap_or(key);
            matches!(
                dependency,
                "atoll-ops"
                    | "atoll-client"
                    | "atoll-api"
                    | "atoll-mcp"
                    | "atoll-wire"
                    | "atoll-proxy"
                    | "atoll-server"
            )
        }) {
            adapters.insert(name.to_owned());
        }
    }
    assert_eq!(
        adapters,
        exercised.into_iter().map(str::to_owned).collect(),
        "register each new transport in the disclosure test"
    );
    Ok(())
}

async fn management(
    data: &Path,
    ready: &Ready,
    owner: &Client,
    session: &str,
    markers: &mut Markers,
) -> Result<()> {
    let origin = ready.origin();
    let scope = Scope::Network(ready.network_id);
    let agent = ready.agent(owner).await?;
    let token = change(
        owner,
        "token.create",
        json!({
            "kind":"api", "scope":scope, "label":"test", "capabilities":["network.read"],
            "expires_at":Timestamp::now().checked_add(Duration::from_secs(600))
        }),
    )
    .await?;
    let api = token["token"].as_str().context("missing delegation")?;
    markers
        .protected
        .extend([api.to_owned(), agent.clone(), session.to_owned()]);
    let http = reqwest::Client::builder()
        .no_proxy()
        .timeout(WAIT)
        .build()?;
    let input = json!({"network_id":markers.line});
    let rest = http
        .post(format!("{origin}/v1/operations/instance.list"))
        .bearer_auth(api)
        .header("x-atoll-scope", json!(scope).to_string())
        .json(&json!({"input":input}))
        .send()
        .await?;
    ensure!(rest.status() == reqwest::StatusCode::BAD_REQUEST);
    markers.invalid("REST error", &rest.json().await?)?;

    // Studio uses the same session and typed client, without a bearer token.
    let studio = owner
        .read::<Value>("instance.list", &input)
        .await
        .err()
        .context("Studio accepted an invalid ID")?;
    markers.invalid("Studio error", &json!(studio))?;
    let mut cli = atoll()
        .args(["--json", "--server", &origin, "--scope"])
        .arg(json!(scope).to_string())
        .args(["ops", "call", "instance.list", "--input", "-"])
        .env("ATOLL_SESSION", session)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    cli.stdin
        .take()
        .context("CLI input")?
        .write_all(&serde_json::to_vec(&input)?)
        .await?;
    let output = timeout(WAIT, cli.wait_with_output()).await??;
    ensure!(!output.status.success());
    markers.check("CLI stdout", &String::from_utf8_lossy(&output.stdout))?;
    markers.check("CLI stderr", &String::from_utf8_lossy(&output.stderr))?;
    markers.invalid("CLI error", &serde_json::from_slice(&output.stderr)?)?;

    const VERSION: &str = "2025-11-25";
    let profile = data.join("client.toml");
    fs::write(
        &profile,
        format!(
            r#"
        audience = "agent"
        token_env = "ATOLL_TEST_AGENT"
        scope = {{ network = "{}" }}
        server = "{origin}"
    "#,
            ready.network_id
        ),
    )?;
    let stderr = data.join("stdio.log");
    let mut mcp = atoll()
        .args(["mcp", "--stdio", "--profile"])
        .arg(profile)
        .env("ATOLL_TEST_AGENT", &agent)
        .env("RUST_LOG", "trace")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(fs::File::create(&stderr)?)
        .spawn()?;
    let mut send = mcp.stdin.take().context("MCP input")?;
    let mut receive = BufReader::new(mcp.stdout.take().context("MCP output")?).lines();
    for frame in [
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{
            "protocolVersion":VERSION, "capabilities":{}, "clientInfo":{"name":markers.line,"version":"1"}
        }}),
        json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
        json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{
            "name":"instance_list","arguments":input
        }}),
    ] {
        let response = http
            .post(format!("{origin}/v1/mcp"))
            .header("accept", "application/json, text/event-stream")
            .header("x-atoll-scope", json!(scope).to_string())
            .header("mcp-protocol-version", VERSION)
            .bearer_auth(&agent)
            .json(&frame)
            .send()
            .await?
            .error_for_status()?;
        send.write_all(format!("{frame}\n").as_bytes()).await?;
        if frame.get("id").is_none() {
            ensure!(response.status() == reqwest::StatusCode::ACCEPTED);
            continue;
        }
        let line = timeout(WAIT, receive.next_line())
            .await??
            .context("MCP exited early")?;
        for (source, reply) in [
            ("MCP HTTP", response.json::<Value>().await?),
            ("MCP stdio", serde_json::from_str(&line)?),
        ] {
            if frame["id"] == 1 {
                markers.check(source, &reply.to_string())?;
                ensure!(reply["result"]["capabilities"]["tools"].is_object());
            } else {
                markers.mcp(source, &reply)?;
            }
        }
    }
    drop(send);
    ensure!(timeout(WAIT, mcp.wait()).await??.success());
    ensure!(receive.next_line().await?.is_none());
    markers.check("MCP diagnostics", &fs::read_to_string(stderr)?)?;

    let audit = owner
        .read::<Value>(
            "audit.export",
            &json!({"operation":"instance.list",
        "outcome":"failed", "limit":100}),
        )
        .await?
        .output;
    markers.check("audit export", &audit.to_string())?;
    let rows = audit["items"].as_array().context("missing audit export")?;
    ensure!(
        rows.iter()
            .any(|row| row["metadata"]["request"]["surface"] == "mcp"
                && row["metadata"]["request"]["params"]["network_id"] == "[redacted]"),
        "missing failed MCP call in audit export"
    );
    Ok(())
}

async fn server(ready: &Ready, owner: &Client, dir: &Path, markers: &mut Markers) -> Result<()> {
    let live = ready.instance(owner, "allocated").await?;
    markers.check("server metrics", &live["runtime"]["metrics"].to_string())?;
    ensure!(live["runtime"]["metrics"]["players"] == 1);
    let mut target = json!({
        "network_id":ready.network_id, "group_id":ready.group_id, "instance_id":live["id"]
    });
    let logs = json!({"network_id":ready.network_id,"group_id":ready.group_id,
        "instance_id":live["id"], "filter":{}});
    let mut command = target.clone();
    command["generation"] = live["generation"].clone();
    // Unknown verbs used to be interpolated into the parser's warning. Pick
    // an ordinary short value that no credential detector would recognize.
    let verb = OperationId::generate().to_string();
    command["command"] = json!(format!("game {verb} 1"));
    markers.protected.push(verb);
    let rejection = change(owner, "instance.console.send", command.clone()).await?;
    markers.check("rejected command receipt", &rejection.to_string())?;
    command["command"] = json!(format!("say diagnostic-sentinel {}", markers.line));
    let receipt = change(owner, "instance.console.send", command).await?;
    markers.check("console receipt", &receipt.to_string())?;
    // These are the very lines from which Studio assembles a log download.
    timeout(WAIT, async {
        loop {
            let page = owner.read::<Value>("instance.logs", &logs).await?.output;
            markers.check("log download", &page.to_string())?;
            let lines = page["lines"].to_string();
            if lines.contains("diagnostic-sentinel") && lines.contains("game command rejected") {
                ensure!(page["redacted"] == true);
                return anyhow::Ok(());
            }
            sleep(Duration::from_millis(250)).await;
        }
    })
    .await
    .context("waiting for protected console output")??;
    let sample = "diagnostics.txt";
    fs::write(
        dir.with_file_name("data").join(sample),
        format!("safe {}", markers.line),
    )?;
    target["path"] = json!(sample);
    let file = owner
        .read::<Value>("instance.files.read", &target)
        .await?
        .output;
    markers.check("workspace download", &file.to_string())?;
    ensure!(
        file["redacted"] == true
            && file["text"]
                .as_str()
                .is_some_and(|s| s.starts_with("safe "))
    );
    Ok(())
}

// The default Rust panic hook prints its payload even with no tracing
// subscriber. Exercise our binaries' hook in a separate test process.
async fn crash(data: &Path, markers: &Markers) -> Result<()> {
    let path = data.join("panic.log");
    let child = Command::new(std::env::current_exe()?)
        .env_clear()
        .current_dir(data)
        .env("ATOLL_TEST_PANIC", &markers.line)
        .args([
            "--exact",
            "redaction::protected_input_stays_out_of_diagnostics",
            "--nocapture",
        ])
        .stdout(Stdio::piped())
        .stderr(fs::File::create(&path)?)
        .kill_on_drop(true)
        .spawn()?
        .wait_with_output()
        .await?;
    ensure!(!child.status.success());
    let report = fs::read_to_string(path)?;
    ensure!(report.contains("Atoll panic at"));
    markers.check("panic report", &report)?;
    markers.check("crash stdout", &String::from_utf8_lossy(&child.stdout))
}

#[tokio::test]
async fn protected_input_stays_out_of_diagnostics() -> Result<()> {
    if let Ok(payload) = std::env::var("ATOLL_TEST_PANIC") {
        atoll_ops::instances::install_panic_hook();
        panic!("{payload}");
    }
    let root = tempfile::tempdir()?;
    let data = root.path();
    let mut markers = Markers::new();
    crash(data, &markers).await?;
    let password = bootstrap(data, true).await?;
    markers.protected.push(password.clone());
    let log = data.join("controller.log");
    let stats = data.join("proxy.prom");
    let (mut command, _fixture) = up(data, true, true)?;
    command
        .env("ATOLL_STATS_FILE", &stats)
        .env("RUST_LOG", "warn,atoll=info,atoll_proxy=debug,rmcp=trace");
    let (network, ready) =
        Network::launch(command, true, &[], fs::File::create(&log)?.into()).await?;
    let session = ready.session(&password).await?;
    let owner = Client::new(&ready.origin())?.cookie(session.clone());
    management(data, &ready, &owner, &session, &mut markers).await?;
    let mut exercised = BTreeSet::from(["atoll", "atoll-api", "atoll-mcp", "atoll-studio"]);

    let mut bot = Bot::connect(ready.public, BotOptions::default()).await?;
    lobby_echo(&ready, &owner, &mut bot, &markers.line).await?;
    exercised.extend(["atoll-proxy", "atoll-testkit"]);
    let (dir, generation, monitor, pid) = lobby(data, &ready)?;
    server(&ready, &owner, &dir, &mut markers).await?;
    exercised.extend(["atoll-node", "atoll-server", "atoll-pumpkin"]);
    coverage(exercised)?;

    timeout(WAIT, async {
        loop {
            if let Ok(metrics) = fs::read_to_string(&stats)
                && metrics.contains("atoll_proxy_logins_total 1\n")
            {
                markers.check("proxy counters and metric labels", &metrics)?;
                return anyhow::Ok(());
            }
            sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .context("waiting for a proxy scrape after login")??;

    // Crash only the server in this test's own process tree. The embedded
    // server's crash artifact is the exit receipt in the monitor's status.
    let system = processes();
    let child = system.process(pid).context("missing test server")?;
    ensure!(tree(&system, network.pid()).contains(&monitor) && child.parent() == Some(monitor));
    ensure!(child.kill_with(Signal::Kill) == Some(true));
    drop(bot);
    timeout(WAIT, async {
        loop {
            if !exit_receipt(&dir)?.is_null() {
                return anyhow::Ok(());
            }
            sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .context("waiting for the server crash receipt")??;
    ensure!(exit_receipt(&dir)? == "process_exit");
    // Shutdown reports every crash it is the first to see. Let the node
    // report this one and replace the server before stopping the network.
    timeout(WAIT, async {
        while ready.instance(&owner, "ready").await?["generation"].as_u64() <= Some(generation) {
            sleep(Duration::from_millis(100)).await;
        }
        anyhow::Ok(())
    })
    .await
    .context("waiting for the replacement server")??;
    network.shutdown().await?;
    markers.check(
        "server crash receipt",
        &fs::read_to_string(dir.join("status.json"))?,
    )?;
    let traces = fs::read_to_string(log)?;
    ensure!(traces.contains("Entered play"), "missing proxy trace");
    markers.check("controller and proxy traces", &traces)?;
    let mut saw_console = false;
    for file in fs::read_dir(&dir)? {
        let path = file?.path();
        if path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|name| name.starts_with("stdout.log") || name.starts_with("stderr.log"))
        {
            let bytes = fs::read(path)?;
            let text = String::from_utf8_lossy(&bytes);
            saw_console |= text.contains("diagnostic-sentinel");
            markers.check("server logs on disk", &text)?;
        }
    }
    ensure!(saw_console, "server never wrote a console response");
    Ok(())
}
