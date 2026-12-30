//! `/support` on live sessions: muted players write, replies wait for a
//! player who is away, arrive once and in order, survive a transfer and a
//! change of proxy, and never carry a staff note.

use atoll_moderation::support::{
    self, Actor, Author, Delivery, StaffMessage, State, Step, Thread, privacy,
};
use atoll_types::{AccountId, PlayerId, TicketId};

use super::*;

/// Staff at work, directly on the store the authority uses.
struct Desk {
    store: Store,
    network: NetworkId,
    actor: Actor,
}

impl Desk {
    fn new(control: &Control, network: NetworkId) -> Self {
        Self {
            store: control.store.clone(),
            network,
            actor: Actor {
                account: AccountId::generate(),
                assigns: true,
            },
        }
    }

    fn only(&self) -> Result<TicketId> {
        let found = self
            .store
            .read(|tx| Ok(support::list(tx, self.network, support::Filter::Open, 2)?))?;
        match found.as_slice() {
            [ticket] => Ok(ticket.id),
            other => Err(format!("{} conversations", other.len()).into()),
        }
    }

    fn thread(&self, id: TicketId) -> Result<Thread> {
        Ok(self.store.read(|tx| {
            Ok(support::thread(
                tx,
                self.network,
                id,
                self.actor,
                None,
                100,
            )?)
        })?)
    }

    fn step(&self, id: TicketId, step: Step) -> Result {
        let revision = self.thread(id)?.ticket.revision;
        self.store.write(|tx| {
            let now = Timestamp::now();
            support::change(tx, self.network, id, revision, self.actor, step, now)?;
            Ok(())
        })?;
        Ok(())
    }

    fn reply(&self, id: TicketId, body: &str) -> Result {
        self.store.write(|tx| {
            let (key, now) = (OperationId::generate(), Timestamp::now());
            support::reply(tx, self.network, id, self.actor.account, key, body, now)?;
            Ok(())
        })?;
        Ok(())
    }

    fn note(&self, id: TicketId, body: &str) -> Result {
        self.store.write(|tx| {
            let (key, now) = (OperationId::generate(), Timestamp::now());
            support::note(tx, self.network, id, self.actor.account, key, body, now)?;
            Ok(())
        })?;
        Ok(())
    }

    /// Wait until every reply is acknowledged.
    async fn delivered(&self, id: TicketId) -> Result<Vec<StaffMessage>> {
        timeout(WAIT, async {
            loop {
                let messages = self.thread(id)?.messages;
                let open =
                    |m: &StaffMessage| m.from != Author::Player && m.delivery == Delivery::Queued;
                if !messages.iter().any(open) {
                    return Ok::<_, Box<dyn std::error::Error>>(messages);
                }
                sleep(Duration::from_millis(20)).await;
            }
        })
        .await?
    }
}

// Read lines until one contains `expected`. Returns every support line seen,
// and fails on a note.
async fn until(bot: &mut Bot, expected: &str) -> Result<Vec<String>> {
    within(bot, expected, WAIT).await
}

async fn within(bot: &mut Bot, expected: &str, limit: Duration) -> Result<Vec<String>> {
    let mut lines = vec![];
    bot.wait_for(
        |event| {
            let BotEvent::SystemMessage(text) = event else {
                return false;
            };
            assert!(!text.contains("NOTE"), "{text}");
            if text.starts_with("[Support]") {
                lines.push(text.clone());
            }
            text.contains(expected)
        },
        limit,
    )
    .await
    .map_err(|error| format!("waiting for {expected:?} after {lines:?}: {error}"))?;
    Ok(lines)
}

fn line(body: &str) -> String {
    format!("[Support] {body} [Reply]")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn support_reaches_a_muted_player_across_transfers_and_absence() -> Result {
    let dir = tempfile::tempdir()?;
    let key = secret()?;
    let trusted = Ipv4Addr::LOCALHOST.into();
    let first = forwarded_engine(&dir.path().join("first"), &key, trusted).await?;
    let second = forwarded_engine(&dir.path().join("second"), &key, trusted).await?;
    let (control, [config, other]) = Control::start::<2>(dir.path()).await?;
    let network = config.network;
    let routes = vec![route("first", &first), route("second", &second)];
    let edge = Gateway::start(config, &key, routes.clone()).await?;
    let away = Gateway::start(other, &key, routes).await?;
    let desk = Desk::new(&control, network);
    let mut bot = edge.connect("Visitor").await?;
    let mut witness = edge.connect("Witness").await?;
    let (player, _) = edge.switches.identity(bot.uuid()).ok_or("missing player")?;

    let channels = ["public".to_string()].into();
    let mute = decision(player, 0, SanctionKind::Mute { channels }, "Chat suspended");
    control.issue(mute).await?;
    edge.synced(1).await?;
    bot.command("/support").await?;
    until(&mut bot, "You have no support conversation").await?;
    bot.command("/support I lost my items").await?;
    until(&mut bot, "Your message was sent to the staff").await?;
    bot.command("/support too fast").await?;
    until(&mut bot, "You are using /support too fast").await?;

    let id = desk.only()?;
    desk.step(id, Step::Claim)?;
    desk.reply(id, "Which world?")?;
    assert_eq!(
        until(&mut bot, "Which world?").await?,
        [line("Which world?")]
    );
    desk.delivered(id).await?;

    // The conversation does not notice a move to another server.
    desk.note(id, "NOTE one")?;
    timeout(WAIT, edge.switches.switch(bot.uuid(), "second")).await??;
    desk.reply(id, "After the move")?;
    assert_eq!(
        until(&mut bot, "After the move").await?,
        [line("After the move")]
    );
    sleep(support::SPACING).await;
    bot.command("/support The old one").await?;
    until(&mut bot, "Your message was sent to the staff").await?;
    assert_eq!(desk.thread(id)?.ticket.state, State::WaitingStaff);

    // Replies to a player who left wait, and arrive on another proxy.
    desk.delivered(id).await?;
    let uuid = bot.uuid();
    left(&edge, bot).await?;
    desk.reply(id, "Found one")?;
    desk.note(id, "NOTE two")?;
    desk.reply(id, "Found two")?;
    sleep(Duration::from_millis(1500)).await;
    let queued = desk.thread(id)?.messages;
    assert_eq!(queued.len(), 6);
    assert!(queued[4..].iter().all(|m| m.delivery == Delivery::Queued));
    let mut bot = away.connect("Visitor").await?;
    let lines = until(&mut bot, "Found two").await?;
    assert_eq!(lines, [line("Found one"), line("Found two")]);
    desk.delivered(id).await?;

    // The history shows both sides, no notes, and counts as read.
    bot.command("/support").await?;
    until(&mut bot, "You: The old one").await?;
    timeout(WAIT, async {
        while desk
            .thread(id)?
            .messages
            .iter()
            .any(|m| m.from != Author::Player && m.delivery != Delivery::Read)
        {
            sleep(Duration::from_millis(20)).await;
        }
        Ok::<_, Box<dyn std::error::Error>>(())
    })
    .await??;
    desk.step(id, Step::Close)?;
    // The player's last message can still be too recent for another one.
    sleep(support::SPACING).await;
    bot.command("/support It is back").await?;
    until(&mut bot, "Your conversation is open again").await?;
    let messages = desk.thread(id)?.messages;
    let bodies: Vec<_> = messages.iter().map(|m| m.body.as_str()).collect();
    assert_eq!(
        bodies,
        [
            "I lost my items",
            "Which world?",
            "After the move",
            "The old one",
            "Found one",
            "Found two",
            "It is back"
        ]
    );

    // Nobody else saw any of it, and the public chat holds nothing.
    witness.chat("the end").await?;
    witness
        .wait_for(
            |event| {
                if let BotEvent::Chat { text, .. } | BotEvent::SystemMessage(text) = event {
                    assert!(
                        !text.contains("Support") && !text.contains("items"),
                        "{text}"
                    );
                    return text.contains("the end");
                }
                false
            },
            WAIT,
        )
        .await?;

    // Erasure takes the bodies and what is still queued.
    let who = privacy::Subject {
        network,
        player: PlayerId(uuid),
        reference: player,
        account: None,
    };
    control.store.write(|tx| {
        Ok(privacy::erase(tx, who, Timestamp::now(), |_| {
            Ok(privacy::Protection::Ordinary)
        })?)
    })?;
    assert!(desk.thread(id).is_err());
    bot.disconnect().await?;
    witness.disconnect().await?;
    edge.stop().await;
    away.stop().await;
    control.stop().await?;
    Ok(())
}

async fn left(edge: &Gateway, bot: Bot) -> Result {
    let uuid = bot.uuid();
    bot.disconnect().await?;
    timeout(WAIT, async {
        while edge.switches.identity(uuid).is_some() {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await?;
    Ok(())
}

async fn again(edge: &Gateway, bot: Bot) -> Result<Bot> {
    left(edge, bot).await?;
    Ok(edge.connect("Visitor").await?)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_lost_control_plane_loses_and_repeats_nothing() -> Result {
    forwarded(async |server, key| {
        let dir = tempfile::tempdir()?;
        let (control, [config]) = Control::start::<1>(dir.path()).await?;
        let desk = Desk::new(&control, config.network);
        let edge = Gateway::start(config, &key, vec![route("lobby", server)]).await?;
        let mut bot = edge.connect("Visitor").await?;
        bot.command("/support Help").await?;
        until(&mut bot, "Your message was sent to the staff").await?;
        let id = desk.only()?;
        desk.step(id, Step::Claim)?;

        // The control plane is gone. A message is refused, never half sent.
        control.partition.store(true, SeqCst);
        desk.reply(id, "While you were cut off")?;
        sleep(support::SPACING).await;
        bot.command("/support Lost").await?;
        until(&mut bot, "Support is unavailable right now").await?;
        assert_eq!(desk.thread(id)?.messages.len(), 2);
        control.partition.store(false, SeqCst);
        // A request lost in the gap fails after three seconds, the next one
        // starts a second later. A busy machine needs more than `WAIT` for that.
        assert_eq!(
            within(&mut bot, "cut off", WAIT * 4).await?,
            [line("While you were cut off")]
        );
        desk.delivered(id).await?;
        let bodies: Vec<_> = desk
            .thread(id)?
            .messages
            .into_iter()
            .map(|m| m.body)
            .collect();
        assert_eq!(bodies, ["Help", "While you were cut off"]);

        // Written, but nothing shows that the player saw it. The next login
        // points to it, until `/support` has shown it.
        assert_eq!(desk.thread(id)?.messages[1].delivery, Delivery::Delivered);
        let mut bot = again(&edge, bot).await?;
        let hint = "[Support] Staff answered you. Write /support to read it.";
        assert_eq!(until(&mut bot, "Write /support to read").await?, [hint]);
        bot.command("/support").await?;
        until(&mut bot, "Staff: While you were cut off").await?;
        timeout(WAIT, async {
            while desk.thread(id)?.messages[1].delivery != Delivery::Read {
                sleep(Duration::from_millis(20)).await;
            }
            Ok::<_, Box<dyn std::error::Error>>(())
        })
        .await??;
        let mut bot = again(&edge, bot).await?;
        let mut hints = vec![];
        for _ in 0..10 {
            bot.command("/support").await?;
            hints.extend(until(&mut bot, "Staff: While you were cut off").await?);
        }
        assert!(hints.is_empty(), "{hints:?}");
        // The proxy refuses the next one itself: nobody else could answer.
        control.partition.store(true, SeqCst);
        bot.command("/support").await?;
        until(&mut bot, "You are using /support too fast").await?;
        control.partition.store(false, SeqCst);
        bot.disconnect().await?;
        edge.stop().await;
        control.stop().await?;
        Ok(())
    })
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_player_nobody_answers_hears_why_the_next_message_is_refused() -> Result {
    forwarded(async |server, key| {
        let dir = tempfile::tempdir()?;
        let (control, [config]) = Control::start::<1>(dir.path()).await?;
        let desk = Desk::new(&control, config.network);
        let edge = Gateway::start(config, &key, vec![route("lobby", server)]).await?;
        let mut bot = edge.connect("Visitor").await?;
        let (player, _) = edge.switches.identity(bot.uuid()).ok_or("missing player")?;
        // Thirty messages over half an hour, slow enough for every other limit.
        for minute in (1..=30).rev() {
            let at = Timestamp::now()
                .checked_sub(Duration::from_secs(minute * 60))
                .ok_or("time")?;
            let key = OperationId::generate();
            control.store.write(|tx| {
                let via = support::Via::Game;
                support::send(tx, desk.network, player, key, "Hello?", via, at)?;
                Ok(())
            })?;
        }
        bot.command("/support Anyone?").await?;
        until(&mut bot, "You wrote 30 messages without an answer").await?;
        let id = desk.only()?;
        assert_eq!(desk.thread(id)?.messages.len(), 30);
        bot.command("/support").await?;
        until(&mut bot, "waiting for staff. You can write again when").await?;
        // Ending it unanswered does not invite the player to write either.
        desk.step(id, Step::Close)?;
        bot.command("/support").await?;
        until(
            &mut bot,
            "closed. You can write again when the staff open it",
        )
        .await?;
        desk.step(id, Step::Reopen)?;
        desk.step(id, Step::Claim)?;
        desk.reply(id, "Here now")?;
        until(&mut bot, "Here now").await?;
        bot.command("/support Thank you").await?;
        until(&mut bot, "Your message was sent to the staff").await?;
        bot.disconnect().await?;
        edge.stop().await;
        control.stop().await?;
        Ok(())
    })
    .await
}
