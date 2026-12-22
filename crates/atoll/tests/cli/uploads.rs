//! Upload an asset and import a world with one command each against a host.

use std::io::Write;

use atoll_client::Client;
use atoll_types::{NetworkId, Scope};
use serde_json::{Value, json};

use super::{command, credentials, start_server};

async fn change(client: &Client, name: &str, input: Value) -> Value {
    let plan = client.plan(name, &input).await.unwrap();
    client
        .clone()
        .confirm(&plan.digest)
        .apply::<Value>(name, &input, plan.plan_id, None)
        .await
        .unwrap()
        .output
}

/// An incompressible texture of about 4 MiB, several CLI parts long.
fn noise_png() -> Vec<u8> {
    let (width, height) = (1024, 1024);
    let mut state = 0x9e37_79b9_7f4a_7c15_u64;
    let pixels: Vec<u8> = (0..width * height * 4)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 24) as u8
        })
        .collect();
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, width, height);
    encoder.set_color(png::ColorType::Rgba);
    let mut writer = encoder.write_header().unwrap();
    writer.write_image_data(&pixels).unwrap();
    writer.finish().unwrap();
    bytes
}

fn world_zip() -> Vec<u8> {
    use zip::{ZipWriter, write::SimpleFileOptions};
    let mut zip = ZipWriter::new(std::io::Cursor::new(Vec::new()));
    zip.start_file("harbor/level.dat", SimpleFileOptions::DEFAULT)
        .unwrap();
    zip.write_all(b"\x0a\0\0\x03\0\x0bDataVersion\0\0\x14\x15\0")
        .unwrap();
    zip.start_file("harbor/.atoll/CURRENT", SimpleFileOptions::DEFAULT)
        .unwrap();
    zip.write_all(b"{}").unwrap();
    zip.finish().unwrap().into_inner()
}

#[tokio::test]
async fn one_command_uploads_an_asset_and_one_imports_a_world() {
    let data = tempfile::tempdir().unwrap();
    let (_, session, _) = credentials(data.path()).await;
    let (_server, base) = start_server(data.path(), false);
    let owner = Client::new(&base).unwrap().cookie(session.clone());
    let network = change(
        &owner,
        "network.create",
        json!({"name":"cli","budget":{"cpu_millis":1000,"memory_mib":1024}}),
    )
    .await;
    let network: NetworkId = serde_json::from_value(network["id"].clone()).unwrap();
    let scope = json!({"network": network}).to_string();
    let run = |args: &[&str], file: &std::path::Path| {
        command()
            .env("ATOLL_SESSION", &session)
            .args(["--json", "--server", &base, "--scope", &scope, "ops"])
            .args(&args[..1])
            .arg(file)
            .args(&args[1..])
            .output()
            .unwrap()
    };

    let files = tempfile::tempdir().unwrap();
    let model = files.path().join("lantern.json");
    std::fs::write(
        &model,
        br#"{"parent":"minecraft:item/generated","textures":{"layer0":"cli:item/lantern"}}"#,
    )
    .unwrap();
    let uploaded = run(&["upload", "--path", "cli:models/lantern.json"], &model);
    assert!(uploaded.status.success(), "{uploaded:?}");
    let asset: Value = serde_json::from_slice(&uploaded.stdout).unwrap();
    assert_eq!(asset["path"], "cli:models/lantern.json");
    assert_eq!(asset["used_as"], "model");
    let scoped = owner.clone().with_scope(Scope::Network(network));
    let listed = scoped
        .read::<Value>("asset.list", &json!({"query":"lantern"}))
        .await
        .unwrap()
        .output;
    assert_eq!(listed["total"], 1);

    // A file of several parts arrives whole, byte for byte.
    let texture = noise_png();
    assert!(texture.len() > 3 * 1024 * 1024, "{}", texture.len());
    let noise = files.path().join("noise.png");
    std::fs::write(&noise, &texture).unwrap();
    let uploaded = run(&["upload", "--path", "cli:textures/noise.png"], &noise);
    assert!(uploaded.status.success(), "{uploaded:?}");
    let asset: Value = serde_json::from_slice(&uploaded.stdout).unwrap();
    assert_eq!(asset["size"], texture.len());
    assert_eq!(asset["hash"], blake3::hash(&texture).to_hex().as_str());

    // A taken path says how to overwrite it, and the flag does.
    let taken = run(&["upload", "--path", "cli:textures/noise.png"], &noise);
    assert!(!taken.status.success());
    let message = String::from_utf8_lossy(&taken.stderr).into_owned()
        + &String::from_utf8_lossy(&taken.stdout);
    assert!(message.contains("cli:textures/noise.png"), "{message}");
    assert!(message.contains("--replace"), "{message}");
    let again = run(
        &["upload", "--path", "cli:textures/noise.png", "--replace"],
        &noise,
    );
    assert!(again.status.success(), "{again:?}");

    // A wrong kind is refused with the reason and exits nonzero.
    let refused = run(&["upload", "--path", "cli:sounds/lantern.ogg"], &model);
    assert!(!refused.status.success());
    assert!(!String::from_utf8_lossy(&refused.stderr).contains(&session));

    let zip = files.path().join("harbor.zip");
    std::fs::write(&zip, world_zip()).unwrap();
    let imported = run(&["import-world", "--name", "Harbor"], &zip);
    assert!(imported.status.success(), "{imported:?}");
    assert!(
        String::from_utf8_lossy(&imported.stderr).contains("harbor/.atoll"),
        "{imported:?}"
    );
    let maps = scoped
        .read::<Value>("map.list", &json!({}))
        .await
        .unwrap()
        .output;
    assert!(maps.to_string().contains("Harbor"), "{maps}");
}
