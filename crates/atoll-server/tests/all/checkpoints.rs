//! Periodic checkpoints of a running world, down to a restored backup.

#![cfg(all(unix, feature = "survival"))]

use std::{
    fs,
    net::{Ipv4Addr, SocketAddr},
    path::Path,
    process::Stdio,
    time::Duration,
};

use anyhow::{Context, Result, ensure};
use atoll_store::{
    Store,
    backup::{BackupOptions, RecoveryKey, Repository},
};
use atoll_testkit::{Bot, BotEvent, BotOptions};
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    process::{Child, Command},
    sync::watch,
    time::timeout,
};

const NAME: &str = "Builder";
const WAIT: Duration = Duration::from_secs(60);

/// What the server has logged so far.
#[derive(Clone, Copy, Default)]
struct Seen {
    port: Option<u16>,
    published: usize,
    failed: usize,
}

struct Server {
    child: Child,
    seen: watch::Receiver<Seen>,
}

impl Server {
    /// Start the real executable on `instance`, below an unrelated directory.
    fn start(root: &Path, instance: &Path, checkpoint_seconds: u32) -> Result<Self> {
        let config = root.join("atoll.toml");
        fs::write(
            &config,
            format!(
                "[server]\nport = 0\nonline_mode = false\nworld = \"flat\"\nview_distance = 2\n\
                 simulation_distance = 2\n[server.storage]\ncheckpoint_seconds = {checkpoint_seconds}\n"
            ),
        )?;
        let mut child = Command::new(env!("CARGO_BIN_EXE_atoll-server"))
            .env_clear()
            .env("NO_COLOR", "1")
            .env("RUST_LOG", "atoll_server=info")
            .current_dir(root)
            .args(["--distro", "survival", "--config"])
            .arg(&config)
            .arg("--data-dir")
            .arg(instance)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()?;
        let stdout = child.stdout.take().context("missing server output")?;
        let (send, seen) = watch::channel(Seen::default());
        tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                send.send_modify(|seen| {
                    if line.contains("Java listener ready") {
                        seen.port = line
                            .split_whitespace()
                            .find_map(|field| field.strip_prefix("port="))
                            .and_then(|port| port.parse().ok());
                    } else if line.contains("world checkpoint published") {
                        seen.published += 1;
                    } else if line.contains("world checkpoint failed") {
                        seen.failed += 1;
                    }
                });
            }
        });
        Ok(Self { child, seen })
    }

    async fn until(&mut self, what: &str, done: impl FnMut(&Seen) -> bool) -> Result<Seen> {
        Ok(*timeout(WAIT, self.seen.wait_for(done))
            .await
            .with_context(|| format!("timed out waiting for {what}"))?
            .with_context(|| format!("the server stopped before {what}"))?)
    }

    async fn join(&mut self) -> Result<Bot> {
        let port = self
            .until("the listener", |seen| seen.port.is_some())
            .await?
            .port
            .context("missing listener port")?;
        let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
        let mut bot = Bot::connect(address, BotOptions::named(NAME)).await?;
        bot.wait_for(|e| matches!(e, BotEvent::ChunkBatchFinished), WAIT)
            .await?;
        Ok(bot)
    }

    /// Wait for a checkpoint that started after this call. The first one to
    /// finish may have started before it, and one more may still be unread.
    async fn next_checkpoint(&mut self) -> Result<()> {
        let before = self.seen.borrow().published;
        self.until("a periodic checkpoint", |seen| seen.published >= before + 3)
            .await
            .map(drop)
    }

    /// Stop without a drain, so nothing but a periodic checkpoint is left.
    async fn kill(mut self) -> Result<()> {
        Ok(self.child.kill().await?)
    }
}

/// `keep` only succeeds in air, so the answer tells whether a block is there.
async fn place(bot: &mut Bot, [x, y, z]: [i32; 3]) -> Result<bool> {
    bot.command(&format!("setblock {x} {y} {z} minecraft:gold_block keep"))
        .await?;
    let event = bot
        .wait_for(
            |e| {
                matches!(e, BotEvent::SystemMessage(text)
                    if text.starts_with("Changed the block at")
                        || text.contains("Could not set the block"))
            },
            WAIT,
        )
        .await?;
    Ok(matches!(event, BotEvent::SystemMessage(text) if text.starts_with("Changed the block at")))
}

fn operator(instance: &Path) -> Result<()> {
    let uuid =
        uuid::Builder::from_md5_bytes(md5::compute(format!("OfflinePlayer:{NAME}")).0).into_uuid();
    fs::create_dir_all(instance.join("data"))?;
    fs::write(
        instance.join("data/ops.json"),
        format!(r#"[{{"uuid":"{uuid}","name":"{NAME}","level":4}}]"#),
    )?;
    Ok(())
}

#[expect(clippy::cast_possible_truncation, reason = "spawn is near the origin")]
fn above(bot: &Bot) -> [i32; 3] {
    let [x, _, z] = bot.position();
    // Air, well above the surface of the flat world.
    [x.floor() as i32, -40, z.floor() as i32]
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_block_survives_through_a_periodic_checkpoint_and_a_backup() -> Result<()> {
    let root = tempfile::tempdir()?;
    let control = root.path().join("control");
    let store = Store::open(&control)?;
    let instance = control.join("node/survival");
    operator(&instance)?;

    let mut server = Server::start(root.path(), &instance, 1)?;
    let mut bot = server.join().await?;
    let block = above(&bot);
    ensure!(place(&mut bot, block).await?, "the block was already there");
    server.next_checkpoint().await?;

    // The server still runs: only a periodic checkpoint can hold the block.
    let key = RecoveryKey::generate()?;
    let repository = Repository::init(root.path().join("repository"), &key.recipient())?;
    let generation = store.backup(
        &repository,
        &BackupOptions {
            dedup_key: [7; 32].into(),
            max_bytes: None,
            created_at: Some(1_000),
        },
    )?;
    let kept = fs::read_dir(instance.join("world/.atoll/checkpoints"))?
        .filter_map(Result::ok)
        .filter(|entry| !entry.file_name().to_string_lossy().starts_with('.'))
        .count();
    // One more may be between its publication and the removal of the oldest.
    ensure!((1..=3).contains(&kept), "{kept} checkpoints on disk");
    drop(bot);
    server.kill().await?;

    let restored = root.path().join("restored");
    let report = repository.restore(Some(&generation.id), &key, &restored)?;
    ensure!(report.worlds == 1, "{} worlds", report.worlds);
    let mut server = Server::start(root.path(), &restored.join("node/survival"), 0)?;
    let mut bot = server.join().await?;
    ensure!(
        !place(&mut bot, block).await?,
        "the block is missing from the restored world"
    );
    let [x, y, z] = block;
    ensure!(
        place(&mut bot, [x, y + 1, z]).await?,
        "the check cannot tell a block from air"
    );
    server.kill().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_periodic_checkpoint_keeps_the_previous_one_and_the_server() -> Result<()> {
    let root = tempfile::tempdir()?;
    let instance = root.path().join("instance");
    operator(&instance)?;
    let mut server = Server::start(root.path(), &instance, 1)?;
    let mut bot = server.join().await?;
    server.next_checkpoint().await?;

    // A symlink inside the world cannot be checkpointed.
    let world = instance.join("world");
    let foreign = world.join("foreign");
    std::os::unix::fs::symlink(root.path(), &foreign)?;
    let failed = server.seen.borrow().failed;
    server
        .until("a failed checkpoint", |seen| seen.failed > failed)
        .await?;
    let current = fs::read_to_string(world.join(".atoll/CURRENT"))?;
    let digest = current
        .lines()
        .find_map(|line| line.strip_prefix("digest = \""))
        .and_then(|digest| digest.strip_suffix('"'))
        .context("missing checkpoint digest")?;
    ensure!(
        atoll_store::backup::checkpoint_digest(&world.join(".atoll/checkpoints").join(digest))?
            == digest,
        "the previous checkpoint changed"
    );
    let block = above(&bot);
    ensure!(place(&mut bot, block).await?, "the server stopped playing");

    fs::remove_file(foreign)?;
    server.next_checkpoint().await?;
    server.kill().await
}
