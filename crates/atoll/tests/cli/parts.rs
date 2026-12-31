//! Exercise the packaged terminal against the running management API.

use std::{fs, path::Path};

use atoll_client::Client;
use serde_json::{Value, json};

use super::{change, command, credentials, printed, refused, start_server};

#[tokio::test]
async fn beacon_quests_uses_the_reviewed_upload_even_when_the_folder_is_gone() {
    let data = tempfile::tempdir().unwrap();
    let (_, session, _) = credentials(data.path()).await;
    let (_server, base) = start_server(data.path(), false);
    let owner = Client::new(&base).unwrap().cookie(session.clone());
    let network = change(
        &owner,
        "network.create",
        json!({"name":"parts","budget":{"cpu_millis":1000,"memory_mib":1024}}),
    )
    .await;
    let scope = json!({"network": network["id"]}).to_string();
    let run = |args: &[&str]| {
        command()
            .env("ATOLL_SESSION", &session)
            .args(["--json", "--server", &base, "--scope", &scope, "part"])
            .args(args)
            .output()
            .unwrap()
    };
    let apply = |args: &[&str], plan: &Value| {
        let mut call = args.to_vec();
        if let Some(upload) = plan["upload"].as_str() {
            call.extend(["--upload", upload]);
        }
        call.extend([
            "--apply",
            plan["plan_id"].as_str().unwrap(),
            "--approve-plan",
            plan["digest"].as_str().unwrap(),
        ]);
        printed(&run(&call))
    };
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/parts/beacon-quests");
    let id = "trail.beacon_quests";
    let inspect = || printed(&run(&["inspect", id]));
    let plan = printed(&run(&["install", source.to_str().unwrap(), "--plan"]));
    assert!(plan["upload"].is_string());
    assert_eq!(printed(&run(&["list"]))["items"], json!([]));
    let unconfirmed = [
        "install",
        "--upload",
        plan["upload"].as_str().unwrap(),
        "--apply",
        plan["plan_id"].as_str().unwrap(),
    ];
    refused(&run(&unconfirmed), 3);
    assert_eq!(printed(&run(&["list"]))["items"], json!([]));
    let plan = printed(&run(&[
        "install",
        "--upload",
        plan["upload"].as_str().unwrap(),
        "--plan",
    ]));
    apply(&["install"], &plan);
    assert_eq!(inspect()["version"], "1.0.0");
    assert_eq!(printed(&run(&["list"]))["items"][0]["id"], id);

    // Rebuild the fixture with a new version and let the host compute a fresh lock.
    let folder = tempfile::tempdir().unwrap();
    for (name, mut bytes) in atoll_part::read_folder(&source).unwrap() {
        if name == "part.lock" {
            continue;
        }
        if name == "part.toml" {
            bytes = String::from_utf8(bytes)
                .unwrap()
                .replacen("1.0.0", "1.1.0", 1)
                .into_bytes();
        }
        let file = folder.path().join(name);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, bytes).unwrap();
    }
    let path = folder.path().canonicalize().unwrap();
    let plan = printed(&run(&["update", id, path.to_str().unwrap(), "--plan"]));
    folder.close().unwrap();
    apply(&["update", id], &plan);
    assert_eq!(inspect()["version"], "1.1.0");

    for (action, enabled) in [("disable", false), ("enable", true), ("disable", false)] {
        let plan = printed(&run(&[action, id, "--plan"]));
        apply(&[action, id], &plan);
        let part = inspect();
        assert_eq!(part["enabled"], enabled);
        assert_eq!(part["version"], "1.1.0");
    }
    refused(&run(&["remove", id, "--plan"]), 2);
    let plan = printed(&run(&["remove", id, "--keep-data", "--plan"]));
    apply(&["remove", id, "--keep-data"], &plan);
    assert_eq!(printed(&run(&["list"]))["items"], json!([]));
}
