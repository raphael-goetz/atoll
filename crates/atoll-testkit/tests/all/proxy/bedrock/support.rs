//! A support thread belongs to one active player, even when both names match.
use super::*;
use atoll_moderation::support::{self, Actor, Delivery, Filter, Step};
use atoll_types::{AccountId, OperationId};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_support_follows_the_player_and_stays_private_from_java() -> Result {
    mixed_visit(
        false,
        "en_US",
        async |pair, edge, seats, lobby, game, network| {
            let player = edge
                .switches
                .identity(pair.player)
                .ok_or("missing Bedrock player")?
                .0;
            pair.bed.command("support I lost a map").await?;
            pair.bed
                .wait_until(
                    |state| {
                        state
                            .chat
                            .iter()
                            .any(|text| text.contains("Your message was sent to the staff"))
                    },
                    WAIT,
                )
                .await?;

            let tickets = network
                .store
                .read(|tx| Ok(support::list(tx, network.id, Filter::Open, 2)?))?;
            let [ticket] = tickets.as_slice() else {
                return Err("expected one open ticket".into());
            };
            assert_eq!(ticket.player, player);
            let actor = Actor {
                account: AccountId::generate(),
                assigns: true,
            };
            let thread = || {
                network
                    .store
                    .read(|tx| Ok(support::thread(tx, network.id, ticket.id, actor, None, 10)?))
            };
            let opened = thread()?;
            assert_eq!(opened.messages.len(), 1);
            assert_eq!(opened.messages[0].body, "I lost a map");
            network.store.write(|tx| {
                let now = Timestamp::now();
                support::change(
                    tx,
                    network.id,
                    ticket.id,
                    ticket.revision,
                    actor,
                    Step::Claim,
                    now,
                )?;
                support::note(
                    tx,
                    network.id,
                    ticket.id,
                    actor.account,
                    OperationId::generate(),
                    "Internal map note",
                    now,
                )?;
                Ok(())
            })?;
            pair.travel(edge, seats, lobby, game).await?;
            network.store.write(|tx| {
                support::reply(
                    tx,
                    network.id,
                    ticket.id,
                    actor.account,
                    OperationId::generate(),
                    "Your map is at spawn",
                    Timestamp::now(),
                )?;
                Ok(())
            })?;
            pair.bed
                .wait_until(
                    |state| {
                        state
                            .chat
                            .iter()
                            .any(|line| line == "[Support] Your map is at spawn [Reply] /support")
                    },
                    WAIT,
                )
                .await?;
            until(|| {
                thread().is_ok_and(|t| {
                    t.messages.len() == 2 && t.messages[1].delivery != Delivery::Queued
                })
            })
            .await?;
            pair.bed.command("support").await?;
            pair.bed
                .wait_until(
                    |s| s.chat.iter().any(|line| line.contains("You: I lost a map")),
                    WAIT,
                )
                .await?;
            assert!(
                pair.bed
                    .state()
                    .chat
                    .iter()
                    .all(|line| !line.contains("Internal map note"))
            );

            // Read through a reply addressed to the Java player, so the privacy
            // assertion does not depend on a quiet period.
            pair.java.command("support").await?;
            pair.java
                .wait_for(
                    |event| {
                        let (BotEvent::SystemMessage(text) | BotEvent::Chat { text, .. }) = event
                        else {
                            return false;
                        };
                        assert!(
                            !text.contains("lost a map")
                                && !text.contains("map is at spawn")
                                && !text.contains("Internal map note")
                        );
                        text.contains("You have no support conversation")
                    },
                    WAIT,
                )
                .await?;
            pair.travel(edge, seats, game, lobby).await?;
            Ok(())
        },
    )
    .await
}

async fn localized_instructions(pair: &mut Pair) -> Result {
    pair.bed.command("support").await?;
    pair.java.command("support").await?;
    // Consume a fresh response on each socket, including after a move.
    let answer = pair
        .bed
        .wait_for(
            |event| matches!(event, bedrock::Event::Chat { text } if text.contains("/support")),
            WAIT,
        )
        .await?;
    assert!(matches!(answer, bedrock::Event::Chat { text }
        if text.starts_with("Du hast keine Unterhaltung mit dem Support.") && text.contains("<Nachricht>")));
    let answer = pair
        .java
        .wait_for(
            |event| matches!(event, BotEvent::SystemMessage(text) if text.contains("/support")),
            WAIT,
        )
        .await?;
    assert!(matches!(answer, BotEvent::SystemMessage(text)
        if text.starts_with("You have no support conversation.") && text.contains("<message>")));
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn german_bedrock_and_english_java_keep_their_language_across_moves() -> Result {
    mixed_visit(false, "de_DE", async |pair, edge, seats, lobby, game, _| {
        localized_instructions(pair).await?;
        pair.travel(edge, seats, lobby, game).await?;
        localized_instructions(pair).await?;
        pair.travel(edge, seats, game, lobby).await?;
        localized_instructions(pair).await
    })
    .await
}
