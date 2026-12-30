//! Only the leader requests a move. The other client must follow through
//! the ordinary social inbox, destination policy and seat reservation.

use super::*;

const DONE: &str = "Social request completed.";

async fn java(bot: &mut Bot, command: &str) -> Result {
    bot.command(command).await?;
    bot.wait_for(
        |event| matches!(event, BotEvent::SystemMessage(text) if text == DONE),
        WAIT,
    )
    .await
    .with_context(|| format!("Java confirmation of {command}"))?;
    Ok(())
}

async fn message(bot: &mut bedrock::Bot, expected: &str) -> Result<String> {
    let event = bot
        .wait_for(
            |event| matches!(event, bedrock::Event::Chat { text } if text.contains(expected)),
            WAIT,
        )
        .await
        .with_context(|| format!("Bedrock notice containing {expected}"))?;
    let bedrock::Event::Chat { text } = event else {
        return Err("missing Bedrock notice".into());
    };
    Ok(text)
}

async fn roster(bot: &mut bedrock::Bot, leader: &str) -> Result {
    bot.command("party list").await?;
    let response = message(bot, &format!("Party leader: {leader}.")).await?;
    assert!(
        response.contains("Members: Walker, .Walker.")
            || response.contains("Members: .Walker, Walker."),
        "{response}"
    );
    Ok(())
}

async fn join_party(pair: &mut Pair) -> Result {
    java(&mut pair.java, "friend request .Walker").await?;
    message(&mut pair.bed, "/friend accept Walker").await?;
    pair.bed.command("friend accept Walker").await?;
    message(&mut pair.bed, DONE).await?;
    java(&mut pair.java, "party create").await?;
    java(&mut pair.java, "party invite .Walker").await?;
    let notice = message(&mut pair.bed, "Walker invited you to a party.").await?;
    let id = notice
        .split_once("/party accept ")
        .and_then(|(_, tail)| tail.split_ascii_whitespace().next())
        .ok_or("no invitation in the party notice")?;

    // Use the choice the phone actually received. A suggestion never
    // substitutes for the exact ID checked by the authority.
    pair.bed
        .wait_until(
            |state| {
                state
                    .command_choices
                    .get("atoll_invitation")
                    .is_some_and(|choices| choices.len() == 1 && choices[0] == id)
                    && state
                        .commands
                        .get("party")
                        .is_some_and(|args| args.iter().any(|arg| arg == "invitation"))
            },
            WAIT,
        )
        .await
        .context("the pending invitation appears in command suggestions")?;
    let choice = pair.bed.state().command_choices["atoll_invitation"][0].clone();
    pair.bed.command(&format!("party accept {choice}")).await?;
    message(&mut pair.bed, DONE).await?;
    pair.bed
        .wait_until(
            |state| {
                state.commands.contains_key("party")
                    && !state.command_choices.contains_key("atoll_invitation")
            },
            WAIT,
        )
        .await
        .context("accepting the invitation removes its suggestion")?;
    roster(&mut pair.bed, "Walker").await
}

async fn follow(
    pair: &mut Pair,
    edge: &Edge,
    seats: &Authority,
    leader: Uuid,
    from: &Server,
    to: &Server,
) -> Result {
    let players = [pair.java.uuid(), pair.player];
    let before = players.map(|id| edge.switches.identity(id));
    let mut bedrock = pair.bed.events().resubscribe();
    let mut java = pair.java.events().resubscribe();
    edge.switches.switch(leader, &to.backend.replica).await?;
    timeout(WAIT, next_spawn(&mut bedrock))
        .await
        .context("Bedrock completes both changes of dimension")??;
    timeout(WAIT, async {
        while !matches!(java.recv().await?, BotEvent::Reconfigured { .. }) {}
        Result::Ok(())
    })
    .await
    .context("Java arrives on the same connection")??;
    seated(edge, seats, to).await?;
    until(|| from.engine.online_players().is_empty()).await?;
    for (id, previous) in players.into_iter().zip(before) {
        let (person, epoch) = previous.ok_or("missing source session")?;
        let (current, arrived) = edge
            .switches
            .identity(id)
            .ok_or("missing destination session")?;
        assert_eq!(current, person);
        assert_ne!(arrived, epoch);
    }
    pair.together(to).await?;
    pair.walk(to, 1.).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_joins_a_java_party_and_leads_it_home() -> Result {
    mixed_visit(
        Some("waiting"),
        "en_US",
        async |pair, edge, seats, lobby, game, _| {
            join_party(pair).await?;
            pair.bed.command("party chat ready to go").await?;
            pair.java
                .wait_for(
                    |event| {
                        matches!(event, BotEvent::Chat { text, sender: None }
                    if text == "[Party] <.Walker> ready to go")
                    },
                    WAIT,
                )
                .await
                .context("Java hears the new member in party chat")?;
            let leader = pair.java.uuid();
            follow(pair, edge, seats, leader, lobby, game).await?;
            java(&mut pair.java, "party transfer .Walker").await?;
            roster(&mut pair.bed, ".Walker").await?;
            let leader = pair.player;
            follow(pair, edge, seats, leader, game, lobby).await?;
            roster(&mut pair.bed, ".Walker").await?;
            pair.java.command("party chat back at the lobby").await?;
            message(&mut pair.bed, "back at the lobby").await?;
            Ok(())
        },
    )
    .await
}
