//! Shows staff replies to the players of this proxy and holds the fixed texts
//! of `/support` in both shipped languages. A reply counts as delivered once
//! the session wrote it to the connection and the control plane stored that.
//! If this process stops in between, the player sees the line once more.

use std::{collections::BTreeSet, time::Duration};

use atoll_moderation::support::{PlayerState, PlayerTicket, Start};
use atoll_types::{ErrorCode, PlayerId};
use tokio::{
    task::JoinSet,
    time::{sleep, timeout},
};

pub(super) use super::authority::support::{Answer, parse};
use super::authority::support::{Queued, Shown};
use super::{Remote, Request};
use crate::{Proxy, SwitchHandle};

/// Pause after a failed exchange.
const RETRY: Duration = Duration::from_secs(1);
/// How long a session may take to show a line, for example while it loads.
const PATIENCE: Duration = Duration::from_secs(10);

pub(crate) async fn serve(proxy: &Proxy) {
    // Without the control plane there are no conversations.
    let Some(edge) = proxy.sanctions.as_ref() else {
        return std::future::pending().await;
    };
    let remote = edge.shared.remote.clone();
    // A session that is still loading must not hold up another player.
    let mut tasks = JoinSet::new();
    let mut busy = BTreeSet::new();
    loop {
        let found = remote.request::<Vec<Queued>>(Request::SupportQueue).await;
        while let Some(done) = tasks.try_join_next() {
            match done {
                Ok(player) => {
                    busy.remove(&player);
                }
                Err(_) => {
                    // The task cannot say whose it was. Start over.
                    tracing::error!("Support delivery failed");
                    while tasks.join_next().await.is_some() {}
                    busy.clear();
                }
            }
        }
        let Ok(found) = found else {
            sleep(RETRY).await;
            continue;
        };
        for queued in found {
            if busy.insert(queued.player) {
                tasks.spawn(deliver(remote.clone(), proxy.switches(), queued));
            }
        }
    }
}

// In order, and never past a line that was not shown.
async fn deliver(remote: Remote, switches: SwitchHandle, queued: Queued) -> PlayerId {
    for message in queued.messages {
        let Some(shown) = switches.answer(queued.player, queued.epoch, message.body) else {
            break;
        };
        if !matches!(timeout(PATIENCE, shown).await, Ok(Ok(()))) {
            break;
        }
        let shown = Shown {
            reader: queued.reader,
            ticket: queued.ticket,
            seq: message.seq,
            read: false,
        };
        if !acknowledge(&remote, shown).await {
            break;
        }
    }
    queued.player
}

/// Report shown lines. False if the control plane could not be reached.
pub(super) async fn acknowledge(remote: &Remote, shown: Shown) -> bool {
    for _ in 0..3 {
        if remote
            .request::<()>(Request::SupportShown(shown))
            .await
            .is_ok()
        {
            return true;
        }
        sleep(RETRY).await;
    }
    false
}

/// Text before a staff reply, and the part that starts an answer.
pub(crate) fn frame(german: bool) -> (&'static str, &'static str) {
    if german {
        ("[Support] ", "[Antworten]")
    } else {
        ("[Support] ", "[Reply]")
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
        (Answer::Refused(ErrorCode::RateLimited), false) => {
            "Not sent. You are writing too fast. Wait a moment.".into()
        }
        (Answer::Refused(ErrorCode::RateLimited), true) => {
            "Nicht gesendet. Du schreibst zu schnell. Warte einen Moment.".into()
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
    use atoll_types::{TicketId, Timestamp, players::PlayerRef};

    use super::*;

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
            messages: vec![message(4, false, "Help"), message(5, true, "Where?")],
        };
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
    }
}
