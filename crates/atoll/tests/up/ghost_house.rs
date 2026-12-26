//! Both sides play the generated manor through the network's game.test job.

use super::*;

#[tokio::test]
async fn ghost_house_bots_escape_and_lose_in_the_manor() -> Result<()> {
    let bytes = ghost_guest::bytes()?;
    let home = tempfile::tempdir()?;
    let games = home.path().join("target/games");
    fs::create_dir_all(&games)?;
    fs::write(games.join("ghost-house.wasm"), &bytes)?;
    fs::write(
        games.join("ghost-house.blake3"),
        blake3::hash(&bytes).to_hex().as_bytes(),
    )?;
    let dir = tempfile::tempdir()?;
    let password = bootstrap(dir.path(), true).await?;
    let range = free_ports(24_480..24_500)?;
    let (mut command, fixture) = up(dir.path(), true, true)?;
    if fixture.is_none() && !cfg!(feature = "embed-studio") {
        command
            .arg("--studio-dir")
            .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/studio"));
    }
    command.current_dir(home.path());
    let (network, ready) =
        Network::launch(command, true, &["--game-ports", &range], Stdio::inherit()).await?;
    let staff = ready
        .studio(&password)
        .await?
        .with_scope(Scope::Network(ready.network_id));
    change(
        &staff,
        "game.scaffold",
        json!({
            "template":"ghost-house", "key":"manor", "name":"Ghost House",
            "values":{"numbers":{"hide_seconds":20, "end_seconds":2, "keys":0}}
        }),
    )
    .await?;
    let report = report_for_game(&staff, "manor").await?;
    ensure!(levels(&report) == [true; 5], "{report}");
    let play = report["report"]["levels"][3]["detail"]
        .as_str()
        .context("missing playability detail")?;
    ensure!(
        play.contains("haunted won") && play.contains("ghost won"),
        "{report}"
    );
    network.shutdown().await
}
