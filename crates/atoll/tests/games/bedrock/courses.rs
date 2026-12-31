//! Compact courses let both players reach each objective on foot. Keep
//! the template's actual grants and the stock guest's win conditions.
use super::*;
use atoll_ops::games::{Template, starter};
use atoll_store::Store;

fn course(template: Template, settings: &[(&str, &str)]) -> Result<GameManifest> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let start = starter(&store, template).map_err(|e| anyhow::anyhow!("{e:?}"))?;
    let mut guest: GameManifest = serde_json::from_value(serde_json::to_value(start.guest)?)?;
    guest.settings.retain(|key, _| key.starts_with("kit."));
    if template.has_teams() {
        guest
            .settings
            .insert("base.red".into(), "4.5 65 5.5".into());
        guest
            .settings
            .insert("base.blue".into(), "8.5 65 5.5".into());
    }
    for &(key, value) in settings {
        guest.settings.insert(key.into(), value.into());
    }
    Ok(guest)
}

// Wait for both teleports, independently of whether a team message was
// queued before or after a move. Derive the winner from the actual draw.
async fn teams(java: &mut Bot, bed: &bedrock::Bot) -> Result<(&'static str, &'static str)> {
    let red = [4.5, 65., 5.5];
    let blue = [8.5, 65., 5.5];
    let BotEvent::PositionSync { position, .. } = java
        .wait_for(
            |e| matches!(e,BotEvent::PositionSync{position,..} if *position == red || *position == blue),
            WAIT,
        )
        .await?
    else {
        anyhow::bail!("missing Java base");
    };
    let opposite = if position == red { blue } else { red };
    bed.wait_until(|s| at_spawn(s.position, opposite), WAIT)
        .await
        .with_context(|| format!("Bedrock base {opposite:?}, got {:?}", bed.position()))?;
    Ok(if position == red {
        ("red", "blue")
    } else {
        ("blue", "red")
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn capture_bedrock_holds_the_hill_and_both_hear_the_win() -> Result<()> {
    let bytes = fs::read(super::super::guests().capture)?;
    let guest = course(
        Template::Capture,
        &[
            ("zone", "6 64 5 7 67 6"),
            ("target", "2"),
            ("interval", "10"),
        ],
    )?;
    play(guest, &bytes, None, async |arena, java, bed| {
        let (_, east) = teams(java, bed).await?;
        bed.move_to(6.5, 65., 5.5).await?;
        let win = format!("{east} wins");
        both_hear(java, bed, &win, &win).await?;
        let result = arena.result().await?;
        ensure!(
            result.winner.as_deref() == Some(east) && counted(&result, bed.uuid(), "captures", 2),
            "{result:?}"
        );
        Ok(())
    })
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ring_returns_both_players_between_bouts_and_scores_the_majority() -> Result<()> {
    let bytes = fs::read(super::super::guests().ring)?;
    let guest = course(
        Template::Ring,
        &[
            ("ring", "3 64 3 10 67 7"),
            ("floor", "64"),
            ("spectate", "6.5 65 10.5"),
            ("rounds", "3"),
            ("countdown", "20"),
        ],
    )?;
    play(guest, &bytes, None, async |arena, java, bed| {
        let draw = teams(java, bed).await?;
        let (west, _) = draw;
        for round in 1..=2 {
            if round > 1 {
                // The previous walk ended outside the ring. Wait for the new
                // Java teleport and the opposite Bedrock base before the bell.
                ensure!(
                    teams(java, bed).await? == draw,
                    "teams changed between bouts"
                );
            }
            let go = format!("round {round}: go");
            both_hear(java, bed, &go, &go).await?;
            let [x, _, _] = bed.position();
            bed.move_to(x, 65., 7.125).await?;
        }
        let win = format!("{west} wins the match");
        both_hear(java, bed, &win, &win).await?;
        let result = arena.result().await?;
        ensure!(
            result.winner.as_deref() == Some(west)
                && counted(&result, java.uuid(), "rounds_won", 2)
                && counted(&result, bed.uuid(), "outs", 2),
            "{result:?}"
        );
        Ok(())
    })
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn parkour_records_both_finishers_after_the_checkpoint() -> Result<()> {
    let bytes = fs::read(super::super::guests().parkour)?;
    let guest = course(
        Template::Parkour,
        &[
            ("spawn", "3.5 65 5.5"),
            ("start", "3 64 5 4 67 6"),
            ("checkpoint.1", "5 64 5 6 67 6"),
            ("finish", "8 64 5 9 67 6"),
            ("fall_y", "63"),
            ("runs", "1"),
        ],
    )?;
    play(guest, &bytes, None, async |arena, java, bed| {
        both_hear(java, bed, "go when ready", "go when ready").await?;
        for (x, message) in [(5.5, "checkpoint 1 at"), (8.5, "course done")] {
            tokio::try_join!(
                async { java.move_to(x, 65., 5.5).await.context("Java run") },
                async { bed.move_to(x, 65., 5.5).await.context("Bedrock run") }
            )?;
            both_hear(java, bed, message, message).await?;
        }
        let result = arena.result().await?;
        ensure!(result.placements.len() == 2, "{result:?}");
        for runner in [java.uuid(), bed.uuid()] {
            let finish = result
                .placements
                .iter()
                .find(|p| p.player == runner.to_string())
                .context("runner missing from the result")?;
            ensure!(
                finish.score > 0
                    && counted(&result, runner, "runs", 1)
                    && counted(&result, runner, "best_ticks", i64::from(finish.score)),
                "{result:?}"
            );
        }
        Ok(())
    })
    .await
}
