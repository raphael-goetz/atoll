//! A network credential can stage a folder and request a switch. A person
//! on a separate staff session must approve exactly what MCP will apply.

use base64::{Engine, engine::general_purpose::STANDARD};

use super::*;

/// Exercise the regular folder upload, review and activation path. Wait for
/// the committed list before starting the same idle interval as the baseline.
async fn install_idle(owner: &Client, count: usize) -> Result<()> {
    for i in 0..count {
        let manifest = format!(
            r#"
format = 1
id = "idle.provider_{i}"
version = "1.0.0"
host = "^1"
provide = [{{id="idle.words_{i}", kind="texts", file="en.json"}}]
"#
        );
        let files = std::collections::BTreeMap::from([
            ("part.toml".into(), manifest.into_bytes()),
            ("en.json".into(), br#"{"hello":"Welcome"}"#.to_vec()),
        ]);
        let bytes = atoll_part::encode_folder(&files)?;
        let receipt: Value = owner.upload("part", None, bytes).await?;
        let installed = change(owner, "part.install", json!({"upload":receipt["upload"]})).await?;
        ensure!(installed["enabled"] == true);
    }
    let list = owner.read::<Value>("part.list", &json!({})).await?.output;
    ensure!(
        list["items"]
            .as_array()
            .is_some_and(|items| items.len() == count)
    );
    Ok(())
}

// The same running network, before and after. An unoptimized build holds more
// than the target of a release by itself, so only the difference is a claim.
#[tokio::test]
#[ignore = "Measures five idle minutes, installs a hundred parts and measures again"]
async fn a_hundred_idle_parts_add_less_than_64_mib() -> Result<()> {
    let data = tempfile::tempdir()?;
    let password = bootstrap(data.path(), true).await?;
    let (network, ready) = Network::start(data.path(), false).await?;
    stop_worlds(&ready, &password).await?;
    let before = idle_memory(&network, &ready).await?;
    let owner = ready
        .studio(&password)
        .await?
        .with_scope(Scope::Network(ready.network_id));
    install_idle(&owner, 100).await?;
    drop(owner);
    let after = idle_memory(&network, &ready).await?;
    let added = after.saturating_sub(before);
    println!(
        "A hundred idle parts added {:.2} MiB",
        added as f64 / 1048576.0
    );
    ensure!(
        added < 64 << 20,
        "A hundred idle parts added {} MiB",
        added >> 20
    );
    network.shutdown().await
}

struct Agent {
    request: reqwest::RequestBuilder,
    staff: Client,
}

impl Agent {
    async fn call(&self, name: &str, arguments: Value) -> Result<Value> {
        let reply = self
            .request
            .try_clone()
            .context("MCP request")?
            .json(&json!({"jsonrpc":"2.0","id":1,"method":"tools/call",
                "params":{"name":name,"arguments":arguments}}))
            .send()
            .await?
            .error_for_status()?
            .json::<Value>()
            .await?;
        let result = &reply["result"];
        ensure!(
            result["isError"] != true && result["structuredContent"].is_object(),
            "{name} did not return a result ({})",
            result["structuredContent"]["code"]
        );
        Ok(result["structuredContent"].clone())
    }

    async fn edit(&self, name: &str, mut input: Value) -> Result<Value> {
        input["mode"] = json!("plan");
        let plan = self.call(name, input.clone()).await?;
        if name.starts_with("part_") {
            ensure!(
                plan["impact"]["changes"]["blocked"] == json!([]),
                "{name} blocked"
            );
            change(
                &self.staff,
                "plan.approve",
                json!({
                    "plan_id":plan["plan_id"], "digest":plan["digest"]
                }),
            )
            .await?;
        }
        input["mode"] = json!("apply");
        input["plan_id"] = plan["plan_id"].clone();
        input["approval_token"] = plan["approval_token"].clone();
        self.call(name, input).await
    }

    async fn upload(&self, bytes: Vec<u8>) -> Result<Value> {
        let opened = self
            .edit("upload_begin", json!({"kind":"part","size":bytes.len()}))
            .await?;
        let upload = &opened["upload"];
        let mut offset = 0;
        for chunk in bytes.chunks(64 * 1024) {
            self.edit(
                "upload_append",
                json!({
                    "upload":upload,"offset":offset,"data_base64":STANDARD.encode(chunk)
                }),
            )
            .await?;
            offset += chunk.len();
        }
        let receipt = self.edit("upload_finish", json!({"upload":upload})).await?;
        ensure!(receipt["upload"] == *upload);
        Ok(upload.clone())
    }
}

#[tokio::test]
async fn beacon_quests_mcp_and_staff_share_one_reviewed_set() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let password = bootstrap(dir.path(), true).await?;
    let (network, ready) = Network::start(dir.path(), true).await?;
    let scope = Scope::Network(ready.network_id);
    let owner = ready.studio(&password).await?;
    let issued = change(&owner, "token.create", json!({
        "kind":"agent", "scope":scope, "label":"test",
        "capabilities":["parts.read","parts.manage","plans.read","content.read","cms.write",
            "cms.review","content.publish","interactions.read","rewards.settle","events.publish","messages.send"],
        "expires_at":Timestamp::now().checked_add(Duration::from_secs(600))
    })).await?;
    let agent = Agent {
        request: reqwest::Client::builder()
            .no_proxy()
            .timeout(WAIT)
            .build()?
            .post(format!("{}/v1/mcp", ready.origin()))
            .header("accept", "application/json, text/event-stream")
            .header("mcp-protocol-version", "2025-11-25")
            .header("x-atoll-scope", json!(scope).to_string())
            .bearer_auth(issued["token"].as_str().context("missing delegation")?),
        staff: owner.with_scope(scope),
    };
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/parts/beacon-quests");
    let mut files =
        atoll_part::read_folder(&folder).map_err(|_| anyhow::anyhow!("read the quest folder"))?;
    let stage = |files: &std::collections::BTreeMap<String, Vec<u8>>| {
        atoll_part::encode_folder(files).map_err(|_| anyhow::anyhow!("encode the quest folder"))
    };
    let upload = agent.upload(stage(&files)?).await?;
    let id = "trail.beacon_quests";
    let installed = agent.edit("part_install", json!({"upload":upload})).await?;
    ensure!(installed["id"] == id && installed["enabled"] == true);
    // This consumer pins an exact quest version, so neither folder can
    // move ahead of the other. The staff review has to cover both.
    let client = "trail.journal";
    let journal = |version: &str| {
        let manifest = format!(
            r#"
format = 1
id = "{client}"
version = "{version}"
host = "^1"
require = [{{id="{id}",version="={version}"}}]
provide = [{{id="trail.journal_text",kind="texts",file="en.json"}}]
"#
        );
        stage(&std::collections::BTreeMap::from([
            ("part.toml".into(), manifest.into_bytes()),
            ("en.json".into(), br#"{"heading":"Journal"}"#.to_vec()),
        ]))
    };
    let upload = agent.upload(journal("1.0.0")?).await?;
    let dependent = agent.edit("part_install", json!({"upload":upload})).await?;
    let generation = dependent["generation"]
        .as_u64()
        .context("missing generation")?;
    files.remove("part.lock");
    let header = std::str::from_utf8(&files["part.toml"])?.replacen("1.0.0", "1.1.0", 1);
    files.insert("part.toml".into(), header.into_bytes());
    let upload = agent.upload(stage(&files)?).await?;
    let blocked = agent
        .call(
            "part_update",
            json!({"mode":"plan","upload":upload,"id":id}),
        )
        .await?;
    ensure!(
        blocked["impact"]["changes"]["blocked"]
            .to_string()
            .contains(id)
    );
    let companion = agent.upload(journal("1.1.0")?).await?;
    let switched = agent
        .edit(
            "part_update",
            json!({"upload":upload,"id":id,"together":[companion]}),
        )
        .await?;
    ensure!(switched["generation"] == generation + 1);
    let joined = agent
        .staff
        .read::<Value>("part.inspect", &json!({"id":client}))
        .await?
        .output;
    ensure!(joined["enabled"] == true && joined["version"] == "1.1.0");
    let detail = agent.call("part_inspect", json!({"id":id})).await?;
    ensure!(detail["version"] == "1.1.0");
    agent
        .edit("part_remove", json!({"id":client,"data":"keep"}))
        .await?;
    agent.edit("part_disable", json!({"id":id})).await?;
    let list = agent
        .staff
        .read::<Value>("part.list", &json!({}))
        .await?
        .output;
    ensure!(list["items"][0]["enabled"] == false);
    agent
        .edit("part_remove", json!({"id":id,"data":"keep"}))
        .await?;
    ensure!(agent.call("part_list", json!({})).await?["items"] == json!([]));
    network.shutdown().await
}
