//! Shows staff replies to the players of this proxy and holds the fixed texts
//! of `/support` in both shipped languages. A reply counts as delivered once
//! the session wrote it to the connection and the control plane stored that.
//! If this process stops in between, the player sees the line once more.

use std::{
    collections::{BTreeSet, VecDeque},
    time::{Duration, Instant},
};

use atoll_auth::players::play::OpenGames;
use atoll_moderation::support::{PlayerState, PlayerTicket, Start};
use atoll_types::{ErrorCode, PlayerId, TicketId, players::SessionEpoch};
use tokio::{
    task::JoinSet,
    time::{sleep, timeout},
};

pub(super) use super::authority::support::{Answer, parse};
use super::authority::support::{Queued, Shown};
use super::{Edge, Remote, Request};
use crate::{Proxy, SwitchHandle};

/// Pause after a failed exchange.
const RETRY: Duration = Duration::from_secs(1);
/// How long a session may take to show a line, for example while it loads.
const PATIENCE: Duration = Duration::from_secs(10);

/// Most `/support` commands of one session in [MINUTE].
const COMMANDS: usize = 10;
const MINUTE: Duration = Duration::from_secs(60);

pub(crate) async fn serve(proxy: &Proxy) {
    // Without the control plane there are no conversations.
    let Some(edge) = proxy.sanctions.as_ref() else {
        return std::future::pending().await;
    };
    let remote = edge.shared.remote.clone();
    let mut deliveries = Deliveries::default();
    loop {
        // Before the request, not after it. Its answer can be older than the
        // acknowledgement of a delivery that ends meanwhile.
        deliveries.settle().await;
        let found = remote.request::<Vec<Queued>>(Request::SupportQueue).await;
        let Ok(found) = found else {
            sleep(RETRY).await;
            continue;
        };
        for queued in found {
            let player = queued.player;
            deliveries.start(player, deliver(remote.clone(), proxy.switches(), queued));
        }
    }
}

/// One delivery at a time for each player. A session that is still loading
/// does not hold up another player.
#[derive(Default)]
struct Deliveries {
    tasks: JoinSet<PlayerId>,
    busy: BTreeSet<PlayerId>,
}

impl Deliveries {
    /// Forget the deliveries that have ended.
    async fn settle(&mut self) {
        while let Some(done) = self.tasks.try_join_next() {
            match done {
                Ok(player) => {
                    self.busy.remove(&player);
                }
                Err(_) => {
                    // The task cannot say whose it was. Start over.
                    tracing::error!("Support delivery failed");
                    while self.tasks.join_next().await.is_some() {}
                    self.busy.clear();
                }
            }
        }
    }

    /// Skip a player with a delivery that had not ended at the last
    /// [Self::settle]. The next request finds what is still waiting.
    fn start(&mut self, player: PlayerId, delivery: impl Future<Output = ()> + Send + 'static) {
        if self.busy.insert(player) {
            self.tasks.spawn(async move {
                delivery.await;
                player
            });
        }
    }
}

// In order, and never past a line that was not shown.
async fn deliver(remote: Remote, switches: SwitchHandle, queued: Queued) {
    for message in queued.messages {
        let seq = message.seq;
        let Some(shown) = switches.answer(queued.player, queued.epoch, queued.ticket, message)
        else {
            break;
        };
        if !matches!(timeout(PATIENCE, shown).await, Ok(Ok(()))) {
            break;
        }
        let shown = Shown {
            reader: queued.reader,
            ticket: queued.ticket,
            seq,
            read: false,
        };
        if !acknowledge(&remote, shown).await {
            break;
        }
    }
}

/// Point a player who logged in to a reply that counts as delivered although
/// nothing shows that they saw it.
pub(crate) fn remind(edge: &Edge, switches: SwitchHandle, player: PlayerId, epoch: SessionEpoch) {
    let remote = edge.shared.remote.clone();
    tokio::spawn(async move {
        let ask = || remote.request::<bool>(Request::SupportUnread { player, epoch });
        if insist(ask).await == Some(true) {
            switches.unread(player);
        }
    });
}

/// Ask which games are open for a player who just reached a lobby. The
/// session shows them if the lobby itself leads to none.
pub(crate) fn games(edge: &Edge, switches: SwitchHandle, player: PlayerId, epoch: SessionEpoch) {
    let remote = edge.shared.remote.clone();
    tokio::spawn(async move {
        let ask = || {
            remote.request::<OpenGames>(Request::Games {
                player,
                epoch,
                arrived: true,
            })
        };
        if let Some(open) = insist(ask).await
            && open.announce
        {
            switches.games(player, open);
        }
    });
}

/// What one session remembers about `/support`.
#[derive(Default)]
pub(crate) struct Desk {
    recent: VecDeque<Instant>,
    /// The last page the player asked for.
    pub(crate) shown: Option<Shown>,
}

impl Desk {
    /// Whether the player may use the command now, with or without text. A
    /// refused one never reaches the control plane.
    pub(super) fn allow(&mut self, now: Instant) -> bool {
        self.recent.retain(|at| now.duration_since(*at) < MINUTE);
        let allowed = self.recent.len() < COMMANDS;
        if allowed {
            self.recent.push_back(now);
        }
        allowed
    }

    /// Whether `/support` already showed this reply.
    pub(crate) fn has_shown(&self, ticket: TicketId, seq: u64) -> bool {
        self.shown
            .is_some_and(|last| last.ticket == ticket && last.seq >= seq)
    }
}

/// Report shown lines. False if the control plane could not be reached.
pub(super) async fn acknowledge(remote: &Remote, shown: Shown) -> bool {
    insist(|| remote.request::<()>(Request::SupportShown(shown)))
        .await
        .is_some()
}

/// Ask the control plane up to three times.
async fn insist<T, E, F: Future<Output = Result<T, E>>>(ask: impl Fn() -> F) -> Option<T> {
    for attempt in 0..3 {
        if attempt > 0 {
            sleep(RETRY).await;
        }
        if let Ok(answer) = ask().await {
            return Some(answer);
        }
    }
    None
}

/// Text before a staff reply, and the part that starts an answer.
pub(crate) fn frame(german: bool) -> (&'static str, &'static str) {
    if german {
        ("[Support] ", "[Antworten]")
    } else {
        ("[Support] ", "[Reply]")
    }
}

pub(crate) fn unread(german: bool) -> &'static str {
    if german {
        "[Support] Das Team hat dir geantwortet. Schreibe /support, um es zu lesen."
    } else {
        "[Support] Staff answered you. Write /support to read it."
    }
}

pub(super) fn unavailable(german: bool) -> &'static str {
    if german {
        "Der Support ist gerade nicht erreichbar. Versuche es später noch einmal."
    } else {
        "Support is unavailable right now. Try again later."
    }
}

/// The lines for an answer of the control plane.
pub(super) fn text(answer: &Answer, german: bool) -> String {
    match (answer, german) {
        (Answer::Sent(Start::Opened), false) => {
            "Your message was sent to the staff. The answer appears here, also at your next visit."
                .into()
        }
        (Answer::Sent(Start::Opened), true) => {
            "Deine Nachricht ist beim Team. Die Antwort erscheint hier, auch bei deinem nächsten Besuch."
                .into()
        }
        (Answer::Sent(Start::Continued), false) => "Your message was sent to the staff.".into(),
        (Answer::Sent(Start::Continued), true) => "Deine Nachricht ist beim Team.".into(),
        (Answer::Sent(Start::Reopened), false) => {
            "Your message was sent to the staff. Your conversation is open again.".into()
        }
        (Answer::Sent(Start::Reopened), true) => {
            "Deine Nachricht ist beim Team. Deine Unterhaltung ist wieder offen.".into()
        }
        (Answer::Unanswered, false) => {
            "Not sent. You wrote 30 messages without an answer. Write /support to see when you can write again."
                .into()
        }
        (Answer::Unanswered, true) => {
            "Nicht gesendet. Du hast 30 Nachrichten ohne Antwort geschrieben. Schreibe /support, um zu sehen, wann du wieder schreiben kannst."
                .into()
        }
        (Answer::Refused(ErrorCode::RateLimited), false) => {
            "You are using /support too fast. Wait a moment and try again.".into()
        }
        (Answer::Refused(ErrorCode::RateLimited), true) => {
            "Du nutzt /support zu schnell. Warte einen Moment und versuche es noch einmal.".into()
        }
        (Answer::Refused(_), false) => {
            "Not sent. Write plain text of at most 512 characters.".into()
        }
        (Answer::Refused(_), true) => {
            "Nicht gesendet. Schreibe reinen Text mit höchstens 512 Zeichen.".into()
        }
        (Answer::Status(_, None), false) => {
            "You have no support conversation. Write /support <message> to start one.".into()
        }
        (Answer::Status(_, None), true) => {
            "Du hast keine Unterhaltung mit dem Support. Schreibe /support <Nachricht>, um eine zu beginnen."
                .into()
        }
        (Answer::Status(_, Some(ticket)), german) => history(ticket, german),
    }
}

fn history(ticket: &PlayerTicket, german: bool) -> String {
    let (title, you, staff) = if german {
        ("Unterhaltung mit dem Support", "Du", "Team")
    } else {
        ("Support conversation", "You", "Staff")
    };
    let state = match (ticket.state, german) {
        (PlayerState::Resolved, false) if ticket.must_wait => {
            "solved. You can write again when the staff open it and answer, or 14 days after its end"
        }
        (PlayerState::Resolved, true) if ticket.must_wait => {
            "gelöst. Du kannst wieder schreiben, wenn das Team sie öffnet und antwortet, oder 14 Tage nach ihrem Ende"
        }
        (PlayerState::Closed, false) if ticket.must_wait => {
            "closed. You can write again when the staff open it and answer, or 14 days after its end"
        }
        (PlayerState::Closed, true) if ticket.must_wait => {
            "geschlossen. Du kannst wieder schreiben, wenn das Team sie öffnet und antwortet, oder 14 Tage nach ihrem Ende"
        }
        (_, false) if ticket.must_wait => "waiting for staff. You can write again when they answer",
        (_, true) if ticket.must_wait => {
            "wartet auf das Team. Du kannst wieder schreiben, wenn es antwortet"
        }
        (PlayerState::WaitingForStaff, false) => "waiting for staff",
        (PlayerState::WaitingForStaff, true) => "wartet auf das Team",
        (PlayerState::WaitingForYou, false) => "waiting for you",
        (PlayerState::WaitingForYou, true) => "wartet auf dich",
        (PlayerState::Resolved, false) => "solved. Write /support <message> if it is not",
        (PlayerState::Resolved, true) => "gelöst. Schreibe /support <Nachricht>, falls nicht",
        (PlayerState::Closed, false) => "closed. Write /support <message> to continue",
        (PlayerState::Closed, true) => {
            "geschlossen. Schreibe /support <Nachricht>, um fortzufahren"
        }
    };
    let mut lines = vec![format!("{title}: {state}")];
    for message in &ticket.messages {
        let from = if message.staff { staff } else { you };
        lines.push(format!("{from}: {}", message.body));
    }
    if ticket.more {
        lines.push(if german {
            "Es gibt mehr. Schreibe noch einmal /support.".into()
        } else {
            "There is more. Write /support again.".into()
        });
    }
    lines.join("\n")
}

/// What showing this answer proves to staff, if anything.
pub(super) fn proof(answer: &Answer) -> Option<Shown> {
    let Answer::Status(reader, Some(ticket)) = answer else {
        return None;
    };
    Some(Shown {
        reader: *reader,
        ticket: ticket.id,
        seq: ticket.messages.last()?.seq,
        read: true,
    })
}

#[cfg(test)]
mod tests {
    use atoll_moderation::support::PlayerMessage;
    use atoll_types::{Timestamp, players::PlayerRef};

    use super::*;

    #[test]
    fn a_session_is_limited_with_and_without_text() {
        let mut desk = Desk::default();
        let start = Instant::now();
        for _ in 0..COMMANDS {
            assert!(desk.allow(start));
        }
        assert!(!desk.allow(start + Duration::from_secs(59)));
        assert!(desk.allow(start + MINUTE));
        // The same refusal answers a message and a look at the conversation.
        let refused = Answer::Refused(ErrorCode::RateLimited);
        assert_eq!(
            text(&refused, false),
            "You are using /support too fast. Wait a moment and try again."
        );
        assert_eq!(
            text(&refused, true),
            "Du nutzt /support zu schnell. Warte einen Moment und versuche es noch einmal."
        );
    }

    #[test]
    fn a_reply_that_support_showed_is_not_shown_again() {
        let ticket = TicketId::generate();
        let mut desk = Desk::default();
        assert!(!desk.has_shown(ticket, 1));
        desk.shown = Some(Shown {
            reader: PlayerRef::generate(),
            ticket,
            seq: 4,
            read: true,
        });
        assert!(desk.has_shown(ticket, 4));
        assert!(!desk.has_shown(ticket, 5));
        assert!(!desk.has_shown(TicketId::generate(), 4));
    }

    #[test]
    fn the_longest_page_is_one_valid_line() {
        let messages = (1..=20)
            .map(|seq| PlayerMessage {
                seq,
                at: Timestamp::now(),
                staff: true,
                body: "😀".repeat(300),
            })
            .collect();
        let ticket = PlayerTicket {
            id: TicketId::generate(),
            state: PlayerState::WaitingForYou,
            more: true,
            must_wait: true,
            messages,
        };
        let text = history(&ticket, true);
        assert!(text.ends_with("Schreibe noch einmal /support."));
        // The game counts such a character as six bytes.
        assert!(text.len() * 3 / 2 < 65_535);
        let packet = atoll_wire::limbo::status(&text).unwrap();
        assert!(matches!(
            atoll_wire::decode_play(&packet).unwrap(),
            atoll_wire::PlayPacket::SystemMessage(shown) if shown == text
        ));
    }

    #[test]
    fn history_names_both_sides_in_both_languages() {
        let message = |seq, staff, body: &str| PlayerMessage {
            seq,
            at: Timestamp::now(),
            staff,
            body: body.into(),
        };
        let ticket = PlayerTicket {
            id: TicketId::generate(),
            state: PlayerState::WaitingForYou,
            more: false,
            must_wait: false,
            messages: vec![message(4, false, "Help"), message(5, true, "Where?")],
        };
        let mut held = ticket.clone();
        let answer = Answer::Status(PlayerRef::generate(), Some(ticket));
        assert_eq!(
            text(&answer, false),
            "Support conversation: waiting for you\nYou: Help\nStaff: Where?"
        );
        assert_eq!(
            text(&answer, true),
            "Unterhaltung mit dem Support: wartet auf dich\nDu: Help\nTeam: Where?"
        );
        let shown = proof(&answer).unwrap();
        assert!(shown.read && shown.seq == 5);
        assert!(proof(&Answer::Sent(Start::Opened)).is_none());

        // No state invites a player to write who would be refused.
        held.must_wait = true;
        for state in [
            PlayerState::WaitingForStaff,
            PlayerState::WaitingForYou,
            PlayerState::Resolved,
            PlayerState::Closed,
        ] {
            held.state = state;
            let text = history(&held, false);
            assert!(text.contains("You can write again when"), "{text}");
            assert!(!text.contains("Write /support") && !text.contains("for you"));
            let text = history(&held, true);
            assert!(text.contains("Du kannst wieder schreiben, wenn"), "{text}");
            assert!(!text.contains("Schreibe /support") && !text.contains("auf dich"));
        }
    }

    #[tokio::test]
    async fn an_answer_from_before_a_delivery_ended_does_not_start_another() {
        let player = PlayerId(uuid::Uuid::nil());
        let mut deliveries = Deliveries::default();
        let (shown, mut ended) = tokio::sync::mpsc::channel(2);
        let count = |shown: &tokio::sync::mpsc::Sender<()>| {
            let shown = shown.clone();
            async move {
                let _ = shown.send(()).await;
            }
        };
        deliveries.start(player, count(&shown));
        ended.recv().await.unwrap();
        // It ended while the next queue was on its way.
        deliveries.start(player, count(&shown));
        assert_eq!(deliveries.tasks.len(), 1);
        while deliveries.busy.contains(&player) {
            tokio::task::yield_now().await;
            deliveries.settle().await;
        }
        deliveries.start(player, count(&shown));
        assert_eq!(deliveries.tasks.len(), 1);
        ended.recv().await.unwrap();
    }

    #[tokio::test]
    async fn the_control_plane_is_asked_three_times() {
        let asked = std::cell::Cell::new(0);
        let ask = |fails: u32| {
            let asked = &asked;
            move || {
                asked.set(asked.get() + 1);
                let answer = if asked.get() > fails {
                    Ok(true)
                } else {
                    Err(())
                };
                async move { answer }
            }
        };
        assert_eq!(insist(ask(2)).await, Some(true));
        assert_eq!(asked.replace(0), 3);
        assert_eq!(insist(ask(3)).await, None);
        assert_eq!(asked.get(), 3);
    }
}
