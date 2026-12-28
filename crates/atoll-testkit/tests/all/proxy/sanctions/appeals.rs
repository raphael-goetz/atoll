//! `/appeal` while confined or muted, and appeal outcomes on live sessions.

use atoll_moderation::{
    appeals::{self, Decide, Outcome, Via},
    cases::{self, Edit},
    decisions::{Confirmation, configuration},
};
use atoll_types::{AccountId, AppealId};

use super::*;

// Decide as an independent staff member added to the network policy. The
// fixture's only registry identity issued every sanction in this test.
fn lift(control: &Control, network: NetworkId, appeal: AppealId) -> Result {
    let reviewer = AccountId::generate();
    control.store.write(|tx| {
        let mut policy = configuration(tx, network)?.ok_or_else(|| {
            atoll_types::ApiError::new(atoll_types::ErrorCode::NotFound, "policy")
        })?;
        policy
            .value
            .staff
            .insert(reviewer, RoleLimits::network(1, 3600));
        configure(tx, network, &policy.value, policy.version)?;
        let now = Timestamp::now();
        let case_id = appeals::get(tx, network, appeal)?.case_id;
        let revision = cases::get(tx, network, case_id)?.revision;
        let case = cases::edit(tx, network, case_id, revision, reviewer, Edit::Claim, now)?;
        let input = Decide {
            id: appeal,
            expected_revision: case.revision,
            outcome: Outcome::Lift,
            reason: "Accepted on appeal".into(),
            response: "Lifted after review".into(),
        };
        let parties = Confirmation {
            requester: reviewer,
            reviewer,
            permanent: true,
        };
        appeals::decide(tx, network, parties, &input, now)?;
        Ok(())
    })?;
    Ok(())
}

async fn reply(bot: &mut Bot, expected: &str) -> Result {
    bot.wait_for(
        |event| matches!(event, BotEvent::SystemMessage(text) if text.contains(expected)),
        WAIT,
    )
    .await?;
    Ok(())
}

fn pending(control: &Control, network: NetworkId) -> Result<AppealId> {
    let found = control
        .store
        .read(|tx| Ok(appeals::list(tx, network, true, 1)?))?;
    Ok(found.first().ok_or("missing appeal")?.id)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn appeals_work_while_confined_and_lifted_sanctions_end_without_reconnecting() -> Result {
    forwarded(async |server, key| {
        let dir = tempfile::tempdir()?;
        let (control, [config]) = Control::start::<1>(dir.path()).await?;
        let network = config.network;
        let lobby = route("lobby", server);
        let destination = lobby.instance.ok_or("missing destination")?;
        let edge = Gateway::start(config, &key, vec![lobby]).await?;
        let mut bot = edge.connect("Appellant").await?;
        let (player, _) = edge.switches.identity(bot.uuid()).ok_or("missing player")?;

        // Confinement refuses every other command, but not /appeal.
        let confine = decision(
            player,
            0,
            SanctionKind::Confine { destination },
            "Stay here",
        );
        let (_, confined) = control.issue(confine).await?;
        edge.synced(1).await?;
        bot.command("/list").await?;
        reply(&mut bot, "Stay here").await?;
        bot.command("/appeal I was moved by mistake").await?;
        reply(
            &mut bot,
            &format!("Appeal received for sanction {}.", confined.id),
        )
        .await?;
        bot.command(&format!("/appeal {} again please", confined.id))
            .await?;
        reply(
            &mut bot,
            "Appeal not accepted: An appeal for this sanction is pending",
        )
        .await?;
        lift(&control, network, pending(&control, network)?)?;
        edge.synced(2).await?;

        // A lifted mute lets the same session chat again.
        let channels = ["public".to_string()].into();
        let mute = decision(player, 2, SanctionKind::Mute { channels }, "Chat suspended");
        let (_, muted) = control.issue(mute).await?;
        edge.synced(3).await?;
        bot.chat("hidden").await?;
        reply(&mut bot, "You can’t write in public chat: Chat suspended").await?;
        bot.command(&format!("/appeal {} I was quoting someone", muted.id))
            .await?;
        reply(
            &mut bot,
            &format!("Appeal received for sanction {}.", muted.id),
        )
        .await?;
        lift(&control, network, pending(&control, network)?)?;
        edge.synced(4).await?;
        chat_echo(&mut bot, "chat restored").await?;
        bot.command("/appeal status").await?;
        reply(&mut bot, "appeal lifted: Lifted after review").await?;

        // A banned player appeals on the web. A lift admits them again.
        let mut banned = edge.connect("Excluded").await?;
        let (subject, _) = edge
            .switches
            .identity(banned.uuid())
            .ok_or("missing player")?;
        let (_, ban) = control
            .issue(decision(subject, 0, SanctionKind::Ban, "Access suspended"))
            .await?;
        disconnected(&mut banned, "Access suspended").await?;
        edge.departed(&banned, server).await?;
        edge.rejected("Excluded", "Access suspended").await;
        let filed = control.store.write(|tx| {
            Ok(appeals::file(
                tx,
                network,
                subject,
                ban.id,
                "Shared computer",
                Via::Web,
                Timestamp::now(),
            )?)
        })?;
        lift(&control, network, filed.id)?;
        edge.synced(6).await?;
        let mut back = edge.connect("Excluded").await?;
        chat_echo(&mut back, "admitted again").await?;
        back.disconnect().await?;
        bot.disconnect().await?;
        edge.stop().await;
        control.stop().await?;
        Ok(())
    })
    .await
}
