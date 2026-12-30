//! Draw with a synthetic client and world, without a display or a host.
use std::{
    fs::{self, File},
    io::{Cursor, Write},
    os::unix::fs::PermissionsExt,
    path::Path,
};

use anyhow::{Context, Result, ensure};
use atoll_auth::Authenticator;
use atoll_ops::PrincipalKind;
use atoll_store::{Storage, Store};
use atoll_types::{NetworkId, OperationId, Scope};
use atoll_world::{MapAccess, MapAction, MapPolicy, MapStore};
use serde_json::{Value, json};
use tokio::process::Command;
use zip::{ZipWriter, write::SimpleFileOptions};

fn world(dir: &Path) -> Result<()> {
    let mut zip = ZipWriter::new(File::create(dir.join("world.zip"))?);
    zip.start_file("level.dat", SimpleFileOptions::DEFAULT)?;
    zip.write_all(b"\x0a\0\0\x03\0\x0bDataVersion")?;
    zip.write_all(&atoll_world::DATA_VERSION.to_be_bytes())?;
    zip.write_all(&[0])?;
    // One uncompressed section of solid stone. Its top is at Y = 80.
    let mut chunk = b"\x0a\0\0\x09\0\x08sections\x0a\0\0\0\x01\x01\0\x01Y\x04".to_vec();
    chunk.extend(b"\x0a\0\x0cblock_states\x09\0\x07palette\x0a\0\0\0\x01");
    chunk.extend(b"\x08\0\x04Name\0\x0fminecraft:stone\0\0\0\0");
    let mut region = vec![0; 8192];
    region[..4].copy_from_slice(&[0, 0, 2, 1]);
    region.extend((chunk.len() as u32 + 1).to_be_bytes());
    region.push(3);
    region.extend(chunk);
    region.resize(12288, 0);
    zip.start_file("region/r.0.0.mca", SimpleFileOptions::DEFAULT)?;
    zip.write_all(&region)?;
    zip.finish()?;
    Ok(())
}

fn client(dir: &Path) -> Result<()> {
    let mut zip = ZipWriter::new(File::create(dir.join("client.jar"))?);
    for (name, value) in [
        ("version.json", json!({"id":atoll_world::GAME_VERSION})),
        (
            "assets/minecraft/blockstates/stone.json",
            json!({"variants":{"":{"model":"block/stone"}}}),
        ),
        (
            "assets/minecraft/models/block/stone.json",
            json!({"parent":"block/cube_all","textures":{"all":"block/paint"}}),
        ),
    ] {
        zip.start_file(name, SimpleFileOptions::DEFAULT)?;
        serde_json::to_writer(&mut zip, &value)?;
    }
    zip.start_file(
        "assets/minecraft/textures/block/paint.png",
        SimpleFileOptions::DEFAULT,
    )?;
    let mut encoder = png::Encoder::new(&mut zip, 2, 2);
    encoder.set_color(png::ColorType::Rgb);
    let mut writer = encoder.write_header()?;
    writer.write_image_data(&[230, 0, 0, 0, 230, 0, 0, 230, 0, 230, 0, 0])?;
    writer.finish()?;
    zip.finish()?;
    Ok(())
}

fn command(dir: &Path, output: &str) -> Command {
    let mut cmd = super::atoll();
    cmd.current_dir(dir)
        .env("HOME", dir)
        .env("TMPDIR", dir)
        .args([
            "--json",
            "map",
            "picture",
            "--client",
            "client.jar",
            "--width",
            "96",
            "--height",
            "64",
            "--output",
            output,
        ]);
    cmd
}

#[tokio::test]
async fn world_zip_uses_each_texel_and_never_replaces_a_picture() -> Result<()> {
    let root = tempfile::tempdir()?;
    let dir = root.path();
    world(dir)?;
    client(dir)?;
    let draw = || {
        let mut cmd = command(dir, "view.png");
        cmd.args([
            "--world",
            "world.zip",
            "--eye",
            "8",
            "82",
            "8",
            "--yaw",
            "-90",
            "--pitch",
            "90",
            "--fov",
            "65",
        ]);
        cmd
    };
    let result = draw().output().await?;
    ensure!(result.status.success(), "{result:?}");
    let file = dir.join("view.png");
    assert_eq!(fs::metadata(&file)?.permissions().mode() & 0o077, 0);
    let original = fs::read(&file)?;
    let mut reader = png::Decoder::new(Cursor::new(&original)).read_info()?;
    let mut pixels = vec![0; reader.output_buffer_size().context("missing image size")?];
    let frame = reader.next_frame(&mut pixels)?;
    assert_eq!((frame.width, frame.height), (96, 64));
    let stride = frame.color_type.samples();
    // An average swatch would be yellow. Both checks require actual texels.
    assert!(pixels.chunks_exact(stride).any(|p| p[0] > 100 && p[1] < 20));
    assert!(pixels.chunks_exact(stride).any(|p| p[1] > 100 && p[0] < 20));
    let conflict = draw().arg("--night").output().await?;
    assert_eq!(conflict.status.code(), Some(5));
    assert_eq!(fs::read(&file)?, original);
    let bad = command(dir, "bad.png")
        .args(["--world", "world.zip", "--fov", "0"])
        .output()
        .await?;
    assert_eq!(bad.status.code(), Some(7));
    assert!(!dir.join("bad.png").exists());
    Ok(())
}

#[tokio::test]
async fn saved_picture_requires_a_staff_session_and_current_map_access() -> Result<()> {
    let root = tempfile::tempdir()?;
    let dir = root.path();
    world(dir)?;
    client(dir)?;
    let data = dir.join("control");
    let network = NetworkId::generate();
    let (map, scope, actor, saved) = {
        let store = Store::open(&data)?;
        let auth = Authenticator::new(store.clone());
        let secret = OperationId::generate().to_string();
        let id = auth.bootstrap("owner", "Owner", &secret)?;
        let login = auth.login("owner", &secret, "fixture")?;
        let principal = auth.authenticate(
            &login.token,
            PrincipalKind::Staff,
            Some(Scope::Network(network)),
        )?;
        let maps = MapStore::new(store.clone());
        let world = maps.stage_zip(File::open(dir.join("world.zip"))?)?;
        let map =
            store.write(|tx| Ok(maps.create(tx, &principal.scope, "Platform", None, &world)?))?;
        let origin = "http://127.0.0.1:8080";
        let saved = json!({"current": origin, "sessions": {(origin): {"token":login.token,"handle":"owner","account_id":id}}});
        (map, principal.scope, principal.id, saved)
    };
    let draw = |output: &str| {
        let mut cmd = command(dir, output);
        cmd.args([
            "--network",
            &network.to_string(),
            "--map",
            &map.id.to_string(),
            "--data-dir",
            "control",
            "--corner",
            "--night",
        ]);
        cmd
    };
    let refused = draw("refused.png").output().await?;
    assert_eq!(refused.status.code(), Some(3));
    fs::create_dir(dir.join(".atoll"))?;
    let mut file = tempfile::NamedTempFile::new_in(dir.join(".atoll"))?;
    serde_json::to_writer(&mut file, &saved)?;
    file.persist(dir.join(".atoll/sessions.json"))?;
    let active = Store::open(&data)?;
    let busy = draw("refused.png").output().await?;
    assert_eq!(busy.status.code(), Some(6));
    drop(active);
    let picture = draw("saved.png").output().await?;
    ensure!(picture.status.success(), "{picture:?}");
    let receipt: Value = serde_json::from_slice(&picture.stdout)?;
    assert_eq!(receipt["revision"], map.revision("main")?.to_string());
    assert!(dir.join("saved.png").is_file());
    // Administration alone does not grant map read rights.
    let denied = MapPolicy {
        map: map.id,
        version: 0,
        policy: Some(MapAccess {
            world: [(actor.clone(), [MapAction::Admin].into())].into(),
            regions: Default::default(),
        }),
    };
    Store::open(&data)?.write(|tx| Ok(denied.commit(tx, &scope, &actor)?))?;
    let result = draw("refused.png").output().await?;
    assert_eq!(result.status.code(), Some(3));
    assert!(!dir.join("refused.png").exists());
    Ok(())
}
